//! Claude Code takes a whole plugin natively, through a marketplace Scenery
//! writes. The planner only looks for what would stop that.

use scenery_core::fs_retry;
use std::fs;
use std::path::{Path, PathBuf};

use scenery_core::atomic_file::write_atomic;
use scenery_core::safe_copy::{tree_fingerprint_clean, unique_token};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::{
    absent_plan, all_parts, has_record, Blocked, ClientId, ClientPlan, ClientPlanner, ClientRecord,
    ConfigEdit, CreatedLedger, Delivery, EditOp, MarketplaceRecord, NativeInstall, PartDelivery,
    PlanCtx, SkipReason, Summary, WrittenPath,
};
use crate::managed_paths::local::fsops::{remove_any, set_aside_dir};
use crate::managed_paths::local::json_edit::{
    delete_if_empty_object, edit_file, edit_text, read_member, EditError, EditOutcome, MemberEdit,
};
use crate::managed_paths::plugin_marketplace::{
    copy_dir_recursive, installed_plugin_entry, known_marketplace_entry, settings_marketplace_entry,
};
use crate::market::plugin::{marketplace_name, PluginDescription};

pub struct ClaudeNativePlanner;

/// A JSON file: `Ok(None)` when it does not exist, `Err` when it is there
/// but not usable.
fn read_json(path: &Path) -> Result<Option<Value>, ()> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(None),
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => Err(()),
        Ok(_) => {
            let bytes = fs::read(path).map_err(|_| ())?;
            let text = String::from_utf8(bytes).map_err(|_| ())?;
            serde_json::from_str(&text).map(Some).map_err(|_| ())
        }
    }
}

fn blocked(reason: &str, message: &str) -> Option<Blocked> {
    Some(Blocked {
        reason: reason.into(),
        message: message.into(),
    })
}

/// The message of a Claude Code install refused because part of the
/// plugin's definition could not be read.
pub fn definition_unreadable_message(desc: &PluginDescription) -> String {
    format!(
        "Scenery could not fully read this plugin's definition ({}). Claude Code loads the whole definition, so Scenery did not install it there.",
        desc.unreadable.join("; ")
    )
}

fn why_blocked(desc: &PluginDescription, ctx: &PlanCtx) -> Option<Blocked> {
    // 0. What Claude Code would load was not all disclosed and checked.
    if !desc.unreadable.is_empty() {
        return blocked(
            "definition_unreadable",
            &definition_unreadable_message(desc),
        );
    }
    let home = ctx.home;
    let claude = ClientId::ClaudeCode.config_dir(home);
    let ours = marketplace_name(&desc.repo);
    let plugins_dir = claude.join("plugins");

    let installed = read_json(&plugins_dir.join("installed_plugins.json"))
        .ok()
        .flatten();
    let known = read_json(&plugins_dir.join("known_marketplaces.json"))
        .ok()
        .flatten();
    // 1. Claude Code already has a plugin of this name from any marketplace
    // that is not Scenery's own for this repo, whatever its source. A second
    // copy would run every hook and server twice.
    if let Some(inst) = &installed {
        let plugins = inst.get("plugins").unwrap_or(inst);
        if let Some(map) = plugins.as_object() {
            let prefix = format!("{}@", desc.name);
            let mut others: Vec<&str> = map
                .keys()
                .filter_map(|k| k.strip_prefix(&prefix))
                .filter(|m| *m != ours)
                .collect();
            others.sort_unstable();
            if let Some(m) = others.first() {
                return blocked(
                    "installed_by_claude_code",
                    &format!(
                        "Claude Code already has a plugin named {} from the {m} marketplace. Scenery left it alone, so its hooks and servers do not run twice.",
                        desc.name
                    ),
                );
            }
        }
    }

    // 3 first (it decides whether settings can be read at all).
    let settings = match read_json(&claude.join("settings.json")) {
        Ok(s) => s,
        Err(()) => {
            return blocked(
                "settings_unusable",
                "Claude Code's settings.json cannot be edited (it is a link, or not valid JSON). Scenery left it alone.",
            )
        }
    };
    let mut in_use = false;
    if let Some(s) = &settings {
        for key in ["enabledPlugins", "extraKnownMarketplaces"] {
            match s.get(key) {
                None => {}
                Some(Value::Object(m)) => {
                    let probe = if key == "enabledPlugins" {
                        format!("{}@{ours}", desc.name)
                    } else {
                        ours.clone()
                    };
                    in_use |= m.contains_key(&probe);
                }
                Some(_) => return blocked(
                    "settings_unusable",
                    "Claude Code's settings.json has an unexpected shape. Scenery left it alone.",
                ),
            }
        }
    }
    in_use |= known.as_ref().is_some_and(|k| k.get(&ours).is_some());
    in_use |= fs::symlink_metadata(plugins_dir.join("marketplaces").join(&ours)).is_ok();
    if in_use && !ctx.owned_marketplaces.contains(&ours) {
        return blocked(
            "name_in_use",
            "Claude Code already has a marketplace or plugin with Scenery's name for this repository, and Scenery did not create it. Scenery left it alone.",
        );
    }
    None
}

impl ClientPlanner for ClaudeNativePlanner {
    fn client(&self) -> ClientId {
        ClientId::ClaudeCode
    }

    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan {
        if !ClientId::ClaudeCode.is_present(ctx.home) {
            return absent_plan(ClientId::ClaudeCode, desc);
        }
        let installed = has_record(ctx, ClientId::ClaudeCode);
        let blocked = if installed {
            None
        } else {
            why_blocked(desc, ctx)
        };
        let native = blocked.is_none();
        ClientPlan {
            client: ClientId::ClaudeCode,
            present: true,
            delivery: if native {
                Delivery::Native
            } else {
                Delivery::None
            },
            summary: if installed {
                Summary::Installed
            } else if native {
                Summary::Everything
            } else {
                Summary::Blocked
            },
            parts: if native {
                all_parts(desc, PartDelivery::Native, None)
            } else {
                all_parts(desc, PartDelivery::Skipped, Some(SkipReason::Blocked))
            },
            runs_hooks: if native {
                desc.hooks.clone()
            } else {
                Vec::new()
            },
            starts_mcp: if native {
                desc.mcp_servers.clone()
            } else {
                Vec::new()
            },
            starts_lsp: if native {
                desc.lsp_servers.clone()
            } else {
                Vec::new()
            },
            also_runs: if native {
                desc.also_runs.clone()
            } else {
                Vec::new()
            },
            blocked,
            installed,
        }
    }
}

// ── Installer ────────────────────────────────────────────────────────────────
//
// Ownership model: one `CreatedLedger` per home, passed in and returned. It
// records every folder, file, blank-file original and JSON parent Scenery made.
// Removal never asks "did THIS plugin create it"; it asks "did Scenery create
// it (ledger) and is it empty now". So any install order and any removal order
// leaves the home as it was once the last Scenery item is gone.
//
// Crash safety: `apply_native` works out the whole record (every path, every
// edit, the new ledger) before its first write and hands it to `persist`. The
// removal functions skip anything that never happened.

/// The Claude Code version the file shapes below were proven on, by running
/// the real `claude` against a throwaway home (see the plan's Task 3 proof).
pub const PROVEN_CLAUDE_CODE_VERSION: &str = "2.1.337";

pub struct ApplyCtx<'a> {
    pub home: &'a Path,
    pub now: &'a str,
    /// The marketplace Scenery already made for this repo, if any.
    pub marketplace: Option<&'a MarketplaceRecord>,
    /// What Scenery has created in this home so far.
    pub ledger: &'a CreatedLedger,
    pub hooks: &'a ApplyHooks,
}

/// What a test makes a step do.
pub enum StepHook {
    Go,
    /// Inject an error: the undo runs.
    Fail,
    /// Stop with no undo (crash recovery's job).
    Crash,
}

pub struct ApplyHooks {
    /// Called after each step, 1..=5.
    pub after_step: Box<dyn Fn(u8) -> StepHook>,
    /// Called right after `settings.json` was written (step 5).
    pub settings_post_write: Box<dyn Fn(&Path)>,
}

impl ApplyHooks {
    pub fn real() -> Self {
        Self {
            after_step: Box::new(|_| StepHook::Go),
            settings_post_write: Box::new(|_| {}),
        }
    }
}

#[derive(Debug)]
pub enum ApplyError {
    Blocked(Blocked),
    Failed { message: String },
    Crash,
}

/// Everything one install intends to create. Handed to `persist` before the
/// first write; on `Err` from `apply_native` the caller discards it.
#[derive(Debug, Clone)]
pub struct ClaudeApplied {
    pub record: ClientRecord,
    /// `Some` when this call created the marketplace.
    pub marketplace: Option<MarketplaceRecord>,
    /// The home's ledger including this install.
    pub ledger: CreatedLedger,
}

fn failed(message: impl Into<String>) -> ApplyError {
    ApplyError::Failed {
        message: message.into(),
    }
}

const CHANGED_MSG: &str = "Claude Code changed its settings while Scenery was installing. Quit Claude Code and try again; nothing was changed.";

/// The home without a trailing slash, `//` or `.` parts.
pub(super) fn norm_home(home: &Path) -> PathBuf {
    home.components().collect()
}

fn label(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

/// A marketplace name Scenery may join into a path: one plain component.
fn valid_marketplace_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.contains("..")
}

fn check_name(what: &str, v: &str) -> Result<(), String> {
    if what == "marketplace" {
        if !valid_marketplace_name(v) {
            return Err(format!("The {what} name {v:?} is not usable."));
        }
        return Ok(());
    }
    scenery_core::safe_path::validate_single_component(what, v)
        .map_err(|e| format!("The {what} {v:?} is not usable: {e}"))
}

fn edit_failure(home: &Path, file: &Path, e: EditError) -> ApplyError {
    let message = e.message(&label(home, file));
    let is_settings = file.file_name().is_some_and(|n| n == "settings.json");
    let unusable = matches!(
        e,
        EditError::Symlink
            | EditError::NotUtf8
            | EditError::NotJson
            | EditError::NotAnObject(_)
            | EditError::Duplicate(_)
    );
    if is_settings && unusable {
        ApplyError::Blocked(Blocked {
            reason: "settings_unusable".into(),
            message,
        })
    } else {
        ApplyError::Failed { message }
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn claude_dir(home: &Path) -> PathBuf {
    ClientId::ClaudeCode.config_dir(home)
}

fn listing_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_default()
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

// -- Dry run of the JSON edits (no writes) --

enum Before {
    Absent,
    Blank(Vec<u8>),
    Existing,
}

struct Sim {
    file: PathBuf,
    text: String,
    before: Before,
    touched: bool,
}

fn open_sim(file: &Path) -> Result<Sim, EditError> {
    let (text, before) = match fs::symlink_metadata(file) {
        Err(_) => ("{}".to_string(), Before::Absent),
        Ok(m) if m.file_type().is_symlink() => return Err(EditError::Symlink),
        Ok(_) => {
            let bytes = fs::read(file).map_err(|e| EditError::Io(e.to_string()))?;
            let text = String::from_utf8(bytes.clone()).map_err(|_| EditError::NotUtf8)?;
            if text.trim().is_empty() {
                ("{}".to_string(), Before::Blank(bytes))
            } else {
                (text, Before::Existing)
            }
        }
    };
    Ok(Sim {
        file: file.to_path_buf(),
        text,
        before,
        touched: false,
    })
}

struct Planner<'a> {
    home: &'a Path,
    sims: Vec<Sim>,
    ledger: CreatedLedger,
}

impl Planner<'_> {
    fn sim(&mut self, file: &Path) -> Result<usize, ApplyError> {
        if let Some(i) = self.sims.iter().position(|x| x.file == file) {
            return Ok(i);
        }
        let sim = open_sim(file).map_err(|e| edit_failure(self.home, file, e))?;
        self.sims.push(sim);
        Ok(self.sims.len() - 1)
    }

    fn was_blank_or_absent(&mut self, file: &Path) -> Result<bool, ApplyError> {
        let i = self.sim(file)?;
        Ok(!self.sims[i].touched && !matches!(self.sims[i].before, Before::Existing))
    }

    /// Plan one insert: the edit record, and what the ledger gains.
    fn insert(
        &mut self,
        file: &Path,
        path: &[&str],
        value: &Value,
    ) -> Result<ConfigEdit, ApplyError> {
        let i = self.sim(file)?;
        let (new_text, o) = edit_text(&self.sims[i].text, &MemberEdit::Insert { path, value })
            .map_err(|e| edit_failure(self.home, file, e))?;
        let first = !self.sims[i].touched;
        let fs_ = s(file);
        let mut created_file = false;
        if first {
            match &self.sims[i].before {
                Before::Absent => {
                    created_file = true;
                    self.ledger.files.insert(fs_.clone());
                }
                Before::Blank(b) => {
                    self.ledger
                        .blanks
                        .entry(fs_.clone())
                        .or_insert_with(|| b.clone());
                }
                Before::Existing => {}
            }
        }
        self.sims[i].text = new_text;
        self.sims[i].touched = true;
        let last = path.len() - 1;
        for idx in (last - o.created_parents)..last {
            self.ledger.members.insert((
                fs_.clone(),
                path[..=idx].iter().map(|x| x.to_string()).collect(),
            ));
        }
        Ok(ConfigEdit {
            file: fs_,
            created_file,
            op: EditOp::InsertMember {
                path: path.iter().map(|x| x.to_string()).collect(),
                value: value.clone(),
                created_parents: o.created_parents,
            },
            part: None,
            written: true,
            off: false,
            next: None,
        })
    }

    /// A version seed insert: ledger only, no record edit (the edit is
    /// returned so the real outcome can be reconciled with it).
    fn seed_version(&mut self, file: &Path) -> Result<ConfigEdit, ApplyError> {
        let ed = self.insert(file, &["version"], &json!(2))?;
        self.ledger.seeded_version.insert(s(file));
        Ok(ed)
    }
}

/// Folders on the way to `dir` that do not exist yet, outermost first.
pub(super) fn missing_dirs(dir: &Path) -> Result<Vec<PathBuf>, ApplyError> {
    let mut missing = Vec::new();
    let mut cur = dir;
    loop {
        match fs::metadata(cur) {
            Ok(m) if m.is_dir() => break,
            Ok(_) => {
                return Err(failed(format!(
                    "{} is not a folder, so Scenery left it alone.",
                    cur.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing.push(cur.to_path_buf());
                cur = cur
                    .parent()
                    .ok_or_else(|| failed("No folder to put the plugin in."))?;
            }
            Err(e) => return Err(failed(format!("Could not read a folder: {e}."))),
        }
    }
    missing.reverse();
    Ok(missing)
}

/// How to take back a tree or a rewritten file (edits and folders go through
/// the ledger).
enum Undo {
    RemoveTree(PathBuf),
    RestoreFile(PathBuf, Vec<u8>),
    /// The tree now at `.0` goes back to `.1` (a swap taken back).
    MoveBack(PathBuf, PathBuf),
    /// Put `.1` back at the registry member `.0` (a replaced entry).
    RestoreEntry(PathBuf, Vec<String>, Value),
}

fn run_undo(undo: Vec<Undo>) {
    for u in undo.into_iter().rev() {
        match u {
            Undo::RemoveTree(p) => {
                let _ = remove_any(&p);
            }
            Undo::RestoreFile(p, bytes) => {
                let _ = write_atomic(&p, &bytes, None);
            }
            Undo::MoveBack(now_at, original) => {
                if present(&now_at) {
                    let _ = remove_any(&original);
                    let _ = move_tree(&now_at, &original);
                }
            }
            Undo::RestoreEntry(file, path, value) => {
                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                let _ = edit_file(
                    &file,
                    &MemberEdit::Replace {
                        path: &p,
                        value: &value,
                    },
                    false,
                    &|_| {},
                );
            }
        }
    }
}

fn gate(ctx: &ApplyCtx, step: u8) -> Result<(), ApplyError> {
    gate_hooks(ctx.hooks, step)
}

fn gate_hooks(hooks: &ApplyHooks, step: u8) -> Result<(), ApplyError> {
    match (hooks.after_step)(step) {
        StepHook::Go => Ok(()),
        StepHook::Fail => Err(failed(format!("Injected failure after step {step}."))),
        StepHook::Crash => Err(ApplyError::Crash),
    }
}

fn make_dirs(dirs: &[PathBuf]) -> Result<(), ApplyError> {
    for d in dirs {
        match fs::create_dir(d) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(format!("Could not create {}: {e}.", d.display()))),
        }
    }
    Ok(())
}

/// What a planned edit really did, in the order the edits were made.
type EditLog = Vec<(ConfigEdit, EditOutcome)>;

/// Make one planned insert and log what it really did. A failure that wrote
/// nothing logs nothing, so a rollback never takes back a member that was
/// there before; `VerifyFailed` comes after the write, so it is logged.
fn write_edit(home: &Path, ed: &ConfigEdit, log: &mut EditLog) -> Result<(), ApplyError> {
    // Claude Code records only member inserts; other kinds are the config
    // engine's.
    let EditOp::InsertMember {
        path,
        value,
        created_parents,
    } = &ed.op
    else {
        return Ok(());
    };
    let p: Vec<&str> = path.iter().map(String::as_str).collect();
    let file = Path::new(&ed.file);
    match edit_file(file, &MemberEdit::Insert { path: &p, value }, true, &|_| {}) {
        Ok(o) => {
            log.push((ed.clone(), o));
            Ok(())
        }
        Err(e) => {
            if e == EditError::VerifyFailed {
                log.push((
                    ed.clone(),
                    EditOutcome {
                        changed: true,
                        created_file: ed.created_file,
                        created_parents: *created_parents,
                        file_now_empty: false,
                    },
                ));
            }
            Err(edit_failure(home, file, e))
        }
    }
}

/// Bring a planned record and ledger in line with what the edits really did
/// (a file or parent Claude Code made between the plan and the write was not
/// made by Scenery, and one that was gone was). Returns whether anything
/// changed.
fn reconcile(a: &mut ClaudeApplied, log: &EditLog) -> bool {
    let mut changed = false;
    for (planned, o) in log {
        let EditOp::InsertMember {
            path,
            created_parents,
            ..
        } = &planned.op
        else {
            continue;
        };
        if o.created_file == planned.created_file && o.created_parents == *created_parents {
            continue;
        }
        changed = true;
        let file = &planned.file;
        if planned.created_file && !o.created_file {
            a.ledger.files.remove(file);
        } else if !planned.created_file && o.created_file {
            a.ledger.files.insert(file.clone());
        }
        let last = path.len().saturating_sub(1);
        for idx in last.saturating_sub(*created_parents)..last {
            a.ledger
                .members
                .remove(&(file.clone(), path[..=idx].to_vec()));
        }
        for idx in last.saturating_sub(o.created_parents)..last {
            a.ledger
                .members
                .insert((file.clone(), path[..=idx].to_vec()));
        }
        let same = |e: &ConfigEdit| {
            e.file == planned.file
                && matches!(&e.op, EditOp::InsertMember { path: p, .. } if p == path)
        };
        let fix = |e: &mut ConfigEdit| {
            if same(e) {
                e.created_file = o.created_file;
                if let EditOp::InsertMember {
                    created_parents, ..
                } = &mut e.op
                {
                    *created_parents = o.created_parents;
                }
            }
        };
        a.record.edits.iter_mut().for_each(fix);
        if let Some(mk) = a.marketplace.as_mut() {
            mk.edits.iter_mut().for_each(fix);
        }
    }
    changed
}

/// Write a `plugin.json` into `staged` when the plugin has none (and its
/// entry is not `strict: false`, which makes the entry the manifest).
fn prepare_manifest(staged: &Path, desc: &PluginDescription) -> Result<(), ApplyError> {
    let strict_false = desc.entry.get("strict").and_then(Value::as_bool) == Some(false);
    let manifest = staged.join(".claude-plugin").join("plugin.json");
    if !manifest.is_file() && !strict_false {
        fs::create_dir_all(staged.join(".claude-plugin"))
            .map_err(|e| failed(format!("Could not prepare the plugin manifest: {e}.")))?;
        let mut pj = Map::new();
        pj.insert("name".into(), json!(desc.name));
        pj.insert("version".into(), json!(desc.version));
        if let Some(d) = &desc.description {
            pj.insert("description".into(), json!(d));
        }
        write_atomic(&manifest, &listing_bytes(&Value::Object(pj)), Some(0o644))
            .map_err(|e| failed(format!("Could not prepare the plugin manifest: {e}.")))?;
    }
    Ok(())
}

/// The plugin's entry in Scenery's `marketplace.json`.
fn listing_entry(desc: &PluginDescription) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("name".into(), json!(desc.name));
    if let Some(d) = &desc.description {
        entry.insert("description".into(), json!(d));
    }
    entry.insert("version".into(), json!(desc.version));
    entry.insert("source".into(), json!(format!("./plugins/{}", desc.name)));
    for (k, v) in &desc.entry {
        entry.insert(k.clone(), v.clone());
    }
    entry
}

/// Install `desc` (already materialised at `staged`) into Claude Code as a
/// plugin of a directory marketplace Scenery writes. The full record is built
/// and passed to `persist` before anything is written; any failure after that
/// takes everything back and returns `Failed` (the caller then drops the
/// persisted record). `staged` gains a `plugin.json` when the plugin has none.
pub fn apply_native(
    ctx: &ApplyCtx,
    desc: &PluginDescription,
    staged: &Path,
    repo_id: &str,
    persist: &mut dyn FnMut(&ClaudeApplied) -> anyhow::Result<()>,
) -> Result<ClaudeApplied, ApplyError> {
    let home = norm_home(ctx.home);
    let name = desc.name.as_str();
    let version = desc.version.as_str();
    let m = ctx
        .marketplace
        .map(|r| r.name.clone())
        .unwrap_or_else(|| marketplace_name(repo_id));
    for (what, v) in [
        ("plugin name", name),
        ("plugin version", version),
        ("marketplace", m.as_str()),
    ] {
        check_name(what, v).map_err(failed)?;
    }
    let plugins = claude_dir(&home).join("plugins");
    let mk_dir = plugins.join("marketplaces").join(&m);
    let mk_str = s(&mk_dir);
    let listing = mk_dir.join(".claude-plugin").join("marketplace.json");
    let known_file = plugins.join("known_marketplaces.json");
    let installed_file = plugins.join("installed_plugins.json");
    let settings_file = claude_dir(&home).join("settings.json");
    let key = format!("{name}@{m}");
    let plugin_src = mk_dir.join("plugins").join(name);
    let cache_name = plugins.join("cache").join(&m).join(name);
    let cache = cache_name.join(version);
    let cache_str = s(&cache);
    let created_mk = ctx.marketplace.is_none();

    // -- Everything that will exist, worked out first. --
    // The plugin tree (a manifest is generated when it has none).
    prepare_manifest(staged, desc)?;
    let tree_hash = tree_fingerprint_clean(staged)
        .map_err(|e| failed(format!("Could not read the plugin: {e:#}")))?;
    // The marketplace listing.
    let initial_listing = listing_bytes(&json!({
        "name": m,
        "owner": {"name": "Scenery"},
        "plugins": [],
    }));
    let entry = listing_entry(desc);
    // Folders.
    let mut dirs_mk: Vec<PathBuf> = Vec::new();
    let mut dirs_plugin: Vec<PathBuf> = Vec::new();
    let mut dirs_cache: Vec<PathBuf> = Vec::new();
    if created_mk {
        dirs_mk = missing_dirs(&plugins.join("marketplaces"))?;
    }
    if !created_mk || mk_dir.is_dir() {
        dirs_plugin = missing_dirs(&mk_dir.join("plugins"))?;
    }
    dirs_cache.extend(missing_dirs(&cache_name)?);
    // JSON edits, in the order they are written.
    let mut pl = Planner {
        home: &home,
        sims: Vec::new(),
        ledger: ctx.ledger.clone(),
    };
    let mut mk_edits = Vec::new();
    let mut cl_edits = Vec::new();
    let installed_value = installed_plugin_entry(&cache_str, version, ctx.now);
    if created_mk {
        mk_edits.push(pl.insert(
            &known_file,
            &[&m],
            &known_marketplace_entry(&mk_str, ctx.now),
        )?);
        mk_edits.push(pl.insert(
            &settings_file,
            &["extraKnownMarketplaces", &m],
            &settings_marketplace_entry(&mk_str),
        )?);
    }
    let seed = pl.was_blank_or_absent(&installed_file)?;
    let seed_edit = if seed {
        Some(pl.seed_version(&installed_file)?)
    } else {
        None
    };
    cl_edits.push(pl.insert(&installed_file, &["plugins", &key], &installed_value)?);
    cl_edits.push(pl.insert(&settings_file, &["enabledPlugins", &key], &json!(true))?);
    let mut ledger = pl.ledger;
    for d in dirs_mk.iter().chain(&dirs_plugin).chain(&dirs_cache) {
        ledger.dirs.insert(s(d));
    }
    // A marketplace folder made now holds `plugins/`; it goes with the folder.
    ledger
        .dirs
        .retain(|d| !(created_mk && Path::new(d).starts_with(&mk_dir)));
    let record = ClientRecord {
        client: ClientId::ClaudeCode,
        delivery: Delivery::Native,
        status: "installed".into(),
        enabled: true,
        files: vec![
            WrittenPath {
                path: s(&plugin_src),
                kind: "dir".into(),
                hash: tree_hash.clone(),
                part: None,
                next_hash: None,
            },
            WrittenPath {
                path: cache_str.clone(),
                kind: "dir".into(),
                hash: tree_hash,
                part: None,
                next_hash: None,
            },
        ],
        edits: cl_edits,
        skipped: Vec::new(),
        delivered: Vec::new(),
        plugin: None,
        parked: Vec::new(),
        native: Some(NativeInstall {
            marketplace: m.clone(),
            key: key.clone(),
            version: version.to_string(),
        }),
    };
    let marketplace = created_mk.then(|| MarketplaceRecord {
        name: m.clone(),
        repo: repo_id.to_string(),
        dir: mk_str.clone(),
        files: vec![WrittenPath {
            path: s(&listing),
            kind: "file".into(),
            hash: sha_hex(&initial_listing),
            part: None,
            next_hash: None,
        }],
        edits: mk_edits,
    });
    let applied = ClaudeApplied {
        record,
        marketplace,
        ledger,
    };
    persist(&applied).map_err(|e| {
        failed(format!(
            "Scenery could not save its record, so nothing was installed: {e:#}"
        ))
    })?;

    // -- The writes. --
    let mut undo: Vec<Undo> = Vec::new();
    let mut log: EditLog = Vec::new();
    let result = write_all(
        ctx,
        &home,
        &applied,
        WriteArgs {
            created_mk,
            seed: seed_edit.as_ref(),
            mk_dir: &mk_dir,
            listing: &listing,
            initial_listing: &initial_listing,
            plugin_src: &plugin_src,
            cache: &cache,
            staged,
            entry,
            name,
            dirs: [&dirs_mk, &dirs_plugin, &dirs_cache],
            installed_file: &installed_file,
            settings_file: &settings_file,
            known_file: &known_file,
            key: &key,
            m: &m,
            mk_str: &mk_str,
            installed_value: &installed_value,
        },
        &mut undo,
        &mut log,
    );
    // What the edits really did (a file Claude Code made after the plan is not
    // Scenery's) is what the record and the ledger say from here on.
    let mut done = applied;
    let changed = reconcile(&mut done, &log);
    match result {
        Ok(()) => {
            if changed {
                if let Err(e) = persist(&done) {
                    run_undo(undo);
                    let mut ledger = done.ledger.clone();
                    roll_back_edits(&home, &log, &mut ledger, &mut Vec::new());
                    sweep_dirs(&home, &mut ledger);
                    return Err(failed(format!(
                        "Scenery could not save its record, so the install was taken back: {e:#}"
                    )));
                }
            }
            Ok(done)
        }
        Err(ApplyError::Crash) => Err(ApplyError::Crash),
        Err(e) => {
            run_undo(undo);
            let mut ledger = done.ledger.clone();
            let mut errors = Vec::new();
            roll_back_edits(&home, &log, &mut ledger, &mut errors);
            sweep_dirs(&home, &mut ledger);
            Err(e)
        }
    }
}

struct WriteArgs<'a> {
    created_mk: bool,
    /// The edit that seeds `version` in the installed-plugins registry.
    seed: Option<&'a ConfigEdit>,
    mk_dir: &'a Path,
    listing: &'a Path,
    initial_listing: &'a [u8],
    plugin_src: &'a Path,
    cache: &'a Path,
    staged: &'a Path,
    entry: Map<String, Value>,
    name: &'a str,
    dirs: [&'a Vec<PathBuf>; 3],
    installed_file: &'a Path,
    settings_file: &'a Path,
    known_file: &'a Path,
    key: &'a str,
    m: &'a str,
    mk_str: &'a str,
    installed_value: &'a Value,
}

fn write_all(
    ctx: &ApplyCtx,
    home: &Path,
    applied: &ClaudeApplied,
    a: WriteArgs,
    undo: &mut Vec<Undo>,
    log: &mut EditLog,
) -> Result<(), ApplyError> {
    let wfail = |what: &str, e: &dyn std::fmt::Display| failed(format!("Could not {what}: {e}."));
    // 1. The marketplace, when Scenery has none for this repo yet.
    if let Some(mk) = &applied.marketplace {
        make_dirs(a.dirs[0])?;
        if fs::symlink_metadata(a.mk_dir).is_ok() {
            return Err(failed(
                "Claude Code's plugin folder already has a marketplace with Scenery's name for this repository. Scenery left it alone.",
            ));
        }
        fs::create_dir(a.mk_dir).map_err(|e| wfail("create the marketplace folder", &e))?;
        undo.push(Undo::RemoveTree(a.mk_dir.to_path_buf()));
        fs::create_dir(a.mk_dir.join(".claude-plugin"))
            .map_err(|e| wfail("create the marketplace folder", &e))?;
        write_atomic(a.listing, a.initial_listing, Some(0o644))
            .map_err(|e| wfail("write the marketplace", &e))?;
        for ed in &mk.edits {
            write_edit(home, ed, log)?;
        }
    }
    gate(ctx, 1)?;

    // 2. The plugin folder in the marketplace, and its listing.
    make_dirs(a.dirs[1])?;
    if fs::symlink_metadata(a.plugin_src).is_ok() {
        return Err(failed(
            "The marketplace already has a folder for this plugin. Scenery left it alone.",
        ));
    }
    undo.push(Undo::RemoveTree(a.plugin_src.to_path_buf()));
    copy_dir_recursive(a.staged, a.plugin_src)
        .map_err(|e| wfail("copy the plugin", &format!("{e:#}")))?;
    let old = fs::read(a.listing)
        .map_err(|_| failed("Scenery's marketplace file is missing, so nothing was installed."))?;
    let mut doc: Value = serde_json::from_slice(&old).map_err(|_| {
        failed("Scenery's marketplace file is not readable, so nothing was installed.")
    })?;
    let arr = doc
        .get_mut("plugins")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            failed("Scenery's marketplace file has no plugin list, so nothing was installed.")
        })?;
    arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(a.name));
    arr.push(Value::Object(a.entry));
    undo.push(Undo::RestoreFile(a.listing.to_path_buf(), old));
    write_atomic(a.listing, &listing_bytes(&doc), None)
        .map_err(|e| wfail("update the marketplace", &e))?;
    gate(ctx, 2)?;

    // 3. The install cache.
    make_dirs(a.dirs[2])?;
    if fs::symlink_metadata(a.cache).is_ok() {
        return Err(failed(
            "Claude Code's plugin cache already has this version. Scenery left it alone.",
        ));
    }
    undo.push(Undo::RemoveTree(a.cache.to_path_buf()));
    copy_dir_recursive(a.plugin_src, a.cache)
        .map_err(|e| wfail("fill the plugin cache", &format!("{e:#}")))?;
    gate(ctx, 3)?;

    // 4. The installed-plugins registry.
    if let Some(seed) = a.seed {
        write_edit(home, seed, log)?;
    }
    write_edit(home, &applied.record.edits[0], log)?;
    gate(ctx, 4)?;

    // 5. Enable it.
    write_edit(home, &applied.record.edits[1], log)?;
    (ctx.hooks.settings_post_write)(a.settings_file);
    gate(ctx, 5)?;

    // 6. Claude Code (or anyone) must not have rewritten what was written.
    let mut expect: Vec<(&Path, Vec<&str>, Value)> = vec![
        (
            a.installed_file,
            vec!["plugins", a.key],
            a.installed_value.clone(),
        ),
        (a.settings_file, vec!["enabledPlugins", a.key], json!(true)),
    ];
    if a.created_mk {
        expect.push((
            a.known_file,
            vec![a.m],
            known_marketplace_entry(a.mk_str, ctx.now),
        ));
        expect.push((
            a.settings_file,
            vec!["extraKnownMarketplaces", a.m],
            settings_marketplace_entry(a.mk_str),
        ));
    }
    for (file, path, want) in expect {
        match read_member(file, &path) {
            Ok(Some(got)) if got == want => {}
            _ => return Err(failed(CHANGED_MSG)),
        }
    }
    Ok(())
}

/// Take back the edits a failed install really made (the log), newest first.
/// An edit that wrote nothing (the member was already there) is not in it, so
/// it is never taken away.
fn roll_back_edits(
    home: &Path,
    log: &EditLog,
    ledger: &mut CreatedLedger,
    errors: &mut Vec<String>,
) {
    for (ed, _) in log.iter().rev() {
        if let Err(m) = undo_edit(home, ed, ledger) {
            errors.push(m);
        }
    }
}

// ── Removal ──────────────────────────────────────────────────────────────────

/// A record may only name the three JSON files Scenery edits.
fn allowed_file(home: &Path, file: &str) -> bool {
    let c = claude_dir(home);
    [
        c.join("settings.json"),
        c.join("plugins").join("installed_plugins.json"),
        c.join("plugins").join("known_marketplaces.json"),
    ]
    .iter()
    .any(|p| p == Path::new(file))
}

pub(super) fn remove_member(file: &Path, path: &[&str]) -> Result<(), EditError> {
    edit_file(
        file,
        &MemberEdit::Remove {
            path,
            drop_empty_parents: 0,
        },
        false,
        &|_| {},
    )
    .map(|_| ())
}

fn is_empty_obj(file: &Path, path: &[&str]) -> Option<bool> {
    match read_member(file, path) {
        Ok(None) => None,
        Ok(Some(Value::Object(m))) => Some(m.is_empty()),
        _ => Some(false),
    }
}

/// Take one recorded insert back, then whatever Scenery made around it that is
/// now empty. Anything absent is skipped. `Err` is a plain sentence.
fn undo_edit(home: &Path, ed: &ConfigEdit, ledger: &mut CreatedLedger) -> Result<(), String> {
    if !allowed_file(home, &ed.file) {
        return Err(
            "A Scenery record names a file Scenery does not edit, so it was left alone.".into(),
        );
    }
    let EditOp::InsertMember { path, .. } = &ed.op else {
        return Ok(());
    };
    let file = Path::new(&ed.file);
    let lbl = label(home, file);
    let fail = |e: EditError| e.message(&lbl);
    let p: Vec<&str> = path.iter().map(String::as_str).collect();
    remove_member(file, &p).map_err(fail)?;
    settle_after_remove(&ed.file, path, ledger, "plugins", &lbl)
}

/// After a member of `ed_file` at `path` is gone: the parents Scenery made go
/// once empty (deepest first), the `version` it seeded goes once the member
/// `guard` holds nothing, and the file itself goes (or a blank one is written
/// back) once it is `{}` again. Shared with the config engine.
pub(super) fn settle_after_remove(
    ed_file: &str,
    path: &[String],
    ledger: &mut CreatedLedger,
    guard: &str,
    lbl: &str,
) -> Result<(), String> {
    let file = Path::new(ed_file);
    let fail = |e: EditError| e.message(lbl);
    let p: Vec<&str> = path.iter().map(String::as_str).collect();
    // Parents Scenery made, deepest first, once empty.
    for idx in (0..p.len().saturating_sub(1)).rev() {
        let key = (ed_file.to_string(), path[..=idx].to_vec());
        if !ledger.members.contains(&key) {
            continue;
        }
        match is_empty_container(file, &p[..=idx]) {
            Some(true) => {
                remove_member(file, &p[..=idx]).map_err(fail)?;
                ledger.members.remove(&key);
            }
            Some(false) => {}
            None => {
                ledger.members.remove(&key);
            }
        }
    }
    // `version` Scenery seeded goes once the registry holds nothing.
    if ledger.seeded_version.contains(ed_file) {
        match is_empty_obj(file, &[guard]) {
            None | Some(true) => {
                remove_member(file, &["version"]).map_err(fail)?;
                ledger.seeded_version.remove(ed_file);
            }
            Some(false) => {}
        }
    }
    // The file itself, once it is `{}` again.
    if is_empty_obj_file(file) {
        if ledger.files.contains(ed_file) {
            // Re-reads the file right before unlinking it.
            if delete_if_empty_object(file).map_err(fail)? {
                ledger.files.remove(ed_file);
            }
        } else if let Some(bytes) = ledger.blanks.get(ed_file).cloned() {
            write_atomic(file, &bytes, None)
                .map_err(|e| format!("Could not restore {lbl}: {e}."))?;
            ledger.blanks.remove(ed_file);
        }
    }
    Ok(())
}

/// Is the member an empty object or an empty array? `None` when absent.
fn is_empty_container(file: &Path, path: &[&str]) -> Option<bool> {
    match read_member(file, path) {
        Ok(None) => None,
        Ok(Some(Value::Object(m))) => Some(m.is_empty()),
        Ok(Some(Value::Array(a))) => Some(a.is_empty()),
        _ => Some(false),
    }
}

fn is_empty_obj_file(file: &Path) -> bool {
    if fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink()) {
        return false;
    }
    fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v.as_object().is_some_and(Map::is_empty))
}

/// Remove the folders Scenery made that are empty now, innermost first.
pub(super) fn sweep_dirs(home: &Path, ledger: &mut CreatedLedger) {
    let mut all: Vec<String> = ledger.dirs.iter().cloned().collect();
    all.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in all {
        let p = Path::new(&d);
        if !p.starts_with(home) {
            ledger.dirs.remove(&d);
            continue;
        }
        match fs::read_dir(p) {
            Ok(mut r) => {
                if r.next().is_none() && fs::remove_dir(p).is_ok() {
                    ledger.dirs.remove(&d);
                }
            }
            Err(_) => {
                ledger.dirs.remove(&d);
            }
        }
    }
}

fn present(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Remove the plugin's entry from Scenery's own `marketplace.json`.
fn drop_listing_entry(listing: &Path, name: &str) -> Result<(), String> {
    let Ok(bytes) = fs::read(listing) else {
        return Ok(());
    };
    let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    let Some(arr) = doc.get_mut("plugins").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let before = arr.len();
    arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(name));
    if arr.len() == before {
        return Ok(());
    }
    write_atomic(listing, &listing_bytes(&doc), None)
        .map_err(|e| format!("Could not update Scenery's marketplace file: {e}."))
}

fn set_aside_str(
    home: &Path,
    slug: &str,
    from: &Path,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let kept = set_aside_dir(home, slug, from).map_err(|e| format!("{e:#}"))?;
    set_aside.push(s(&kept));
    Ok(())
}

/// Take a plugin installed by [`apply_native`] back out of Claude Code. Steps
/// that never happened (a crash) are skipped.
pub fn remove_native(
    home: &Path,
    rec: &ClientRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let home = norm_home(home);
    let Some(nat) = &rec.native else {
        return Err("This record is not a native Claude Code install.".into());
    };
    let name = nat.key.split('@').next().unwrap_or_default().to_string();
    check_name("marketplace", &nat.marketplace)?;
    check_name("plugin name", &name)?;
    check_name("plugin version", &nat.version)?;
    let plugins = claude_dir(&home).join("plugins");
    let mk_dir = plugins.join("marketplaces").join(&nat.marketplace);
    let plugin_src = mk_dir.join("plugins").join(&name);
    let cache = plugins
        .join("cache")
        .join(&nat.marketplace)
        .join(&name)
        .join(&nat.version);
    let mut errors: Vec<String> = Vec::new();

    for ed in rec.edits.iter().rev() {
        if let Err(m) = undo_edit(&home, ed, ledger) {
            errors.push(m);
        }
    }
    // A folder is deleted only while it still is what Scenery wrote; anything
    // else (an edit, something Claude Code added) is set aside, never deleted.
    // A record may name several hashes for one folder (an update in flight
    // keeps the old one beside the new one).
    let unchanged = |p: &Path| {
        let now = tree_fingerprint_clean(p).ok();
        now.is_some()
            && rec
                .files
                .iter()
                .any(|w| Path::new(&w.path) == p && Some(&w.hash) == now.as_ref())
    };
    // The cache of the recorded version, and any other cache folder of this
    // plugin the record names (the old version of an update that was cut short).
    let cache_dir = cache.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut caches: Vec<PathBuf> = vec![cache.clone()];
    for w in &rec.files {
        let p = PathBuf::from(&w.path);
        if p.parent() == Some(cache_dir.as_path()) && !caches.contains(&p) {
            caches.push(p);
        }
    }
    for c in caches.iter().filter(|c| present(c)) {
        let r = if unchanged(c) {
            remove_any(c).map_err(|e| format!("Could not remove the plugin cache: {e}."))
        } else {
            set_aside_str(&home, &format!("{name}-cache"), c, set_aside)
        };
        if let Err(m) = r {
            errors.push(m);
        }
    }
    if present(&plugin_src) {
        let r = if unchanged(&plugin_src) {
            remove_any(&plugin_src).map_err(|e| format!("Could not remove the plugin folder: {e}."))
        } else {
            set_aside_str(&home, &format!("{name}-plugin"), &plugin_src, set_aside)
        };
        if let Err(m) = r {
            errors.push(m);
        }
    }
    if let Err(m) = drop_listing_entry(
        &mk_dir.join(".claude-plugin").join("marketplace.json"),
        &name,
    ) {
        errors.push(m);
    }
    sweep_dirs(&home, ledger);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

/// Take the marketplace made by [`apply_native`] back out, once no plugin of
/// it is installed. Anything in its folder that Scenery did not write is moved
/// to `~/Scenery-restored` and listed in `set_aside`.
pub fn release_marketplace(
    home: &Path,
    mk: &MarketplaceRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let home = norm_home(home);
    check_name("marketplace", &mk.name)?;
    let dir = claude_dir(&home)
        .join("plugins")
        .join("marketplaces")
        .join(&mk.name);
    let mut errors: Vec<String> = Vec::new();
    for ed in mk.edits.iter().rev() {
        if let Err(m) = undo_edit(&home, ed, ledger) {
            errors.push(m);
        }
    }
    if present(&dir) {
        if only_ours(&dir, &mk.name) {
            if let Err(e) = remove_any(&dir) {
                errors.push(format!("Could not remove the marketplace folder: {e}."));
            }
        } else if let Err(m) =
            set_aside_str(&home, &format!("{}-marketplace", mk.name), &dir, set_aside)
        {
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

/// The marketplace folder holds only Scenery's listing (with no plugin in it)
/// and an empty `plugins` folder.
fn only_ours(dir: &Path, name: &str) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    let mut saw_listing = false;
    for e in rd.flatten() {
        let n = e.file_name();
        let p = e.path();
        if n == ".claude-plugin" {
            let Ok(inner) = fs::read_dir(&p) else {
                return false;
            };
            for f in inner.flatten() {
                if f.file_name() != "marketplace.json" {
                    return false;
                }
                let Ok(bytes) = fs::read(f.path()) else {
                    return false;
                };
                let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
                    return false;
                };
                let empty = doc
                    .get("plugins")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                if !empty || doc.get("name").and_then(Value::as_str) != Some(name) {
                    return false;
                }
                saw_listing = true;
            }
        } else if n == "plugins" {
            if !p.is_dir() || fs::read_dir(&p).map_or(true, |mut r| r.next().is_some()) {
                return false;
            }
        } else {
            return false;
        }
    }
    saw_listing
}

/// Turn the installed plugin on or off in Claude Code's settings.
pub fn set_native_enabled(home: &Path, rec: &mut ClientRecord, on: bool) -> Result<(), String> {
    let home = norm_home(home);
    let Some(nat) = &rec.native else {
        return Err("This record is not a native Claude Code install.".into());
    };
    let file = claude_dir(&home).join("settings.json");
    let value = json!(on);
    edit_file(
        &file,
        &MemberEdit::Replace {
            path: &["enabledPlugins", nat.key.as_str()],
            value: &value,
        },
        false,
        &|_| {},
    )
    .map_err(|e| e.message(&label(&home, &file)))?;
    rec.enabled = on;
    Ok(())
}

// ── Update ───────────────────────────────────────────────────────────────────

pub struct UpdateCtx<'a> {
    pub home: &'a Path,
    pub now: &'a str,
    /// Scenery's own scratch folder (`<data>/market/plugin-tmp`): the new copies are
    /// built there and the old ones are parked there while they are swapped.
    pub scratch: &'a Path,
    /// Test seam: `after_step` is called after each of the steps 1..=4.
    pub hooks: &'a ApplyHooks,
}

/// What [`update_native`] did.
pub struct UpdateDone {
    pub record: ClientRecord,
    /// Folders of the user's, moved to `~/Scenery-restored`.
    pub set_aside: Vec<String>,
    /// An old cache folder that could not be set aside was kept where it is
    /// (the record still names it); the sentence says so.
    pub problem: Option<String>,
}

/// Does `p` still hold what the record says Scenery wrote there (any of the
/// hashes it names for that path)?
fn matches_record(files: &[WrittenPath], p: &Path) -> bool {
    let now = tree_fingerprint_clean(p).ok();
    now.is_some()
        && files
            .iter()
            .any(|w| Path::new(&w.path) == p && Some(&w.hash) == now.as_ref())
}

/// Marks a parked folder the sweep must leave alone (it holds the user's
/// changes that could not be set aside).
pub const KEEP_MARK: &str = ".scenery-keep";

/// Move a folder: rename, or copy and delete when the two sit on different
/// disks.
fn move_tree(from: &Path, to: &Path) -> Result<(), String> {
    if fs_retry::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir_recursive(from, to).map_err(|e| format!("{e:#}"))?;
    remove_any(from).map_err(|e| e.to_string())
}

/// Replace what [`apply_native`] installed with the new version of the same
/// plugin (`desc`, already materialised at `staged`). `rec` is the installed
/// record. The new record (new tree hashes, new cache path when the version
/// changed) is passed to `persist` before the first write; on `Err` everything
/// is swapped back and the caller keeps its old record.
///
/// The marketplace folder and the cache folder are built beside, then swapped
/// in; the old ones are parked in `scratch` and deleted once everything
/// worked. `installed_plugins.json` is touched only when the version changed
/// (its entry is replaced and the old cache folder goes); `settings.json` and
/// `known_marketplaces.json` never.
/// An update that did not happen. `set_aside` lists folders of the user's that
/// were moved to `~/Scenery-restored` before it failed (the undo does not bring
/// them back), so the caller can say where they are.
pub struct UpdateFailed {
    pub error: ApplyError,
    pub set_aside: Vec<String>,
}

pub fn update_native(
    ctx: &UpdateCtx,
    desc: &PluginDescription,
    staged: &Path,
    rec: &ClientRecord,
    persist: &mut dyn FnMut(&ClientRecord) -> anyhow::Result<()>,
) -> Result<UpdateDone, UpdateFailed> {
    let mut set_aside = Vec::new();
    update_native_inner(ctx, desc, staged, rec, persist, &mut set_aside)
        .map_err(|error| UpdateFailed { error, set_aside })
}

fn update_native_inner(
    ctx: &UpdateCtx,
    desc: &PluginDescription,
    staged: &Path,
    rec: &ClientRecord,
    persist: &mut dyn FnMut(&ClientRecord) -> anyhow::Result<()>,
    set_aside: &mut Vec<String>,
) -> Result<UpdateDone, ApplyError> {
    let home = norm_home(ctx.home);
    let Some(nat) = &rec.native else {
        return Err(failed("This record is not a native Claude Code install."));
    };
    let name = desc.name.as_str();
    let new_version = desc.version.as_str();
    let m = nat.marketplace.clone();
    if nat.key.split('@').next() != Some(name) {
        return Err(failed("This record is for another plugin."));
    }
    for (what, v) in [
        ("plugin name", name),
        ("plugin version", new_version),
        ("plugin version", nat.version.as_str()),
        ("marketplace", m.as_str()),
    ] {
        check_name(what, v).map_err(failed)?;
    }
    let plugins = claude_dir(&home).join("plugins");
    let mk_dir = plugins.join("marketplaces").join(&m);
    let plugin_src = mk_dir.join("plugins").join(name);
    let cache_name = plugins.join("cache").join(&m).join(name);
    let old_cache = cache_name.join(&nat.version);
    let new_cache = cache_name.join(new_version);
    let listing = mk_dir.join(".claude-plugin").join("marketplace.json");
    let installed_file = plugins.join("installed_plugins.json");
    let version_changed = nat.version != new_version;
    // A folder missing after an update that was cut short is simply not
    // parked; the marketplace listing must be there.
    if !present(&listing) {
        return Err(failed(
            "Scenery's copy of this plugin in Claude Code is missing. Uninstall it and install it again.",
        ));
    }
    if version_changed && present(&new_cache) {
        return Err(failed(
            "Claude Code's plugin cache already has this version. Scenery left it alone.",
        ));
    }

    prepare_manifest(staged, desc)?;
    let tree_hash = tree_fingerprint_clean(staged)
        .map_err(|e| failed(format!("Could not read the plugin: {e:#}")))?;
    let installed_value = installed_plugin_entry(&s(&new_cache), new_version, ctx.now);
    let mut new = rec.clone();
    new.files = vec![
        WrittenPath {
            path: s(&plugin_src),
            kind: "dir".into(),
            hash: tree_hash.clone(),
            part: None,
            next_hash: None,
        },
        WrittenPath {
            path: s(&new_cache),
            kind: "dir".into(),
            hash: tree_hash,
            part: None,
            next_hash: None,
        },
    ];
    if let Some(n) = new.native.as_mut() {
        n.version = new_version.to_string();
    }
    if version_changed {
        for ed in new
            .edits
            .iter_mut()
            .filter(|e| Path::new(&e.file) == installed_file)
        {
            if let EditOp::InsertMember { value, .. } = &mut ed.op {
                *value = installed_value.clone();
            }
        }
    }
    // Until the update is done the record also names the old folders with the
    // hashes they had, so a crash leaves both cleanable (and nothing deleted
    // that is not what Scenery wrote).
    let mut in_flight = new.clone();
    in_flight.files.extend(rec.files.iter().cloned());
    persist(&in_flight).map_err(|e| {
        failed(format!(
            "Scenery could not save its record, so nothing was updated: {e:#}"
        ))
    })?;
    // Cache folders of this plugin the old record names, other than the new one.
    let extras: Vec<PathBuf> = rec
        .files
        .iter()
        .map(|w| PathBuf::from(&w.path))
        .filter(|p| p.parent() == Some(cache_name.as_path()) && *p != new_cache)
        .collect();
    let registry_stale = version_changed
        || read_member(&installed_file, &["plugins", nat.key.as_str()])
            .ok()
            .flatten()
            .map_or(true, |v| !v.to_string().contains(&s(&new_cache)));

    // A cache folder the user changed is set aside before anything is parked,
    // so nothing parked in scratch can hold changes that a sweep might delete.
    if present(&new_cache) && !matches_record(&rec.files, &new_cache) {
        set_aside_str(&home, &format!("{name}-cache"), &new_cache, set_aside).map_err(|e| {
            failed(format!(
                "Could not keep your changes to the plugin cache ({e}), so nothing was updated."
            ))
        })?;
    }

    // -- The writes. --
    let token = unique_token();
    let parked = ctx.scratch.join(format!("old-{token}"));
    let fresh = ctx.scratch.join(format!("new-{token}"));
    let mut undo: Vec<Undo> = Vec::new();
    let result = (|| -> Result<(), ApplyError> {
        let wfail =
            |what: &str, e: &dyn std::fmt::Display| failed(format!("Could not {what}: {e}."));
        fs::create_dir_all(&parked).map_err(|e| wfail("prepare the update", &e))?;
        gate_hooks(ctx.hooks, 0)?;
        fs::create_dir_all(&fresh).map_err(|e| wfail("prepare the update", &e))?;
        copy_dir_recursive(staged, &fresh.join("src"))
            .map_err(|e| wfail("copy the plugin", &format!("{e:#}")))?;
        copy_dir_recursive(staged, &fresh.join("cache"))
            .map_err(|e| wfail("copy the plugin", &format!("{e:#}")))?;
        // 1. The plugin folder in the marketplace.
        if present(&plugin_src) {
            move_tree(&plugin_src, &parked.join("src"))
                .map_err(|e| wfail("park the old plugin folder", &e))?;
            undo.push(Undo::MoveBack(parked.join("src"), plugin_src.clone()));
        }
        move_tree(&fresh.join("src"), &plugin_src)
            .map_err(|e| wfail("put the new plugin folder in place", &e))?;
        undo.push(Undo::MoveBack(plugin_src.clone(), fresh.join("src")));
        gate_hooks(ctx.hooks, 1)?;
        // 2. The cache (the old one of the same path is parked; one of
        // another version stays until the end).
        if present(&new_cache) {
            move_tree(&new_cache, &parked.join("cache"))
                .map_err(|e| wfail("park the old plugin cache", &e))?;
            undo.push(Undo::MoveBack(parked.join("cache"), new_cache.clone()));
        }
        move_tree(&fresh.join("cache"), &new_cache)
            .map_err(|e| wfail("fill the plugin cache", &e))?;
        undo.push(if present(&parked.join("cache")) {
            Undo::MoveBack(new_cache.clone(), fresh.join("cache"))
        } else {
            Undo::RemoveTree(new_cache.clone())
        });
        gate_hooks(ctx.hooks, 2)?;
        // 3. The listing.
        let old = fs::read(&listing).map_err(|_| {
            failed("Scenery's marketplace file is missing, so nothing was updated.")
        })?;
        let mut doc: Value = serde_json::from_slice(&old).map_err(|_| {
            failed("Scenery's marketplace file is not readable, so nothing was updated.")
        })?;
        let arr = doc
            .get_mut("plugins")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| {
                failed("Scenery's marketplace file has no plugin list, so nothing was updated.")
            })?;
        arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(name));
        arr.push(Value::Object(listing_entry(desc)));
        undo.push(Undo::RestoreFile(listing.clone(), old));
        write_atomic(&listing, &listing_bytes(&doc), None)
            .map_err(|e| wfail("update the marketplace", &e))?;
        gate_hooks(ctx.hooks, 3)?;
        // 4. The installed-plugins registry, when it does not point at the new cache.
        if registry_stale {
            let path = ["plugins", nat.key.as_str()];
            let before = read_member(&installed_file, &path)
                .map_err(|e| edit_failure(&home, &installed_file, e))?
                .ok_or_else(|| {
                    failed("Claude Code no longer lists this plugin as installed, so nothing was updated.")
                })?;
            undo.push(Undo::RestoreEntry(
                installed_file.clone(),
                path.iter().map(|x| x.to_string()).collect(),
                before,
            ));
            edit_file(
                &installed_file,
                &MemberEdit::Replace {
                    path: &path,
                    value: &installed_value,
                },
                false,
                &|_| {},
            )
            .map_err(|e| edit_failure(&home, &installed_file, e))?;
            match read_member(&installed_file, &path) {
                Ok(Some(got)) if got == installed_value => {}
                _ => return Err(failed(CHANGED_MSG)),
            }
        }
        gate_hooks(ctx.hooks, 4)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            // Old cache folders go only while they are what Scenery wrote;
            // anything else is set aside, never deleted. One that cannot be
            // set aside stays where it is.
            let mut olds: Vec<PathBuf> = extras;
            if version_changed && !olds.contains(&old_cache) {
                olds.push(old_cache.clone());
            }
            olds.push(parked.join("cache"));
            let mut problem: Option<String> = None;
            let mut kept_parked = false;
            let mut still: Vec<PathBuf> = Vec::new();
            for o in olds.iter().filter(|o| present(o)) {
                let parked_copy = *o == parked.join("cache");
                // The parked copy of the same path is compared against that path.
                let recorded_as = if parked_copy { &new_cache } else { o };
                let now = tree_fingerprint_clean(o).ok();
                let same = now.is_some()
                    && rec.files.iter().any(|w| {
                        Path::new(&w.path) == recorded_as.as_path() && Some(&w.hash) == now.as_ref()
                    });
                if same {
                    let _ = remove_any(o);
                } else if let Err(e) = set_aside_str(&home, &format!("{name}-cache"), o, set_aside)
                {
                    problem = Some(format!(
                        "Could not keep your changes to the old plugin cache ({e}); it was left at {}.",
                        o.display()
                    ));
                    if parked_copy {
                        kept_parked = true;
                        let _ = fs::write(parked.join(KEEP_MARK), "");
                    } else {
                        still.push(o.clone());
                    }
                }
            }
            if !kept_parked {
                let _ = remove_any(&parked);
            }
            let _ = remove_any(&fresh);
            // A folder left in place stays in the record, so uninstall finds it.
            let mut record = new;
            for w in &rec.files {
                if still.contains(&PathBuf::from(&w.path)) {
                    record.files.push(w.clone());
                }
            }
            Ok(UpdateDone {
                record,
                set_aside: std::mem::take(set_aside),
                problem,
            })
        }
        // The process "died": nothing is undone, recovery has the record.
        Err(ApplyError::Crash) => Err(ApplyError::Crash),
        Err(e) => {
            run_undo(undo);
            let _ = remove_any(&parked);
            let _ = remove_any(&fresh);
            // The cache folder the registry points at must be there. The user's
            // changed copy was set aside before the swap began, so after the
            // undo it can be gone: put back what Scenery wrote (the marketplace
            // copy, when it still is that), else the complete new content.
            if !present(&old_cache) {
                let from = if present(&plugin_src) && matches_record(&rec.files, &plugin_src) {
                    plugin_src.as_path()
                } else {
                    staged
                };
                let _ = fs::create_dir_all(&cache_name);
                if copy_dir_recursive(from, &old_cache).is_err() {
                    let _ = remove_any(&old_cache);
                }
            }
            Err(e)
        }
    }
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
