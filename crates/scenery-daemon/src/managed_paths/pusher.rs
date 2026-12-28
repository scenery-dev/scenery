//! F2 managed-paths pusher — writes Scenery-managed items into clients'
//! native directories on install and removes them on deactivate.
//!
//! # What it writes
//!
//! | Item   | Destination                                           |
//! |--------|-------------------------------------------------------|
//! | Skill  | `~/.agents/skills/<slug>/` + `.scenery-managed.json` marker, linked at `~/.claude/skills/<slug>` for Claude Code |
//! | MCP    | Entry in `~/.claude.json` `mcpServers` block           |
//!
//! Plugin pushes are handled by `managed_paths::plugin_marketplace`
//! (`install_plugin_bundle` / `uninstall_plugin_bundle`), not by this module.
//!
//! # Atomicity
//!
//! All writes use temp-file + atomic rename so Claude Code never sees a partial
//! write.  `~/.claude.json` additionally uses an exclusive file lock via `fs2`
//! so concurrent daemon pushes (e.g. 5 MCP installs arriving simultaneously)
//! cannot corrupt the JSON.
//!
//! # Env-var gate
//!
//! All public methods return `Ok(())` immediately when
//! `SCENERY_DISABLE_FILESYSTEM_RECONCILER` is set in the environment.
//! Callers do not need to guard this themselves.
//!
//! # Error policy
//!
//! `push_*` failures are non-fatal to the install flow: callers log WARN and
//! continue.  `remove_*` failures are also non-fatal.

use super::marker::{
    insert_db_marker, is_already_marked, marker_provenance, set_marker_provenance,
    update_db_marker_installation_id, write_file_marker_with, ManagedPathMarker, Provenance,
    ORIGIN_AUTO_MANAGED,
};
use anyhow::{Context, Result};
use fs2::FileExt;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use scenery_core::atomic_file;
use scenery_core::fs_retry;
use scenery_core::pack::TreeFile;
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::state::AppState;
use scenery_mcp::ownership;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tracing::{debug, info, warn};

// ── Env-var gate ──────────────────────────────────────────────────────────────

/// Return `true` when the filesystem reconciler is disabled.
pub(crate) fn reconciler_disabled() -> bool {
    std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_some()
}

// ── Push outcome / refusal types ──────────────────────────────────────────────

/// What a successful `push_skill` did beyond writing the canonical dir.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    /// The `~/.claude/skills/<slug>` link could not be created (typically a
    /// real, unmarked directory sits there). The canonical copy is live.
    pub link_refused: Option<PathBuf>,
}

/// `push_skill` refused to overwrite content at `path` that Scenery does not
/// own. Typed so callers can downcast and report the colliding path.
#[derive(Debug)]
pub struct CollisionRefused {
    pub path: PathBuf,
    pub what: &'static str,
    pub slug: String,
}

impl std::fmt::Display for CollisionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pusher: refusing to replace the {} at {} — not Scenery-managed. \
             Slug '{}' collides with user content in the shared ~/.agents/skills root.",
            self.what,
            self.path.display(),
            self.slug
        )
    }
}

impl std::error::Error for CollisionRefused {}

/// `push_skill` refused to overwrite a managed dir whose live tree differs from
/// its marker baseline: the user's edit is not uploaded yet (plan 4.5.1).
#[derive(Debug)]
pub struct DirtyLocalEdit {
    pub path: PathBuf,
}

impl std::fmt::Display for DirtyLocalEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pusher: not overwriting {}: it has local edits that are not uploaded yet",
            self.path.display()
        )
    }
}

impl std::error::Error for DirtyLocalEdit {}

/// An install refused because the folder at its path is held: it holds an
/// online-only file (an earlier removal had to leave it in place, or the user
/// put the file there). Nothing is written into it and the install fails
/// (state `error`). The runner keeps no memory of it and never runs it again
/// by itself: the user installs the tool again from the portal.
#[derive(Debug, Clone)]
pub struct HeldFolderAtPath {
    pub path: PathBuf,
}

impl std::fmt::Display for HeldFolderAtPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pusher: not installing into {}: an older copy left there holds an online-only file and could not be removed",
            self.path.display()
        )
    }
}

impl std::error::Error for HeldFolderAtPath {}

/// The skill row the state DB finds for `dir` is this skill's: written at a
/// path whose last name is exactly `slug`, or, when it was written under
/// another spelling of the name, a row of the SAME skill (decision 23.2:
/// ownership goes by the skill, not its spelling). The same skill is the
/// same installation (the row's `installation_id` is `installation_id` or
/// the installation `installed_skills` records for `slug`), or the same
/// registry id (the one `skill_local_names` maps the row's folder name to,
/// or the row's recorded `skill_id`, equals the one `slug` is known by). On
/// a file system that ignores case the row lookup also finds a row of
/// another skill (`MySkill`, the user's own skill Scenery manages): that row
/// is not this skill's.
fn row_is_this_skill(
    conn: &Connection,
    dir: &Path,
    slug: &str,
    installation_id: Option<&str>,
) -> bool {
    let Ok(Some(row)) = super::marker::tracked_marker_for_path(conn, "skill", dir) else {
        return false;
    };
    let row_name = Path::new(&row.path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    if row_name.as_deref() == Some(slug) {
        return true;
    }
    let installs = installation_ids_for(conn, slug, installation_id);
    if row
        .installation_id
        .as_deref()
        .is_some_and(|i| !i.trim().is_empty() && installs.iter().any(|x| x == i))
    {
        return true;
    }
    let wanted = registry_key(conn, slug);
    let prov = super::marker::marker_provenance(conn, &row.path);
    prov.skill_id.as_deref() == Some(wanted.as_str())
        || row_name.is_some_and(|n| registry_key(conn, &n) == wanted)
}

/// The installations this skill is known by here: the one given, and the
/// one its `installed_skills` row records.
fn installation_ids_for(conn: &Connection, slug: &str, given: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = given
        .filter(|i| !i.trim().is_empty())
        .map(str::to_string)
        .into_iter()
        .collect();
    if let Ok(Some(i)) = conn
        .query_row(
            "SELECT installation_id FROM installed_skills WHERE skill_id = ?1",
            [slug],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    {
        if !i.trim().is_empty() {
            out.push(i);
        }
    }
    out
}

/// The registry id local folder `local` is known by (`skill_local_names`),
/// else the name itself: `reconciler::registry_key_for` on a connection.
fn registry_key(conn: &Connection, local: &str) -> String {
    conn.query_row(
        "SELECT registry_id FROM skill_local_names WHERE local_slug = ?1 \
         ORDER BY registry_id LIMIT 1",
        [local],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or_else(|| local.to_string())
}

/// [`HeldFolderAtPath`] when `dir` holds a special entry (an online-only
/// file or another reparse point that is not a link). A tree that cannot be
/// read through is refused too, as an ordinary error: nothing is known to be
/// online-only there, so the install's usual failure is reported.
fn refuse_special_entry(dir: &Path) -> Result<()> {
    match super::reparse_hold::held_entry(dir) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(anyhow::Error::new(HeldFolderAtPath {
            path: dir.to_path_buf(),
        })),
        Err(e) => Err(anyhow::Error::new(e).context(format!(
            "pusher: {} could not be read through, so nothing is written into it",
            dir.display()
        ))),
    }
}

/// An install refused because a folder or link that is not Scenery's own
/// for this install sits where it would write, under a name that differs
/// from the slug only in capital letters (`MySkill` for `myskill`). On a
/// file system that ignores case (Windows, macOS by default) both names open
/// the same entry, so writing `slug` would take the user's folder: the
/// user's folder wins, nothing is written, and the install fails (state
/// `error`) with [`Self`]'s text. Decided by what the file system holds at
/// run time (`path_key::case_variant`), never by the platform: on a
/// case-sensitive volume the two names are different entries and no
/// refusal happens.
#[derive(Debug, Clone)]
pub struct NameCaseCollision {
    pub slug: String,
    /// The entry's real name, as the user chose it (shown as is).
    pub existing: String,
    /// The folder that holds it (shown with the home as `~`).
    pub root: PathBuf,
}

impl NameCaseCollision {
    /// The sentence for a given root text (already masked).
    pub(crate) fn sentence(slug: &str, existing: &str, masked_root: &str) -> String {
        format!(
            "A folder named {existing} is already in {masked_root} and differs from {slug} only in capital letters. Scenery left it alone; rename it to install {slug}."
        )
    }
}

impl std::fmt::Display for NameCaseCollision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let root = scenery_core::path_mask::mask_user_paths(&self.root.to_string_lossy());
        f.write_str(&Self::sentence(&self.slug, &self.existing, &root))
    }
}

impl std::error::Error for NameCaseCollision {}

/// A removal still owed at the skill's path was being finished and the
/// skill-removal lock stayed busy: nothing was written, and the install
/// fails so that its ordinary retry runs.
#[derive(Debug, Clone)]
pub struct RemovalBusy {
    pub path: PathBuf,
}

impl std::fmt::Display for RemovalBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pusher: a removal at {} is being finished; nothing was written, the install is retried",
            self.path.display()
        )
    }
}

impl std::error::Error for RemovalBusy {}

/// A write or delete aimed at a directory whose marker row is `local_managed`:
/// free mode owns it until the hand-over to sync, so the paid paths (catalog
/// install, revoke, heal, user uninstall) leave it exactly as it is.
#[derive(Debug)]
pub struct FreeModeSkill {
    pub path: PathBuf,
}

impl std::fmt::Display for FreeModeSkill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("managed in free mode; Scenery syncs it shortly")
    }
}

impl std::error::Error for FreeModeSkill {}

/// A push of registry content refused because the folder is the user's own
/// tree, handed over from free mode (a `synced` row): the registry's
/// compiled `SKILL.md` is never written over it. Only the rollback put-back
/// of the user's own registered source writes there.
#[derive(Debug, Clone)]
pub struct HandedOverSkill {
    pub path: PathBuf,
}

impl std::fmt::Display for HandedOverSkill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the user's own skill (handed over from free mode); registry content is not written over it")
    }
}

impl std::error::Error for HandedOverSkill {}

/// The free-mode record of a slug could not be read, or its command lock
/// stayed busy: nothing was written, and the install is retried.
#[derive(Debug, Clone)]
pub struct FreeModeBusy {
    pub path: PathBuf,
}

impl std::fmt::Display for FreeModeBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scenery's free-mode record of this skill is busy; nothing was written, the install is retried")
    }
}

impl std::error::Error for FreeModeBusy {}

#[cfg(test)]
static BEFORE_WRITE_HOOK: std::sync::Mutex<Option<fn(&Path)>> = std::sync::Mutex::new(None);

/// Tests only: pretend the process died at a named point of
/// `remove_skill_inner` (`after_backup`, `after_delete`, `after_row_clear`):
/// the hook (given the slug and the point) returns `true` to stop there with an error, undoing nothing.
#[cfg(test)]
type RemoveCrashHook = fn(&str, &str) -> bool;
#[cfg(test)]
static REMOVE_CRASH: std::sync::Mutex<Option<RemoveCrashHook>> = std::sync::Mutex::new(None);

#[cfg(all(test, unix))]
pub(crate) fn set_remove_crash_hook(hook: Option<fn(&str, &str) -> bool>) {
    *REMOVE_CRASH.lock().unwrap_or_else(|e| e.into_inner()) = hook;
}

/// Tests only: run code at a named point (`before_lock`) of
/// `remove_skill_inner`, to interleave another command deterministically.
#[cfg(test)]
type RemovePauseHook = fn(&str, &str);
#[cfg(test)]
static REMOVE_PAUSE: std::sync::Mutex<Option<RemovePauseHook>> = std::sync::Mutex::new(None);

#[cfg(all(test, unix))]
pub(crate) fn set_remove_pause_hook(hook: Option<fn(&str, &str)>) {
    *REMOVE_PAUSE.lock().unwrap_or_else(|e| e.into_inner()) = hook;
}

fn pause_point(_slug: &str, _name: &str) {
    #[cfg(test)]
    {
        let hook = *REMOVE_PAUSE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = hook {
            h(_slug, _name);
        }
    }
}

fn crash_point(_slug: &str, _name: &str) -> Result<()> {
    #[cfg(test)]
    if REMOVE_CRASH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|h| h(_slug, _name))
    {
        anyhow::bail!("simulated crash at {_name}");
    }
    Ok(())
}

/// Tests only: run `hook` with the state DB path right before a push writes
/// into the tree.
#[cfg(all(test, unix))]
pub(crate) fn set_before_write_hook(hook: Option<fn(&Path)>) {
    *BEFORE_WRITE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = hook;
}

/// How long a push waits for the free-mode command lock before it fails in
/// the retried way.
const GATE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

// ── ManagedPathsPusher ────────────────────────────────────────────────────────

/// What one orphan sweep did. The two lists are disjoint: a slug whose config
/// entry was removed is only in `entries_removed`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OrphanSweep {
    /// Slugs whose Scenery-written `mcpServers` entry was removed.
    pub entries_removed: Vec<String>,
    /// Slugs whose stale marker row was dropped while the config entry was
    /// left alone (already gone, or the user has since replaced it).
    pub markers_dropped: Vec<String>,
}

/// Pushes Scenery-managed items into Claude Code's native directories.
///
/// Cheaply cloneable — the only fields are two paths.
#[derive(Clone)]
pub struct ManagedPathsPusher {
    db_path: camino::Utf8PathBuf,
    root_dir: camino::Utf8PathBuf,
}

/// Does the live tree of an auto-managed own skill differ from what Scenery
/// last wrote (the registry-installed copy of the version the user uploaded)?
/// Fail-safe: an unreadable tree or a missing conversion-time hash counts as
/// edited, so the caller backs up rather than deleting.
pub(crate) fn own_tree_has_unuploaded_edits(skill_dir: &Path, prov: &Provenance) -> bool {
    match (
        scenery_core::skill_tree::survey(skill_dir).map(|s| s.tree_hash),
        &prov.tree_hash,
    ) {
        (Ok(cur), Some(written)) => &cur != written,
        _ => true,
    }
}

/// Which removal `remove_skill_inner` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Removal {
    /// User uninstall: a failed edit backup stops it.
    User,
    /// IT revoke, archive or purge: the kill switch wins over the backup.
    Revoke,
    /// The daemon pass finishing an IT removal of a turned-off own skill:
    /// user-removal safety, and only if still due under the lock.
    PendingTurnedOff,
}

/// The revoke's error when the turned-off state could not be read: the
/// ordinary teardown ran, a parked copy (if any) is left for the daemon pass.
fn unread_after_teardown(slug: &str, e: anyhow::Error) -> anyhow::Error {
    e.context(format!(
        "pusher: could not read whether skill {slug} is turned off; anything in a client \
         folder was removed, a turned-off copy (if any) stays parked where no client reads it \
         and is removed by the daemon once the database reads again"
    ))
}

/// An error that shows nothing is at the path: only `NotFound`, or
/// `NotADirectory` (a file where a folder on the way should be). Any other
/// error (no permission, I/O) shows nothing.
fn is_absent(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// See [`ManagedPathsPusher::client_entry_verdict`].
enum ClientEntry {
    Ours,
    UsersCaseVariant,
    Unprovable,
}

/// Result of a skill teardown.
#[derive(Debug, Default, Clone)]
pub struct RemoveOutcome {
    /// Something (link, directory or row) was actually removed.
    pub removed: bool,
    /// Revoke only: the safety backup failed and the skill was removed anyway.
    pub backup_failure: Option<String>,
    /// The own auto-managed skill this teardown removed (or tried to), read
    /// under the removal lock before anything was deleted. `None` for any
    /// other skill.
    pub own: Option<OwnRemoved>,
    /// What sits at the skill's path is not provably Scenery's (the user put
    /// it there), so it was left as it is; only Scenery's own links and the
    /// marker row went.
    pub left_in_place: Option<PathBuf>,
    /// The removal could not finish: the folder holds a special file (such
    /// as an online-only file) and could not be moved whole, so it is still
    /// where it was (its marker row is kept; it is retried quietly). The
    /// caller reports this as an incomplete removal, never as done.
    pub incomplete: Option<Incomplete>,
    /// A client skills folder (`~/.claude/skills`, Antigravity's) could not
    /// be listed, and the entry at this path in it could not be proven
    /// Scenery's by the exact-path proofs, so it was left as it is (local
    /// only, never uploaded). The caller tells IT once
    /// ([`tell_it_unreadable`]); the rest of the removal ran as usual.
    pub unreadable: Option<PathBuf>,
}

/// `skill_removal_incomplete`'s reason for an entry left in a client skills
/// folder that could not be listed.
pub const REASON_UNREADABLE: &str = "unreadable_client_folder";

fn unreadable_key(path: &Path) -> String {
    format!(
        "removal_unreadable:{}",
        scenery_core::path_key::stored(path)
    )
}

fn unreadable_audit(event_type: &str, skill_id: &str) -> scenery_core::audit::AuditEvent {
    scenery_core::audit::AuditEvent {
        event_type: event_type.to_string(),
        payload: serde_json::json!({ "skill_id": skill_id, "reason": REASON_UNREADABLE }),
    }
}

/// Tell IT, once per entry left, that the removal of `skill_id` left an
/// entry at `path` in a client skills folder it could not list:
/// `skill_removal_incomplete` `{skill_id, reason: "unreadable_client_folder"}`
/// (no path, user or host name) is queued in the durable audit queue in the
/// SAME transaction as the `sync_state` record of it, so a failure leaves
/// neither and a redelivered revoke neither loses nor repeats it. A later
/// removal that clears the path sends `skill_removal_completed` once
/// ([`clear_unreadable`]). `true` when it was queued now.
pub(crate) fn tell_it_unreadable(db: &Path, path: &Path, skill_id: &str) -> bool {
    let done = Connection::open(db).and_then(|mut conn| {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let told: Option<String> = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                [unreadable_key(path)],
                |r| r.get(0),
            )
            .optional()?;
        if told.is_some() {
            return Ok(false);
        }
        scenery_core::audit::insert_audit_event(
            &tx,
            &unreadable_audit("skill_removal_incomplete", skill_id),
        )
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)",
            rusqlite::params![unreadable_key(path), skill_id],
        )?;
        tx.commit()?;
        Ok(true)
    });
    match done {
        Ok(told) => told,
        Err(e) => {
            warn!(skill_id, error = %e, "could not queue the report of an incomplete removal; retried by the next removal");
            false
        }
    }
}

/// A removal found nothing left at `path`: forget the record of an entry
/// [`tell_it_unreadable`] reported there, and send
/// `skill_removal_completed` for it in the same transaction.
fn clear_unreadable(db: &Path, path: &Path) {
    let _ = Connection::open(db).and_then(|mut conn| {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let told: Option<String> = tx
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                [unreadable_key(path)],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = told else {
            return Ok(());
        };
        scenery_core::audit::insert_audit_event(
            &tx,
            &unreadable_audit("skill_removal_completed", &id),
        )
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        tx.execute(
            "DELETE FROM sync_state WHERE key = ?1",
            [unreadable_key(path)],
        )?;
        tx.commit()
    });
}

/// Why a removal is incomplete, and whether this is news.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incomplete {
    /// `held_reparse_point`.
    pub reason: &'static str,
    /// It entered this state on this removal (the log warns once). Whether
    /// IT is told is the hold record's own `it_told`, not this.
    pub newly: bool,
    /// The folder left in place (local only, never uploaded).
    pub path: PathBuf,
    /// The name its backup folder takes.
    pub slug: String,
}

/// What a teardown found out about an own skill under the removal lock.
#[derive(Debug, Clone)]
pub struct OwnRemoved {
    pub prov: Provenance,
    /// The marker row's installation id (empty counts as none).
    pub installation_id: Option<String>,
    /// The tree held edits that were not uploaded.
    pub local_edits: bool,
}

impl ManagedPathsPusher {
    /// Construct a pusher from the daemon's `AppState`.
    pub fn new(state: &AppState) -> Self {
        Self {
            db_path: state.db_path.clone(),
            root_dir: state.root_dir.clone(),
        }
    }

    /// Restore-journal handle rooted at this pusher's data dir.
    ///
    /// F2 pushes always append with `backup_path = None`: the pushed
    /// artifact only ever worked because Scenery put it there
    /// (`source = managed` / `brokered`), so uninstall removes it outright
    /// rather than restoring from a backup — see `JournalSource`.
    fn journal(&self) -> RestoreJournal {
        RestoreJournal::new(self.root_dir.clone())
    }

    /// Append a restore-journal entry for a completed push, logging (not
    /// propagating) any failure — the push itself already succeeded and
    /// must not be rolled back just because the ledger write failed.
    fn journal_push(&self, entry: JournalEntry) {
        if let Err(e) = self.journal().append(entry) {
            tracing::warn!(error = %e, "pusher: failed to append restore-journal entry (non-fatal)");
        }
    }

    // ── Skill ─────────────────────────────────────────────────────────────────

    /// Write a skill into `~/.agents/skills/<slug>/` (the canonical, real
    /// directory) and link it at `~/.claude/skills/<slug>` for Claude Code,
    /// which does not read `~/.agents/skills` natively.
    ///
    /// `skill_md_bytes` is the raw SKILL.md content.
    /// `referenced_files` is a slice of `(relative_path, bytes)` pairs for any
    /// additional files that belong alongside SKILL.md (prompts/, etc.).
    ///
    /// The function:
    /// 1. Creates the target directory.
    /// 2. Writes SKILL.md + referenced files atomically (temp → rename per file).
    /// 3. Writes a `.scenery-managed.json` marker into the directory.
    /// 4. Upserts the `managed_path_markers` SQLite row.
    pub fn push_skill(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_md_bytes: &[u8],
        referenced_files: &[(String, Vec<u8>)],
    ) -> Result<PushOutcome> {
        self.push_skill_inner(
            slug,
            installation_id,
            skill_md_bytes,
            &as_plain_files(referenced_files),
            false,
            false,
        )
    }

    /// Like [`push_skill`](Self::push_skill), but an unmarked real directory
    /// at the canonical path is converted to managed in place instead of
    /// refused. ONLY for the adopt flow, when the adopted `source_path` is
    /// that canonical directory (the user's own copy, which they just asked
    /// Scenery to take over). The original is backed up through the restore
    /// journal before being replaced; if the backup fails nothing is touched.
    /// A foreign symlink at the path is still refused.
    pub fn push_skill_adopting_in_place(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_md_bytes: &[u8],
        referenced_files: &[(String, Vec<u8>)],
    ) -> Result<PushOutcome> {
        self.push_skill_inner(
            slug,
            installation_id,
            skill_md_bytes,
            &as_plain_files(referenced_files),
            true,
            false,
        )
    }

    /// [`push_skill`](Self::push_skill) / [`push_skill_adopting_in_place`]
    /// (selected by `adopt_in_place`) for a tree read with
    /// [`scenery_core::pack::collect_tree_files`], which keeps each file's
    /// executable bit. Every install path that has a real skill tree on disk
    /// (registry install, adopt, heal) goes through here so `scripts/` stay
    /// runnable.
    pub fn push_skill_files(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_md_bytes: &[u8],
        files: &[TreeFile],
        adopt_in_place: bool,
    ) -> Result<PushOutcome> {
        let borrowed: Vec<(&str, &[u8], bool)> = files
            .iter()
            .map(|f| (f.rel.as_str(), f.bytes.as_slice(), f.executable))
            .collect();
        self.push_skill_inner(
            slug,
            installation_id,
            skill_md_bytes,
            &borrowed,
            adopt_in_place,
            false,
        )
    }

    /// True iff the state DB vouches for `dir` (see `marker::db_owns_path`).
    fn owns_path(&self, dir: &Path) -> bool {
        Connection::open(&self.db_path)
            .map(|c| super::marker::db_owns_path(&c, "skill", dir))
            .unwrap_or(false)
    }

    /// True iff what is at `dir` now is provably Scenery's own folder (see
    /// `marker::proves_own_dir`), the gate for deleting it, and the row that
    /// proves it is this skill's ([`row_is_this_skill`]: this spelling, or
    /// the same skill under another spelling). On a file system that ignores
    /// case the row lookup also finds another skill's row (`MySkill`, the
    /// user's own skill Scenery manages); that row is not this skill's.
    fn proves_own_dir_for(&self, dir: &Path, slug: &str, installation_id: Option<&str>) -> bool {
        Connection::open(&self.db_path)
            .map(|c| {
                super::marker::proves_own_dir(&c, dir)
                    && row_is_this_skill(&c, dir, slug, installation_id)
            })
            .unwrap_or(false)
    }

    /// [`Self::owns_path`] with the same rule.
    fn owns_path_for(&self, dir: &Path, slug: &str, installation_id: Option<&str>) -> bool {
        Connection::open(&self.db_path)
            .map(|c| {
                super::marker::db_owns_path(&c, "skill", dir)
                    && row_is_this_skill(&c, dir, slug, installation_id)
            })
            .unwrap_or(false)
    }

    /// The install of `slug` meets Scenery's own folder of the SAME skill
    /// under another spelling (IT renamed `myskill` to `MySkill`): the push
    /// keeps writing into that folder (on a file system that ignores case
    /// both spellings open it; its name on disk is not changed), and its
    /// marker row (path and slug) and any recorded link copy are moved to
    /// the new spelling first, so the push, drift and a later removal under
    /// either spelling all find it. Nothing happens for another skill's
    /// folder: [`Self::refuse_case_collisions`] has refused that already.
    fn follow_case_rename(
        &self,
        skills_root: &Path,
        slug: &str,
        installation_id: Option<&str>,
    ) -> Result<()> {
        // The push's gate listed this folder a moment ago; a listing that
        // fails now is that gate's error, so there is nothing to follow.
        let Ok(Some(existing)) = scenery_core::path_key::case_variant(skills_root, slug) else {
            return Ok(());
        };
        let old_dir = skills_root.join(&existing);
        let new_dir = skills_root.join(slug);
        let old_key = scenery_core::path_key::stored(&old_dir);
        let new_key = scenery_core::path_key::stored(&new_dir);
        let mut conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB to follow a renamed skill")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // Whose row is under the old spelling is decided before the
        // transaction (it reads several tables); the move itself is keyed by
        // the exact texts, all in ONE transaction.
        let old_is_this_skill = match conn
            .query_row(
                "SELECT 1 FROM managed_path_markers WHERE path = ?1 AND kind = 'skill'",
                [&old_key],
                |_| Ok(()),
            )
            .optional()
            .context("pusher: failed to read the marker row under the old spelling")?
        {
            Some(()) => row_is_this_skill(&conn, &old_dir, slug, installation_id),
            None => return Ok(()),
        };
        if !old_is_this_skill {
            return Ok(());
        }
        // The other client folders' names this skill's entries use.
        let client_roots: Vec<PathBuf> = [
            resolve_claude_link_dir().ok(),
            antigravity_skills_link_dir(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .context("pusher: failed to start the move to the new spelling")?;
        // A row already at the new spelling is this skill's (it is spelled
        // as the skill now is) and is kept; the row under the old spelling is
        // then the stale one and goes. Otherwise the old row moves.
        let new_exists = tx
            .query_row(
                "SELECT 1 FROM managed_path_markers WHERE path = ?1",
                [&new_key],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if new_exists {
            tx.execute(
                "DELETE FROM managed_path_markers WHERE path = ?1",
                [&old_key],
            )?;
        } else {
            tx.execute(
                "UPDATE managed_path_markers SET path = ?1, slug = ?2 WHERE path = ?3",
                rusqlite::params![new_key, slug, old_key],
            )?;
        }
        // A recorded link copy follows: its canonical, and its own name
        // (`~/.claude/skills/myskill` is recorded as `.../MySkill`), the same
        // way (a record already at the new name wins).
        let copies: Vec<String> = {
            let mut st = tx.prepare("SELECT path FROM skill_link_copies WHERE canonical = ?1")?;
            let rows = st.query_map([&old_key], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for copy in copies {
            let renamed = Path::new(&copy)
                .parent()
                .map(|p| scenery_core::path_key::stored(&p.join(slug)))
                .unwrap_or_else(|| copy.clone());
            let taken = renamed != copy
                && tx
                    .query_row(
                        "SELECT 1 FROM skill_link_copies WHERE path = ?1",
                        [&renamed],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
            if taken {
                tx.execute("DELETE FROM skill_link_copies WHERE path = ?1", [&copy])?;
            } else {
                tx.execute(
                    "UPDATE skill_link_copies SET path = ?1, canonical = ?2 WHERE path = ?3",
                    rusqlite::params![renamed, new_key, copy],
                )?;
            }
        }
        tx.execute(
            "UPDATE skill_link_copies SET canonical = ?1 WHERE canonical = ?2",
            rusqlite::params![new_key, old_key],
        )?;
        // An entry a removal left in an unlistable client folder, recorded
        // under the old name, follows to the new one (a record there wins).
        for root in &client_roots {
            let from = unreadable_key(&root.join(&existing));
            let to = unreadable_key(&root.join(slug));
            if from != to {
                tx.execute(
                    "UPDATE OR IGNORE sync_state SET key = ?1 WHERE key = ?2",
                    rusqlite::params![to, from],
                )?;
                tx.execute("DELETE FROM sync_state WHERE key = ?1", [&from])?;
            }
        }
        tx.commit()
            .context("pusher: failed to move the record to the new spelling")?;
        info!(slug, previous = %existing, "pusher: the skill's name changed case; its folder is kept and its record follows the new spelling");
        Ok(())
    }

    /// `Err(FreeModeSkill)` when free mode owns `slug` (canonical dir `dir`):
    /// its marker row is `local_managed`, or a `local_items` skill row for the
    /// slug exists in any state but `removed` (managed before its marker row
    /// is written, disabled with no marker row, or mid-operation). No paid
    /// write or delete may touch that tree, its sidecar or its links until the
    /// hand-over. A DB that cannot be opened answers "not free mode"; the
    /// ownership checks then refuse on their own.
    fn refuse_free_mode(&self, slug: &str, dir: &Path) -> Result<()> {
        let free = Connection::open(&self.db_path)
            .map(|c| {
                super::marker::is_local_managed_path(&c, dir)
                    || super::marker::free_mode_owns_slug(&c, slug)
            })
            .unwrap_or(false);
        if free {
            warn!(path = %dir.display(), "pusher: skill is managed in free mode; left as it is");
            return Err(anyhow::Error::new(FreeModeSkill {
                path: dir.to_path_buf(),
            }));
        }
        Ok(())
    }

    /// The last line of defence for a slug free mode may still own, or has
    /// handed over to sync.
    ///
    /// A slug with no `local_items` skill row, or only a `removed` one (and
    /// a Mac with no free-mode data: no `state.db` or no `local_items`
    /// table) takes no lock and pushes exactly as before. For a row that is
    /// `managed`, `synced`, `disabled` or `pending` (an operation in flight
    /// keeps one of these states), the free-mode command lock is taken,
    /// waiting up to [`GATE_WAIT`], and the record is read again under it:
    /// free mode's own skill refuses (`FreeModeSkill`), one handed over to
    /// sync refuses (`HandedOverSkill`) unless this is the put-back of the
    /// user's own registered source. A lock still busy, or a read that
    /// cannot be completed, is `FreeModeBusy`: nothing written, retried by
    /// the reconciler. The returned lock is held by the caller until the
    /// write is done, so a hand-over commit cannot land in between.
    ///
    /// Lock order: the reconciler's per-skill lock, then this file lock;
    /// nothing is awaited or locked while it is held. The hand-over tick,
    /// `retire_synced` (inside `remove_skill_inner`), drift's deletion check
    /// and the free-mode commands take only this file lock and never push
    /// while holding it, so the bounded wait here cannot deadlock. It waits
    /// on the calling (blocking) thread; the reconciler pushes from
    /// `spawn_blocking`.
    fn free_mode_gate(&self, slug: &str, dir: &Path, put_back: bool) -> Result<Option<fs::File>> {
        let busy = || {
            anyhow::Error::new(FreeModeBusy {
                path: dir.to_path_buf(),
            })
        };
        if !self.free_mode_may_own(slug).map_err(|e| {
            warn!(slug, error = %e, "pusher: could not read the free-mode record; retrying later");
            busy()
        })? {
            if put_back {
                return Err(anyhow::Error::new(HandedOverSkill {
                    path: dir.to_path_buf(),
                }));
            }
            return Ok(None);
        }
        let lock = self.wait_removal_lock().map_err(|_| busy())?;
        let conn = self.gate_conn().map_err(|_| busy())?;
        let row = scenery_core::local_state::get(&conn, &format!("skill:shared:{slug}"))
            .map_err(|_| busy())?;
        let origin: Option<String> = super::marker::marker_key(&conn, &dir.to_string_lossy())
            .and_then(|key| {
                conn.query_row(
                    "SELECT origin FROM managed_path_markers WHERE path = ?1",
                    [key],
                    |r| r.get(0),
                )
            })
            .optional()
            .map_err(|_| busy())?
            .flatten();
        let refuse_free = || {
            anyhow::Error::new(FreeModeSkill {
                path: dir.to_path_buf(),
            })
        };
        if origin.as_deref() == Some(super::marker::ORIGIN_LOCAL_MANAGED) {
            return Err(refuse_free());
        }
        let synced = match row.as_ref().filter(|r| r.kind == "skill") {
            Some(r) if r.state == scenery_core::local_state::STATE_SYNCED => true,
            Some(r) if r.state == "removed" => false,
            Some(_) => return Err(refuse_free()),
            None => false,
        };
        if synced != put_back {
            // A handed-over skill gets no registry content; the put-back is
            // only for one that is still handed over.
            warn!(path = %dir.display(), "pusher: the user's own handed-over skill; registry content not written");
            return Err(anyhow::Error::new(HandedOverSkill {
                path: dir.to_path_buf(),
            }));
        }
        Ok(Some(lock))
    }

    /// Does free mode hold, or hand over, a skill named `slug` (a skill row
    /// in a state other than `removed`)? `Ok(false)` when `state.db` or the
    /// `local_items` table does not exist (no free-mode data); any other read
    /// failure is an `Err`.
    fn free_mode_may_own(&self, slug: &str) -> Result<bool> {
        if !self.db_path.as_std_path().exists() {
            return Ok(false);
        }
        let conn = self.gate_conn()?;
        match conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM local_items WHERE kind = 'skill' AND slug = ?1 \
             AND state IN ('managed', 'synced', 'disabled', 'pending'))",
            [slug],
            |r| r.get::<_, bool>(0),
        ) {
            Ok(b) => Ok(b),
            Err(e) if e.to_string().contains("no such table") => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// A state DB connection that waits a moment for another writer.
    fn gate_conn(&self) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(1))?;
        Ok(conn)
    }

    /// Put the user's own registered source of a skill handed over to sync
    /// back over its tree (a rollback to the handed-over version). The tree
    /// is backed up first.
    pub(crate) fn push_user_source(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_md_bytes: &[u8],
        files: &[TreeFile],
    ) -> Result<PushOutcome> {
        let borrowed: Vec<(&str, &[u8], bool)> = files
            .iter()
            .map(|f| (f.rel.as_str(), f.bytes.as_slice(), f.executable))
            .collect();
        self.push_skill_inner(
            slug,
            installation_id,
            skill_md_bytes,
            &borrowed,
            false,
            true,
        )
    }

    /// True iff `link` is a copy of the DB-owned `canonical` (see
    /// `marker::db_owns_link_copy`).
    fn owns_link_copy(&self, canonical: &Path, link: &Path) -> bool {
        Connection::open(&self.db_path)
            .map(|c| super::marker::db_owns_link_copy(&c, canonical, link))
            .unwrap_or(false)
    }

    /// Record (copy mode) or forget (symlink) the DB proof that Scenery owns
    /// the real directory at `link`.
    fn note_link_mode(&self, canonical: &Path, link: &Path, mode: super::links::LinkMode) {
        let Ok(conn) = Connection::open(&self.db_path) else {
            return;
        };
        match mode {
            super::links::LinkMode::Copy => super::marker::record_link_copy(&conn, link, canonical),
            super::links::LinkMode::Link => super::marker::forget_link_copy(&conn, link),
        }
    }

    /// Refuses a push of `slug` when a client folder it would write holds a
    /// special entry such as an online-only file, whoever put it there: the
    /// canonical folder, and Scenery's own copy at a client's link path (a
    /// folder there that is not Scenery's is never written, so it is not
    /// looked at further). [`HeldFolderAtPath`] for such an entry; a folder
    /// that cannot be read through is an ordinary error. One classify pass
    /// per folder on Windows, nothing elsewhere.
    ///
    /// The install calls this before it makes anything active
    /// (`reconciler::install_verified_version`), so a refusal leaves the
    /// device as it was; the push calls it again as a backstop.
    ///
    /// Blocking (it walks whole folders on Windows): the install runs it on a
    /// blocking thread. macOS and Linux: no work at all.
    pub(crate) fn refuse_held_client_folders(&self, slug: &str) -> Result<()> {
        if reconciler_disabled() || !super::reparse_hold::walks() {
            return Ok(());
        }
        let skill_dir = resolve_skills_dir()?.join(slug);
        refuse_special_entry(&skill_dir)?;
        let links = [
            resolve_claude_link_dir().ok(),
            antigravity_skills_link_dir(),
        ];
        for link in links.into_iter().flatten().map(|d| d.join(slug)) {
            // Ownership first: only Scenery's copy is ever written, so only
            // it is walked. The one file the ownership check may read
            // (`SKILL.md`, by hash) is classified first; a special or
            // unreadable one is never opened, and the record alone decides.
            let owned = match super::reparse_hold::held_entry(&link.join("SKILL.md")) {
                Ok(None) => self.owns_link_copy(&skill_dir, &link),
                Ok(Some(_)) | Err(_) => self.records_link_copy(&skill_dir, &link),
            };
            if owned {
                refuse_special_entry(&link)?;
            }
        }
        Ok(())
    }

    /// The state DB records `link` as a copy of the DB-owned `canonical`
    /// (no file is read).
    fn records_link_copy(&self, canonical: &Path, link: &Path) -> bool {
        Connection::open(&self.db_path)
            .map(|c| {
                super::marker::db_owns_path(&c, "skill", canonical)
                    && super::marker::db_records_link_copy(&c, canonical, link)
            })
            .unwrap_or(false)
    }

    /// Refuses a push of `slug` when a place it would create or replace
    /// (`~/.agents/skills/<slug>`, and each client link path:
    /// `~/.claude/skills/<slug>`, Antigravity's when it is installed) already
    /// holds an entry whose name differs from `slug` only in capital letters
    /// and is not Scenery's own for this slug: [`NameCaseCollision`], nothing
    /// written. An exact-case entry is never one (the ordinary path decides
    /// it), and on a case-sensitive volume `case_variant` finds none.
    ///
    /// Called by the install before it makes anything active
    /// (`reconciler::install_verified_version`, beside
    /// [`Self::refuse_held_client_folders`]) and by every push
    /// ([`Self::held_folder_gate`]) as the backstop, so the self-heal, the
    /// adopt push, the put-back and every version update meet it too.
    ///
    /// Blocking (directory reads): the install runs it on a blocking thread.
    pub(crate) fn refuse_case_collisions(
        &self,
        slug: &str,
        installation_id: Option<&str>,
    ) -> Result<()> {
        if reconciler_disabled() {
            return Ok(());
        }
        let skills_root = resolve_skills_dir()?;
        let canonical = skills_root.join(slug);
        let mut roots = vec![(skills_root, None)];
        roots.extend(
            [
                resolve_claude_link_dir().ok(),
                antigravity_skills_link_dir(),
            ]
            .into_iter()
            .flatten()
            .map(|r| (r, Some(canonical.as_path()))),
        );
        for (root, link_of) in roots {
            if let Some(c) = self.foreign_case_variant(&root, slug, link_of, installation_id)? {
                warn!(slug, existing = %c.existing, root = %root.display(), "pusher: a folder that differs only in capital letters is the user's; not installed");
                return Err(anyhow::Error::new(c));
            }
        }
        Ok(())
    }

    /// The entry of `root` whose name differs from `slug` only in capital
    /// letters, when it is not Scenery's own for `slug`. `link_of`: `None`
    /// for the canonical root (own = [`Self::proves_own_dir_for`]), the
    /// canonical folder for a client link root (own = the canonical row is
    /// this skill's, and the entry is a link to it or a copy the state DB
    /// vouches for).
    fn foreign_case_variant(
        &self,
        root: &Path,
        slug: &str,
        link_of: Option<&Path>,
        installation_id: Option<&str>,
    ) -> Result<Option<NameCaseCollision>> {
        let existing = match scenery_core::path_key::case_variant(root, slug) {
            Ok(Some(e)) => e,
            Ok(None) => return Ok(None),
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "pusher: could not list {} to check what is there before installing",
                    root.display()
                )))
            }
        };
        let at = root.join(&existing);
        let ours = match link_of {
            None => {
                self.proves_own_dir_for(&at, slug, installation_id)
                    || self.proves_own_dir_for(&root.join(slug), slug, installation_id)
            }
            // The canonical row must be this skill's: on a file system that
            // ignores case `canonical` opens the user's folder too, and a
            // link to it or a copy of it is then the user's.
            Some(canonical) => {
                self.owns_path_for(canonical, slug, installation_id)
                    && (self.owns_link_copy(canonical, &at)
                        || scenery_core::links::points_at(&at, canonical))
            }
        };
        Ok((!ours).then(|| NameCaseCollision {
            slug: slug.to_string(),
            existing,
            root: root.to_path_buf(),
        }))
    }

    /// What a removal of `slug` (canonical folder `skill_dir`) does with the
    /// entry at `root/slug` of a client skills folder. A folder that can be
    /// listed decides by [`Self::foreign_case_variant`]. One that cannot be
    /// listed is NEVER taken to hold the user's folder: the exact-path
    /// proofs that need no listing decide (decision 23.1). The canonical
    /// row is this skill's, and the entry is a link to the canonical folder
    /// (`links::points_at`) or a copy the state DB recorded: ours, removed.
    /// Nothing there: ours too (there is nothing to remove). Anything else
    /// cannot be proven Scenery's: left, and reported. Only NotFound or
    /// NotADirectory shows nothing is there; an entry that cannot be looked
    /// at is never taken for absent.
    fn client_entry_verdict(&self, root: &Path, slug: &str, skill_dir: &Path) -> ClientEntry {
        match self.foreign_case_variant(root, slug, Some(skill_dir), None) {
            Ok(None) => ClientEntry::Ours,
            Ok(Some(_)) => ClientEntry::UsersCaseVariant,
            Err(_) => {
                let at = root.join(slug);
                match at.symlink_metadata() {
                    // Only these show nothing is there.
                    Err(e) if is_absent(&e) => ClientEntry::Ours,
                    // The entry cannot even be looked at (a folder with no
                    // search permission): nothing can be removed or proven
                    // absent, so a recorded copy keeps its record too.
                    Err(_) => ClientEntry::Unprovable,
                    Ok(_) => {
                        let proven = self.owns_path_for(skill_dir, slug, None)
                            && (scenery_core::links::points_at(&at, skill_dir)
                                || self.records_link_copy(skill_dir, &at));
                        if proven {
                            ClientEntry::Ours
                        } else {
                            ClientEntry::Unprovable
                        }
                    }
                }
            }
        }
    }

    /// The push's own gate: [`Self::refuse_held_client_folders`], and the
    /// turn-taking with a removal still owed at this path. Such a removal
    /// (its hold is recorded, one indexed read) is finished by
    /// `reparse_hold::revisit_all` under the skill-removal lock. The push
    /// then takes that lock too, for the whole write (returned; `locked`:
    /// the caller already holds it), so the two take turns: the old folder
    /// is either removed before the write starts or, the install's row being
    /// active before any push, left alone after. A lock that stays busy is
    /// [`RemovalBusy`]: the install fails and its ordinary retry runs.
    ///
    /// Inside an install this is the BACKSTOP: the same checks already ran
    /// before the layout, so it refuses only when something changed in
    /// between (a file became online-only, a folder of the same name in
    /// other capitals appeared) or the removal lock was busy. By then the
    /// layout has made the new version active (its `installed_skills` row
    /// written) and reported `installed`; nothing is put back, the client
    /// folders are untouched and the backend gets `error`. The next install
    /// command converges it (see the push call in
    /// `reconciler::install_verified_version`).
    fn held_folder_gate(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_dir: &Path,
        locked: bool,
    ) -> Result<Option<fs::File>> {
        let db = self.db_path.as_std_path();
        let owed = super::reparse_hold::recorded(db, skill_dir).is_some_and(|h| h.marker.is_some());
        let lock = match owed && !locked {
            true => Some(self.wait_removal_lock().map_err(|_| {
                anyhow::Error::new(RemovalBusy {
                    path: skill_dir.to_path_buf(),
                })
            })?),
            false => None,
        };
        self.refuse_owed_under_another_spelling(slug)?;
        self.refuse_held_client_folders(slug)?;
        self.refuse_case_collisions(slug, installation_id)?;
        Ok(lock)
    }

    /// [`HeldFolderAtPath`] while an IT removal is still owed at the folder
    /// `~/.agents/skills/<slug>` opens under another spelling (a hold with
    /// its marker kept, recorded as `myskill` while this install is
    /// `MySkill`, on a volume that ignores case). The install then fails
    /// with the held-folder text, nothing written, until
    /// `reparse_hold::revisit_all` finishes that removal; the next install
    /// command then makes a fresh folder. The exact spelling is the gate's
    /// own turn-taking with the removal lock ([`Self::held_folder_gate`]).
    /// Read-only; also run before the layout.
    pub(crate) fn refuse_owed_under_another_spelling(&self, slug: &str) -> Result<()> {
        if reconciler_disabled() {
            return Ok(());
        }
        let dir = resolve_skills_dir()?.join(slug);
        if let Some((at, _)) =
            super::reparse_hold::owed_under_another_spelling(self.db_path.as_std_path(), &dir)
        {
            warn!(slug, path = %at.display(), "pusher: an earlier removal is still owed at this folder under another spelling; not installed");
            return Err(anyhow::Error::new(HeldFolderAtPath { path: at }));
        }
        Ok(())
    }

    /// The skill-removal lock, waiting up to [`GATE_WAIT`] on the calling
    /// (blocking) thread.
    fn wait_removal_lock(&self) -> Result<fs::File> {
        let deadline = std::time::Instant::now() + GATE_WAIT;
        loop {
            match super::marker::try_lock_skill_removal(self.db_path.as_std_path())? {
                Some(f) => return Ok(f),
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                None => anyhow::bail!("the skill-removal lock stayed busy"),
            }
        }
    }

    fn forget_link_copy(&self, link: &Path) {
        if let Ok(conn) = Connection::open(&self.db_path) {
            super::marker::forget_link_copy(&conn, link);
        }
    }

    fn push_skill_inner(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        skill_md_bytes: &[u8],
        referenced_files: &[(&str, &[u8], bool)],
        adopt_in_place: bool,
        put_back: bool,
    ) -> Result<PushOutcome> {
        if reconciler_disabled() {
            return Ok(PushOutcome::default());
        }
        scenery_core::safe_path::validate_single_component("skill slug", slug)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        // Twins on a case-insensitive disk are refused before any write.
        scenery_core::name_collision::check_rel_paths(
            std::iter::once("SKILL.md").chain(referenced_files.iter().map(|(r, _, _)| *r)),
        )?;

        let skills_dir = resolve_skills_dir()?;
        let skill_dir = skills_dir.join(slug);
        self.refuse_free_mode(slug, &skill_dir)?;
        // A `sync choose --use` swap of this skill is in flight (or was cut
        // short): never write its folder until it is settled.
        anyhow::ensure!(
            !super::sync_use::in_flight(self.root_dir.as_std_path(), slug),
            "a change to {slug} is being finished; it is pushed on a later sync"
        );
        // Free mode's record of this slug decides, under the command lock the
        // hand-over commit also takes, held until the write is done.
        let free_mode_lock = self.free_mode_gate(slug, &skill_dir, put_back)?;
        // A folder that holds an online-only file is never written into, and
        // a removal still owed at this path never runs during the write.
        let _removal_lock =
            self.held_folder_gate(slug, installation_id, &skill_dir, free_mode_lock.is_some())?;
        // Scenery's own folder of this skill under another spelling: the
        // push writes into it under the new one.
        self.follow_case_rename(&skills_dir, slug, installation_id)?;
        let mut conversion: Option<super::conversion::Conversion> = None;
        // Ownership is the state DB's call (a row at this exact path), never
        // the `.scenery-managed.json` file: any skill author can ship one.
        // Fail closed when the DB cannot be opened.
        let owned_by_db = self.owns_path(&skill_dir);

        // A symlink at the canonical path must be unlinked before we create a
        // real directory here: writing files THROUGH a symlink would leak
        // modifications back into whatever it points at (the original bug —
        // the pre-v1.0.51 installer's versioned dir resurrecting itself on
        // the next reconcile).
        //
        // But `~/.agents/skills` is a SHARED root, not Scenery's private
        // one: `npx skills`, Cursor and Codex users all write here, and
        // `discoveries.rs` scans it precisely because it is user-populated. So
        // ownership must be established before unlinking, exactly as
        // `links::link_dir` does for a real directory at the Claude path.
        //
        // Scenery never puts a symlink at the canonical path itself — it
        // writes a real directory — so a link here is presumed foreign unless
        // it resolves to a path our DB tracks. Refuse rather than clobber; the slug collision is the
        // caller's problem to report, and the user's link survives.
        //
        // No backup is taken: removing a link destroys no data (its target is
        // untouched), matching `link_dir`'s own stale-link handling.
        if skill_dir.is_symlink() {
            if !owned_by_db {
                return Err(anyhow::Error::new(CollisionRefused {
                    path: skill_dir.clone(),
                    what: "symlink",
                    slug: slug.to_string(),
                }));
            }
            scenery_core::links::remove_link(&skill_dir).with_context(|| {
                format!(
                    "pusher: failed to remove managed symlink at {}",
                    skill_dir.display()
                )
            })?;
            debug!(
                slug,
                "pusher: replaced a Scenery-managed symlink with a real managed dir"
            );
        } else if skill_dir.is_dir() && !owned_by_db {
            if adopt_in_place {
                // Adopt of the canonical directory itself. The new tree is
                // built in a sibling staging dir, the user's copy is backed up,
                // then the two are swapped with renames (see
                // `managed_paths::conversion`): a crash or a full disk midway
                // leaves either the complete original or the complete new
                // tree at the canonical path, never a half-written one.
                conversion = Some(
                    super::conversion::Conversion::begin(
                        self.root_dir.as_std_path(),
                        slug,
                        &skill_dir,
                    )
                    .context("pusher: adopt in place: could not start the conversion")?,
                );
                info!(slug, "pusher: adopting user directory in place");
            } else {
                // The more common shape of the same collision: `npx skills`,
                // Cursor and Codex all create real directories at the canonical
                // path, and `discoveries.rs` deliberately reports them without
                // adopting them, so they legitimately sit here unmanaged forever.
                // Annexing one here would overwrite its SKILL.md, stamp it with
                // our marker, and prime it for a later remove_skill to
                // `remove_dir_all` content Scenery never wrote — refuse rather
                // than clobber, exactly as the symlink branch above does.
                return Err(anyhow::Error::new(CollisionRefused {
                    path: skill_dir.clone(),
                    what: "directory",
                    slug: slug.to_string(),
                }));
            }
        }

        // Plan 4.5.1: a managed dir whose tree differs from its baseline holds an
        // edit that may not be uploaded yet; never write over it.
        if conversion.is_none() && skill_dir.is_dir() && owned_by_db {
            if let Ok(conn) = Connection::open(&self.db_path) {
                let key = skill_dir.to_string_lossy().to_string();
                if super::local_edits::tree_is_dirty(&conn, &key, &skill_dir) {
                    return Err(anyhow::Error::new(DirtyLocalEdit { path: skill_dir }));
                }
            }
        }

        // A free-mode skill handed over to sync is the user's own tree: back
        // the whole of it up before anything is written over it.
        if conversion.is_none() && skill_dir.is_dir() && owned_by_db {
            let synced = Connection::open(&self.db_path)
                .map(|c| super::local::is_synced(&c, slug))
                .unwrap_or(true);
            if synced {
                self.back_up_tree(
                    slug,
                    &skill_dir,
                    "replaced-own",
                    "replace_of_handed_over_skill",
                )?;
            }
        }

        let sha256 = hex_sha256(skill_md_bytes);
        let now_ts = scenery_core::timefmt::now_rfc3339();

        // A fresh directory gets its DB row BEFORE it exists: ownership is
        // the row, so a crash after the directory is created must leave a
        // retry able to finish (not a directory nothing vouches for). The
        // placeholder tree hash keeps the row from reading as legacy; the
        // real provenance replaces it at the end of the push.
        // Only when no row exists: an existing row (a heal pass re-creating a
        // deleted folder) keeps the provenance it already carries.
        let key = skill_dir.to_string_lossy().to_string();
        let has_row = Connection::open(&self.db_path)
            .ok()
            .and_then(|c| is_already_marked(&c, &key).ok())
            .unwrap_or(false);
        if conversion.is_none() && !skill_dir.exists() && !has_row {
            self.upsert_db_marker(&key, "skill", slug, installation_id, &sha256, &now_ts)
                .context("pusher: failed to record the skill before writing it")?;
            if let Ok(conn) = Connection::open(&self.db_path) {
                let pending = Provenance {
                    tree_hash: Some("pending".into()),
                    ..Default::default()
                };
                if let Err(e) = set_marker_provenance(&conn, &key, &pending) {
                    warn!(slug, error = %e, "pusher: could not mark the new row pending");
                }
            }
        }

        // Where the new tree is written: the staging dir during an in-place
        // conversion, the canonical dir otherwise.
        let write_root: PathBuf = match &conversion {
            Some(c) => c.staging().to_path_buf(),
            None => {
                fs::create_dir_all(&skill_dir).with_context(|| {
                    format!(
                        "pusher: failed to create skill dir: {}",
                        skill_dir.display()
                    )
                })?;
                skill_dir.clone()
            }
        };

        // Provenance: a pending auto-manage takeover for this slug stamps the
        // marker (`origin = auto_managed`, registry ids); otherwise whatever
        // the existing row already says carries forward, so an upgrade of an
        // auto-managed skill stays auto-managed.
        let mut prov = self.provenance_for(slug, &skill_dir.to_string_lossy());

        #[cfg(test)]
        if let Some(hook) = *BEFORE_WRITE_HOOK.lock().unwrap_or_else(|e| e.into_inner()) {
            hook(self.db_path.as_std_path());
        }
        let written = (|| -> Result<()> {
            // Write SKILL.md atomically.
            atomic_write(&write_root.join("SKILL.md"), skill_md_bytes)
                .context("pusher: failed to write SKILL.md")?;

            // Write referenced files.
            for &(rel_path, content, executable) in referenced_files {
                let dest = write_root.join(rel_path);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).with_context(|| {
                        format!(
                            "pusher: failed to create dir for referenced file: {}",
                            parent.display()
                        )
                    })?;
                }
                atomic_write_with_mode(&dest, content, executable).with_context(|| {
                    format!(
                        "pusher: failed to write referenced file: {}",
                        dest.display()
                    )
                })?;
            }

            // In-place conversion: back up the original and swap the fully
            // written staging tree in. Only now does the canonical path change.
            if let Some(c) = conversion.as_mut() {
                c.swap(&self.journal())?;
            }

            // Write file marker into the skill directory (after the swap, so
            // a marked directory is always complete). The tree hash is of what
            // Scenery just wrote (marker excluded), the baseline uninstall and
            // drift compare later edits against.
            prov.tree_hash = scenery_core::skill_tree::survey(&skill_dir)
                .map(|s| s.tree_hash)
                .map_err(|e| debug!(slug, error = %e, "pusher: could not hash the installed tree"))
                .ok();
            prov.hash_version = prov.tree_hash.as_ref().map(|_| 2);
            write_file_marker_with(&skill_dir, installation_id, &sha256, &now_ts, &prov)
                .context("pusher: failed to write .scenery-managed.json for skill")
        })();
        if let Err(e) = written {
            if let Some(c) = conversion.take() {
                c.rollback();
            }
            return Err(e);
        }
        // Marked: the conversion (if any) is complete; drop the old dir. The
        // backup of THIS conversion is recorded in the push entry so a later
        // uninstall restores it, not an older cycle's.
        let adopted_backup = conversion
            .as_ref()
            .and_then(|c| c.backup_path().map(str::to_string));
        if let Some(c) = conversion.take() {
            c.commit();
        }

        // Upsert SQLite marker.
        let path_key = skill_dir.to_string_lossy().to_string();
        self.upsert_db_marker(&path_key, "skill", slug, installation_id, &sha256, &now_ts)
            .context("pusher: failed to upsert managed_path_markers for skill")?;
        match Connection::open(&self.db_path) {
            Ok(conn) => {
                if let Err(e) = set_marker_provenance(&conn, &path_key, &prov) {
                    warn!(slug, error = %e, "pusher: could not record marker provenance");
                }
            }
            Err(e) => warn!(slug, error = %e, "pusher: could not open state DB for provenance"),
        }

        // Restore journal: this directory only exists because Scenery put
        // it there (source=managed) — uninstall removes it outright, no
        // backup needed.
        //
        // `tree_sha256` fingerprints exactly what Scenery installed (marker
        // excluded). Uninstall compares the live tree against it to tell
        // "still what Scenery wrote" from "the user edited it since", and
        // preserves the latter instead of deleting it.
        let tree_sha256 = scenery_core::safe_copy::tree_fingerprint(
            &skill_dir,
            &[ownership::MANAGED_MARKER_FILENAME],
        )
        .map_err(|e| debug!(slug, error = %e, "pusher: could not fingerprint installed tree"))
        .ok();
        self.journal_push(
            JournalEntry::new(JournalOp::ArtifactPush, JournalSource::Managed, path_key)
                .with_slug(slug)
                .with_client("all")
                .with_detail(serde_json::json!({
                    "installation_id": installation_id,
                    "tree_sha256": tree_sha256,
                    "origin": prov.origin,
                    "skill_id": prov.skill_id,
                    "adopted_backup": adopted_backup,
                })),
        );

        // Surface the skill to Claude Code, which does not read
        // `~/.agents/skills`. Cursor, Codex, and Gemini CLI scan the canonical
        // path natively and need nothing here.
        //
        // Ownership of a real directory at the link path is decided by the
        // state DB (`skill_link_copies`, or a copy still matching the
        // canonical row's hash), never by a `.scenery-managed.json` file:
        // any skill author can ship one. `link_dir` refuses a directory the
        // DB cannot vouch for, and backs up one it replaces, since a copy
        // may hold user edits.
        let link_path = resolve_claude_link_dir()?.join(slug);
        let mut outcome = PushOutcome::default();
        match super::links::link_dir_recorded(
            &skill_dir,
            &link_path,
            self.owns_link_copy(&skill_dir, &link_path),
            self.db_path.as_std_path(),
        ) {
            Ok(mode) => {
                self.note_link_mode(&skill_dir, &link_path, mode);
                debug!(slug, ?mode, "pusher: linked skill for Claude Code")
            }
            Err(e) => {
                if self.is_pending_takeover_source(slug, &link_path) {
                    // Expected: takeover removes this real dir and relinks
                    // right after the push (takeover::relink_if_claude_source).
                    debug!(
                        slug,
                        error = %e,
                        "pusher: link deferred — takeover will replace the source dir"
                    );
                } else {
                    warn!(
                        slug,
                        error = %e,
                        "pusher: failed to link skill for Claude Code — canonical copy is still live"
                    );
                }
                outcome.link_refused = Some(link_path);
            }
        }

        // Antigravity does not scan `~/.agents/skills`; its global skills dir is
        // `~/.gemini/config/skills`. Alias there too when Antigravity is
        // installed. Best-effort: a failure never fails the push.
        if let Some(dir) = antigravity_skills_link_dir() {
            match super::links::link_dir_recorded(
                &skill_dir,
                &dir.join(slug),
                self.owns_link_copy(&skill_dir, &dir.join(slug)),
                self.db_path.as_std_path(),
            ) {
                Ok(mode) => {
                    self.note_link_mode(&skill_dir, &dir.join(slug), mode);
                    debug!(slug, ?mode, "pusher: linked skill for Antigravity")
                }
                Err(e) => warn!(slug, error = %e, "pusher: failed to link skill for Antigravity"),
            }
        }

        info!(slug, dest = %skill_dir.display(), "pusher: skill pushed to ~/.agents/skills/");
        Ok(outcome)
    }

    /// True when `path` is the recorded source of a pending adopt takeover
    /// for `slug`. Any DB error reads as "no" so a real conflict still WARNs.
    fn is_pending_takeover_source(&self, slug: &str, path: &Path) -> bool {
        let Ok(conn) = Connection::open(&self.db_path) else {
            return false;
        };
        let src: rusqlite::Result<String> = conn.query_row(
            "SELECT source_path FROM adopt_pending_takeovers WHERE slug = ?1",
            [slug],
            |r| r.get(0),
        );
        matches!(src, Ok(s) if Path::new(&s) == path
            || scenery_core::path_key::same_place(Path::new(&s), path))
    }

    /// Remove a skill from `~/.agents/skills/<slug>/`, dropping its
    /// `~/.claude/skills/<slug>` link.
    ///
    /// Order matters (F13): the link and the directory go first, the
    /// `managed_path_markers` row last. The row is the only trusted proof that
    /// a directory is ours — discovery and F1 adoption ignore the
    /// `.scenery-managed.json` file — so a crash mid-removal must never
    /// leave our directory on disk without its row, or the next scan would
    /// report (and F1 would re-adopt) Scenery's own leftover. With this
    /// order a crash leaves either the row plus (part of) the directory —
    /// retried here, or classified by drift — or the row alone, which drift
    /// retires as DELETED.
    ///
    /// Idempotent — returns `Ok(false)` if there was nothing to remove (and
    /// stays silent), `Ok(true)` if a link, directory or marker row was
    /// actually removed.
    pub fn remove_skill(&self, slug: &str) -> Result<bool> {
        self.remove_skill_inner(slug, Removal::User)
            .map(|o| o.removed)
    }

    /// [`remove_skill`](Self::remove_skill) (user uninstall: fails closed on a
    /// failed edit backup), also reporting the own skill it removed, as read
    /// under the removal lock.
    pub fn remove_skill_outcome(&self, slug: &str) -> Result<RemoveOutcome> {
        self.remove_skill_inner(slug, Removal::User)
    }

    /// [`remove_skill`](Self::remove_skill) for a revoke or any IT-driven
    /// removal: the kill switch wins over the safety backup. If the backup of
    /// a folder that may hold edits fails, the skill is removed anyway, the
    /// failure is logged at error level and returned in
    /// [`RemoveOutcome::backup_failure`] so the caller can report it. A
    /// user-initiated uninstall keeps using `remove_skill`, which fails
    /// closed (the user's own edits are not destroyed on their say-so).
    ///
    /// If whether the skill is turned off cannot be read, the ordinary
    /// teardown still runs (anything in a client folder goes, as before) and
    /// an `Err` is returned: a turned-off copy, if there is one, stays parked
    /// in the data folder (no client reads it) and
    /// [`local::complete_removals_of_turned_off`](super::local::complete_removals_of_turned_off)
    /// finishes it once the database reads again (the install is already
    /// deactivated or purged by then).
    pub fn remove_skill_for_revoke(&self, slug: &str) -> Result<RemoveOutcome> {
        self.remove_skill_inner(slug, Removal::Revoke)
    }

    /// The daemon pass's removal of a turned-off own skill whose install IT
    /// removed. Under the removal lock it reads both conditions again and
    /// removes nothing unless the skill is STILL turned off (parked) and its
    /// install is DEFINITELY not active; otherwise (turned on meanwhile,
    /// re-activated, already gone) it returns `Ok(false)`. A read error is an
    /// `Err` with nothing changed. Only the parked tree is removed, with the
    /// user-removal safety (a failed backup deletes nothing). `Ok(true)` when
    /// it removed the skill.
    pub fn complete_turned_off_removal(&self, slug: &str) -> Result<bool> {
        self.remove_skill_inner(slug, Removal::PendingTurnedOff)
            .map(|o| o.removed)
    }

    fn remove_skill_inner(&self, slug: &str, mode: Removal) -> Result<RemoveOutcome> {
        if reconciler_disabled() {
            return Ok(RemoveOutcome::default());
        }
        scenery_core::safe_path::validate_single_component("skill slug", slug)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        pause_point(slug, "before_lock");
        // Held to the end: drift must not see the directory gone while the
        // row is still present (it would report a false "deleted"), and a
        // turn off or turn on of this skill cannot interleave.
        let _removal_lock = super::marker::lock_skill_removal(self.db_path.as_std_path())?;
        self.remove_skill_locked(slug, mode)
    }

    /// `reparse_hold::revisit_all`'s end of an IT removal that had to leave
    /// the folder at `path` (it held an online-only file and no longer does):
    /// the same removal as [`Self::remove_skill_for_revoke`], run under the
    /// skill-removal lock the CALLER holds.
    pub(crate) fn finish_held_removal(&self, slug: &str, path: &Path) -> Result<RemoveOutcome> {
        anyhow::ensure!(
            !reconciler_disabled(),
            "pusher: the filesystem reconciler is turned off"
        );
        scenery_core::safe_path::validate_single_component("skill slug", slug)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        anyhow::ensure!(
            resolve_skills_dir()?.join(slug) == path,
            "pusher: {} is not where the skill {slug} is installed",
            path.display()
        );
        self.remove_skill_locked(slug, Removal::Revoke)
    }

    /// The removal itself; the caller holds the skill-removal lock.
    fn remove_skill_locked(&self, slug: &str, mode: Removal) -> Result<RemoveOutcome> {
        let revoke = mode == Removal::Revoke;
        // Everything that depends on the turned-off state is read HERE, under
        // the lock, and nothing read before it is used. An own skill the user
        // turned off here is not free mode's: IT's removal must reach it.
        let mut unread: Option<anyhow::Error> = None;
        let own_off = {
            let conn = Connection::open(&self.db_path)
                .context("pusher: failed to open state DB to read a skill's record")?;
            let read = super::local::turned_off_own(&conn, slug);
            match (mode, read) {
                (Removal::PendingTurnedOff, Ok(Some(off))) => {
                    match super::local::turned_off_still_installed(&conn, slug, &off) {
                        Ok(false) => Some(off),
                        // IT stands behind it again: keep it parked.
                        Ok(true) => return Ok(RemoveOutcome::default()),
                        Err(e) => {
                            return Err(anyhow::Error::new(e).context(format!(
                                "pusher: could not read the install of turned-off skill {slug}; nothing was removed"
                            )))
                        }
                    }
                }
                // Turned on meanwhile, or already removed: not this pass's.
                (Removal::PendingTurnedOff, Ok(None)) => return Ok(RemoveOutcome::default()),
                (Removal::PendingTurnedOff | Removal::User, Err(e)) => {
                    return Err(e.context(format!(
                        "pusher: could not read whether skill {slug} is turned off; nothing was removed"
                    )))
                }
                (Removal::Revoke, Err(e)) => {
                    unread = Some(e);
                    None
                }
                (_, Ok(o)) => o,
            }
        };
        if own_off.is_none() {
            self.refuse_free_mode(slug, &resolve_skills_dir()?.join(slug))?;
        }
        let mut removed = false;
        let mut backup_failure: Option<String> = None;

        let skills_dir = resolve_skills_dir()?;
        let skill_dir = skills_dir.join(slug);
        let path_key = skill_dir.to_string_lossy().to_string();
        // Where the tree to remove is. A skill the user turned off is parked
        // in the data folder, outside every client folder, and is removed
        // THERE (never moved back into `~/.agents/skills`, which Codex and
        // Cursor read): the same steps, another source path.
        let tree_dir = match &own_off {
            Some(_) => super::local::parked_dir(self.root_dir.as_std_path(), slug),
            None => skill_dir.clone(),
        };
        let mut synced_backup: Option<PathBuf> = None;
        // What an own-skill uninstall reports, taken before anything changes.
        let own_info = {
            let (prov, installation_id) = match &own_off {
                Some(off) => (off.prov.clone(), off.installation_id.clone()),
                None => match Connection::open(&self.db_path) {
                    Ok(c) => (
                        marker_provenance(&c, &path_key),
                        super::marker::marker_key(&c, &path_key)
                            .and_then(|key| {
                                c.query_row(
                                    "SELECT installation_id FROM managed_path_markers \
                                     WHERE path = ?1",
                                    [key],
                                    |r| r.get::<_, Option<String>>(0),
                                )
                            })
                            .ok()
                            .flatten(),
                    ),
                    Err(_) => (Provenance::default(), None),
                },
            };
            prov.is_auto_managed().then(|| OwnRemoved {
                local_edits: tree_dir.is_dir() && own_tree_has_unuploaded_edits(&tree_dir, &prov),
                installation_id: installation_id.filter(|i| !i.is_empty()),
                prov,
            })
        };

        // Drop Claude Code's link before removing the canonical directory, so
        // a crash between the two leaves a dangling link rather than a live
        // link to deleted content.
        let mut unreadable: Option<PathBuf> = None;
        let mut client_roots = vec![("Claude Code", resolve_claude_link_dir()?)];
        client_roots.extend(antigravity_skills_link_dir().map(|d| ("Antigravity", d)));
        for (client, root) in client_roots {
            let link = root.join(slug);
            match self.client_entry_verdict(&root, slug, &skill_dir) {
                ClientEntry::Ours => {
                    let present = link.symlink_metadata().is_ok();
                    match super::links::unlink_dir_recorded(
                        &link,
                        self.owns_link_copy(&skill_dir, &link),
                        self.db_path.as_std_path(),
                    ) {
                        Ok(()) => {
                            self.forget_link_copy(&link);
                            clear_unreadable(self.db_path.as_std_path(), &link);
                            removed |= present
                        }
                        Err(e) => {
                            warn!(slug, client, error = %e, "pusher: failed to unlink the skill for a client")
                        }
                    }
                }
                // On a file system that ignores case `<root>/<slug>` also
                // opens an entry spelled differently (`MySkill` for
                // `myskill`): one that is not Scenery's own for this skill
                // is the user's and is left alone.
                ClientEntry::UsersCaseVariant => {
                    warn!(slug, client, "pusher: the client's entry differs only in capital letters and is not Scenery's; left as it is")
                }
                ClientEntry::Unprovable => {
                    warn!(slug, client, "pusher: the client's skills folder could not be listed and its entry for this skill could not be proven Scenery's; left as it is and reported");
                    unreadable.get_or_insert(link);
                }
            }
        }

        // Remove the canonical directory.
        if tree_dir.exists() || (own_off.is_some() && tree_dir.is_symlink()) {
            // Defense-in-depth: never delete Anthropic-native content.
            ownership::ensure_not_native(&tree_dir)?;
            // The row says what Scenery wrote here once, not what is here now:
            // the user may have replaced the folder since. Only one that is
            // provably Scenery's at this moment is deleted (a forged marker
            // file with no row proves nothing either). The parked tree of a
            // turned-off skill is in Scenery's own data folder.
            // ...and the row is this skill's ([`row_is_this_skill`]): on a
            // file system that ignores case `skill_dir` also opens the
            // user's `MySkill` for `myskill`, and its row (the user's own
            // skill) is not this skill's.
            if own_off.is_none() && !self.proves_own_dir_for(&skill_dir, slug, None) {
                removed |= self.leave_in_place(slug, &skill_dir, &path_key)?;
                if let Some(e) = unread {
                    return Err(unread_after_teardown(slug, e));
                }
                return Ok(RemoveOutcome {
                    removed,
                    backup_failure,
                    own: None,
                    left_in_place: Some(skill_dir),
                    incomplete: None,
                    unreadable,
                });
            }
            if own_off.is_some() && tree_dir.is_symlink() {
                anyhow::bail!(
                    "pusher: refusing to remove {}: the parked copy is a link",
                    tree_dir.display()
                );
            }
            let mut set_aside = false;
            // A tree that holds an online-only file (or another reparse point
            // that is not a link) is never copied or deleted: it is moved
            // whole into the backups, and that move is its backup. One left
            // in place earlier is looked at again, cheaply.
            if !tree_dir.is_symlink() {
                match self.settle_held(slug, &tree_dir) {
                    super::reparse_hold::Pass::Normal => {}
                    super::reparse_hold::Pass::Gone
                    | super::reparse_hold::Pass::Moved(_)
                    | super::reparse_hold::Pass::Removed(_) => set_aside = true,
                    super::reparse_hold::Pass::Stays { why, newly } => {
                        if revoke && own_off.is_none() {
                            return self
                                .held_left_in_place(
                                    slug, &skill_dir, &path_key, removed, unread, &why, newly,
                                )
                                .map(|mut o| {
                                    o.unreadable = unreadable.clone();
                                    o
                                });
                        }
                        anyhow::bail!("pusher: {why}");
                    }
                }
            }
            if !set_aside && !tree_dir.is_symlink() {
                // A whole-tree backup of a handed-over skill must succeed
                // (the tree stays otherwise, even for a revoke); a failed
                // edit backup of an auto-managed own skill does not stop a
                // revoke (kill switch), only a user uninstall.
                let whole_tree = |r: Result<()>| {
                    r.with_context(|| {
                        format!(
                            "pusher: refusing to remove {}: the user's own skill could not be backed up",
                            tree_dir.display()
                        )
                    })
                };
                let edit_backup = match &own_off {
                    Some(off) if off.from_synced => {
                        whole_tree(
                            super::local::back_up_whole_tree(
                                self.root_dir.as_std_path(),
                                slug,
                                &tree_dir,
                            )
                            .map(|b| synced_backup = Some(b)),
                        )?;
                        Ok(())
                    }
                    Some(off) => self.back_up_own_skill_before_removal(
                        slug,
                        &tree_dir,
                        &path_key,
                        Some(&off.prov),
                    ),
                    None => {
                        whole_tree(super::local::retire_synced(
                            self.db_path.as_std_path(),
                            self.root_dir.as_std_path(),
                            slug,
                            &skill_dir,
                        ))?;
                        // The user's OWN skill may hold edits nothing else
                        // has: back them up first.
                        self.back_up_own_skill_before_removal(slug, &skill_dir, &path_key, None)
                    }
                };
                if let Err(e) = edit_backup {
                    if !revoke {
                        return Err(e);
                    }
                    let msg = format!("{e:#}");
                    // The kill switch takes the skill out of the clients, but
                    // edits are never deleted without a backup: the tree is
                    // moved whole into the data folder (a rename needs no
                    // space). If even that fails the copy stays where it is
                    // and the removal reports the error.
                    let kept = keep_unbacked_edits(self.root_dir.as_std_path(), slug, &tree_dir)
                        .with_context(|| {
                            format!(
                                "pusher: the backup failed ({msg}) and the copy could not be set aside, so it was kept in place"
                            )
                        })?;
                    tracing::error!(
                        slug,
                        error = %msg,
                        kept = %kept.display(),
                        "pusher: backup failed during revoke; the edited copy was set aside whole (kill switch)"
                    );
                    backup_failure = Some(format!("{msg}; the copy is kept in the data folder"));
                    set_aside = true;
                }
            }
            crash_point(slug, "after_backup")?;
            if !set_aside {
                let gone = remove_dir_sidecar_last(&tree_dir).with_context(|| {
                    format!("pusher: failed to remove skill dir: {}", tree_dir.display())
                });
                match gone {
                    Ok(()) => {}
                    // A special entry that appeared after the check: what is
                    // left is moved whole, never deleted.
                    Err(e) if super::reparse_hold::is_refusal(&e) => {
                        match self.settle_held(slug, &tree_dir) {
                            super::reparse_hold::Pass::Stays { why, newly } => {
                                if revoke && own_off.is_none() {
                                    return self
                                        .held_left_in_place(
                                            slug, &skill_dir, &path_key, removed, unread, &why,
                                            newly,
                                        )
                                        .map(|mut o| {
                                            o.unreadable = unreadable.clone();
                                            o
                                        });
                                }
                                anyhow::bail!("pusher: {why}");
                            }
                            super::reparse_hold::Pass::Normal => return Err(e),
                            _ => {}
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            removed = true;
            crash_point(slug, "after_delete")?;
            info!(slug, "pusher: skill removed from ~/.agents/skills/");
        } else {
            debug!(
                slug,
                "pusher: skill dir absent — nothing to remove (idempotent)"
            );
        }

        // Only now that nothing of ours is left on disk, close the record of a
        // turned-off skill and drop the marker row.
        if let Some(off) = own_off {
            let conn = Connection::open(&self.db_path)
                .context("pusher: failed to open state DB to close a turned-off skill")?;
            super::local::finish_removal(
                &conn,
                self.root_dir.as_std_path(),
                off,
                synced_backup.as_deref(),
            )
            .context("pusher: could not close the record of a turned-off skill")?;
            removed = true;
        }
        crash_point(slug, "after_row_clear")?;
        removed |= self
            .delete_db_marker(&path_key)
            .context("pusher: failed to delete managed_path_markers for skill")?;

        if let Some(e) = unread {
            if let Some(b) = &backup_failure {
                tracing::error!(slug, error = %b, "pusher: backup failed during revoke");
            }
            return Err(unread_after_teardown(slug, e));
        }
        Ok(RemoveOutcome {
            removed,
            backup_failure,
            own: own_info,
            left_in_place: None,
            incomplete: None,
            unreadable,
        })
    }

    /// One look at a tree that may hold a special entry
    /// ([`super::reparse_hold::pass`]): moved whole into
    /// `restore-backups/<ts>/reparse-held/<slug>`, or left as it is.
    fn settle_held(&self, slug: &str, tree_dir: &Path) -> super::reparse_hold::Pass {
        let journal = self.journal();
        super::reparse_hold::pass(&super::reparse_hold::Mover {
            db: self.db_path.as_std_path(),
            journal: &journal,
            slug,
            src: tree_dir,
            source: JournalSource::Adopted,
            extra: serde_json::json!({}),
            who: "pusher",
        })
    }

    /// An IT removal (revoke, purge, deactivate) of a skill whose folder holds
    /// a special entry and cannot be moved whole: the kill switch still takes
    /// effect (Claude Code's link is already gone, and the install row and the
    /// revocation keep it from being served or run through Scenery). The
    /// folder stays exactly as it is, its marker row is KEPT (so discovery
    /// never takes it for the user's own skill and drift leaves it alone), the
    /// hold names that row, and `reparse_hold::revisit_all` retries the whole
    /// move quietly on later passes, dropping the row once the folder is
    /// moved or gone. The outcome says the removal is incomplete
    /// ([`Incomplete`]); it is logged once per change of state.
    #[allow(clippy::too_many_arguments)]
    fn held_left_in_place(
        &self,
        slug: &str,
        skill_dir: &Path,
        path_key: &str,
        removed: bool,
        unread: Option<anyhow::Error>,
        why: &str,
        newly: bool,
    ) -> Result<RemoveOutcome> {
        let db = self.db_path.as_std_path();
        let hold = super::reparse_hold::Hold::held(why)
            .at(skill_dir, slug)
            .with_marker(path_key);
        super::reparse_hold::note(db, skill_dir, &hold);
        if newly {
            warn!(
                slug,
                path = %skill_dir.display(),
                error = %why,
                "pusher: the skill folder holds a special file and could not be moved; it is left as it is (nothing deleted), the removal is reported as incomplete and retried quietly"
            );
        } else {
            debug!(slug, path = %skill_dir.display(), "pusher: the held skill folder is still left as it is");
        }
        if let Some(e) = unread {
            return Err(unread_after_teardown(slug, e));
        }
        Ok(RemoveOutcome {
            removed,
            backup_failure: None,
            own: None,
            left_in_place: Some(skill_dir.to_path_buf()),
            incomplete: Some(Incomplete {
                reason: super::reparse_hold::REASON_HELD,
                newly,
                path: skill_dir.to_path_buf(),
                slug: slug.to_string(),
            }),
            unreadable: None,
        })
    }

    /// The folder (or link) at a skill's path is not provably Scenery's: the
    /// user's content is not something a teardown removes, so this is not a
    /// failure. It stays as it is and the stale marker row goes, so nothing
    /// claims it again (a revoked skill's folder is then moved out whole, with
    /// a backup, by `tracked::reappear`). A row Scenery does not own the path
    /// by (legacy, or none) is not this function's to drop. Returns whether a
    /// row was removed.
    fn leave_in_place(&self, slug: &str, skill_dir: &Path, path_key: &str) -> Result<bool> {
        if super::reparse_hold::recorded(self.db_path.as_std_path(), skill_dir).is_some() {
            // Already reported once, when it could not be moved.
            debug!(slug, path = %skill_dir.display(), "pusher: the held skill folder is left as it is");
        } else {
            warn!(
                slug,
                path = %skill_dir.display(),
                "pusher: refusing to remove the directory — not Scenery-managed; left in place"
            );
        }
        if !self.owns_path_for(skill_dir, slug, None) {
            return Ok(false);
        }
        // Free mode's record of a handed-over skill closes with the row.
        super::local::retire_synced(
            self.db_path.as_std_path(),
            self.root_dir.as_std_path(),
            slug,
            skill_dir,
        )
        .context("pusher: could not close the free-mode record of a replaced skill")?;
        self.delete_db_marker(path_key)
            .context("pusher: failed to delete managed_path_markers for a replaced skill")
    }

    /// Before a teardown (revoke, purge, deactivate) deletes an auto-managed
    /// skill whose tree differs from what Scenery last wrote, copy the current
    /// tree into `restore-backups/<unique ts>/removed-own/<slug>` and journal
    /// it (`source = managed`, so uninstall does not put it back over newer
    /// work; the copy just stays on disk). An unedited own skill needs no
    /// backup. If the backup fails the delete is refused.
    fn back_up_own_skill_before_removal(
        &self,
        slug: &str,
        skill_dir: &Path,
        path_key: &str,
        prov_override: Option<&Provenance>,
    ) -> Result<()> {
        let prov = match prov_override {
            Some(p) => p.clone(),
            None => {
                let conn = Connection::open(&self.db_path)
                    .context("pusher: failed to open state DB for provenance")?;
                marker_provenance(&conn, path_key)
            }
        };
        if !prov.is_auto_managed() {
            return Ok(());
        }
        if !own_tree_has_unuploaded_edits(skill_dir, &prov) {
            return Ok(()); // exactly what Scenery wrote
        }
        self.back_up_tree(slug, skill_dir, "removed-own", "teardown_of_own_skill")
    }

    /// Copy `skill_dir` into `restore-backups/<unique ts>/<kind>/<slug>` and
    /// journal it (`source = managed`, so uninstall does not put it back over
    /// newer work). `Err` when either fails: the caller must not go on.
    fn back_up_tree(&self, slug: &str, skill_dir: &Path, kind: &str, reason: &str) -> Result<()> {
        let journal = self.journal();
        let src = camino::Utf8Path::from_path(skill_dir).ok_or_else(|| {
            anyhow::anyhow!("pusher: path is not valid UTF-8: {}", skill_dir.display())
        })?;
        let backup = journal
            .backup_tree_unique(kind, slug, src)
            .with_context(|| {
                format!(
                    "pusher: refusing to remove {}: could not back up the user's own skill first",
                    skill_dir.display()
                )
            })?;
        journal
            .append(
                JournalEntry::new(
                    JournalOp::FileDelete,
                    JournalSource::Managed,
                    skill_dir.to_string_lossy().to_string(),
                )
                .with_slug(slug)
                .with_backup_path(backup.to_string())
                .with_detail(serde_json::json!({"reason": reason})),
            )
            .context("pusher: failed to journal the own-skill backup")?;
        info!(slug, backup = %backup, "pusher: backed up own skill before removal");
        Ok(())
    }

    // ── MCP ───────────────────────────────────────────────────────────────────

    /// Does the live entry differ from the baseline recorded for it? False
    /// when there is no marker row or no live entry (a first install).
    fn mcp_entry_was_edited(&self, claude_json: &Path, slug: &str) -> bool {
        let path_key = format!("{}:{}", claude_json.display(), slug);
        let Ok(conn) = Connection::open(&self.db_path) else {
            return false;
        };
        let baseline: Option<String> = super::marker::marker_key(&conn, &path_key)
            .and_then(|key| {
                conn.query_row(
                    "SELECT source_sha256 FROM managed_path_markers WHERE path = ?1 AND kind = 'mcp'",
                    [key],
                    |r| r.get(0),
                )
            })
            .ok();
        let Some(baseline) = baseline else {
            return false;
        };
        let live = fs::read(claude_json)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|root| root.get("mcpServers")?.get(slug).cloned());
        live.is_some_and(|v| hex_sha256(v.to_string().as_bytes()) != baseline)
    }

    /// Add or update a `mcpServers.<slug>` entry in `~/.claude.json`.
    ///
    /// The entry shape written is:
    /// ```json
    /// { "command": "scenery", "args": ["mcp", "serve", "--server", "<slug>"] }
    /// ```
    ///
    /// The function holds an exclusive file lock on `~/.claude.json` for the
    /// entire read-modify-write cycle so concurrent pushes cannot corrupt the
    /// file.  If `~/.claude.json` does not exist, it is created with 0600
    /// permissions.
    ///
    /// Other entries in `mcpServers` (e.g. Anthropic's built-ins) are
    /// preserved.
    ///
    /// `brokered` classifies the restore-journal entry: `true` for
    /// credential-brokered servers routed through the gateway (has a
    /// `gateway_url`), `false` for directly-configured (`server_config`)
    /// servers. Either way the entry is `source=brokered`/`managed` — this
    /// pushed key only ever worked through Scenery, so uninstall removes
    /// it outright rather than restoring it.
    pub fn push_mcp(
        &self,
        slug: &str,
        installation_id: Option<&str>,
        brokered: bool,
    ) -> Result<()> {
        if reconciler_disabled() {
            return Ok(());
        }
        // Windows: client configs are held until the Clients plan.
        scenery_core::platform::require_client_config_ready("MCP entry write")?;

        let claude_json = resolve_claude_json()?;

        let entry_value = scenery_mcp_entry(slug);

        // An entry the person edited since the last install is left exactly as
        // it is: writing the pristine copy again would drop the edit and move
        // the baseline onto it, so the drift scan would never report it. The
        // entry is the same for every install of this slug, so nothing is lost
        // by keeping it; a restore drops the marker first and so still writes.
        if self.mcp_entry_was_edited(&claude_json, slug) {
            info!(
                slug,
                "pusher: kept the edited MCP entry; the drift scan reports it"
            );
            return Ok(());
        }

        modify_claude_json(&claude_json, |root| {
            // Ensure root is an object.
            if !root.is_object() {
                *root = Value::Object(serde_json::Map::new());
            }
            if let Value::Object(ref mut top_map) = root {
                let servers = top_map
                    .entry("mcpServers".to_string())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if let Value::Object(ref mut srv_map) = servers {
                    srv_map.insert(slug.to_string(), entry_value.clone());
                }
            }
        })
        .with_context(|| format!("pusher: failed to modify ~/.claude.json for mcp slug={slug}"))?;

        // Upsert SQLite marker (virtual key: path:<slug>).
        let path_key = format!("{}:{}", claude_json.display(), slug);
        let sha256 = hex_sha256(entry_value.to_string().as_bytes());
        let now_ts = scenery_core::timefmt::now_rfc3339();
        self.upsert_db_marker(&path_key, "mcp", slug, installation_id, &sha256, &now_ts)
            .context("pusher: failed to upsert managed_path_markers for mcp")?;

        let source = if brokered {
            JournalSource::Brokered
        } else {
            JournalSource::Managed
        };
        self.journal_push(
            JournalEntry::new(
                JournalOp::ArtifactPush,
                source,
                claude_json.to_string_lossy().to_string(),
            )
            .with_slug(slug)
            .with_client("Claude Code")
            .with_detail(serde_json::json!({
                "server_key": slug,
                "mcp_key": "mcpServers",
                "installation_id": installation_id,
            })),
        );

        info!(slug, "pusher: MCP entry written to ~/.claude.json");
        Ok(())
    }

    /// Remove the `mcpServers.<slug>` entry from `~/.claude.json`.
    ///
    /// Idempotent — returns `Ok(false)` (silently) if the file or the entry
    /// is absent, `Ok(true)` if an entry or marker row was removed.
    pub fn remove_mcp(&self, slug: &str) -> Result<bool> {
        if reconciler_disabled() {
            return Ok(false);
        }
        // Windows: client configs are held until the Clients plan; nothing
        // (not even the marker row) is removed.
        scenery_core::platform::require_client_config_ready("MCP entry removal")?;

        let claude_json = resolve_claude_json()?;
        let path_key = format!("{}:{}", claude_json.display(), slug);

        // Delete SQLite marker first.
        let mut removed = self
            .delete_db_marker(&path_key)
            .context("pusher: failed to delete managed_path_markers for mcp")?;

        if !claude_json.exists() {
            debug!(
                slug,
                "pusher: ~/.claude.json absent — nothing to remove (idempotent)"
            );
            return Ok(removed);
        }

        let mut entry_present = false;
        modify_claude_json(&claude_json, |root| {
            if let Some(Value::Object(ref mut map)) = root.get_mut("mcpServers") {
                entry_present = map.remove(slug).is_some();
            }
        })
        .with_context(|| {
            format!("pusher: failed to modify ~/.claude.json for mcp removal slug={slug}")
        })?;

        removed |= entry_present;
        if entry_present {
            info!(slug, "pusher: MCP entry removed from ~/.claude.json");
        }
        Ok(removed)
    }

    /// Remove Scenery-owned `~/.claude.json` MCP entries that no live
    /// `mcp_installations` row backs any more, returning the slugs removed.
    ///
    /// For a revoke whose `mcp_installations` row is already gone (deleted by
    /// an older runner, or by a failed teardown) nothing local maps the
    /// server UUID to its slug, so the entry could never be removed by key.
    /// An entry counts as Scenery's only when BOTH hold: a `kind = 'mcp'`
    /// marker row exists for exactly `<claude.json>:<slug>`, and the live
    /// entry is still byte-for-byte what [`Self::push_mcp`] writes. A marker
    /// whose entry the user has since replaced or removed is dropped without
    /// touching the entry. Anything without a marker row is never touched.
    ///
    /// Not serialized against another server's install (events lock per
    /// artifact key; taking every lock is not feasible), so the race is
    /// closed by re-checking, per slug, for a live row at the point of each
    /// destructive step: inside `modify_claude_json`'s file lock right before
    /// the entry is removed, and in one `BEGIN IMMEDIATE` transaction with the
    /// marker delete. An install upserts its row BEFORE it writes the entry
    /// or marker, so a row that appears after the initial read is seen by
    /// the re-check and the slug is skipped (never removed, never re-pushed
    /// by anyone else). A row that has not been upserted yet cannot have
    /// pushed anything, so there is nothing fresh to lose.
    ///
    /// Markers are read BEFORE the live rows, which covers an install that
    /// finished entirely between the two reads.
    pub fn remove_orphaned_mcp_entries(&self) -> Result<OrphanSweep> {
        self.sweep_orphaned_mcp_entries(&|| {})
    }

    /// [`Self::remove_orphaned_mcp_entries`] with a hook that runs right
    /// after the initial live-row read (test seam for the reinstall race).
    pub(crate) fn sweep_orphaned_mcp_entries(
        &self,
        after_live_read: &dyn Fn(),
    ) -> Result<OrphanSweep> {
        if reconciler_disabled() {
            return Ok(OrphanSweep::default());
        }
        // Windows: client configs are held until the Clients plan.
        scenery_core::platform::require_client_config_ready("orphaned MCP entry sweep")?;
        let claude_json = resolve_claude_json()?;
        let prefix = format!("{}:", scenery_core::path_key::stored(&claude_json));

        let conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB for orphaned mcp lookup")?;
        let mut stmt = conn
            .prepare("SELECT path, slug FROM managed_path_markers WHERE kind = 'mcp'")
            .context("pusher: failed to prepare mcp marker lookup")?;
        let markers = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .context("pusher: failed to query mcp markers")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("pusher: failed to read mcp markers")?;
        let live: std::collections::HashSet<String> = {
            let mut stmt = conn
                .prepare("SELECT mcp_server_name FROM mcp_installations")
                .context("pusher: failed to prepare mcp_installations lookup")?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .context("pusher: failed to query mcp_installations")?
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("pusher: failed to read mcp_installations")?;
            names.iter().map(|n| crate::mcp_server_slug(n)).collect()
        };
        after_live_read();

        let mut sweep = OrphanSweep::default();
        for (path, slug) in markers {
            if path != format!("{prefix}{slug}") || live.contains(&slug) {
                continue;
            }
            let expected = scenery_mcp_entry(&slug);
            let mut entry_removed = false;
            if claude_json.exists() {
                let mut recheck_err: Option<anyhow::Error> = None;
                modify_claude_json(&claude_json, |root| {
                    // Under the file lock: a row now present means a
                    // reinstall landed after our read; leave it alone.
                    match self.slug_has_live_row(&slug) {
                        Ok(true) => return,
                        Ok(false) => {}
                        Err(e) => {
                            recheck_err = Some(e);
                            return;
                        }
                    }
                    if let Some(Value::Object(ref mut map)) = root.get_mut("mcpServers") {
                        if map.get(&slug) == Some(&expected) {
                            map.remove(&slug);
                            entry_removed = true;
                        }
                    }
                })
                .with_context(|| {
                    format!("pusher: failed to modify ~/.claude.json for orphaned mcp slug={slug}")
                })?;
                if let Some(e) = recheck_err {
                    return Err(e);
                }
            }
            let marker_removed = self
                .delete_orphan_marker_if_no_row(&path, &slug)
                .context("pusher: failed to delete orphaned managed_path_markers for mcp")?;
            if entry_removed {
                info!(
                    slug,
                    "pusher: orphaned MCP entry removed from ~/.claude.json"
                );
                sweep.entries_removed.push(slug);
            } else if marker_removed {
                sweep.markers_dropped.push(slug);
            }
        }
        Ok(sweep)
    }

    /// Does any `mcp_installations` row currently map to `slug`?
    fn slug_has_live_row(&self, slug: &str) -> Result<bool> {
        let conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB for live-row recheck")?;
        slug_has_row(&conn, slug)
    }

    /// Delete the marker unless a row for `slug` exists, atomically: the
    /// `IMMEDIATE` transaction blocks a concurrent install's row upsert, so
    /// the check and the delete cannot straddle it.
    fn delete_orphan_marker_if_no_row(&self, path: &str, slug: &str) -> Result<bool> {
        let mut conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB for marker deletion")?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .context("pusher: failed to begin marker deletion transaction")?;
        if slug_has_row(&tx, slug)? {
            return Ok(false);
        }
        let n = tx
            .execute(
                "DELETE FROM managed_path_markers WHERE path = ?1",
                rusqlite::params![path],
            )
            .context("pusher: failed to delete managed_path_markers row")?;
        tx.commit()
            .context("pusher: failed to commit marker deletion")?;
        Ok(n > 0)
    }

    // ── SQLite helpers ────────────────────────────────────────────────────────

    /// Provenance for the marker about to be written at `path` for `slug`:
    /// the pending auto-manage takeover's ids when one exists, else the
    /// existing row's, else legacy (all `None`).
    fn provenance_for(&self, slug: &str, path: &str) -> Provenance {
        let Ok(conn) = Connection::open(&self.db_path) else {
            return Provenance::default();
        };
        let pending = conn
            .query_row(
                "SELECT origin, skill_id, skill_uuid FROM adopt_pending_takeovers \
                 WHERE slug = ?1 AND origin IS NOT NULL",
                [slug],
                |row| {
                    Ok(Provenance {
                        origin: row.get(0)?,
                        skill_id: row.get(1)?,
                        skill_uuid: row.get(2)?,
                        ..Default::default()
                    })
                },
            )
            .ok();
        match pending {
            Some(p) if p.origin.as_deref() == Some(ORIGIN_AUTO_MANAGED) => p,
            _ => {
                let existing = marker_provenance(&conn, path);
                Provenance {
                    tree_hash: None,
                    hash_version: None,
                    ..existing
                }
            }
        }
    }

    fn upsert_db_marker(
        &self,
        path: &str,
        kind: &str,
        slug: &str,
        installation_id: Option<&str>,
        sha256: &str,
        migrated_at: &str,
    ) -> Result<()> {
        let conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB for marker upsert")?;

        // Check if a row exists.
        let already = is_already_marked(&conn, path)
            .context("pusher: failed to check managed_path_markers")?;

        if already {
            // Refresh the hash: Scenery just wrote this content, and the
            // path+hash ownership check (F13) must keep recognising it.
            super::marker::marker_key(&conn, path)
                .and_then(|key| {
                    conn.execute(
                        "UPDATE managed_path_markers SET source_sha256 = ?1 WHERE path = ?2",
                        rusqlite::params![sha256, key],
                    )
                })
                .context("pusher: failed to refresh source_sha256 in managed_path_markers")?;
            // Update installation_id if provided.
            if let Some(id) = installation_id {
                update_db_marker_installation_id(&conn, path, id)
                    .context("pusher: failed to update installation_id in managed_path_markers")?;
            }
        } else {
            let marker = ManagedPathMarker {
                path: path.to_string(),
                kind: kind.to_string(),
                slug: slug.to_string(),
                installation_id: installation_id.map(str::to_string),
                source_sha256: sha256.to_string(),
                migrated_at: migrated_at.to_string(),
            };
            insert_db_marker(&conn, &marker)
                .context("pusher: failed to insert managed_path_markers row")?;
        }

        Ok(())
    }

    /// Returns whether a row was actually deleted.
    fn delete_db_marker(&self, path: &str) -> Result<bool> {
        let conn = Connection::open(&self.db_path)
            .context("pusher: failed to open state DB for marker deletion")?;
        let n = super::marker::marker_key(&conn, path)
            .and_then(|key| {
                conn.execute(
                    "DELETE FROM managed_path_markers WHERE path = ?1",
                    rusqlite::params![key],
                )
            })
            .context("pusher: failed to delete managed_path_markers row")?;
        Ok(n > 0)
    }
}

// ── Active-skill self-heal ──────────────────────────────────────────────────────
//
// RETIRED (this branch): `reclaim_active_skills`, the pre-v1.0.51 one-shot
// pass that materialised legacy installer symlinks at `resolve_skills_dir()/
// <slug>` into real F2-managed directories.
//
// The pivot moved `resolve_skills_dir()` to `~/.agents/skills`, a path that
// did not exist before the pivot, so the legacy symlink it looked for cannot
// be there — the pass was dormant. What it *could* still do was drive an
// unguarded `remove_file` into a now-shared root that `npx skills`, Cursor
// and Codex users populate. `push_missing_active_skills` below already covers
// the real job (re-push any active skill missing from the canonical root, and
// its link step heals whatever sits at the old Claude path), so the pass was
// removed rather than re-documented.

/// One-shot startup pass: for every active skill in `installed_skills`, if its
/// canonical `~/.agents/skills/<slug>` directory is **entirely absent**,
/// re-push it from the installed copy so the skill reappears for every client
/// (and gets re-linked at `~/.claude/skills/<slug>` for Claude Code).
///
/// This heals machines whose native skill dirs were removed out-of-band — e.g.
/// the v1.0.67 cleanup pass that (incorrectly) deleted installed skills along
/// with Scenery's own command-skills. Going forward it also self-heals any
/// user-installed skill dir that gets deleted while the daemon is down, and —
/// since the pivot to `~/.agents/skills` — any active skill that only has a
/// stale/legacy path at the old Claude location: `push_skill`'s link step
/// resolves that when this pass calls it. This subsumes the retired
/// `reclaim_active_skills` pass (see the note above).
///
/// It keys on the LOCAL state only: an `installed_skills` row with
/// `current_status = 'active'` whose canonical folder is absent, pushed from
/// `<install_root>/active/` (the version that row has active). So it is never
/// an install path of its own: an install refused before the layout makes
/// nothing active (`reconciler::install_verified_version`); one the push's
/// backstop refuses after the layout keeps the new version active with its
/// row, and this pass then pushes it like any active skill, through the same
/// refusals (nothing is put back); a deactivated tool's row is no longer
/// active, and a revoked one is
/// skipped here as well. A purge is not covered: when it cannot delete the
/// skill's folder in the data folder it keeps the skill's rows, still
/// active, so this pass pushes that tool back into every client at the next
/// start if its `active` copy can still be read (a known gap of the purge,
/// tracked on the board). The push itself applies every push refusal.
///
/// Only acts on missing paths: existing real dirs are left to F2/drift. Reads
/// SKILL.md plus sibling files from `<install_root>/active/`. Per-skill
/// failures are logged at WARN and do not abort the pass. Returns the number
/// of skills re-pushed.
pub fn push_missing_active_skills(state: &AppState, pusher: &ManagedPathsPusher) -> Result<usize> {
    if reconciler_disabled() {
        return Ok(0);
    }
    let active = state
        .list_active_installed_skills()
        .context("heal: failed to list active installed skills")?;
    if active.is_empty() {
        return Ok(0);
    }

    let skills_dir = resolve_skills_dir()?;
    let mut healed: usize = 0;

    for (skill_id, install_root, active_version) in active {
        let target = skills_dir.join(&skill_id);
        // Skip anything that already exists on disk (real dir or symlink) —
        // those are owned by F2/reclaim/drift, not this heal pass.
        if target.exists() || target.is_symlink() {
            continue;
        }
        // Never an install path for a revoked tool whose teardown has not
        // run yet (the row is still active). Fail closed, as every install
        // does: an unreadable cache counts as revoked.
        let registry_id = crate::sync::reconciler::registry_key_for(state, &skill_id);
        if scenery_core::revocation::is_revoked(state, "skill", &registry_id, Some(&active_version))
            .unwrap_or(true)
        {
            tracing::warn!(skill_id = %skill_id, "heal: the skill is revoked (or that could not be read); not re-pushed");
            continue;
        }
        let active_dir = Path::new(&install_root).join("active");
        let skill_md_path = active_dir.join("SKILL.md");
        let bytes = match fs::read(&skill_md_path) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(
                    skill_id = %skill_id,
                    path = %skill_md_path.display(),
                    error = %e,
                    "heal: cannot read SKILL.md from installed copy — skipping"
                );
                continue;
            }
        };
        let refs = scenery_core::pack::collect_tree_files(&active_dir);

        match pusher.push_skill_files(&skill_id, None, &bytes, &refs, false) {
            Ok(_) => {
                healed += 1;
                info!(skill_id, "heal: re-pushed missing installed skill dir");
            }
            Err(e) => tracing::warn!(
                skill_id = %skill_id,
                error = %e,
                "heal: push_skill failed (non-fatal)"
            ),
        }
    }

    Ok(healed)
}

// ── Adopt-discovery push ──────────────────────────────────────────────────────

/// Push a skill from `source_path` (the discovery's on-disk location, e.g.
/// `~/.agents/skills/<slug>`) into `~/.agents/skills/<slug>/` as a real
/// F2-managed directory (linked at `~/.claude/skills/<slug>` for Claude
/// Code). Called from the SSE handler when the user adopts a discovery via
/// the portal.
///
/// For `kind="skill"` we read `<source_path>/SKILL.md` plus any sibling files
/// (prompts/, etc.) and hand them to `push_skill`. For other kinds we no-op
/// for now — plugin/mcp adopt is deferred to the same future release as
/// publish.
pub async fn push_adopted_discovery(
    state: &Arc<AppState>,
    slug: &str,
    kind: &str,
    source_path: &str,
) -> Result<()> {
    if reconciler_disabled() {
        return Ok(());
    }
    if kind != "skill" {
        tracing::debug!(slug, kind, "adopt: kind is not 'skill' — push deferred");
        return Ok(());
    }

    // Source IS the canonical managed directory: pushing it onto itself would
    // be refused as a collision. Conversion to managed happens when the
    // published version installs (reconciler + takeover), not from here, so a
    // pending-review adopt never marks the user's copy managed early.
    if super::takeover::source_is_canonical_dest(slug, Path::new(source_path)) {
        info!(
            slug,
            source = %source_path,
            "adopt: source_path is the canonical managed directory — \
             conversion to managed happens when the published version installs"
        );
        return Ok(());
    }

    let slug = slug.to_string();
    let source_path = source_path.to_string();
    let state_clone = Arc::clone(state);

    tokio::task::spawn_blocking(move || -> Result<()> {
        let source_dir = PathBuf::from(&source_path);
        let skill_md_path = source_dir.join("SKILL.md");
        let skill_md_bytes = fs::read(&skill_md_path).with_context(|| {
            format!("adopt: cannot read SKILL.md at {}", skill_md_path.display())
        })?;

        // Collect sibling files (everything except SKILL.md and our own
        // marker) so prompts/, scripts/ and other adjacent assets travel with
        // the skill into the managed dir, executable bits included.
        let refs = scenery_core::pack::collect_tree_files(&source_dir);

        let pusher = ManagedPathsPusher::new(&state_clone);
        pusher
            .push_skill_files(&slug, None, &skill_md_bytes, &refs, false)
            .context("adopt: push_skill failed")?;
        info!(
            slug,
            source = %source_path,
            "adopt: discovery pushed into ~/.agents/skills/"
        );
        Ok(())
    })
    .await
    .context("adopt: spawn_blocking panicked")?
}

// ── Path resolution ───────────────────────────────────────────────────────────

fn resolve_home() -> Result<PathBuf> {
    scenery_core::home::home_dir()
        .ok_or_else(|| anyhow::anyhow!("pusher: HOME directory not resolvable"))
}

/// The canonical managed-skill root: `~/.agents/skills/`.
fn resolve_skills_dir() -> Result<PathBuf> {
    Ok(resolve_home()?.join(".agents").join("skills"))
}

/// Where Claude Code looks: `~/.claude/skills/`. Scenery places only
/// symlinks here — never real content.
fn resolve_claude_link_dir() -> Result<PathBuf> {
    Ok(resolve_home()?.join(".claude").join("skills"))
}

/// Antigravity's global skills dir, `~/.gemini/config/skills/`, returned only
/// when Antigravity is present (`~/.gemini/config/` exists) so a machine
/// without it never gets a stray `~/.gemini` tree. Same path on every OS.
pub(crate) fn antigravity_skills_link_dir() -> Option<PathBuf> {
    let config = resolve_home().ok()?.join(".gemini").join("config");
    config.is_dir().then(|| config.join("skills"))
}

/// Return `true` if the F2-managed copy for `slug` is present on disk, i.e.
/// `~/.agents/skills/<slug>/SKILL.md` exists.
///
/// Used by the adopt-publish takeover flow (`managed_paths::takeover`) to
/// confirm the Scenery-managed replacement actually landed before removing
/// the original discovered `source_path` it is replacing.
pub fn managed_skill_present(slug: &str) -> Result<bool> {
    let skills_dir = resolve_skills_dir()?;
    Ok(skills_dir.join(slug).join("SKILL.md").exists())
}

/// Is the canonical projection of `slug` on disk — `SKILL.md` plus the
/// `.scenery-managed.json` marker under `~/.agents/skills/<slug>`?
///
/// The daemon flips `installed_skills` to `active` BEFORE it pushes, so that
/// row alone does not mean the files exist. The authoritative signal for
/// `scenery skill install` is the outcome the daemon records
/// (`projection_outcome`); this is only the fallback used when the daemon
/// never reported one. Resolves `~` with the same function the pusher uses.
pub fn canonical_projection_present(slug: &str) -> Result<bool> {
    Ok(canonical_projection_present_in(&resolve_home()?, slug))
}

/// Is the full projection of `slug` intact — canonical dir + marker AND the
/// Claude link? Always `true` when the filesystem reconciler is disabled.
pub fn projection_intact(slug: &str) -> Result<bool> {
    Ok(projection_state(slug)? == ProjectionState::Intact)
}

/// Result of checking a skill's projection directly on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionState {
    /// Canonical dir + marker, and the Claude path is a symlink to it (or a
    /// Scenery-marked copy), or the filesystem reconciler is disabled.
    Intact,
    /// A real directory Scenery does not own sits at the Claude link path.
    LinkBlocked(PathBuf),
    /// Missing or stale pieces; the daemon still has work to do.
    Incomplete,
}

/// Direct, read-only check of `slug`'s projection (see [`ProjectionState`]).
pub fn projection_state(slug: &str) -> Result<ProjectionState> {
    if reconciler_disabled() {
        return Ok(ProjectionState::Intact);
    }
    Ok(projection_state_in(&resolve_home()?, slug))
}

fn projection_state_in(home: &Path, slug: &str) -> ProjectionState {
    if !canonical_projection_present_in(home, slug) {
        return ProjectionState::Incomplete;
    }
    let canonical = home.join(".agents").join("skills").join(slug);
    let link = home.join(".claude").join("skills").join(slug);
    if link.is_symlink() {
        return match super::links::link_is_intact(&canonical, &link) {
            Ok(true) => ProjectionState::Intact,
            _ => ProjectionState::Incomplete,
        };
    }
    if link.exists() {
        return if ownership::is_scenery_managed(&link) {
            ProjectionState::Intact
        } else {
            ProjectionState::LinkBlocked(link)
        };
    }
    ProjectionState::Incomplete
}

fn canonical_projection_present_in(home: &Path, slug: &str) -> bool {
    let dir = home.join(".agents").join("skills").join(slug);
    dir.join("SKILL.md").exists() && dir.join(ownership::MANAGED_MARKER_FILENAME).exists()
}

fn slug_has_row(conn: &Connection, slug: &str) -> Result<bool> {
    let mut stmt = conn
        .prepare("SELECT mcp_server_name FROM mcp_installations")
        .context("pusher: failed to prepare mcp_installations lookup")?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .context("pusher: failed to query mcp_installations")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("pusher: failed to read mcp_installations")?;
    Ok(names.iter().any(|n| crate::mcp_server_slug(n) == slug))
}

/// The `mcpServers.<slug>` entry Scenery writes for a managed MCP server.
fn scenery_mcp_entry(slug: &str) -> Value {
    serde_json::json!({
        "command": "scenery",
        "args": ["mcp", "serve", "--server", slug],
    })
}

fn resolve_claude_json() -> Result<PathBuf> {
    Ok(resolve_home()?.join(".claude.json"))
}

// ── Atomic write ──────────────────────────────────────────────────────────────

/// Write `content` to `dest` via a sibling temp file + atomic rename.
fn atomic_write(dest: &Path, content: &[u8]) -> Result<()> {
    atomic_write_with_mode(dest, content, false)
}

/// Borrow `(path, bytes)` pairs as non-executable files for the shared writer.
fn as_plain_files(files: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8], bool)> {
    files
        .iter()
        .map(|(rel, bytes)| (rel.as_str(), bytes.as_slice(), false))
        .collect()
}

/// Write `content` to `dest` through a temp file in the same directory.
/// `executable` gives the file execute bits matching its read bits (the umask
/// still decides who may read it), so a skill's `scripts/` stay runnable.
///
/// The temp name is the full file name plus a suffix, not `with_extension`:
/// that would map both `run.sh` and `run.tmp` to `run.tmp`, and the second
/// write would clobber the first file.
fn atomic_write_with_mode(dest: &Path, content: &[u8], executable: bool) -> Result<()> {
    let mut tmp_name = dest.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".scenery-tmp");
    let tmp = dest.with_file_name(tmp_name);
    fs::write(&tmp, content)
        .with_context(|| format!("pusher: failed to write tmp file: {}", tmp.display()))?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&tmp)
            .with_context(|| format!("pusher: failed to stat {}", tmp.display()))?
            .permissions()
            .mode();
        fs::set_permissions(
            &tmp,
            fs::Permissions::from_mode(mode | ((mode & 0o444) >> 2)),
        )
        .with_context(|| format!("pusher: failed to chmod {}", tmp.display()))?;
    }
    fs_retry::rename(&tmp, dest).with_context(|| {
        format!(
            "pusher: failed to rename {} → {}",
            tmp.display(),
            dest.display()
        )
    })?;
    // Windows: the bit is a row in state.db keyed by the file's path (only
    // where it differs from the `#!` rule), recorded once the file is in place.
    #[cfg(windows)]
    scenery_core::exec_bit::set_executable(dest, executable).with_context(|| {
        format!(
            "pusher: failed to record the executable bit of {}",
            dest.display()
        )
    })?;
    #[cfg(not(any(unix, windows)))]
    let _ = executable;
    Ok(())
}

// ── SHA-256 helper ────────────────────────────────────────────────────────────

fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

// ── ~/.claude.json read-lock-modify-write ─────────────────────────────────────

/// Modify `~/.claude.json` atomically and safely under concurrent access.
///
/// Uses a **separate lock file** (`~/.claude.json.lock`) rather than locking
/// the JSON file itself. This avoids the POSIX rename + flock race where a
/// thread opens the target file before a rename and ends up holding an fd to
/// the orphaned (pre-rename) inode, reading stale content.
///
/// Protocol:
/// 1. Open/create the lock file (`~/.claude.json.lock`) and acquire an exclusive flock.
/// 2. Read current `~/.claude.json` via `fs::read_to_string` (sees the latest rename).
/// 3. Parse, mutate, serialise.
/// 4. Write to a thread-unique temp file in the same directory.
/// 5. Atomic rename: temp → `~/.claude.json`.
/// 6. Release the flock.
///
/// If `~/.claude.json` does not exist it is created with 0600 permissions.
fn modify_claude_json<F>(path: &Path, mutate: F) -> Result<()>
where
    F: FnOnce(&mut Value),
{
    let parent_dir = path.parent().ok_or_else(|| {
        anyhow::anyhow!("pusher: path has no parent directory: {}", path.display())
    })?;

    // Step 1: acquire an exclusive lock on a stable lock file (not the JSON
    // file itself, which gets replaced on every write).
    let lock_path = parent_dir.join(".claude.json.lock");
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // JUSTIFICATION: lock file is used only for flock; we never write to it,
        // so we must not truncate any advisory data another process might store.
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("pusher: failed to open lock file: {}", lock_path.display()))?;
    lock_file.lock_exclusive().with_context(|| {
        format!(
            "pusher: failed to acquire exclusive lock: {}",
            lock_path.display()
        )
    })?;

    // Step 2: read current JSON (re-open by path so we always see the latest
    // rename, even if another writer swapped the file since we took the lock).
    let content = if path.exists() {
        fs::read_to_string(path)
            .with_context(|| format!("pusher: failed to read: {}", path.display()))?
    } else {
        String::new()
    };

    // Step 3: parse and mutate.
    let mut root: Value = if content.trim().is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(&content)
            .context("pusher: ~/.claude.json contains invalid JSON — aborting push")?
    };

    mutate(&mut root);

    let new_content = serde_json::to_string_pretty(&root)
        .context("pusher: failed to serialise ~/.claude.json")?;
    // Round-trip sanity check.
    let _: Value =
        serde_json::from_str(&new_content).context("pusher: serialised JSON did not round-trip")?;

    // Step 4: atomic replace, keeping the file's mode (0600 on first create).
    atomic_file::write_atomic(path, new_content.as_bytes(), Some(0o600))
        .with_context(|| format!("pusher: failed to replace {}", path.display()))?;

    // Step 5: release the lock.  `fs2` unlocks when the file handle drops.
    // Explicitly drop to make the release point clear.
    drop(lock_file);

    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "pusher_tests.rs"]
mod tests;

/// What a user reads after an uninstall that left something at the skill's
/// path: the removal takes everything that is provably Scenery's, so whatever
/// is still there is the user's own. `None` when nothing is there.
pub fn left_in_place_note(slug: &str) -> Option<String> {
    let dir = resolve_skills_dir().ok()?.join(slug);
    fs::symlink_metadata(&dir).ok()?;
    Some(format!(
        "The folder at {} was not put there by Scenery, so it was left as it is.",
        scenery_core::path_mask::mask_user_paths(&dir.to_string_lossy())
    ))
}

/// Delete the tree at `dir`, its `.scenery-managed.json` last: a delete cut
/// short leaves the proof that the rest is Scenery's, so the retry finishes it.
/// Links inside are unlinked, never followed.
/// Each entry is classified first and removed without following it
/// ([`super::reparse_hold::remove_entry`]): a link as a link, and on Windows a
/// special entry (an online-only file) is never removed (the error is
/// [`super::reparse_hold::is_refusal`]).
fn remove_dir_sidecar_last(dir: &Path) -> std::io::Result<()> {
    let sidecar = dir.join(ownership::MANAGED_MARKER_FILENAME);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path() == sidecar {
            continue;
        }
        super::reparse_hold::remove_entry(&entry.path())?;
    }
    fs_retry::remove_dir_all(dir)
}

/// Move an edited skill tree whole to `<data>/kept-edits/<slug>-<token>`
/// (same filesystem, so a rename). Returns where it went.
fn keep_unbacked_edits(data_root: &Path, slug: &str, tree: &Path) -> Result<std::path::PathBuf> {
    let dir = data_root.join("kept-edits");
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let dest = dir.join(format!(
        "{slug}-{}",
        scenery_core::safe_copy::unique_token()
    ));
    fs_retry::rename(tree, &dest).with_context(|| format!("moving {} aside", tree.display()))?;
    Ok(dest)
}

#[cfg(test)]
#[path = "pusher_revoke_tests.rs"]
mod revoke_tests;

#[cfg(test)]
#[path = "pusher_case_tests.rs"]
mod case_tests;

#[cfg(test)]
#[path = "pusher_replaced_tests.rs"]
mod replaced_tests;
