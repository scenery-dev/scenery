//! Remove a plugin the user installed with Claude Code itself (free mode),
//! keeping everything needed to put it back in the Archive.
//!
//! # What Remove leaves behind
//!
//! What `claude plugin uninstall` leaves: the plugin's key gone from
//! `~/.claude/plugins/installed_plugins.json`, its key gone from
//! `enabledPlugins` in `~/.claude/settings.json`, and its cache folder (each
//! entry's `installPath`) gone. The marketplace (`known_marketplaces.json`,
//! `marketplaces/`) is not touched. Both JSON files are edited byte-exactly
//! (`json_edit`): only the plugin's member changes.
//!
//! Only user-scope installs: when the key also holds a project or local
//! entry (any entry whose `scope` is not `user`), nothing is changed. Every
//! `installPath` must be a real folder inside
//! `~/.claude/plugins/cache/<marketplace>/<name>` (also after resolving
//! links), otherwise nothing is changed. Anthropic's official marketplace and
//! Scenery Teams' own marketplace are refused.
//!
//! # Order (archive first)
//!
//! 1. every check, including a dry run of both JSON edits (an unparseable,
//!    symlinked or ambiguous file is refused before anything is written);
//! 2. each cache folder is copied to a brand-new
//!    `restore-backups/<ts>/removed-plugin/<name>@<marketplace>` folder
//!    (symlinks as symlinks, file and folder modes kept) and compared with
//!    the original; a free-mode journal entry names it;
//! 3. a `local_items` row (kind [`REMOVED_PLUGIN_KIND`], state `removing`)
//!    records the exact `installed_plugins.json` value, the exact
//!    `enabledPlugins` value (or that it was absent), the file's `version`,
//!    the turned-off record if Scenery had turned the plugin off, and each
//!    cache folder with its backup;
//! 4. the `enabledPlugins` member goes, then the `installed_plugins.json`
//!    member, then each cache folder (only while it still equals its backup);
//! 5. the row becomes `removed`, then the turned-off row (folded into the
//!    record) is deleted.
//!
//! A failure in step 1-3 changes nothing (the fresh backups are deleted). A
//! failure in step 4 puts back what was already taken out and deletes the
//! row and backups; if even that fails the row is marked `removed`, so the
//! plugin is in the Archive. A crash leaves a `removing` row: the next
//! command finishes the removal (each step is decided from the disk, and
//! only a value equal to the recorded one, or a cache folder holding nothing
//! but backed-up content, is removed).
//!
//! # Putting it back
//!
//! Add back ([`restore_one`]) and whole-Mac restore ([`restore_for_whole_mac`])
//! share [`put_back`]: each cache folder is copied from its backup, beside
//! its path, compared and renamed into place; the `installed_plugins.json`
//! member is inserted with the recorded value; `enabledPlugins` gets the
//! wanted value. Nothing is written over: a plugin of that key installed
//! again, something else at a cache path, or another `enabledPlugins`
//! value is `NameTaken` (nothing changed). Every step counts as done when
//! the disk already shows it, so a run cut short is finished by running it
//! again.
//!
//! Add back returns the plugin exactly as it was removed: the recorded
//! `enabledPlugins` value, and the turned-off row again when Scenery had
//! turned it off (so Turn on still restores the value from before Scenery).
//! Whole-Mac restore returns it as it was before Scenery: the value the
//! turned-off record saved when there is one, and no turned-off row.

use super::super::conversion::{recover_free_mode_conversions, recover_interrupted, remove_tree};
use super::super::inventory_plugins::is_official_claude_marketplace;
use super::super::marker::ORIGIN_LOCAL_MANAGED;
use super::super::plugin_marketplace::MARKETPLACE_NAME;
use super::compare::{is_subset, tree_equal};
use super::fsops::{claim_restored, drop_backup, drop_backup_tree, sync_dir_modes};
use super::json_edit::{edit_file, edit_text, read_text, EditError, MemberEdit};
use super::lock::try_lock_commands;
use super::ops::{is_real_dir, recover_ops, OpHooks};
use super::paths::{exists_no_follow, inside, mask, plain_absolute, tilde};
use super::recover::recover_pending_locked;
use super::{LocalOutcome, LocalResult};
use rusqlite::Connection;
use scenery_core::fs_retry;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal},
    safe_copy::{copy_tree, unique_token},
    safe_path::validate_single_component,
    state::AppState,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `local_items.kind` of a Claude Code plugin removed in free mode (id
/// `removed-plugin:<name>@<marketplace>:<token>`). In the Archive while its
/// state is `removed`; whole-Mac restore puts it back.
pub const REMOVED_PLUGIN_KIND: &str = "removed_plugin";
/// Prefix of a removed plugin's row id (what `restore-one` takes).
pub const REMOVED_PLUGIN_PREFIX: &str = "removed-plugin:";
const REMOVING: &str = "removing";
const REMOVED: &str = "removed";
const INSTALLED_LABEL: &str = "~/.claude/plugins/installed_plugins.json";
const SETTINGS_LABEL: &str = "~/.claude/settings.json";
/// The turned-off row's `prev_value` for a key that was absent (`plugins.rs`).
const ABSENT: &str = "absent";

/// One cache folder and its backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct CacheCopy {
    path: String,
    backup: String,
}

/// The turned-off row Scenery had for the plugin, folded into the record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct TurnedOff {
    /// That row's `prev_value`: the JSON of the value before Scenery, or
    /// `absent`.
    prev_value: Option<String>,
    changed_at: String,
}

/// What a removed plugin's row keeps (`prev_value`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    key: String,
    name: String,
    marketplace: String,
    /// The exact `installed_plugins.json` value of the key.
    entries: Value,
    /// The file's top-level `version` (used only if the file is gone when
    /// the plugin is put back).
    file_version: Option<Value>,
    /// The JSON text of `enabledPlugins[key]` when it was removed; `None`
    /// when the key was absent.
    enabled: Option<String>,
    turned_off: Option<TurnedOff>,
    cache: Vec<CacheCopy>,
}

fn parse_record(row: &LocalItem) -> Option<Record> {
    if row.kind != REMOVED_PLUGIN_KIND {
        return None;
    }
    serde_json::from_str(row.prev_value.as_deref()?).ok()
}

/// The backups a removed plugin's row names (for the whole-Mac purge).
/// `None` when the record cannot be read. Pure.
pub(super) fn backups_named(row: &LocalItem) -> Option<Vec<String>> {
    Some(
        parse_record(row)?
            .cache
            .into_iter()
            .map(|c| c.backup)
            .collect(),
    )
}

/// What a plugin id names.
struct Target {
    key: String,
    name: String,
    marketplace: String,
}

/// The id checks: shape, path-safe parts, the protected marketplaces.
fn target(id: &str) -> Result<Target, LocalResult> {
    let done = |r, m: &str| Err(LocalResult::new(id, r, m));
    let Some(key) = id.strip_prefix("plugin:claude-code:") else {
        return done(
            LocalOutcome::Unsupported,
            "Only Claude Code plugins can be removed here; nothing was changed.",
        );
    };
    let Some((name, marketplace)) = key.rsplit_once('@') else {
        return done(
            LocalOutcome::NotFound,
            "Plugin ids look like plugin:claude-code:<name>@<marketplace>; nothing was changed.",
        );
    };
    if validate_single_component("plugin name", name).is_err()
        || validate_single_component("marketplace", marketplace).is_err()
    {
        return done(
            LocalOutcome::NotFound,
            "This plugin id is not usable; nothing was changed.",
        );
    }
    if is_official_claude_marketplace(marketplace) {
        return done(
            LocalOutcome::Protected,
            "This plugin comes from Anthropic's official marketplace and is left alone.",
        );
    }
    if marketplace == MARKETPLACE_NAME {
        return done(
            LocalOutcome::Unsupported,
            "This plugin came with Scenery Teams, so it is not removed here; nothing was changed.",
        );
    }
    Ok(Target {
        key: key.to_string(),
        name: name.to_string(),
        marketplace: marketplace.to_string(),
    })
}

fn installed_file(home: &Path) -> PathBuf {
    home.join(".claude/plugins/installed_plugins.json")
}

fn settings_file(home: &Path) -> PathBuf {
    home.join(".claude/settings.json")
}

fn cache_root(home: &Path) -> PathBuf {
    home.join(".claude/plugins/cache")
}

fn plugin_cache(home: &Path, marketplace: &str, name: &str) -> PathBuf {
    cache_root(home).join(marketplace).join(name)
}

/// Is `p` inside (or at) `~/.claude/plugins/cache/<marketplace>/<name>`,
/// lexically and with every existing part resolved? Read-only.
fn cache_path_ok(home: &Path, marketplace: &str, name: &str, p: &Path) -> bool {
    let want = plugin_cache(home, marketplace, name);
    if !plain_absolute(p) || !p.starts_with(&want) || !inside(&cache_root(home), p) {
        return false;
    }
    match (
        scenery_core::path_key::canonical(&want),
        scenery_core::path_key::canonical(p),
    ) {
        (Ok(w), Ok(c)) => scenery_core::path_key::starts_with(&c, &w),
        // A path that does not exist (yet): its parent was checked by `inside`.
        (Ok(_), Err(_)) => !exists_no_follow(p),
        (Err(_), _) => !exists_no_follow(p),
    }
}

/// The text of a JSON file (`None` when absent or blank). A symlink or
/// non-UTF-8 file is an error.
fn text_of(path: &Path, label: &str) -> Result<Option<String>, String> {
    match read_text(path) {
        Ok(Some((_, t))) if !t.trim().is_empty() => Ok(Some(t)),
        Ok(_) => Ok(None),
        Err(e) => Err(e.message(label)),
    }
}

/// The value at `path` of the parsed text (`None` when absent).
fn member(text: &str, path: &[&str], label: &str) -> Result<Option<Value>, String> {
    let mut cur: Value =
        serde_json::from_str(text).map_err(|_| EditError::NotJson.message(label))?;
    for k in path {
        let Value::Object(mut m) = cur else {
            return Err(EditError::NotAnObject((*k).to_string()).message(label));
        };
        match m.remove(*k) {
            Some(v) => cur = v,
            None => return Ok(None),
        }
    }
    Ok(Some(cur))
}

/// What Remove found, read-only.
struct Plan {
    t: Target,
    entries: Value,
    file_version: Option<Value>,
    enabled: Option<Value>,
    caches: Vec<PathBuf>,
}

/// Every check Remove makes before it writes anything. Read-only.
fn plan(home: &Path, id: &str) -> Result<Plan, LocalResult> {
    let t = target(id)?;
    let fail = |m: String| {
        LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!("{} Nothing was changed.", mask(home, &m)),
        )
    };
    let leave = |m: &str| LocalResult::new(id, LocalOutcome::Unsupported, m);
    let not_installed = || {
        LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Claude Code has no installed plugin with this id; nothing was changed.",
        )
    };
    let installed = installed_file(home);
    let Some(text) = text_of(&installed, INSTALLED_LABEL).map_err(fail)? else {
        return Err(not_installed());
    };
    let path = ["plugins", t.key.as_str()];
    let Some(entries) = member(&text, &path, INSTALLED_LABEL).map_err(fail)? else {
        return Err(not_installed());
    };
    // The edit must be possible (no repeated key on the path, and so on).
    edit_text(
        &text,
        &MemberEdit::Remove {
            path: &path,
            drop_empty_parents: 0,
        },
    )
    .map_err(|e| fail(e.message(INSTALLED_LABEL)))?;
    let file_version = member(&text, &["version"], INSTALLED_LABEL).map_err(fail)?;
    let list = entries
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or_else(|| {
            fail(format!(
                "{INSTALLED_LABEL} does not list this plugin in the expected form."
            ))
        })?;
    if list
        .iter()
        .any(|e| e.get("scope").and_then(Value::as_str) != Some("user"))
    {
        return Err(leave(
            "Claude Code installed this plugin for a project too, so Scenery leaves it alone. Remove it in Claude Code; nothing was changed.",
        ));
    }
    let mut caches: Vec<PathBuf> = Vec::new();
    for e in list {
        let Some(p) = e.get("installPath").and_then(Value::as_str) else {
            return Err(leave(
                "Claude Code does not say where this plugin's files are, so Scenery leaves it alone; nothing was changed.",
            ));
        };
        let p = PathBuf::from(p);
        if !caches.contains(&p) {
            caches.push(p);
        }
    }
    for p in &caches {
        if !cache_path_ok(home, &t.marketplace, &t.name, p) {
            return Err(leave(
                "This plugin's files are not in Claude Code's plugin folder, so Scenery leaves them alone; nothing was changed.",
            ));
        }
        if !is_real_dir(p) {
            return Err(leave(
                "This plugin's files are missing or are a link, so Scenery leaves it alone; nothing was changed.",
            ));
        }
        if caches.iter().any(|o| o != p && o.starts_with(p)) {
            return Err(leave(
                "Claude Code lists this plugin's files in folders inside each other, so Scenery leaves it alone; nothing was changed.",
            ));
        }
    }
    // Another key whose files overlap these (the same folder, or one inside
    // the other): deleting them would break that plugin.
    let all = member(&text, &["plugins"], INSTALLED_LABEL).map_err(fail)?;
    let others = all
        .as_ref()
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(k, _)| **k != t.key)
        .flat_map(|(_, v)| v.as_array().cloned().unwrap_or_default())
        .filter_map(|e| {
            e.get("installPath")
                .and_then(Value::as_str)
                .map(PathBuf::from)
        });
    for o in others {
        if caches.iter().any(|p| o.starts_with(p) || p.starts_with(&o)) {
            return Err(leave(
                "Another Claude Code plugin uses the same files, so Scenery leaves them alone. Remove it in Claude Code; nothing was changed.",
            ));
        }
    }
    let settings = settings_file(home);
    let enabled = match text_of(&settings, SETTINGS_LABEL).map_err(fail)? {
        None => None,
        Some(st) => {
            let path = ["enabledPlugins", t.key.as_str()];
            edit_text(
                &st,
                &MemberEdit::Remove {
                    path: &path,
                    drop_empty_parents: 0,
                },
            )
            .map_err(|e| fail(e.message(SETTINGS_LABEL)))?;
            member(&st, &path, SETTINGS_LABEL).map_err(fail)?
        }
    };
    Ok(Plan {
        t,
        entries,
        file_version,
        enabled,
        caches,
    })
}

/// What [`remove`] would answer without a change, from the files alone (no
/// state is opened, nothing is written): `Some` is the final result (a
/// refusal or a failure); `None` means a removal will be attempted.
pub fn preflight(home: &Path, id: &str) -> Option<LocalResult> {
    plan(home, id).err()
}

/// Take the lock and settle what a crash left. `Err` is the final result.
fn open_locked(
    state: &AppState,
    home: &Path,
    id: &str,
    under_runner: bool,
) -> Result<(fs::File, Connection, Vec<Unsettled>), LocalResult> {
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, mask(home, &m));
    let lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => return Err(fail("Another Scenery command is running right now. Nothing was changed; try again in a moment.".into())),
        Err(e) => return Err(fail(format!("Could not take the Scenery lock: {e:#}. Nothing was changed."))),
    };
    if under_runner {
        recover_free_mode_conversions(state);
    } else {
        recover_interrupted(state);
    }
    let conn = Connection::open(&state.db_path).map_err(|e| {
        fail(format!(
            "Could not open Scenery's state: {e}. Nothing was changed."
        ))
    })?;
    let _ = recover_pending_locked(state.root_dir.as_std_path(), home, &conn);
    let _ = recover_ops(state, home, &conn, &OpHooks::real());
    let unsettled = settle_removing(state, home, &conn);
    Ok((lock, conn, unsettled))
}

/// Remove a Claude Code plugin (see the module docs). Free mode only.
pub fn remove(state: &AppState, home: &Path, id: &str) -> LocalResult {
    let (_lock, conn, unsettled) = match open_locked(state, home, id, false) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, mask(home, &m));
    if let Some(u) = unsettled
        .iter()
        .find(|u| id.strip_prefix("plugin:claude-code:") == Some(u.key.as_str()))
    {
        return fail(format!(
            "An earlier removal of this plugin could not be finished: {} Nothing new was changed.",
            u.why
        ));
    }
    let plan = match plan(home, id) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let turned_off = match local_state::get(&conn, id) {
        Ok(Some(r)) if r.kind == "plugin" && r.state == "off" => Some(TurnedOff {
            prev_value: r.prev_value,
            changed_at: r.changed_at,
        }),
        Ok(_) => None,
        Err(e) => {
            return fail(format!(
                "Could not read Scenery's records: {e:#}. Nothing was changed."
            ))
        }
    };
    let journal = RestoreJournal::for_state(state);
    let label = format!("{}@{}", plan.t.name, plan.t.marketplace);
    let mut cache = Vec::new();
    for p in &plan.caches {
        match back_up(&journal, &label, p) {
            Ok(b) => cache.push(CacheCopy {
                path: p.to_string_lossy().to_string(),
                backup: b.to_string_lossy().to_string(),
            }),
            Err(e) => {
                drop_all(&journal, &cache);
                return fail(format!(
                    "Could not keep a copy of the plugin's files ({e}). Nothing was changed."
                ));
            }
        }
    }
    let rec = Record {
        key: plan.t.key.clone(),
        name: plan.t.name.clone(),
        marketplace: plan.t.marketplace.clone(),
        entries: plan.entries,
        file_version: plan.file_version,
        enabled: plan.enabled.as_ref().map(Value::to_string),
        turned_off,
        cache,
    };
    let mut row = LocalItem {
        id: format!("{REMOVED_PLUGIN_PREFIX}{}:{}", plan.t.key, unique_token()),
        kind: REMOVED_PLUGIN_KIND.into(),
        slug: plan.t.name.clone(),
        state: REMOVING.into(),
        canonical_path: None,
        original_paths: rec.cache.iter().map(|c| c.path.clone()).collect(),
        prev_value: serde_json::to_string(&rec).ok(),
        changed_at: scenery_core::timefmt::now_rfc3339(),
    };
    if row.prev_value.is_none() || local_state::upsert(&conn, &row).is_err() {
        drop_all(&journal, &rec.cache);
        return fail("Could not record the plugin in the Archive. Nothing was changed.".into());
    }
    // Nothing was taken out: the plugin is exactly as it was, so the record
    // and the fresh backups go.
    let forget = || {
        let _ = local_state::delete(&conn, &row.id);
        drop_all(&journal, &rec.cache);
    };
    match take_out(home, &rec) {
        Ok((TakeOut::Done, _)) => {}
        Ok((TakeOut::InstalledAgain, false)) => {
            forget();
            return LocalResult::new(
                id,
                LocalOutcome::Changed,
                "Claude Code changed this plugin while Scenery was removing it. Nothing was changed; refresh and try again.",
            );
        }
        Ok((TakeOut::InstalledAgain, true)) => {
            row.state = REMOVED.into();
            if local_state::upsert(&conn, &row).is_ok() && rec.turned_off.is_some() {
                let _ = local_state::delete(&conn, id);
            }
            return LocalResult::new(
                id,
                LocalOutcome::Changed,
                "Claude Code installed this plugin again while Scenery was removing it. The new copy was left alone; the old one is in the Archive.",
            );
        }
        Err(e) if e.crashed => return fail(e.why),
        Err(e) if !e.changed => {
            forget();
            return fail(format!(
                "Could not remove it: {} Nothing was changed.",
                e.why
            ));
        }
        Err(e) => {
            // Put back what was taken out; the plugin is as it was.
            return match put_back(home, &conn, &rec, rec.enabled.as_deref(), false) {
                Ok(()) => {
                    forget();
                    fail(format!("Could not remove it: {} Nothing was changed.", e.why))
                }
                // The row stays `removing`: the next Scenery command finishes
                // the removal, and whole-Mac restore puts it back.
                Err(_) => fail(format!(
                    "Removing it stopped part-way: {} Scenery keeps a copy of everything and finishes the removal with the next Scenery command.",
                    e.why
                )),
            };
        }
    }
    row.state = REMOVED.into();
    if let Err(e) = local_state::upsert(&conn, &row) {
        // The plugin is out; a `removing` row is finished by the next command.
        tracing::warn!(error = %e, "plugin remove: the record could not be marked removed");
    } else if rec.turned_off.is_some() {
        let _ = local_state::delete(&conn, id);
    }
    LocalResult::new(
        id,
        LocalOutcome::Removed,
        "Removed from Claude Code and kept in the Archive. Restart Claude Code to finish.",
    )
}

/// Copy `p` to a brand-new backup folder, check it, journal it. On any
/// error the partial copy is removed and `p` is untouched.
fn back_up(journal: &RestoreJournal, label: &str, p: &Path) -> Result<PathBuf, String> {
    let dest = journal.new_backup_dest("removed-plugin", label);
    let dest = dest.as_std_path().to_path_buf();
    let cleanup = |d: &Path| {
        let _ = drop_backup_tree(journal, d);
    };
    let stats = match copy_tree(p, &dest) {
        Ok(s) => s,
        Err(e) => {
            cleanup(&dest);
            return Err(format!("{e:#}"));
        }
    };
    if !stats.skipped_special.is_empty() {
        cleanup(&dest);
        return Err("it holds a special file (a pipe or a socket) that cannot be copied".into());
    }
    sync_dir_modes(p, &dest);
    if !tree_equal(p, &dest, None, true) {
        cleanup(&dest);
        return Err("the copy did not match the original".into());
    }
    let entry = JournalEntry::new(
        JournalOp::FileDelete,
        JournalSource::Native,
        p.to_string_lossy().to_string(),
    )
    .with_slug(label)
    .with_backup_path(dest.to_string_lossy().to_string())
    .with_detail(serde_json::json!({
        "reason": "plugin_remove",
        "origin": ORIGIN_LOCAL_MANAGED,
    }));
    if let Err(e) = journal.append(entry) {
        cleanup(&dest);
        return Err(format!("the restore journal could not be written: {e:#}"));
    }
    Ok(dest)
}

fn drop_all(journal: &RestoreJournal, cache: &[CacheCopy]) {
    for c in cache {
        if let Err(e) = drop_backup(journal, Path::new(&c.backup)) {
            tracing::warn!(error = %e, "plugin remove: a backup could not be deleted");
        }
    }
}

/// How step 4 ended.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TakeOut {
    /// Everything of the recorded plugin is out of Claude Code.
    Done,
    /// Claude Code lists the key again with another value (the user
    /// installed it again): nothing of that install was touched.
    InstalledAgain,
}

/// Why step 4 stopped.
#[derive(Debug)]
struct Stopped {
    why: String,
    /// Something was already taken out.
    changed: bool,
    /// Tests only: the process "died" here; nothing is undone.
    crashed: bool,
}

/// Points where a test makes step 4 fail or "die".
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Fault {
    /// Die right after the settings edit.
    CrashAfterSettings,
    /// Fail right after the settings edit.
    FailAfterSettings,
    /// Fail right before the cache folders.
    FailBeforeCache,
    /// Claude Code installs the plugin again right before the cache folders.
    ReinstallBeforeCache,
    /// Fail right before the cache folders, with `settings.json` made
    /// unreadable (so the rollback fails too).
    FailBeforeCacheBreakingSettings,
}

#[cfg(test)]
thread_local! {
    pub(super) static FAULT: std::cell::Cell<Option<Fault>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn fault(f: Fault) -> bool {
    FAULT.with(|c| c.get() == Some(f))
}

/// The value Claude Code lists for `key` now. Read-only.
fn installed_now(home: &Path, key: &str) -> Result<Option<Value>, String> {
    match text_of(&installed_file(home), INSTALLED_LABEL)? {
        Some(t) => member(&t, &["plugins", key], INSTALLED_LABEL),
        None => Ok(None),
    }
}

/// Step 4: the settings member, the installed member, then the cache
/// folders. Idempotent: a value that is already gone counts as done, and a
/// setting that differs from the record is left alone. Nothing is touched
/// unless Claude Code lists the key with the recorded value or not at all:
/// a key installed again is the user's ([`TakeOut::InstalledAgain`]), and
/// the check is made again right before the cache folders. `Ok` carries
/// whether anything was taken out by this call.
fn take_out(home: &Path, rec: &Record) -> Result<(TakeOut, bool), Stopped> {
    let key = rec.key.as_str();
    let mut changed = false;
    let stop = |why: String, changed: bool| Stopped {
        why,
        changed,
        crashed: false,
    };
    match installed_now(home, key).map_err(|e| stop(e, false))? {
        Some(v) if v != rec.entries => return Ok((TakeOut::InstalledAgain, false)),
        _ => {}
    }
    let settings = settings_file(home);
    let wanted_enabled: Option<Value> = rec
        .enabled
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok());
    if let Some(st) = text_of(&settings, SETTINGS_LABEL).map_err(|e| stop(e, changed))? {
        let path = ["enabledPlugins", key];
        let cur = member(&st, &path, SETTINGS_LABEL).map_err(|e| stop(e, changed))?;
        if cur.is_some() && cur == wanted_enabled {
            edit_file(
                &settings,
                &MemberEdit::Remove {
                    path: &path,
                    drop_empty_parents: 0,
                },
                false,
                &|_| {},
            )
            .map_err(|e| stop(e.message(SETTINGS_LABEL), changed))?;
            changed = true;
        }
    }
    #[cfg(test)]
    {
        if fault(Fault::CrashAfterSettings) {
            return Err(Stopped {
                why: "simulated crash".into(),
                changed,
                crashed: true,
            });
        }
        if fault(Fault::FailAfterSettings) {
            return Err(stop("simulated failure.".into(), changed));
        }
    }
    let installed = installed_file(home);
    if let Some(it) = text_of(&installed, INSTALLED_LABEL).map_err(|e| stop(e, changed))? {
        let path = ["plugins", key];
        match member(&it, &path, INSTALLED_LABEL).map_err(|e| stop(e, changed))? {
            Some(v) if v == rec.entries => {
                edit_file(
                    &installed,
                    &MemberEdit::Remove {
                        path: &path,
                        drop_empty_parents: 0,
                    },
                    false,
                    &|_| {},
                )
                .map_err(|e| stop(e.message(INSTALLED_LABEL), changed))?;
                changed = true;
            }
            Some(_) => return Ok((TakeOut::InstalledAgain, changed)),
            None => {}
        }
    }
    #[cfg(test)]
    {
        if fault(Fault::FailBeforeCache) {
            return Err(stop("simulated failure.".into(), changed));
        }
        if fault(Fault::FailBeforeCacheBreakingSettings) {
            let _ = fs::write(&settings, "not json");
            return Err(stop("simulated failure.".into(), changed));
        }
        if fault(Fault::ReinstallBeforeCache) {
            let mut v: Value = serde_json::from_str(
                &fs::read_to_string(&installed).unwrap_or_else(|_| "{}".into()),
            )
            .unwrap_or_default();
            v["plugins"][key] = serde_json::json!([{"scope": "user", "installPath": rec.cache[0].path, "version": "again"}]);
            let _ = fs::write(&installed, v.to_string());
        }
    }
    for c in &rec.cache {
        let p = Path::new(&c.path);
        let b = Path::new(&c.backup);
        sweep_asides(p, b);
        if !exists_no_follow(p) {
            continue;
        }
        // Installed again since the entry came out: the folder is the new
        // install's now.
        if installed_now(home, key)
            .map_err(|e| stop(e, changed))?
            .is_some()
        {
            return Ok((TakeOut::InstalledAgain, changed));
        }
        if !cache_path_ok(home, &rec.marketplace, &rec.name, p) {
            return Err(stop(
                "a recorded plugin folder is outside Claude Code's plugin folder.".into(),
                changed,
            ));
        }
        remove_if_backed_up(home, p, b).map_err(|e| stop(e, changed))?;
        changed = true;
    }
    Ok((TakeOut::Done, changed))
}

/// Delete the folder at `p` only if it holds nothing but `backup`'s
/// content. It is first renamed beside itself (so nothing can write into it
/// between the check and the delete), checked there and moved back if it
/// holds anything else.
fn remove_if_backed_up(home: &Path, p: &Path, backup: &Path) -> Result<(), String> {
    let changed = || format!("{} changed while it was being removed.", tilde(home, p));
    if !is_real_dir(p) {
        return Err(changed());
    }
    let aside = aside_path(p, "removing").ok_or_else(changed)?;
    fs_retry::rename(p, &aside).map_err(|e| format!("Could not move {}: {e}.", tilde(home, p)))?;
    if !is_real_dir(&aside) || !is_subset(&aside, backup) {
        // Put it back where it was (nothing can have taken the path but a
        // new folder; then the moved one is left beside it, not lost).
        let _ = fs_retry::rename(&aside, p);
        return Err(changed());
    }
    remove_tree(&aside).map_err(|e| format!("Could not delete {}: {e}.", tilde(home, p)))
}

/// A fresh hidden name beside `p`: `.<name>.scenery-<what>-<token>`.
fn aside_path(p: &Path, what: &str) -> Option<PathBuf> {
    let name = p.file_name()?.to_string_lossy().to_string();
    Some(p.with_file_name(format!(".{name}.scenery-{what}-{}", unique_token())))
}

/// Remove what an interrupted delete left beside `p` (`.<name>.scenery-removing-*`),
/// only while it holds nothing but `backup`'s content.
fn sweep_asides(p: &Path, backup: &Path) {
    let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else {
        return;
    };
    let prefix = format!(".{}.scenery-removing-", name.to_string_lossy());
    if let Ok(rd) = fs::read_dir(parent) {
        for e in rd.flatten() {
            let ep = e.path();
            if e.file_name().to_string_lossy().starts_with(&prefix)
                && is_real_dir(&ep)
                && is_subset(&ep, backup)
            {
                let _ = remove_tree(&ep);
            }
        }
    }
}

/// A `removing` row whose removal could not be finished.
#[derive(Debug, Clone)]
struct Unsettled {
    key: String,
    id: String,
    why: String,
}

/// Finish every removal a crash left `removing`. Caller holds the lock. A
/// row whose removal cannot be finished stays `removing` and is returned; a
/// key installed again in the meantime is left alone and its row becomes
/// `removed` (the old copy stays in the Archive; Add back answers
/// `name_taken` while the new install is there).
fn settle_removing(state: &AppState, home: &Path, conn: &Connection) -> Vec<Unsettled> {
    let mut out = Vec::new();
    let Ok(rows) = local_state::list(conn) else {
        return out;
    };
    for mut row in rows
        .into_iter()
        .filter(|r| r.kind == REMOVED_PLUGIN_KIND && r.state == REMOVING)
    {
        let Some(rec) = parse_record(&row) else {
            continue;
        };
        if !record_ok(home, state.root_dir.as_std_path(), &rec) {
            continue;
        }
        if let Err(e) = take_out(home, &rec) {
            tracing::warn!(error = %mask(home, &e.why), "plugin remove: an interrupted removal could not be finished");
            out.push(Unsettled {
                key: rec.key.clone(),
                id: row.id.clone(),
                why: mask(home, &e.why),
            });
            continue;
        }
        row.state = REMOVED.into();
        if local_state::upsert(conn, &row).is_ok() && rec.turned_off.is_some() {
            let off_id = format!("plugin:claude-code:{}", rec.key);
            if let Ok(Some(r)) = local_state::get(conn, &off_id) {
                if r.kind == "plugin" && r.state == "off" {
                    let _ = local_state::delete(conn, &off_id);
                }
            }
        }
    }
    out
}

/// The record's paths are where they must be (rule D: a record is never
/// trusted). Read-only.
fn record_ok(home: &Path, root: &Path, rec: &Record) -> bool {
    let backups = root.join("restore-backups");
    validate_single_component("plugin name", &rec.name).is_ok()
        && validate_single_component("marketplace", &rec.marketplace).is_ok()
        && rec.key == format!("{}@{}", rec.name, rec.marketplace)
        && !is_official_claude_marketplace(&rec.marketplace)
        && !rec.cache.is_empty()
        && rec.cache.iter().all(|c| {
            cache_path_ok(home, &rec.marketplace, &rec.name, Path::new(&c.path))
                && inside(&backups, Path::new(&c.backup))
        })
}

/// Why `put_back` did not run.
enum NotBack {
    /// Something of the plugin's is in use again; nothing was changed.
    Taken(String),
    /// Nothing was changed, or (`partial`) a later run finishes it.
    Failed(String),
}

/// Put the plugin back (see the module docs). `enabled` is the JSON text of
/// the `enabledPlugins` value wanted (`None`: absent). `turned_off`: write
/// the turned-off row back too. Caller holds the lock.
fn put_back(
    home: &Path,
    conn: &Connection,
    rec: &Record,
    enabled: Option<&str>,
    turned_off: bool,
) -> Result<(), NotBack> {
    let key = rec.key.as_str();
    let failed = |m: String| NotBack::Failed(mask(home, &m));
    let name = &rec.name;
    // Checks first: nothing is written until every piece is known to be
    // free or already back.
    let installed = installed_file(home);
    let ipath = ["plugins", key];
    let installed_text = text_of(&installed, INSTALLED_LABEL).map_err(failed)?;
    let installed_now = match &installed_text {
        Some(t) => member(t, &ipath, INSTALLED_LABEL).map_err(failed)?,
        None => None,
    };
    match &installed_now {
        Some(v) if *v != rec.entries => {
            return Err(NotBack::Taken(format!(
                "Claude Code has a plugin named {name} installed again. Nothing was changed; remove that one first, then add this one back."
            )))
        }
        _ => {}
    }
    let mut to_copy: Vec<&CacheCopy> = Vec::new();
    for c in &rec.cache {
        let (p, b) = (Path::new(&c.path), Path::new(&c.backup));
        if !is_real_dir(b) {
            return Err(failed(format!(
                "Scenery's copy of the plugin's files is missing ({}).",
                tilde(home, b)
            )));
        }
        if !exists_no_follow(p) {
            to_copy.push(c);
        } else if tree_equal(p, b, None, true) {
            // Already back.
        } else if is_real_dir(p) && is_subset(p, b) {
            // What a cut-short removal left: only backed-up content.
            to_copy.push(c);
        } else {
            return Err(NotBack::Taken(format!(
                "{} is in use. Nothing was changed; move it away first, then add {name} back.",
                tilde(home, p)
            )));
        }
    }
    let wanted: Option<Value> = match enabled {
        None => None,
        Some(t) => Some(
            serde_json::from_str(t)
                .map_err(|_| failed("The recorded plugin setting is not usable.".into()))?,
        ),
    };
    let settings = settings_file(home);
    let spath = ["enabledPlugins", key];
    let settings_now = match text_of(&settings, SETTINGS_LABEL).map_err(failed)? {
        Some(t) => {
            // An `enabledPlugins` that is not an object cannot take the value.
            if wanted.is_some() {
                edit_text(
                    &t,
                    &MemberEdit::Remove {
                        path: &spath,
                        drop_empty_parents: 0,
                    },
                )
                .map_err(|e| failed(e.message(SETTINGS_LABEL)))?;
            }
            member(&t, &spath, SETTINGS_LABEL).map_err(failed)?
        }
        None => None,
    };
    if settings_now.is_some() && settings_now != wanted {
        return Err(NotBack::Taken(format!(
            "{SETTINGS_LABEL} has its own setting for {name} now. Nothing was changed."
        )));
    }
    let off_id = format!("plugin:claude-code:{key}");
    let off_row = if turned_off {
        let Some(off) = &rec.turned_off else {
            return Err(failed("The turned-off record is missing.".into()));
        };
        match local_state::get(conn, &off_id) {
            Ok(None) => Some(LocalItem {
                id: off_id.clone(),
                kind: "plugin".into(),
                slug: rec.name.clone(),
                state: "off".into(),
                canonical_path: None,
                original_paths: Vec::new(),
                prev_value: off.prev_value.clone(),
                changed_at: off.changed_at.clone(),
            }),
            Ok(Some(r)) if r.state == "off" && r.prev_value == off.prev_value => None,
            Ok(Some(_)) => {
                return Err(NotBack::Taken(format!(
                    "Scenery has another record for {name} now. Nothing was changed."
                )))
            }
            Err(e) => return Err(failed(format!("Could not read Scenery's records: {e:#}."))),
        }
    } else {
        None
    };

    // Now the writes, each one counted as done when the disk shows it.
    for c in to_copy {
        place_copy(Path::new(&c.backup), Path::new(&c.path))
            .map_err(|e| failed(format!("Could not put the plugin's files back: {e}")))?;
    }
    if installed_now.is_none() {
        let fresh = installed_text.is_none();
        edit_file(
            &installed,
            &MemberEdit::Insert {
                path: &ipath,
                value: &rec.entries,
            },
            true,
            &|_| {},
        )
        .map_err(|e| failed(e.message(INSTALLED_LABEL)))?;
        if let (true, Some(v)) = (fresh, &rec.file_version) {
            edit_file(
                &installed,
                &MemberEdit::Insert {
                    path: &["version"],
                    value: v,
                },
                true,
                &|_| {},
            )
            .map_err(|e| failed(e.message(INSTALLED_LABEL)))?;
        }
    }
    if let (Some(v), None) = (&wanted, &settings_now) {
        edit_file(
            &settings,
            &MemberEdit::Insert {
                path: &spath,
                value: v,
            },
            true,
            &|_| {},
        )
        .map_err(|e| failed(e.message(SETTINGS_LABEL)))?;
    }
    if let Some(row) = off_row {
        local_state::upsert(conn, &row)
            .map_err(|e| failed(format!("Could not write Scenery's record: {e:#}.")))?;
    }
    Ok(())
}

/// Copy `backup` to `dest` through a staging folder beside it, check it and
/// rename it into place. A partial folder at `dest` is replaced only after it
/// was moved aside and shown again to hold nothing but backed-up content.
fn place_copy(backup: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().ok_or("the plugin folder has no parent")?;
    let file = dest
        .file_name()
        .ok_or("the plugin folder has no name")?
        .to_string_lossy()
        .to_string();
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    // A staging folder a crash left behind.
    if let Ok(rd) = fs::read_dir(parent) {
        let prefix = format!(".{file}.scenery-restore-");
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = remove_tree(&e.path());
            }
        }
    }
    let staging = parent.join(format!(".{file}.scenery-restore-{}", unique_token()));
    let stats = copy_tree(backup, &staging).map_err(|e| {
        let _ = remove_tree(&staging);
        format!("{e:#}")
    })?;
    sync_dir_modes(backup, &staging);
    if !stats.skipped_special.is_empty() || !tree_equal(backup, &staging, None, true) {
        let _ = remove_tree(&staging);
        return Err("the copy did not match Scenery's backup".into());
    }
    if exists_no_follow(dest) {
        if let Err(e) = remove_if_backed_up(Path::new("/"), dest, backup) {
            let _ = remove_tree(&staging);
            return Err(e);
        }
    }
    fs_retry::rename(&staging, dest).map_err(|e| {
        let _ = remove_tree(&staging);
        e.to_string()
    })
}

/// One Archive entry: `(name, first backup)`, for a settled `removed` row
/// whose backups are all real folders inside `restore-backups/`. Read-only.
pub(super) fn archived(row: &LocalItem, root: &Path) -> Option<(String, PathBuf)> {
    if row.kind != REMOVED_PLUGIN_KIND || row.state != REMOVED {
        return None;
    }
    let rec = parse_record(row)?;
    let backups = root.join("restore-backups");
    if rec.cache.is_empty()
        || !rec.cache.iter().all(|c| {
            let b = Path::new(&c.backup);
            inside(&backups, b) && is_real_dir(b)
        })
    {
        return None;
    }
    Some((rec.name.clone(), PathBuf::from(&rec.cache[0].backup)))
}

/// Add back one removed plugin (`restore-one removed-plugin:…`).
pub fn restore_one(state: &AppState, home: &Path, id: &str, under_runner: bool) -> LocalResult {
    let (_lock, conn, unsettled) = match open_locked(state, home, id, under_runner) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Some(u) = unsettled.iter().find(|u| u.id == id) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!(
                "Removing this plugin stopped part-way and could not be finished yet: {} Nothing new was changed.",
                u.why
            ),
        );
    }
    let not_found = || {
        LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "This is not in the Archive (its backup may have been deleted); nothing was changed.",
        )
    };
    let root = state.root_dir.as_std_path();
    let row = match local_state::get(&conn, id) {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(e) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                mask(
                    home,
                    &format!("Could not read Scenery's records: {e:#}. Nothing was changed."),
                ),
            )
        }
    };
    let (Some(_), Some(rec)) = (archived(&row, root), parse_record(&row)) else {
        return not_found();
    };
    if !record_ok(home, root, &rec) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            "The saved record of this plugin is not usable, so nothing was changed.",
        );
    }
    match put_back(
        home,
        &conn,
        &rec,
        rec.enabled.as_deref(),
        rec.turned_off.is_some(),
    ) {
        Ok(()) => {}
        Err(NotBack::Taken(why)) => return LocalResult::new(id, LocalOutcome::NameTaken, why),
        Err(NotBack::Failed(why)) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                format!("Not added back: {why} It is still in the Archive; nothing was lost."),
            )
        }
    }
    if let Err(e) = local_state::delete(&conn, id) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!(
                "It is back in Claude Code, but Scenery's record of it could not be deleted ({e:#}); add it back again to finish."
            ),
        );
    }
    drop_all(&RestoreJournal::for_state(state), &rec.cache);
    LocalResult::new(
        id,
        LocalOutcome::Restored,
        "Added back to Claude Code. Restart Claude Code to use it.",
    )
}

/// Whole-Mac restore of one removed plugin row (`removing` or `removed`):
/// back with the setting it had before Scenery, no turned-off row. The row
/// is deleted when it is back; its backups are left for the purge (the row
/// names them). When something of the plugin's is in use again (the user
/// installed it again, another folder at its path, its own setting), what
/// is live is left as it is and Scenery's copy goes to
/// `~/Scenery-restored/<name>-plugin[-N]` (its folders plus
/// `claude-code-entry.json`, the entry and setting it had), listed in
/// `set_aside`; the row goes only once that copy is in place. Caller holds
/// the lock.
pub(super) fn restore_for_whole_mac(
    home: &Path,
    root: &Path,
    conn: &Connection,
    row: &LocalItem,
    set_aside: &mut Vec<String>,
) -> LocalResult {
    let failed = |m: String| LocalResult::new(&row.id, LocalOutcome::Failed, m);
    let Some(rec) = parse_record(row) else {
        return failed(
            "Not restored: the saved record of this plugin is not usable; it was left as it is, with its backups."
                .into(),
        );
    };
    if !record_ok(home, root, &rec) {
        return failed(
            "Not restored: the saved record of this plugin is not usable; it was left as it is, with its backups."
                .into(),
        );
    }
    let before = match &rec.turned_off {
        Some(off) => match off.prev_value.as_deref() {
            None | Some(ABSENT) => None,
            Some(v) => Some(v.to_string()),
        },
        None => rec.enabled.clone(),
    };
    let kept = || tilde(home, Path::new(&rec.cache[0].backup));
    let message = match put_back(home, conn, &rec, before.as_deref(), false) {
        Ok(()) => "Put back in Claude Code.".to_string(),
        Err(NotBack::Taken(why)) => match keep_copy(home, &rec, before.as_deref()) {
            Ok(dir) => {
                let shown = tilde(home, &dir);
                set_aside.push(shown.clone());
                format!(
                    "Claude Code has this plugin again, so that copy was left as it is. Scenery's copy is kept at {shown}. ({why})"
                )
            }
            Err(e) => {
                return failed(format!(
                    "Not restored: {why} Scenery's copy could not be kept in ~/Scenery-restored ({}); the plugin's files are kept at {}.",
                    mask(home, &e),
                    kept()
                ))
            }
        },
        Err(NotBack::Failed(why)) => {
            return failed(format!(
                "Not restored: {why} The plugin's files are kept at {}.",
                kept()
            ))
        }
    };
    if let Err(e) = local_state::delete(conn, &row.id) {
        return failed(format!(
            "{message} Scenery's record of it could not be deleted ({e:#}); run restore again."
        ));
    }
    LocalResult::new(&row.id, LocalOutcome::Restored, message)
}

/// Copy the plugin's backups and its recorded entry into a fresh
/// `~/Scenery-restored/<name>-plugin[-N]` folder, each copy checked. On any
/// error the new folder is removed again and nothing else changes.
fn keep_copy(home: &Path, rec: &Record, enabled: Option<&str>) -> Result<PathBuf, String> {
    let dir =
        claim_restored(home, &format!("{}-plugin", rec.name)).map_err(|e| format!("{e:#}"))?;
    let undo = |e: String| {
        let _ = remove_tree(&dir);
        e
    };
    for (i, c) in rec.cache.iter().enumerate() {
        let b = Path::new(&c.backup);
        let base = Path::new(&c.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "files".into());
        let name = if rec.cache.len() == 1 {
            base
        } else {
            format!("{}-{base}", i + 1)
        };
        let dest = dir.join(name);
        let stats = copy_tree(b, &dest).map_err(|e| undo(format!("{e:#}")))?;
        sync_dir_modes(b, &dest);
        if !stats.skipped_special.is_empty() || !tree_equal(b, &dest, None, true) {
            return Err(undo("the copy did not match Scenery's backup".into()));
        }
    }
    let entry = serde_json::json!({
        "key": rec.key,
        "installed_plugins": rec.entries,
        "enabledPlugins": enabled.and_then(|t| serde_json::from_str::<Value>(t).ok()),
    });
    let text = serde_json::to_string_pretty(&entry).map_err(|e| undo(e.to_string()))?;
    scenery_core::atomic_file::write_atomic(
        &dir.join("claude-code-entry.json"),
        text.as_bytes(),
        Some(0o600),
    )
    .map_err(|e| undo(e.to_string()))?;
    Ok(dir)
}

// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
#[path = "claude_plugin_remove_tests.rs"]
mod tests;
