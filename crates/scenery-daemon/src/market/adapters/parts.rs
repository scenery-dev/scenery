//! The generic engine that delivers a plugin's commands and agents to a
//! client that has its own format: plan (read only), apply, remove, turn off
//! and on, update, and Scenery's own copy of the plugin (the store).
//!
//! A client is one `PartsClient`: it says where its files go and how a command
//! or agent is translated. Everything else lives here. The rules, all of which
//! the tests pin: Scenery writes files and runs nothing; a file or folder the
//! user already has is never replaced (the part is skipped `name_taken`);
//! nothing is written through a link; a removal is checked against the hash
//! written, and a file that no longer matches is moved to
//! `~/Scenery-restored`, never deleted; each client is all or nothing.

use scenery_core::fs_retry;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use scenery_core::safe_copy::{copy_tree, tree_fingerprint_clean, unique_token};
use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::claude::{missing_dirs, norm_home, sweep_dirs, ApplyError, StepHook};
use super::config_parts::{plan_config, ConfigTranslation};
use super::translate::{read_source, Output, Source, Translation};
use super::{
    absent_plan, has_record, Blocked, ClientId, ClientPlan, ClientPlanner, ClientRecord,
    CreatedLedger, Delivery, Parked, PartDelivery, PartKind, PartPlan, PlanCtx, SkillsOnlyPlanner,
    SkipReason, Summary, WrittenPath,
};
use crate::managed_paths::local::fsops::{remove_any, set_aside_dir, set_aside_file};
use crate::market::plugin::{marketplace_name, FilePart, McpDef, PluginDescription};

/// One client's way of taking a plugin's commands and agents.
pub trait PartsClient: Sync {
    fn client(&self) -> ClientId;
    /// Folders whose symlink-ness blocks the client, absolute.
    fn target_dirs(&self, home: &Path, plugin: &str) -> Vec<PathBuf>;
    /// A kind a client cannot take answers `Skip { NotYet }`.
    fn command(&self, home: &Path, src: &Source) -> Translation;
    fn agent(&self, home: &Path, src: &Source) -> Translation;
    /// Is something the user has already there (so the part is skipped)?
    fn name_taken(&self, home: &Path, out: &Output, kind: PartKind, name: &str) -> bool;
    /// Config files this client's config parts may edit (undo refuses any
    /// other file). Default: none.
    fn config_files(&self, _home: &Path) -> Vec<PathBuf> {
        Vec::new()
    }
    /// A top-level member the client requires in a config file Scenery
    /// creates (never added to a file that exists). Default: none.
    fn created_file_seed(&self, _home: &Path, _file: &Path) -> Option<(&'static str, Value)> {
        None
    }
    /// One MCP server; `root` is the absolute store path. Default: not yet.
    fn mcp(&self, _home: &Path, _plugin: &str, _def: &McpDef, _root: &str) -> ConfigTranslation {
        ConfigTranslation::Skip {
            reason: SkipReason::NotYet,
            note: None,
        }
    }
    /// One entry per hook event of the client's hook source (the event, what
    /// it becomes, the commands as written for disclosure). Default: every
    /// event of the plugin, not yet.
    fn hooks(
        &self,
        _home: &Path,
        desc: &PluginDescription,
        _root: &str,
    ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
        desc.hooks
            .iter()
            .map(|h| {
                (
                    h.event.clone(),
                    ConfigTranslation::Skip {
                        reason: SkipReason::NotYet,
                        note: None,
                    },
                    h.commands.clone(),
                )
            })
            .collect()
    }
}

pub struct PartsPlanner(pub &'static dyn PartsClient);

/// `<data>/market/plugins/<marketplace>/<name>`: Scenery's own copy of the
/// plugin, what `${CLAUDE_PLUGIN_ROOT}` points at.
pub fn plugin_store(data_root: &Path, marketplace: &str, name: &str) -> PathBuf {
    data_root
        .join("market")
        .join("plugins")
        .join(marketplace)
        .join(name)
}

pub struct PartsCtx<'a> {
    pub home: &'a Path,
    pub data_root: &'a Path,
    /// The staged plugin tree.
    pub tree: &'a Path,
    pub ledger: &'a CreatedLedger,
    pub hooks: &'a PartsHooks,
}

pub struct PartsHooks {
    /// Called after each translated file is written (its index among the
    /// files written for this client).
    pub after_file: Box<dyn Fn(usize) -> StepHook>,
}

impl PartsHooks {
    pub fn real() -> Self {
        Self {
            after_file: Box::new(|_| StepHook::Go),
        }
    }
}

// -- small helpers ------------------------------------------------------------

pub(super) fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub(super) fn mask(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn present(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub(super) fn client_word(c: ClientId) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "client".into())
}

/// A folder name part: letters, digits, `.`, `_`, `-` only.
pub(super) fn slug_part(v: &str) -> String {
    let t: String = v
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let t = t.trim_matches('.').to_string();
    if t.is_empty() {
        "x".into()
    } else {
        t
    }
}

/// The first link among `dir` and the folders above it, from `home` down.
fn first_link(home: &Path, dir: &Path) -> Option<PathBuf> {
    let rel = dir.strip_prefix(home).ok()?;
    let mut cur = home.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        if fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Some(cur);
        }
    }
    None
}

fn link_block(home: &Path, client: ClientId, dirs: &[PathBuf]) -> Option<Blocked> {
    let cfg = client.config_dir(home);
    std::iter::once(&cfg)
        .chain(dirs.iter())
        .find_map(|d| first_link(home, d))
        .map(|l| Blocked {
            reason: "folder_unusable".into(),
            message: format!(
                "{} is a link to another folder; Scenery does not write through links.",
                mask(home, &l)
            ),
        })
}

pub(super) fn skipped_part(
    kind: PartKind,
    name: &str,
    reason: SkipReason,
    note: Option<String>,
) -> PartPlan {
    PartPlan {
        kind,
        name: name.to_string(),
        delivery: PartDelivery::Skipped,
        reason: Some(reason),
        note,
        losses: Vec::new(),
        path: None,
        key: None,
    }
}

fn tag_of(kind: PartKind, name: &str) -> String {
    let k = match kind {
        PartKind::Agent => "agent",
        _ => "command",
    };
    format!("{k}:{name}")
}

/// Is a valid single path component for a translated file's name?
pub(super) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

// -- translating one part (shared by plan, apply and update) -------------------

struct Translated {
    out: Output,
    losses: Vec<super::Loss>,
}

fn translate_part(
    spec: &dyn PartsClient,
    home: &Path,
    tree: Option<&Path>,
    plugin: &str,
    plugin_root: &str,
    kind: PartKind,
    fp: &FilePart,
) -> Result<Translated, (SkipReason, Option<String>)> {
    if !plain_name(&fp.name) {
        return Err((SkipReason::InvalidName, None));
    }
    let Some(tree) = tree else {
        return Err((SkipReason::Unreadable, None));
    };
    let text = read_source(tree, fp).map_err(|r| (r, None))?;
    let src = Source {
        plugin,
        name: &fp.name,
        text: &text,
        plugin_root,
    };
    let t = match kind {
        PartKind::Agent => spec.agent(home, &src),
        _ => spec.command(home, &src),
    };
    match t {
        Translation::Write { out, losses } => Ok(Translated { out, losses }),
        Translation::Skip { reason, note } => Err((reason, note)),
    }
}

fn translated_plan(kind: PartKind, name: &str, home: &Path, t: &Translated) -> PartPlan {
    PartPlan {
        kind,
        name: name.to_string(),
        delivery: PartDelivery::Translated,
        reason: None,
        note: None,
        losses: t.losses.clone(),
        path: Some(mask(home, t.out.path())),
        key: None,
    }
}

// -- output paths claimed by one plugin's parts -------------------------------------

/// A path as a case-folded, NFC-normalised string: two outputs a case
/// insensitive or normalising filesystem (APFS) would put in one place are
/// the same claim.
fn claim_key(p: &Path) -> String {
    p.to_string_lossy().nfc().collect::<String>().to_lowercase()
}

/// The output paths the parts of one plugin have taken for one client, in
/// plan order. A later part with the same path (a command and an agent, or
/// an agent whose `name` is another agent's file name) is `name_taken`.
struct Claims(std::collections::BTreeMap<String, String>);

impl Claims {
    /// Starts with the plugin's own skills, which sit in `~/.agents/skills`.
    fn new(home: &Path, skills: &[PartPlan]) -> Self {
        let mut c = Claims(Default::default());
        for p in skills
            .iter()
            .filter(|p| p.kind == PartKind::Skill && p.delivery == PartDelivery::SharedFolder)
        {
            let path = home.join(".agents").join("skills").join(&p.name);
            c.0.entry(claim_key(&path))
                .or_insert_with(|| tag_of_any(p.kind, &p.name));
        }
        c
    }

    /// `Some(the other part)` when the path is already claimed; else claims it.
    fn claim(&mut self, path: &Path, tag: String) -> Option<String> {
        match self.0.get(&claim_key(path)) {
            Some(other) => Some(other.clone()),
            None => {
                self.0.insert(claim_key(path), tag);
                None
            }
        }
    }
}

fn tag_of_any(kind: PartKind, name: &str) -> String {
    match kind {
        PartKind::Skill => format!("skill:{name}"),
        _ => tag_of(kind, name),
    }
}

fn clash_note(other: &str) -> String {
    format!("same file as {other}")
}

// -- planner ---------------------------------------------------------------------

impl ClientPlanner for PartsPlanner {
    fn client(&self) -> ClientId {
        self.0.client()
    }

    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan {
        let spec = self.0;
        let client = spec.client();
        let home = ctx.home;
        if !client.is_present(home) {
            return absent_plan(client, desc);
        }
        let dirs = spec.target_dirs(home, &desc.name);
        if let Some(b) = link_block(home, client, &dirs) {
            let mut p = absent_plan(client, desc);
            p.present = true;
            p.summary = Summary::Blocked;
            p.parts = super::all_parts(desc, PartDelivery::Skipped, Some(SkipReason::Blocked));
            p.blocked = Some(b);
            return p;
        }
        // Skills exactly as a skills-only client.
        let base = SkillsOnlyPlanner::new(client).plan(desc, ctx);
        let mut parts: Vec<PartPlan> = base
            .parts
            .into_iter()
            .filter(|p| p.kind == PartKind::Skill)
            .collect();
        // Files Scenery wrote for this client earlier are its own.
        let own: BTreeSet<String> = ctx
            .installed
            .and_then(|r| r.clients.iter().find(|c| c.client == client))
            .map(|c| {
                c.files
                    .iter()
                    .map(|w| w.path.clone())
                    .chain(c.parked.iter().map(|p| p.file.path.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut claims = Claims::new(home, &parts);
        let plugin_root = ctx.store_root.map(s).unwrap_or_else(|| {
            s(&plugin_store(
                Path::new("/plugin-store"),
                &marketplace_name(&desc.repo),
                &desc.name,
            ))
        });
        for (kind, files, names, dupes) in [
            (
                PartKind::Command,
                &desc.command_files,
                &desc.commands,
                &desc.command_dupes,
            ),
            (
                PartKind::Agent,
                &desc.agent_files,
                &desc.agents,
                &desc.agent_dupes,
            ),
        ] {
            for fp in files {
                match translate_part(spec, home, ctx.source, &desc.name, &plugin_root, kind, fp) {
                    Ok(t) => {
                        // A name a user's skill holds (a live row, turned off
                        // included) is taken even with no folder on disk.
                        let user_skill = t.out.path().parent()
                            == Some(home.join(".agents").join("skills").as_path())
                            && t.out
                                .path()
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| ctx.shared_taken.contains(n));
                        let clash = claims.claim(t.out.path(), tag_of(kind, &fp.name));
                        let taken = clash.is_some()
                            || (!own.contains(&s(t.out.path()))
                                && (user_skill || spec.name_taken(home, &t.out, kind, &fp.name)));
                        if taken {
                            let mut p = skipped_part(
                                kind,
                                &fp.name,
                                SkipReason::NameTaken,
                                clash.as_deref().map(clash_note),
                            );
                            p.path = Some(mask(home, t.out.path()));
                            parts.push(p);
                        } else {
                            parts.push(translated_plan(kind, &fp.name, home, &t));
                        }
                    }
                    Err((reason, note)) => parts.push(skipped_part(kind, &fp.name, reason, note)),
                }
            }
            // A second file with the same stem in another folder.
            for n in dupes {
                parts.push(skipped_part(
                    kind,
                    n,
                    SkipReason::NameTaken,
                    Some("another file in this plugin has the same name".into()),
                ));
            }
            // A name the description lists without a file behind it.
            for n in names
                .iter()
                .filter(|n| !files.iter().any(|f| &f.name == *n))
            {
                parts.push(skipped_part(kind, n, SkipReason::Unreadable, None));
            }
        }
        let cfg = plan_config(
            spec,
            home,
            desc,
            &plugin_root,
            ctx.installed
                .and_then(|r| r.clients.iter().find(|c| c.client == client)),
            ctx.other_config,
        );
        parts.extend(cfg.parts);
        parts.extend(desc.lsp_servers.iter().map(|m| {
            skipped_part(
                PartKind::LspServer,
                &m.name,
                SkipReason::NoClientSupport,
                None,
            )
        }));
        let delivered = parts
            .iter()
            .filter(|p| p.delivery != PartDelivery::Skipped)
            .count();
        let any_skipped = parts.iter().any(|p| p.delivery == PartDelivery::Skipped);
        let installed = has_record(ctx, client);
        let record_is_parts = ctx.installed.is_some_and(|r| {
            r.clients
                .iter()
                .any(|c| c.client == client && c.delivery == Delivery::Parts)
        });
        let summary = if record_is_parts {
            Summary::Installed
        } else if delivered == 0 {
            Summary::NothingYet
        } else if any_skipped {
            Summary::SomeParts
        } else {
            Summary::Everything
        };
        ClientPlan {
            client,
            present: true,
            delivery: if delivered > 0 {
                Delivery::Parts
            } else {
                Delivery::None
            },
            summary,
            parts,
            runs_hooks: cfg.runs_hooks,
            starts_mcp: cfg.starts_mcp,
            starts_lsp: Vec::new(),
            also_runs: Vec::new(),
            blocked: None,
            installed,
        }
    }
}

// -- preparing the outputs --------------------------------------------------------

struct Item {
    part: PartPlan,
    tag: String,
    path: PathBuf,
    /// "file" | "dir"
    kind: &'static str,
    hash: String,
    /// A folder output, built here before it is moved into place.
    staged: Option<PathBuf>,
    bytes: Vec<u8>,
    /// A folder output's translated files, kept so `name_taken` sees the same
    /// output at write time as at plan time.
    dir_files: Vec<(String, Vec<u8>)>,
}

struct Prepared {
    /// Translated parts to write, in plan order.
    items: Vec<Item>,
    /// Every other part of the plan, in plan order (skipped parts, and the
    /// shared-folder skills).
    rest: Vec<PartPlan>,
}

fn find_file<'a>(desc: &'a PluginDescription, kind: PartKind, name: &str) -> Option<&'a FilePart> {
    let list = if kind == PartKind::Agent {
        &desc.agent_files
    } else {
        &desc.command_files
    };
    list.iter().find(|f| f.name == name)
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    home: &Path,
    tree: &Path,
    plugin_root: &str,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    stage_root: &Path,
    own: &BTreeSet<String>,
) -> Result<Prepared, String> {
    let mut items = Vec::new();
    let mut rest = Vec::new();
    let mut claims = Claims::new(home, &plan.parts);
    for p in &plan.parts {
        if p.delivery != PartDelivery::Translated
            || !matches!(p.kind, PartKind::Command | PartKind::Agent)
        {
            rest.push(p.clone());
            continue;
        }
        let Some(fp) = find_file(desc, p.kind, &p.name) else {
            rest.push(skipped_part(p.kind, &p.name, SkipReason::Unreadable, None));
            continue;
        };
        let t = match translate_part(spec, home, Some(tree), &desc.name, plugin_root, p.kind, fp) {
            Ok(t) => t,
            Err((reason, note)) => {
                rest.push(skipped_part(p.kind, &p.name, reason, note));
                continue;
            }
        };
        let path = t.out.path().to_path_buf();
        let mut part = translated_plan(p.kind, &p.name, home, &t);
        let clash = claims.claim(&path, tag_of(p.kind, &p.name));
        if clash.is_some()
            || (!own.contains(&s(&path)) && spec.name_taken(home, &t.out, p.kind, &p.name))
        {
            part = skipped_part(
                p.kind,
                &p.name,
                SkipReason::NameTaken,
                clash.as_deref().map(clash_note),
            );
            part.path = Some(mask(home, &path));
            rest.push(part);
            continue;
        }
        let tag = tag_of(p.kind, &p.name);
        match t.out {
            Output::File { bytes, .. } => items.push(Item {
                part,
                tag,
                path,
                kind: "file",
                hash: sha_hex(&bytes),
                staged: None,
                bytes,
                dir_files: Vec::new(),
            }),
            Output::Dir { files, .. } => {
                if let Err(e) = scenery_core::name_collision::check_rel_paths(
                    files.iter().map(|(r, _)| r.as_str()),
                ) {
                    return Err(format!("{e:#}"));
                }
                let dir = stage_root.join(format!("{}-{}", items.len(), unique_token()));
                fs::create_dir_all(&dir).map_err(|e| format!("Could not stage a folder: {e}."))?;
                set_mode(&dir, 0o755);
                for (rel, bytes) in &files {
                    let rp = Path::new(rel);
                    if rel.is_empty() || !rp.components().all(|c| matches!(c, Component::Normal(_)))
                    {
                        return Err(format!("A translated file has an unsafe name: {rel}."));
                    }
                    let to = dir.join(rp);
                    if let Some(parent) = to.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("Could not stage a folder: {e}."))?;
                    }
                    fs::write(&to, bytes).map_err(|e| format!("Could not stage a file: {e}."))?;
                    set_mode(&to, 0o644);
                }
                let hash = tree_fingerprint_clean(&dir)
                    .map_err(|e| format!("Could not read a staged folder: {e:#}."))?;
                items.push(Item {
                    part,
                    tag,
                    path,
                    kind: "dir",
                    hash,
                    staged: Some(dir),
                    bytes: Vec::new(),
                    dir_files: files,
                });
            }
        }
    }
    Ok(Prepared { items, rest })
}

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(p, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_p: &Path, _mode: u32) {}

// -- writing one output -------------------------------------------------------------

#[derive(Debug)]
enum WriteErr {
    /// Something is there now; nothing was changed.
    Exists,
    Other(String),
}

/// Put one prepared output at its path, only if nothing is there.
fn write_item(it: &Item) -> Result<(), WriteErr> {
    let other =
        |e: io::Error| WriteErr::Other(format!("Could not write {}: {e}.", it.path.display()));
    if present(&it.path) {
        return Err(WriteErr::Exists);
    }
    let parent = it
        .path
        .parent()
        .ok_or_else(|| WriteErr::Other("No folder to put the file in.".into()))?;
    if let Some(staged) = &it.staged {
        return match fs_retry::rename(staged, &it.path) {
            Ok(()) => Ok(()),
            Err(e) if is_cross_device(&e) => {
                fs::create_dir(&it.path).map_err(other)?;
                if let Err(e) = copy_tree(staged, &it.path) {
                    let _ = remove_any(&it.path);
                    return Err(WriteErr::Other(format!("Could not write a folder: {e:#}.")));
                }
                set_mode(&it.path, 0o755);
                let _ = remove_any(staged);
                Ok(())
            }
            Err(e) => Err(other(e)),
        };
    }
    let name = it
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{name}.scn-tmp-{}", unique_token()));
    let wrote = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&it.bytes)?;
        f.sync_all()?;
        set_mode(&tmp, 0o644);
        Ok(())
    })();
    if let Err(e) = wrote {
        let _ = fs::remove_file(&tmp);
        return Err(other(e));
    }
    let r = place_file(&tmp, &it.path);
    let _ = fs::remove_file(&tmp);
    r
}

/// Put the finished temp file at `path` only if nothing is there: a hard link
/// fails when the target exists, so a file that appeared since the check is
/// never replaced. Where links are not available, fall back to the check and
/// a rename. The temp file is left for the caller to remove.
fn place_file(tmp: &Path, path: &Path) -> Result<(), WriteErr> {
    match fs::hard_link(tmp, path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(WriteErr::Exists),
        Err(_) => {
            if present(path) {
                Err(WriteErr::Exists)
            } else {
                fs_retry::rename(tmp, path).map_err(|e| {
                    WriteErr::Other(format!("Could not write {}: {e}.", path.display()))
                })
            }
        }
    }
}

fn is_cross_device(e: &io::Error) -> bool {
    #[cfg(windows)]
    const EXDEV: i32 = 17;
    #[cfg(not(windows))]
    const EXDEV: i32 = 18;
    e.raw_os_error() == Some(EXDEV)
}

/// Move a file or folder to a path that must be absent; across disks a copy
/// that matches is made before the source goes.
fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(p) = to.parent() {
        fs::create_dir_all(p)?;
    }
    if present(to) {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    match fs_retry::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            let meta = fs::symlink_metadata(from)?;
            if meta.is_dir() {
                fs::create_dir(to)?;
                let copied = copy_tree(from, to).map_err(io::Error::other).and_then(|_| {
                    let a = tree_fingerprint_clean(from).map_err(io::Error::other)?;
                    let b = tree_fingerprint_clean(to).map_err(io::Error::other)?;
                    if a == b {
                        Ok(())
                    } else {
                        Err(io::Error::other("the copy differs from the source"))
                    }
                });
                if let Err(e) = copied {
                    let _ = remove_any(to);
                    return Err(e);
                }
                remove_any(from)
            } else {
                fs::copy(from, to)?;
                fs::remove_file(from)
            }
        }
        Err(e) => Err(e),
    }
}

pub(super) fn failed(message: impl Into<String>) -> ApplyError {
    ApplyError::Failed {
        message: message.into(),
    }
}

fn own_paths(rec: &ClientRecord) -> BTreeSet<String> {
    rec.files
        .iter()
        .map(|w| w.path.clone())
        .chain(rec.parked.iter().map(|p| p.file.path.clone()))
        .collect()
}

/// The folders to make for these outputs (outermost first, no repeats), each
/// checked to be free of links above it.
fn dirs_for(home: &Path, items: &[Item]) -> Result<Vec<PathBuf>, String> {
    let mut out: Vec<PathBuf> = Vec::new();
    for it in items {
        let Some(parent) = it.path.parent() else {
            return Err("A file has no folder to go in.".into());
        };
        if let Some(l) = first_link(home, parent) {
            return Err(format!(
                "{} is a link to another folder; Scenery does not write through links.",
                mask(home, &l)
            ));
        }
        let missing = missing_dirs(parent).map_err(|e| match e {
            ApplyError::Failed { message } => message,
            _ => "A folder could not be checked.".to_string(),
        })?;
        for d in missing {
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    Ok(out)
}

fn make_dirs(dirs: &[PathBuf]) -> Result<(), String> {
    for d in dirs {
        match fs::create_dir(d) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Could not create {}: {e}.", d.display())),
        }
    }
    Ok(())
}

/// The record at a point in the write.
fn record_of(
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    files: &[WrittenPath],
    delivered: &[PartPlan],
    skipped: &[PartPlan],
) -> ClientRecord {
    ClientRecord {
        client: spec.client(),
        delivery: Delivery::Parts,
        status: if skipped.is_empty() {
            "installed".into()
        } else {
            "partial".into()
        },
        enabled: true,
        files: {
            let mut f = files.to_vec();
            dedupe_files(&mut f);
            f
        },
        edits: Vec::new(),
        skipped: skipped.to_vec(),
        delivered: delivered.to_vec(),
        plugin: Some(desc.name.clone()),
        parked: Vec::new(),
        native: None,
    }
}

// -- apply ------------------------------------------------------------------------------

/// Write the translated parts of `plan` for one client. Each file is recorded
/// (and the record saved) before it is written, so a crash can always be
/// undone from the last saved record with [`remove_parts`]. Any error undoes
/// what this client wrote and made.
pub fn apply_parts(
    ctx: &PartsCtx,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>,
) -> Result<(ClientRecord, CreatedLedger), ApplyError> {
    let home = norm_home(ctx.home);
    let dirs_to_check = spec.target_dirs(&home, &desc.name);
    if let Some(b) = link_block(&home, spec.client(), &dirs_to_check) {
        return Err(ApplyError::Blocked(b));
    }
    let scratch = ctx
        .data_root
        .join("market")
        .join("plugin-tmp")
        .join(format!("parts-{}", unique_token()));
    fs::create_dir_all(&scratch)
        .map_err(|e| failed(format!("Could not make a working folder: {e}.")))?;
    let r = apply_inner(ctx, &home, spec, desc, plan, &scratch, save);
    let _ = remove_any(&scratch);
    if let Some(parent) = scratch.parent() {
        let _ = fs::remove_dir(parent); // only when nothing else is in it
    }
    r
}

fn apply_inner(
    ctx: &PartsCtx,
    home: &Path,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    scratch: &Path,
    save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>,
) -> Result<(ClientRecord, CreatedLedger), ApplyError> {
    let plugin_root = s(&plugin_store(
        ctx.data_root,
        &marketplace_name(&desc.repo),
        &desc.name,
    ));
    let prep = prepare(
        home,
        ctx.tree,
        &plugin_root,
        spec,
        desc,
        plan,
        scratch,
        &BTreeSet::new(),
    )
    .map_err(failed)?;
    let mut ledger = ctx.ledger.clone();
    let dirs = dirs_for(home, &prep.items).map_err(failed)?;
    for d in &dirs {
        ledger.dirs.insert(s(d));
    }
    let mut files: Vec<WrittenPath> = Vec::new();
    let mut delivered: Vec<PartPlan> = prep
        .rest
        .iter()
        .filter(|p| p.delivery != PartDelivery::Skipped)
        .cloned()
        .collect();
    let mut skipped: Vec<PartPlan> = prep
        .rest
        .iter()
        .filter(|p| p.delivery == PartDelivery::Skipped)
        .cloned()
        .collect();

    // Undo this client's work after an error: the saved-record path does the
    // same thing a later recovery would.
    let undo = |files: &[WrittenPath], ledger: &mut CreatedLedger| {
        let rec = record_of(spec, desc, files, &[], &[]);
        let _ = remove_parts(home, ctx.data_root, &rec, ledger, &mut Vec::new());
    };
    let fail = |files: &[WrittenPath], ledger: &mut CreatedLedger, msg: String| {
        undo(files, ledger);
        failed(msg)
    };

    if !dirs.is_empty() {
        let rec = record_of(spec, desc, &files, &delivered, &skipped);
        if let Err(e) = save(&rec, &ledger) {
            return Err(failed(format!(
                "Scenery could not save its record, so nothing was installed: {e:#}"
            )));
        }
        if let Err(m) = make_dirs(&dirs) {
            return Err(fail(&files, &mut ledger, m));
        }
    }

    let mut written = 0usize;
    for it in &prep.items {
        // Something may have appeared since the plan.
        if present(&it.path) || spec.name_taken_path(home, it) {
            skipped.push(name_taken_part(home, it));
            continue;
        }
        files.push(WrittenPath {
            path: s(&it.path),
            kind: it.kind.into(),
            hash: it.hash.clone(),
            part: Some(it.tag.clone()),
            next_hash: None,
        });
        delivered.push(it.part.clone());
        let rec = record_of(spec, desc, &files, &delivered, &skipped);
        if let Err(e) = save(&rec, &ledger) {
            files.pop();
            delivered.pop();
            return Err(fail(
                &files,
                &mut ledger,
                format!("Scenery could not save its record, so the install was undone: {e:#}"),
            ));
        }
        match write_item(it) {
            Ok(()) => {}
            Err(WriteErr::Exists) => {
                // Not ours: take it out of the record so removal never touches it.
                files.pop();
                delivered.pop();
                skipped.push(name_taken_part(home, it));
                let rec = record_of(spec, desc, &files, &delivered, &skipped);
                if let Err(e) = save(&rec, &ledger) {
                    return Err(fail(
                        &files,
                        &mut ledger,
                        format!(
                            "Scenery could not save its record, so the install was undone: {e:#}"
                        ),
                    ));
                }
                continue;
            }
            Err(WriteErr::Other(m)) => {
                return Err(fail(&files, &mut ledger, m));
            }
        }
        let i = written;
        written += 1;
        match (ctx.hooks.after_file)(i) {
            StepHook::Go => {}
            StepHook::Fail => {
                return Err(fail(
                    &files,
                    &mut ledger,
                    format!("Injected failure after file {i}."),
                ));
            }
            StepHook::Crash => return Err(ApplyError::Crash),
        }
    }

    let rec = record_of(spec, desc, &files, &delivered, &skipped);
    Ok((rec, ledger))
}

fn name_taken_part(home: &Path, it: &Item) -> PartPlan {
    let mut p = skipped_part(it.part.kind, &it.part.name, SkipReason::NameTaken, None);
    p.path = Some(mask(home, &it.path));
    p
}

/// The client's own say on whether an item's target is taken, asked again at
/// write time. Kept off the trait so a client implements it once.
trait TakenAgain {
    fn name_taken_path(&self, home: &Path, it: &Item) -> bool;
}

impl<T: PartsClient + ?Sized> TakenAgain for T {
    fn name_taken_path(&self, home: &Path, it: &Item) -> bool {
        let out = if it.kind == "dir" {
            Output::Dir {
                path: it.path.clone(),
                files: it.dir_files.clone(),
            }
        } else {
            Output::File {
                path: it.path.clone(),
                bytes: it.bytes.clone(),
            }
        };
        let kind = if it.tag.starts_with("agent:") {
            PartKind::Agent
        } else {
            PartKind::Command
        };
        self.name_taken(home, &out, kind, &it.part.name)
    }
}

// -- remove ----------------------------------------------------------------------------------

fn slug_of(plugin: &str, client: ClientId, w: &WrittenPath) -> String {
    let name = w
        .part
        .as_deref()
        .and_then(|p| p.split_once(':').map(|x| x.1))
        .map(str::to_string)
        .or_else(|| {
            Path::new(&w.path)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    format!(
        "{}-{}-{}",
        slug_part(plugin),
        client_word(client),
        slug_part(&name)
    )
}

/// The SHA-256 of a file, read in chunks (never the whole file in memory).
fn sha_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex::encode(h.finalize()))
}

/// Is what is on disk now what Scenery wrote (the recorded hash, or, while an
/// update is in flight, the hash of the new content)?
fn matches_written(path: &Path, w: &WrittenPath) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    let now = if w.kind == "dir" {
        if !meta.is_dir() {
            return false;
        }
        tree_fingerprint_clean(path).ok()
    } else {
        if !meta.is_file() {
            return false;
        }
        sha_file(path)
    };
    match now {
        Some(h) => h == w.hash || w.next_hash.as_deref() == Some(h.as_str()),
        None => false,
    }
}

/// Delete `path` if it is still what Scenery wrote, else move it to
/// `~/Scenery-restored`. Absent is done.
fn remove_one(
    home: &Path,
    slug: &str,
    path: &Path,
    w: &WrittenPath,
    parked_root: Option<&Path>,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let parked = parked_root.is_some();
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    // A parked copy lives exactly under `<data>/market/parked`, with no `..`.
    if let Some(root) = parked_root {
        let inside = path.strip_prefix(root).ok().is_some_and(|r| {
            r.components().next().is_some()
                && r.components().all(|c| matches!(c, Component::Normal(_)))
        });
        if !inside {
            return Err(format!(
                "{} is not a parked copy; left alone.",
                path.display()
            ));
        }
    } else if !path.strip_prefix(home).ok().is_some_and(|r| {
        r.components().next().is_some() && r.components().all(|c| matches!(c, Component::Normal(_)))
    }) {
        return Err(format!(
            "{} is outside your home folder; left alone.",
            path.display()
        ));
    }
    if let Some(parent) = path.parent().filter(|_| !parked) {
        if let Some(l) = first_link(home, parent) {
            return Err(format!(
                "{} is inside a link ({}); left alone.",
                mask(home, path),
                mask(home, &l)
            ));
        }
    }
    if matches_written(path, w) {
        let r = if meta.is_dir() {
            remove_any(path)
        } else {
            fs::remove_file(path)
        }
        .map_err(|e| format!("Could not remove {}: {e}.", mask(home, path)));
        if let Some(root) = parked_root {
            tidy_parked_folders(root, path);
        }
        return r;
    }
    let kept = if meta.is_dir() {
        set_aside_dir(home, slug, path)
    } else {
        set_aside_file(home, slug, path)
    }
    .map_err(|e| format!("{e:#}"))?;
    set_aside.push(s(&kept));
    if let Some(root) = parked_root {
        tidy_parked_folders(root, path);
    }
    Ok(())
}

/// Remove the folders a parked copy sat in, innermost first, while they are
/// empty, up to and including `<data>/market/parked` (then `<data>/market`).
fn tidy_parked_folders(root: &Path, path: &Path) {
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    if fs::remove_dir(root).is_ok() {
        if let Some(market) = root.parent() {
            let _ = fs::remove_dir(market);
        }
    }
}

/// Take one client's translated files out: each recorded file (and each
/// parked copy) that still matches is deleted, anything else is moved to
/// `~/Scenery-restored` and listed in `set_aside`. Then folders Scenery made
/// that are empty go.
pub fn remove_parts(
    home: &Path,
    data_root: &Path,
    rec: &ClientRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let home = norm_home(home);
    let plugin = rec.plugin.as_deref().unwrap_or("plugin");
    let parked_root = data_root.join("market").join("parked");
    let mut errors: Vec<String> = Vec::new();
    for w in &rec.files {
        let slug = slug_of(plugin, rec.client, w);
        if let Err(m) = remove_one(&home, &slug, Path::new(&w.path), w, None, set_aside) {
            errors.push(m);
        }
    }
    for p in &rec.parked {
        let slug = slug_of(plugin, rec.client, &p.file);
        if let Err(m) = remove_one(
            &home,
            &slug,
            Path::new(&p.at),
            &p.file,
            Some(&parked_root),
            set_aside,
        ) {
            errors.push(m);
        }
    }
    sweep_dirs(&home, ledger);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

// -- turn off and on -------------------------------------------------------------------------------

fn parked_at(data_root: &Path, plugin_key: &str, client: ClientId, w: &WrittenPath) -> PathBuf {
    let tag = w.part.as_deref().unwrap_or("part").replace(':', "-");
    data_root
        .join("market")
        .join("parked")
        .join(slug_part(plugin_key))
        .join(client_word(client))
        .join(format!("{}-{}", slug_part(&tag), unique_token()))
        // The original name last, so a copy set aside later keeps it.
        .join(
            Path::new(&w.path)
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_else(|| "file".into()),
        )
}

type Save<'a> = &'a mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>;

/// One entry per path, the first one kept (a retried toggle must not leave the
/// same file twice in a record).
fn dedupe_files(files: &mut Vec<WrittenPath>) {
    let mut seen = BTreeSet::new();
    files.retain(|w| seen.insert(w.path.clone()));
}

fn dedupe_parked(parked: &mut Vec<Parked>) {
    let mut seen = BTreeSet::new();
    parked.retain(|p| seen.insert(p.file.path.clone()));
}

/// A toggle that failed after its undo: when every file went back, the
/// unchanged record is saved; when some could not, the record saved before
/// the moves (it names both places) stays, and the error says which.
fn toggle_failed(
    message: String,
    stuck: Vec<String>,
    rec: &ClientRecord,
    ledger: &CreatedLedger,
    save: Save,
) -> String {
    if stuck.is_empty() {
        let _ = save(rec, ledger);
        message
    } else {
        format!(
            "{message} Some files could not be moved back and were left where they are, still recorded: {}.",
            stuck.join(", ")
        )
    }
}

fn save_err(e: anyhow::Error) -> String {
    format!("Scenery could not save its record, so nothing was changed: {e:#}")
}

/// Turn the translated files off (moved out of the client into Scenery's data
/// folder) or on (moved back, edits kept). All or nothing, and crash safe:
/// before anything moves, `save` is given a record that lists every moving
/// file at BOTH its client path (`files`) and its other place (`parked`), so
/// [`remove_parts`] on that record finds a file wherever the crash left it
/// (each place is hash-checked on its own). Then the files move, then `save`
/// gets the final record. Turning on recreates a missing parent folder, noted
/// in `ledger` before it is made (never through a link).
pub fn set_parts_enabled(
    home: &Path,
    data_root: &Path,
    plugin_key: &str,
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: Save,
    on: bool,
) -> Result<(), String> {
    let home = norm_home(home);
    // Already in the wanted state: nothing to do, except that a plugin that is
    // on may still hold a file parked because its place was taken; turning it
    // on again puts that back once the place is free.
    if on == rec.enabled && !(on && !rec.parked.is_empty()) {
        return Ok(());
    }
    // Moves the files back; returns the ones that could not go back.
    let undo = |moved: &[(PathBuf, PathBuf)]| -> Vec<String> {
        let mut stuck = Vec::new();
        for (from, to) in moved.iter().rev() {
            if let Err(e) = move_path(to, from) {
                stuck.push(format!("{} ({e})", mask(&home, to)));
            }
        }
        stuck
    };
    if on {
        // Nothing moves unless every destination is free.
        let mut dirs: Vec<PathBuf> = Vec::new();
        for p in rec.parked.iter().filter(|p| present(Path::new(&p.at))) {
            let to = Path::new(&p.file.path);
            if present(to) {
                return Err(format!(
                    "{} is taken, so the plugin was not turned on. Your copy is kept.",
                    mask(&home, to)
                ));
            }
            let Some(parent) = to.parent() else {
                return Err("A file has no folder to go in.".into());
            };
            if let Some(l) = first_link(&home, parent) {
                return Err(format!(
                    "{} is a link to another folder; Scenery does not write through links.",
                    mask(&home, &l)
                ));
            }
            let missing = missing_dirs(parent).map_err(|e| match e {
                ApplyError::Failed { message } => message,
                _ => "A folder could not be checked.".to_string(),
            })?;
            for d in missing {
                if !dirs.contains(&d) {
                    dirs.push(d);
                }
            }
        }
        for d in &dirs {
            ledger.dirs.insert(s(d));
        }
        let mut pre = rec.clone();
        pre.files.extend(rec.parked.iter().map(|p| p.file.clone()));
        dedupe_files(&mut pre.files);
        save(&pre, ledger).map_err(save_err)?;
        make_dirs(&dirs)?;
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new(); // (from parked, to target)
        let mut back: Vec<WrittenPath> = Vec::new();
        for p in &rec.parked {
            let at = Path::new(&p.at);
            if !present(at) {
                continue; // the user deleted it while off
            }
            let to = PathBuf::from(&p.file.path);
            if let Err(e) = move_path(at, &to) {
                return Err(toggle_failed(
                    format!("Could not put {} back: {e}.", mask(&home, &to)),
                    undo(&moved),
                    rec,
                    ledger,
                    save,
                ));
            }
            moved.push((at.to_path_buf(), to));
            back.push(p.file.clone());
        }
        rec.parked.clear();
        rec.files.extend(back);
        dedupe_files(&mut rec.files);
        rec.enabled = true;
        return save(rec, ledger).map_err(|e| {
            format!("The plugin was turned on but Scenery could not save its record: {e:#}")
        });
    }
    // Off.
    let mut plan: Vec<(WrittenPath, PathBuf, PathBuf)> = Vec::new(); // (file, from, to)
    let mut keep: Vec<WrittenPath> = Vec::new();
    for w in &rec.files {
        let path = Path::new(&w.path);
        let Ok(meta) = fs::symlink_metadata(path) else {
            keep.push(w.clone()); // already gone: nothing to move
            continue;
        };
        if meta.file_type().is_symlink() {
            return Err(format!(
                "{} was replaced by a link; Scenery left it alone.",
                mask(&home, path)
            ));
        }
        if let Some(l) = path.parent().and_then(|p| first_link(&home, p)) {
            return Err(format!(
                "{} is a link to another folder; Scenery does not write through links.",
                mask(&home, &l)
            ));
        }
        plan.push((
            w.clone(),
            path.to_path_buf(),
            parked_at(data_root, plugin_key, rec.client, w),
        ));
    }
    let new_parked: Vec<Parked> = plan
        .iter()
        .map(|(w, _, at)| Parked {
            at: s(at),
            file: w.clone(),
        })
        .collect();
    let mut pre = rec.clone();
    pre.parked.extend(new_parked.iter().cloned());
    dedupe_parked(&mut pre.parked);
    save(&pre, ledger).map_err(save_err)?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new(); // (from parked, back to target)
    for (_, from, to) in &plan {
        if let Err(e) = move_path(from, to) {
            return Err(toggle_failed(
                format!("Could not turn off {}: {e}.", mask(&home, from)),
                undo(&moved),
                rec,
                ledger,
                save,
            ));
        }
        moved.push((from.clone(), to.clone()));
    }
    rec.files = keep;
    rec.parked.extend(new_parked);
    dedupe_parked(&mut rec.parked);
    rec.enabled = false;
    save(rec, ledger).map_err(|e| {
        format!("The plugin was turned off but Scenery could not save its record: {e:#}")
    })
}

/// What `update_parts` returns for a client whose files are turned off. The
/// orchestrator maps this exact string to a per-client skip.
pub const UPDATE_TURNED_OFF: &str = "client_turned_off";

/// In an update error: some file could not be put back and is kept.
const KEPT_MARK: &str = "could not be put back";

fn with_stuck(m: String, stuck: &[String]) -> String {
    if stuck.is_empty() {
        m
    } else {
        format!(
            "{m} Some files {KEPT_MARK}: {}. {}, and Finish install adds it back.",
            stuck.join("; "),
            super::CLEAN_UP
        )
    }
}

/// Test-only marker: a `StepHook::Crash` stops an update with no undo.
const INJECTED_CRASH: &str = "injected crash";

// -- update -------------------------------------------------------------------------------------------

/// Bring one client's translated files to a new version of the plugin. New
/// outputs are built first; an unchanged old file is parked in `scratch`, an
/// edited one is moved to `~/Scenery-restored`; on any failure everything is
/// put back and the record is unchanged.
///
/// Crash safety: before the first change `save` gets a record holding the
/// union of the old and new files, each changed path carrying the new hash as
/// `next_hash`, so [`remove_parts`] on it deletes a path whose content is
/// either version and sets aside only what is neither. The hook `after_file`
/// is called with 0 once the old files are out of the way and with `k` after
/// the `k`-th new file is written (`Crash` stops with no undo).
///
/// A client that is turned off is refused with exactly [`UPDATE_TURNED_OFF`].
#[allow(clippy::too_many_arguments)]
pub fn update_parts(
    ctx: &PartsCtx,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    old: &ClientRecord,
    scratch: &Path,
    set_aside: &mut Vec<String>,
    save: Save,
) -> Result<(ClientRecord, CreatedLedger), String> {
    let (rec, mut ledger, undo) = update_parts_deferred(ctx, spec, desc, plan, old, scratch, save)?;
    undo.commit(&mut ledger, set_aside);
    Ok((rec, ledger))
}

/// What an update that is not final yet can still do: put every file back
/// ([`UpdateUndo::rollback`]) or make the update final ([`UpdateUndo::commit`]).
/// Dropping it without either leaves the parked old files in the scratch
/// folder (recovery sweeps them) and the new files in place.
#[must_use]
pub struct UpdateUndo {
    home: PathBuf,
    stage: PathBuf,
    parkdir: PathBuf,
    parked: Vec<(PathBuf, PathBuf)>,
    aside: Vec<(PathBuf, PathBuf)>,
    aside_names: Vec<String>,
    /// `(path, is a folder)` of each new file written.
    written: Vec<(PathBuf, bool)>,
    made_dirs: Vec<PathBuf>,
}

impl UpdateUndo {
    /// Put the client back as it was before the update: new files out, old
    /// files (and the user's set-aside edits) back. Returns what could not be
    /// put back (empty when everything was); the working folder that holds
    /// such a file is then kept, never deleted.
    pub fn rollback(self) -> Vec<String> {
        let mut stuck: Vec<String> = Vec::new();
        for (p, is_dir) in self.written.iter().rev() {
            let _ = if *is_dir {
                remove_any(p)
            } else {
                fs::remove_file(p)
            };
        }
        for (orig, copy) in self.parked.iter().rev() {
            if let Err(e) = move_path(copy, orig) {
                // The scratch copy is not named: the next command's recovery
                // sweeps that folder.
                stuck.push(format!("{} ({e})", orig.display()));
            }
        }
        for (orig, kept) in self.aside.iter().rev() {
            match move_path(kept, orig) {
                Ok(()) => {
                    if let Some(p) = kept.parent() {
                        let _ = fs::remove_dir(p);
                    }
                }
                Err(e) => stuck.push(format!("{} ({e})", orig.display())),
            }
        }
        for d in self.made_dirs.iter().rev() {
            let _ = fs::remove_dir(d);
        }
        if stuck.is_empty() {
            let _ = remove_any(&self.parkdir);
        }
        let _ = remove_any(&self.stage);
        stuck
    }

    /// Make the update final: the kept copies are listed, the parked old
    /// files go, folders Scenery made that are empty now are swept.
    pub fn commit(self, ledger: &mut CreatedLedger, set_aside: &mut Vec<String>) {
        set_aside.extend(self.aside_names.iter().cloned());
        for (_, copy) in &self.parked {
            let _ = remove_any(copy);
        }
        sweep_dirs(&self.home, ledger);
        let _ = remove_any(&self.parkdir);
        let _ = remove_any(&self.stage);
    }
}

/// [`update_parts`] without the final step: the caller decides, once every
/// client of the plugin is updated, whether to commit or roll back.
#[allow(clippy::too_many_arguments)]
pub fn update_parts_deferred(
    ctx: &PartsCtx,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    old: &ClientRecord,
    scratch: &Path,
    save: Save,
) -> Result<(ClientRecord, CreatedLedger, UpdateUndo), String> {
    let home = norm_home(ctx.home);
    if !old.enabled {
        return Err(UPDATE_TURNED_OFF.into());
    }
    if let Some(b) = link_block(&home, spec.client(), &spec.target_dirs(&home, &desc.name)) {
        return Err(b.message);
    }
    let client = client_word(spec.client());
    let stage = scratch.join(format!("new-{client}"));
    let parkdir = scratch.join(format!("old-{client}"));
    fs::create_dir_all(&stage).map_err(|e| format!("Could not make a working folder: {e}."))?;
    fs::create_dir_all(&parkdir).map_err(|e| format!("Could not make a working folder: {e}."))?;
    let r = update_inner(ctx, &home, spec, desc, plan, old, &stage, &parkdir, save);
    let _ = remove_any(&stage);
    // A parked copy that could not go back stays where it is.
    if r.as_ref().is_err_and(|m| !m.contains(KEPT_MARK)) {
        let _ = remove_any(&parkdir);
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn update_inner(
    ctx: &PartsCtx,
    home: &Path,
    spec: &dyn PartsClient,
    desc: &PluginDescription,
    plan: &ClientPlan,
    old: &ClientRecord,
    stage: &Path,
    parkdir: &Path,
    save: Save,
) -> Result<(ClientRecord, CreatedLedger, UpdateUndo), String> {
    let plugin_root = s(&plugin_store(
        ctx.data_root,
        &marketplace_name(&desc.repo),
        &desc.name,
    ));
    let own = own_paths(old);
    let prep = prepare(home, ctx.tree, &plugin_root, spec, desc, plan, stage, &own)?;
    let old_by_path = |p: &str| old.files.iter().find(|w| w.path == p);

    // What happens to each item.
    enum Act {
        /// Already in place (unchanged, or the user's edit of an unchanged part).
        Keep(WrittenPath),
        Write,
    }
    let mut parked: Vec<(PathBuf, PathBuf)> = Vec::new(); // (original, parked copy)
    let mut aside: Vec<(PathBuf, PathBuf)> = Vec::new(); // (original, kept copy)
    let mut aside_names: Vec<String> = Vec::new();
    let mut written: Vec<usize> = Vec::new(); // item indexes written
    let mut made_dirs: Vec<PathBuf> = Vec::new();
    let mut ledger = ctx.ledger.clone();

    // Crash safety: persist the union of old and new before anything changes.
    let all_dirs = dirs_for(home, &prep.items)?;
    for d in &all_dirs {
        ledger.dirs.insert(s(d));
    }
    {
        let mut files: Vec<WrittenPath> = old
            .files
            .iter()
            .map(|w| {
                let mut w = w.clone();
                if let Some(it) = prep.items.iter().find(|i| s(&i.path) == w.path) {
                    if it.hash != w.hash && it.kind == w.kind {
                        w.next_hash = Some(it.hash.clone());
                    }
                }
                w
            })
            .collect();
        for it in &prep.items {
            // A path that is there and not ours is the user's: never recorded.
            if old_by_path(&s(&it.path)).is_none() && !present(&it.path) {
                files.push(WrittenPath {
                    path: s(&it.path),
                    kind: it.kind.into(),
                    hash: it.hash.clone(),
                    part: Some(it.tag.clone()),
                    next_hash: None,
                });
            }
        }
        let mut pre = old.clone();
        pre.files = files;
        save(&pre, &ledger).map_err(save_err)?;
    }

    let rollback = |parked: &[(PathBuf, PathBuf)],
                    aside: &[(PathBuf, PathBuf)],
                    written: &[usize],
                    made_dirs: &[PathBuf],
                    items: &[Item]|
     -> Vec<String> {
        let mut stuck = Vec::new();
        for i in written.iter().rev() {
            let it = &items[*i];
            let _ = if it.kind == "dir" {
                remove_any(&it.path)
            } else {
                fs::remove_file(&it.path)
            };
        }
        for (orig, copy) in parked.iter().rev() {
            if let Err(e) = move_path(copy, orig) {
                // The scratch copy is not named: the next command's recovery
                // sweeps that folder.
                stuck.push(format!("{} ({e})", orig.display()));
            }
        }
        for (orig, kept) in aside.iter().rev() {
            match move_path(kept, orig) {
                Ok(()) => {
                    if let Some(p) = kept.parent() {
                        let _ = fs::remove_dir(p);
                    }
                }
                Err(e) => stuck.push(format!("{} ({e})", orig.display())),
            }
        }
        for d in made_dirs.iter().rev() {
            let _ = fs::remove_dir(d);
        }
        stuck
    };

    // Phase A: make room. Old files that the new version changes or drops.
    let mut acts: Vec<Act> = Vec::new();
    let phase_a = (|| -> Result<(), String> {
        for it in &prep.items {
            let key = s(&it.path);
            let Some(w) = old_by_path(&key) else {
                acts.push(Act::Write);
                continue;
            };
            let on_disk = present(&it.path);
            let unchanged = on_disk && matches_written(&it.path, w);
            if it.hash == w.hash && on_disk {
                // The plugin did not change this file; leave the copy as it is.
                let mut keep = w.clone();
                keep.part = Some(it.tag.clone());
                acts.push(Act::Keep(keep));
            } else if !on_disk {
                acts.push(Act::Write);
            } else if unchanged {
                let slot = parkdir.join(format!("{}-{}", parked.len(), unique_token()));
                move_path(&it.path, &slot)
                    .map_err(|e| format!("Could not replace {}: {e}.", mask(home, &it.path)))?;
                parked.push((it.path.clone(), slot));
                acts.push(Act::Write);
            } else {
                // The user changed it: keep their copy, then write the new one.
                let slug = slug_of(
                    old.plugin.as_deref().unwrap_or(&desc.name),
                    spec.client(),
                    w,
                );
                let kept = if fs::symlink_metadata(&it.path).is_ok_and(|m| m.is_dir()) {
                    set_aside_dir(home, &slug, &it.path)
                } else {
                    set_aside_file(home, &slug, &it.path)
                }
                .map_err(|e| format!("{e:#}"))?;
                aside.push((it.path.clone(), kept.clone()));
                aside_names.push(s(&kept));
                acts.push(Act::Write);
            }
        }
        // Dropped parts.
        let new_paths: BTreeSet<String> = prep.items.iter().map(|i| s(&i.path)).collect();
        for w in old.files.iter().filter(|w| !new_paths.contains(&w.path)) {
            let path = Path::new(&w.path);
            if !present(path) {
                continue;
            }
            if matches_written(path, w) {
                let slot = parkdir.join(format!("{}-{}", parked.len(), unique_token()));
                move_path(path, &slot)
                    .map_err(|e| format!("Could not remove {}: {e}.", mask(home, path)))?;
                parked.push((path.to_path_buf(), slot));
            } else {
                let slug = slug_of(
                    old.plugin.as_deref().unwrap_or(&desc.name),
                    spec.client(),
                    w,
                );
                let kept = if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                    set_aside_dir(home, &slug, path)
                } else {
                    set_aside_file(home, &slug, path)
                }
                .map_err(|e| format!("{e:#}"))?;
                aside.push((path.to_path_buf(), kept.clone()));
                aside_names.push(s(&kept));
            }
        }
        Ok(())
    })();
    if let Err(m) = phase_a {
        let stuck = rollback(&parked, &aside, &written, &made_dirs, &prep.items);
        return Err(with_stuck(m, &stuck));
    }
    match (ctx.hooks.after_file)(0) {
        StepHook::Go => {}
        StepHook::Fail => {
            let stuck = rollback(&parked, &aside, &written, &made_dirs, &prep.items);
            return Err(with_stuck(
                "Injected failure after the old files were moved.".into(),
                &stuck,
            ));
        }
        StepHook::Crash => return Err(INJECTED_CRASH.into()),
    }

    // Phase B: write the new files.
    let mut files: Vec<WrittenPath> = Vec::new();
    let mut delivered: Vec<PartPlan> = prep
        .rest
        .iter()
        .filter(|p| p.delivery != PartDelivery::Skipped)
        .cloned()
        .collect();
    let mut skipped: Vec<PartPlan> = prep
        .rest
        .iter()
        .filter(|p| p.delivery == PartDelivery::Skipped)
        .cloned()
        .collect();
    let phase_b = (|| -> Result<(), String> {
        make_dirs(&all_dirs)?;
        made_dirs.extend(all_dirs.iter().cloned());
        for (i, it) in prep.items.iter().enumerate() {
            match &acts[i] {
                Act::Keep(w) => {
                    files.push(w.clone());
                    delivered.push(it.part.clone());
                    continue;
                }
                Act::Write => {}
            }
            let was_ours = old_by_path(&s(&it.path)).is_some();
            if !was_ours && (present(&it.path) || spec.name_taken_path(home, it)) {
                skipped.push(name_taken_part(home, it));
                continue;
            }
            match write_item(it) {
                Ok(()) => {
                    written.push(i);
                    files.push(WrittenPath {
                        path: s(&it.path),
                        kind: it.kind.into(),
                        hash: it.hash.clone(),
                        part: Some(it.tag.clone()),
                        next_hash: None,
                    });
                    delivered.push(it.part.clone());
                    match (ctx.hooks.after_file)(written.len()) {
                        StepHook::Go => {}
                        StepHook::Fail => {
                            return Err("Injected failure after a new file was written.".into())
                        }
                        StepHook::Crash => return Err(INJECTED_CRASH.into()),
                    }
                }
                Err(WriteErr::Exists) => skipped.push(name_taken_part(home, it)),
                Err(WriteErr::Other(m)) => return Err(m),
            }
        }
        Ok(())
    })();
    if let Err(m) = phase_b {
        if m == INJECTED_CRASH {
            return Err(m);
        }
        let stuck = rollback(&parked, &aside, &written, &made_dirs, &prep.items);
        return Err(with_stuck(m, &stuck));
    }

    // Done, but not final: the caller commits or rolls back.
    let undo = UpdateUndo {
        home: home.to_path_buf(),
        stage: stage.to_path_buf(),
        parkdir: parkdir.to_path_buf(),
        parked,
        aside,
        aside_names,
        written: written
            .iter()
            .map(|i| (prep.items[*i].path.clone(), prep.items[*i].kind == "dir"))
            .collect(),
        made_dirs,
    };
    let mut rec = record_of(spec, desc, &files, &delivered, &skipped);
    rec.enabled = true;
    Ok((rec, ledger, undo))
}

// -- the store ----------------------------------------------------------------------------------------------

/// Put the staged plugin tree at `plugin_store(...)`, replacing the previous
/// copy, and return its path and tree hash. `staged` is consumed. If anything
/// fails the previous copy is back.
pub fn write_store(
    data_root: &Path,
    marketplace: &str,
    name: &str,
    staged: &Path,
) -> anyhow::Result<WrittenPath> {
    use anyhow::Context;
    anyhow::ensure!(
        plain_name(marketplace) && plain_name(name),
        "the plugin name is not usable"
    );
    let dest = plugin_store(data_root, marketplace, name);
    let hash = tree_fingerprint_clean(staged).context("could not read the plugin")?;
    let parent = dest.parent().context("no folder for the plugin")?;
    fs::create_dir_all(parent).context("could not create the plugin store")?;
    let old = parent.join(format!(".{name}.old-{}", unique_token()));
    let had = present(&dest);
    if had {
        fs_retry::rename(&dest, &old).context("could not move the old plugin copy aside")?;
    }
    let put = move_path(staged, &dest);
    if let Err(e) = put {
        let _ = remove_any(&dest);
        if had {
            let _ = fs_retry::rename(&old, &dest);
        }
        return Err(e).context("could not store the plugin");
    }
    if had {
        let _ = remove_any(&old);
    }
    Ok(WrittenPath {
        path: s(&dest),
        kind: "dir".into(),
        hash,
        part: None,
        next_hash: None,
    })
}

/// The store path checked: inside `<data>/market/plugins`, every component
/// after the root plain.
fn checked_store_path(data_root: &Path, store: &WrittenPath) -> anyhow::Result<(PathBuf, PathBuf)> {
    let root = data_root.join("market").join("plugins");
    let path = PathBuf::from(&store.path);
    anyhow::ensure!(
        path.strip_prefix(&root).ok().is_some_and(|r| {
            r.components().next().is_some()
                && r.components().all(|c| matches!(c, Component::Normal(_)))
        }),
        "the plugin store path is not inside Scenery's data folder"
    );
    Ok((root, path))
}

fn tidy_store_folders(root: &Path, path: &Path) {
    if let Some(p) = path.parent() {
        if p != root {
            let _ = fs::remove_dir(p);
        }
    }
    let _ = fs::remove_dir(root);
}

/// Remove Scenery's copy of the plugin (and its marketplace folder when that
/// is empty). Only a path inside `<data>/market/plugins` is ever touched. The
/// copy is deleted whatever it holds; prefer [`remove_store_checked`].
pub fn remove_store(data_root: &Path, store: &WrittenPath) -> anyhow::Result<()> {
    let (root, path) = checked_store_path(data_root, store)?;
    if present(&path) {
        remove_any(&path)?;
    }
    tidy_store_folders(&root, &path);
    Ok(())
}

/// [`remove_store`] that keeps a copy that is no longer what was written
/// (something edited it): that is moved to `~/Scenery-restored/<slug>` and its
/// new path returned, so the caller can list it as set aside. An unchanged or
/// absent copy is deleted and `None` returned.
pub fn remove_store_checked(
    home: &Path,
    data_root: &Path,
    store: &WrittenPath,
) -> anyhow::Result<Option<PathBuf>> {
    let (root, path) = checked_store_path(data_root, store)?;
    if !present(&path) {
        tidy_store_folders(&root, &path);
        return Ok(None);
    }
    let unchanged = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        && tree_fingerprint_clean(&path).is_ok_and(|h| h == store.hash);
    if unchanged {
        remove_any(&path)?;
        tidy_store_folders(&root, &path);
        return Ok(None);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kept = set_aside_dir(home, &format!("{}-store", slug_part(&name)), &path)?;
    tidy_store_folders(&root, &path);
    Ok(Some(kept))
}

#[cfg(test)]
#[path = "parts_tests.rs"]
mod parts_tests;
