//! Claude Code takes a whole plugin natively, through a marketplace Scenery
//! writes. The planner only looks for what would stop that.

use std::fs;
use std::path::{Path, PathBuf};

use scenery_core::atomic_file::write_atomic;
use scenery_core::safe_copy::tree_fingerprint;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::{
    absent_plan, all_parts, has_record, Blocked, ClientId, ClientPlan, ClientPlanner, ClientRecord,
    ConfigEdit, Delivery, EditOp, MarketplaceRecord, NativeInstall, PartDelivery, PlanCtx,
    SkipReason, Summary, WrittenPath,
};
use crate::managed_paths::local::fsops::{remove_any, set_aside_dir};
use crate::managed_paths::local::json_edit::{
    delete_if_empty_object, edit_file, read_member, EditError, MemberEdit,
};
use crate::managed_paths::plugin_marketplace::{
    copy_dir_recursive, installed_plugin_entry, known_marketplace_entry, settings_marketplace_entry,
};
use crate::market::input::parse_repo_input;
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

/// The repo (`owner/repo`, lowercase) a `known_marketplaces.json` entry points at.
fn source_repo(entry: &Value) -> Option<String> {
    let src = entry.get("source")?;
    let text = match src.get("source").and_then(Value::as_str) {
        Some("github") => src.get("repo").and_then(Value::as_str)?,
        Some("git") => src.get("url").and_then(Value::as_str)?,
        _ => return None,
    };
    parse_repo_input(text).ok().map(|r| r.id().to_lowercase())
}

fn why_blocked(desc: &PluginDescription, ctx: &PlanCtx) -> Option<Blocked> {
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
    // 1. The same repo's plugin is already in Claude Code through another marketplace.
    if let (Some(inst), Some(known)) = (&installed, &known) {
        let plugins = inst.get("plugins").unwrap_or(inst);
        if let Some(map) = plugins.as_object() {
            let prefix = format!("{}@", desc.name);
            for key in map.keys() {
                let Some(m) = key.strip_prefix(&prefix) else {
                    continue;
                };
                if m == ours {
                    continue;
                }
                let theirs = known.get(m).and_then(source_repo);
                if theirs.as_deref() == Some(desc.repo.to_lowercase().as_str()) {
                    return blocked(
                        "installed_by_claude_code",
                        "Claude Code already has this plugin from this repository. Scenery left it alone.",
                    );
                }
            }
        }
    }

    // 3 first (it decides whether settings can be read at all).
    let settings = match read_json(&claude.join("settings.json")) {
        Ok(s) => s,
        Err(()) => {
            return blocked(
                "settings_unusable",
                "Claude Code's settings.json cannot be edited safely (a link, or not valid JSON). Scenery left it alone.",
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
            blocked,
            installed,
        }
    }
}

// ── Installer ────────────────────────────────────────────────────────────────

/// The Claude Code version the file shapes below were proven on, by running
/// the real `claude` against a throwaway home (see the plan's Task 3 proof).
pub const PROVEN_CLAUDE_CODE_VERSION: &str = "2.1.337";

pub struct ApplyCtx<'a> {
    pub home: &'a Path,
    pub now: &'a str,
    /// The marketplace Scenery already made for this repo, if any.
    pub marketplace: Option<&'a MarketplaceRecord>,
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

#[derive(Debug)]
pub struct ClaudeApplied {
    pub record: ClientRecord,
    /// `Some` when this call created the marketplace.
    pub marketplace: Option<MarketplaceRecord>,
}

fn failed(message: impl Into<String>) -> ApplyError {
    ApplyError::Failed {
        message: message.into(),
    }
}

const CHANGED_MSG: &str = "Claude Code changed its settings while Scenery was installing. Quit Claude Code and try again; nothing was changed.";

fn label(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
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

/// How to take one thing back, in the order it was made.
enum Undo {
    RemoveDirIfEmpty(PathBuf),
    RemoveTree(PathBuf),
    RestoreFile(PathBuf, Vec<u8>),
    Edit {
        file: PathBuf,
        path: Vec<String>,
        created_file: bool,
        created_parents: usize,
    },
}

fn run_undo(undo: Vec<Undo>) {
    for u in undo.into_iter().rev() {
        match u {
            Undo::RemoveDirIfEmpty(p) => {
                let _ = fs::remove_dir(p);
            }
            Undo::RemoveTree(p) => {
                let _ = remove_any(&p);
            }
            Undo::RestoreFile(p, bytes) => {
                let _ = write_atomic(&p, &bytes, None);
            }
            Undo::Edit {
                file,
                path,
                created_file,
                created_parents,
            } => {
                let p: Vec<&str> = path.iter().map(String::as_str).collect();
                let _ = edit_file(
                    &file,
                    &MemberEdit::Remove {
                        path: &p,
                        drop_empty_parents: created_parents,
                    },
                    false,
                    &|_| {},
                );
                if created_file {
                    let _ = delete_if_empty_object(&file);
                }
            }
        }
    }
}

/// What one apply has done so far, split by the record each part belongs to.
struct Tx<'a> {
    home: &'a Path,
    undo: Vec<Undo>,
    for_marketplace: bool,
    mk_files: Vec<WrittenPath>,
    mk_edits: Vec<ConfigEdit>,
    cl_files: Vec<WrittenPath>,
    cl_edits: Vec<ConfigEdit>,
}

impl<'a> Tx<'a> {
    fn files(&mut self) -> &mut Vec<WrittenPath> {
        if self.for_marketplace {
            &mut self.mk_files
        } else {
            &mut self.cl_files
        }
    }

    /// Create `dir` and every missing parent, recording each folder made.
    fn ensure_dir(&mut self, dir: &Path) -> Result<(), ApplyError> {
        let mut missing = Vec::new();
        let mut cur = dir;
        loop {
            match fs::metadata(cur) {
                Ok(m) if m.is_dir() => break,
                Ok(_) => {
                    return Err(failed(format!(
                        "{} is not a folder, so Scenery left it alone.",
                        label(self.home, cur)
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
        for d in missing.into_iter().rev() {
            fs::create_dir(&d)
                .map_err(|e| failed(format!("Could not create {}: {e}.", label(self.home, &d))))?;
            self.undo.push(Undo::RemoveDirIfEmpty(d.clone()));
            self.files().push(WrittenPath {
                path: d.to_string_lossy().into_owned(),
                kind: "created_dir".into(),
                hash: String::new(),
            });
        }
        Ok(())
    }

    /// Insert one member (creating the file when absent) and record it.
    fn insert(&mut self, file: &Path, path: &[&str], value: &Value) -> Result<(), ApplyError> {
        let o = edit_file(file, &MemberEdit::Insert { path, value }, true, &|_| {})
            .map_err(|e| edit_failure(self.home, file, e))?;
        self.undo.push(Undo::Edit {
            file: file.to_path_buf(),
            path: path.iter().map(|s| (*s).to_string()).collect(),
            created_file: o.created_file,
            created_parents: o.created_parents,
        });
        let edit = ConfigEdit {
            file: file.to_string_lossy().into_owned(),
            created_file: o.created_file,
            op: EditOp::InsertMember {
                path: path.iter().map(|s| (*s).to_string()).collect(),
                value: value.clone(),
                created_parents: o.created_parents,
            },
        };
        if self.for_marketplace {
            self.mk_edits.push(edit);
        } else {
            self.cl_edits.push(edit);
        }
        Ok(())
    }
}

fn gate(ctx: &ApplyCtx, step: u8) -> Result<(), ApplyError> {
    match (ctx.hooks.after_step)(step) {
        StepHook::Go => Ok(()),
        StepHook::Fail => Err(failed(format!("Injected failure after step {step}."))),
        StepHook::Crash => Err(ApplyError::Crash),
    }
}

fn claude_dir(home: &Path) -> PathBuf {
    ClientId::ClaudeCode.config_dir(home)
}

fn tree_hash(dir: &Path) -> Result<String, ApplyError> {
    tree_fingerprint(dir, &[])
        .map_err(|e| failed(format!("Could not read the installed plugin: {e:#}")))
}

fn blank_or_absent(file: &Path) -> Result<bool, ApplyError> {
    match fs::symlink_metadata(file) {
        Err(_) => Ok(true),
        Ok(m) if m.file_type().is_symlink() => Ok(false),
        Ok(_) => Ok(fs::read(file)
            .map(|b| String::from_utf8_lossy(&b).trim().is_empty())
            .unwrap_or(false)),
    }
}

fn listing_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_default()
}

/// Install `desc` (already materialised at `staged`) into Claude Code as a
/// plugin of a directory marketplace Scenery writes. See the plan for the
/// step order; any failure takes the recorded steps back in reverse.
pub fn apply_native(
    ctx: &ApplyCtx,
    desc: &PluginDescription,
    staged: &Path,
    repo_id: &str,
) -> Result<ClaudeApplied, ApplyError> {
    let mut tx = Tx {
        home: ctx.home,
        undo: Vec::new(),
        for_marketplace: false,
        mk_files: Vec::new(),
        mk_edits: Vec::new(),
        cl_files: Vec::new(),
        cl_edits: Vec::new(),
    };
    match apply_steps(ctx, desc, staged, repo_id, &mut tx) {
        Ok(v) => Ok(v),
        Err(ApplyError::Crash) => Err(ApplyError::Crash),
        Err(e) => {
            run_undo(std::mem::take(&mut tx.undo));
            Err(e)
        }
    }
}

fn apply_steps(
    ctx: &ApplyCtx,
    desc: &PluginDescription,
    staged: &Path,
    repo_id: &str,
    tx: &mut Tx,
) -> Result<ClaudeApplied, ApplyError> {
    let home = ctx.home;
    let name = desc.name.as_str();
    let version = desc.version.as_str();
    for (what, v) in [("plugin name", name), ("plugin version", version)] {
        scenery_core::safe_path::validate_single_component(what, v)
            .map_err(|e| failed(format!("The {what} is not usable: {e}")))?;
    }
    let m = ctx
        .marketplace
        .map(|r| r.name.clone())
        .unwrap_or_else(|| marketplace_name(repo_id));
    let plugins = claude_dir(home).join("plugins");
    let mk_dir = plugins.join("marketplaces").join(&m);
    let mk_str = mk_dir.to_string_lossy().into_owned();
    let listing = mk_dir.join(".claude-plugin").join("marketplace.json");
    let known_file = plugins.join("known_marketplaces.json");
    let installed_file = plugins.join("installed_plugins.json");
    let settings_file = claude_dir(home).join("settings.json");
    let key = format!("{name}@{m}");

    // 1. The marketplace, when Scenery has none for this repo yet.
    tx.for_marketplace = true;
    let mut created_mk = false;
    if ctx.marketplace.is_none() {
        created_mk = true;
        tx.ensure_dir(&plugins.join("marketplaces"))?;
        if fs::symlink_metadata(&mk_dir).is_ok() {
            return Err(failed(
                "Claude Code's plugin folder already has a marketplace with Scenery's name for this repository. Scenery left it alone.",
            ));
        }
        fs::create_dir(&mk_dir)
            .map_err(|e| failed(format!("Could not create the marketplace folder: {e}.")))?;
        tx.undo.push(Undo::RemoveTree(mk_dir.clone()));
        fs::create_dir(mk_dir.join(".claude-plugin"))
            .map_err(|e| failed(format!("Could not create the marketplace folder: {e}.")))?;
        let bytes = listing_bytes(&json!({
            "name": m,
            "owner": {"name": "Scenery"},
            "plugins": [],
        }));
        write_atomic(&listing, &bytes, Some(0o644))
            .map_err(|e| failed(format!("Could not write the marketplace: {e}.")))?;
        tx.mk_files.push(WrittenPath {
            path: listing.to_string_lossy().into_owned(),
            kind: "file".into(),
            hash: sha_hex(&bytes),
        });
        let h = tree_hash(&mk_dir)?;
        tx.mk_files.push(WrittenPath {
            path: mk_str.clone(),
            kind: "dir".into(),
            hash: h,
        });
        tx.insert(
            &known_file,
            &[&m],
            &known_marketplace_entry(&mk_str, ctx.now),
        )?;
        tx.insert(
            &settings_file,
            &["extraKnownMarketplaces", &m],
            &settings_marketplace_entry(&mk_str),
        )?;
    }
    gate(ctx, 1)?;

    // 2. The plugin folder in the marketplace, and its listing.
    tx.for_marketplace = false;
    let plugin_src = mk_dir.join("plugins").join(name);
    tx.ensure_dir(&mk_dir.join("plugins"))?;
    if fs::symlink_metadata(&plugin_src).is_ok() {
        return Err(failed(
            "The marketplace already has a folder for this plugin. Scenery left it alone.",
        ));
    }
    tx.undo.push(Undo::RemoveTree(plugin_src.clone()));
    copy_dir_recursive(staged, &plugin_src)
        .map_err(|e| failed(format!("Could not copy the plugin: {e:#}")))?;
    let strict_false = desc.entry.get("strict").and_then(Value::as_bool) == Some(false);
    let has_manifest = plugin_src
        .join(".claude-plugin")
        .join("plugin.json")
        .is_file();
    if !has_manifest && !strict_false {
        fs::create_dir_all(plugin_src.join(".claude-plugin"))
            .map_err(|e| failed(format!("Could not write the plugin manifest: {e}.")))?;
        let manifest = json!({
            "name": name,
            "version": version,
            "description": desc.description.clone().unwrap_or_default(),
        });
        write_atomic(
            &plugin_src.join(".claude-plugin").join("plugin.json"),
            &listing_bytes(&manifest),
            Some(0o644),
        )
        .map_err(|e| failed(format!("Could not write the plugin manifest: {e}.")))?;
    }
    let src_hash = tree_hash(&plugin_src)?;
    tx.cl_files.push(WrittenPath {
        path: plugin_src.to_string_lossy().into_owned(),
        kind: "dir".into(),
        hash: src_hash,
    });
    let old = fs::read(&listing)
        .map_err(|_| failed("Scenery's marketplace file is missing, so nothing was installed."))?;
    let mut doc: Value = serde_json::from_slice(&old).map_err(|_| {
        failed("Scenery's marketplace file is not readable, so nothing was installed.")
    })?;
    let mut entry = Map::new();
    entry.insert("name".into(), json!(name));
    if let Some(d) = &desc.description {
        entry.insert("description".into(), json!(d));
    }
    entry.insert("version".into(), json!(version));
    entry.insert("source".into(), json!(format!("./plugins/{name}")));
    for (k, v) in &desc.entry {
        entry.insert(k.clone(), v.clone());
    }
    let arr = doc
        .get_mut("plugins")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            failed("Scenery's marketplace file has no plugin list, so nothing was installed.")
        })?;
    arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(name));
    arr.push(Value::Object(entry));
    tx.undo.push(Undo::RestoreFile(listing.clone(), old));
    write_atomic(&listing, &listing_bytes(&doc), None)
        .map_err(|e| failed(format!("Could not update the marketplace: {e}.")))?;
    gate(ctx, 2)?;

    // 3. The install cache.
    let cache_name = plugins.join("cache").join(&m).join(name);
    let cache = cache_name.join(version);
    tx.ensure_dir(&cache_name)?;
    if fs::symlink_metadata(&cache).is_ok() {
        return Err(failed(
            "Claude Code's plugin cache already has this version. Scenery left it alone.",
        ));
    }
    tx.undo.push(Undo::RemoveTree(cache.clone()));
    copy_dir_recursive(&plugin_src, &cache)
        .map_err(|e| failed(format!("Could not fill the plugin cache: {e:#}")))?;
    let cache_hash = tree_hash(&cache)?;
    tx.cl_files.push(WrittenPath {
        path: cache.to_string_lossy().into_owned(),
        kind: "dir".into(),
        hash: cache_hash,
    });
    gate(ctx, 3)?;

    // 4. The installed-plugins registry.
    let cache_str = cache.to_string_lossy().into_owned();
    let installed_value = installed_plugin_entry(&cache_str, version, ctx.now);
    if blank_or_absent(&installed_file)? {
        tx.insert(&installed_file, &["version"], &json!(2))?;
    }
    tx.insert(&installed_file, &["plugins", &key], &installed_value)?;
    gate(ctx, 4)?;

    // 5. Enable it.
    tx.insert(&settings_file, &["enabledPlugins", &key], &json!(true))?;
    (ctx.hooks.settings_post_write)(&settings_file);
    gate(ctx, 5)?;

    // 6. Claude Code (or anyone) must not have rewritten what was written.
    let mut expect: Vec<(&Path, Vec<&str>, Value)> = vec![
        (
            &installed_file,
            vec!["plugins", key.as_str()],
            installed_value,
        ),
        (
            &settings_file,
            vec!["enabledPlugins", key.as_str()],
            json!(true),
        ),
    ];
    if created_mk {
        expect.push((
            &known_file,
            vec![m.as_str()],
            known_marketplace_entry(&mk_str, ctx.now),
        ));
        expect.push((
            &settings_file,
            vec!["extraKnownMarketplaces", m.as_str()],
            settings_marketplace_entry(&mk_str),
        ));
    }
    for (file, path, want) in expect {
        match read_member(file, &path) {
            Ok(Some(got)) if got == want => {}
            _ => return Err(failed(CHANGED_MSG)),
        }
    }

    let record = ClientRecord {
        client: ClientId::ClaudeCode,
        delivery: Delivery::Native,
        status: "installed".into(),
        enabled: true,
        files: std::mem::take(&mut tx.cl_files),
        edits: std::mem::take(&mut tx.cl_edits),
        skipped: Vec::new(),
        native: Some(NativeInstall {
            marketplace: m.clone(),
            key,
            version: version.to_string(),
        }),
    };
    let marketplace = created_mk.then(|| MarketplaceRecord {
        name: m,
        repo: repo_id.to_string(),
        dir: mk_str,
        files: std::mem::take(&mut tx.mk_files),
        edits: std::mem::take(&mut tx.mk_edits),
    });
    Ok(ClaudeApplied {
        record,
        marketplace,
    })
}

// ── Removal ──────────────────────────────────────────────────────────────────

/// Take one recorded insert back. `Err` is a plain sentence.
fn undo_edit(home: &Path, ed: &ConfigEdit) -> Result<(), String> {
    let EditOp::InsertMember {
        path,
        created_parents,
        ..
    } = &ed.op;
    let file = Path::new(&ed.file);
    let p: Vec<&str> = path.iter().map(String::as_str).collect();
    // The `version` Scenery seeded into a registry it created stays while
    // other plugins are still listed in it.
    if ed.created_file && p == ["version"] {
        if let Ok(Some(Value::Object(m))) = read_member(file, &["plugins"]) {
            if !m.is_empty() {
                return Ok(());
            }
        }
    }
    edit_file(
        file,
        &MemberEdit::Remove {
            path: &p,
            drop_empty_parents: *created_parents,
        },
        false,
        &|_| {},
    )
    .map_err(|e| e.message(&label(home, file)))?;
    if ed.created_file {
        delete_if_empty_object(file).map_err(|e| e.message(&label(home, file)))?;
    }
    Ok(())
}

fn drop_created_dirs(files: &[WrittenPath]) {
    for w in files.iter().rev().filter(|w| w.kind == "created_dir") {
        let _ = fs::remove_dir(&w.path);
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
    set_aside.push(kept.to_string_lossy().into_owned());
    Ok(())
}

/// Take a plugin installed by [`apply_native`] back out of Claude Code.
pub fn remove_native(
    home: &Path,
    rec: &ClientRecord,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let Some(nat) = &rec.native else {
        return Err("This record is not a native Claude Code install.".into());
    };
    let name = nat.key.split('@').next().unwrap_or_default().to_string();
    let plugins = claude_dir(home).join("plugins");
    let mk_dir = plugins.join("marketplaces").join(&nat.marketplace);
    let plugin_src = mk_dir.join("plugins").join(&name);
    let cache = plugins
        .join("cache")
        .join(&nat.marketplace)
        .join(&name)
        .join(&nat.version);
    let mut errors: Vec<String> = Vec::new();

    for ed in rec.edits.iter().rev() {
        if let Err(m) = undo_edit(home, ed) {
            errors.push(m);
        }
    }
    if present(&cache) {
        if let Err(e) = remove_any(&cache) {
            errors.push(format!("Could not remove the plugin cache: {e}."));
        }
    }
    if present(&plugin_src) {
        let recorded = rec
            .files
            .iter()
            .find(|w| Path::new(&w.path) == plugin_src)
            .map(|w| w.hash.as_str());
        let unchanged =
            recorded.is_some_and(|h| tree_fingerprint(&plugin_src, &[]).is_ok_and(|now| now == h));
        let r = if unchanged {
            remove_any(&plugin_src).map_err(|e| format!("Could not remove the plugin folder: {e}."))
        } else {
            set_aside_str(home, &format!("{name}-plugin"), &plugin_src, set_aside)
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
    drop_created_dirs(&rec.files);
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
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    for ed in mk.edits.iter().rev() {
        if let Err(m) = undo_edit(home, ed) {
            errors.push(m);
        }
    }
    let dir = Path::new(&mk.dir);
    if present(dir) {
        if only_ours(dir, &mk.name) {
            if let Err(e) = remove_any(dir) {
                errors.push(format!("Could not remove the marketplace folder: {e}."));
            }
        } else if let Err(m) =
            set_aside_str(home, &format!("{}-marketplace", mk.name), dir, set_aside)
        {
            errors.push(m);
        }
    }
    drop_created_dirs(&mk.files);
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
    let Some(nat) = &rec.native else {
        return Err("This record is not a native Claude Code install.".into());
    };
    let file = claude_dir(home).join("settings.json");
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
    .map_err(|e| e.message(&label(home, &file)))?;
    rec.enabled = on;
    Ok(())
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
