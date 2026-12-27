//! The kill switch for a revoked skill whose folder comes back.
//!
//! IT revokes a skill; the revoke teardown removes it from every client
//! folder and drops its marker row. If the user (or an agent) then copies a
//! saved copy back to `~/.agents/skills/<slug>` (or `~/.claude/skills/<slug>`,
//! or any other client root), the pusher no longer owns that path and leaves
//! it alone, so the revoked skill would keep loading in every AI client. This
//! module finds such a folder and takes it out again, every time it appears:
//!
//! 1. **Back up first.** The entry (a folder or a link) is moved whole into
//!    `restore-backups/<ts>/revoked-reappeared/<slug>` (a rename; a copy, then
//!    a delete, across file systems), with a restore journal entry
//!    (`adopted` / `file_delete`, `detail.reason = "revoked_skill_reappeared"`)
//!    written before the move, so `scenery uninstall` puts it back. A move or
//!    copy that fails takes the journal entry back and changes nothing; the
//!    next pass retries. A folder holding an online-only file (Windows; see
//!    [`super::super::reparse_hold`]) is only ever renamed, never copied:
//!    when the rename fails it stays exactly as it is, and the hold is
//!    recorded so later passes make no backup and report it only once. At
//!    most one copy of an entry is made while it stays (a copy whose source
//!    could not be removed is recorded too).
//! 2. **Out of every client folder.** Every client root is covered (the same
//!    list as [`super::client_roots`]).
//! 3. **Reported.** An `auto_manage_attempts` row (status `revoked`, reason
//!    `revoked_skill_reappeared`) and an audit event `revoked_skill_reappeared`
//!    (uploaded with the other audit events) per entry.
//!
//! # Which folder is the revoked skill (identity)
//!
//! The revocation names a registry id. The folder it would be in is the local
//! name this device recorded for that id (`skill_local_names`), else, for the
//! user's own private id `<owner_namespace>~<slug>`, `<slug>`, else the id
//! itself (a catalog skill installs under its registry name). An own private
//! id is exact by construction: auto-manage registers a folder named `<slug>`
//! under exactly `<owner_namespace>~<slug>`, so any folder of that name IS that
//! skill. A folder of that name is NOT the revoked skill, and is never
//! touched, when the database says it is something else:
//!
//! - free mode owns the name (`local_managed` marker, or a `local_items` skill
//!   row that is not `removed`/`synced`): free mode is never touched by paid
//!   paths, whatever an IT revoke of the same name says;
//! - a `managed_path_markers` row exists for the name (a live Scenery install
//!   of another skill, or a teardown still in progress: the revoke teardown
//!   owns that one);
//! - a tracked skill uses the name ([`super`] neutralizes those);
//! - the revoked id has no mapping of its own and another registry id is
//!   mapped to the folder (the user's private `adam~pdf` kept in `pdf` is not
//!   the revoked catalog `pdf`; the reconciler's `revoke_target_folder` rule).
//!
//! Anything else of that name cannot be told apart from a copy-back by the
//! database, and file contents cannot settle it either (an edited copy of the
//! revoked skill hashes differently from what was revoked, and a sidecar file
//! anyone can write or delete). For a kill switch on a signed-in Teams runner
//! the safe answer is to take it out, with the backup above: nothing of the
//! user's is lost, and renaming the folder (a different skill name) brings it
//! back under auto-manage.
//!
//! Marker FILES are never consulted: a copied-back folder carries the
//! sidecar Scenery wrote, and a forged one proves nothing.
//!
//! # Cost
//!
//! [`sweep`] runs from [`super::reconcile`] (every discoveries tick
//! and after revoke/unrevoke events; no timer of its own). With no skill
//! revocation cached it is one SQLite query. Otherwise it is a few queries plus
//! one directory listing per client root; files are only touched when a
//! revoked skill's folder is actually there.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::state::AppState;
use std::fs;
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

use crate::managed_paths::foreign::fold_slug;
use crate::managed_paths::reparse_hold;

/// The audit event, attempt reason and journal reason for a revoked skill
/// that came back.
pub const REASON_REAPPEARED: &str = "revoked_skill_reappeared";

/// Backup category under `restore-backups/<ts>/`.
const BACKUP_KIND: &str = "revoked-reappeared";

/// One revoked skill and the folder name it would sit under on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    skill_id: String,
    slug: String,
}

/// What one pass did.
#[derive(Debug, Default)]
pub struct ReappearReport {
    /// Entries moved out of a client folder (their old paths).
    pub moved: Vec<PathBuf>,
    /// Entries that are still there because the backup or the move failed.
    pub failed: Vec<(PathBuf, String)>,
    /// Another removal held the skill-removal lock: nothing was done, the next
    /// pass retries.
    pub busy: bool,
}

impl ReappearReport {
    pub fn changed(&self) -> bool {
        !self.moved.is_empty()
    }
}

fn open(state: &AppState) -> Result<Connection> {
    let conn = Connection::open(&state.db_path).context("revoked skills: open state DB")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .context("revoked skills: busy timeout")?;
    Ok(conn)
}

/// Every skill revocation cached on this device (any version).
fn revoked_skill_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT artifact_key FROM artifact_revocations \
             WHERE artifact_type = 'skill' ORDER BY artifact_key",
        )
        .context("revoked skills: prepare")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .context("revoked skills: list")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("revoked skills: read")?;
    Ok(ids)
}

fn is_revoked(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM artifact_revocations WHERE artifact_type = 'skill' \
             AND artifact_key = ?1 LIMIT 1",
            [id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn owner_namespace(conn: &Connection) -> Option<String> {
    conn.query_row(
        "SELECT value FROM sync_state WHERE key = ?1",
        [crate::managed_paths::auto_manage::OWNER_NAMESPACE_KEY],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .filter(|s| !s.is_empty())
}

/// The folder a revoked `id` would sit under, or `None` when that folder is
/// known to hold a different registry skill (see the module docs).
fn target_for(conn: &Connection, ns: Option<&str>, id: &str) -> Result<Option<Target>> {
    let mapped: Option<String> = conn
        .query_row(
            "SELECT local_slug FROM skill_local_names WHERE registry_id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .context("revoked skills: read local name")?;
    let own_suffix = ns.and_then(|ns| id.strip_prefix(&format!("{ns}~")).map(str::to_string));
    let slug = match (&mapped, own_suffix) {
        (Some(m), _) => m.clone(),
        (None, Some(s)) => s,
        (None, None) => id.to_string(),
    };
    if scenery_core::safe_path::validate_single_component("skill slug", &slug).is_err() {
        return Ok(None);
    }
    if mapped.is_none() {
        // Another registry id holds this folder (and is not revoked itself).
        let mut stmt = conn
            .prepare(
                "SELECT registry_id FROM skill_local_names \
                 WHERE local_slug = ?1 AND registry_id != ?2 AND registry_id != ?1",
            )
            .context("revoked skills: prepare other ids")?;
        let others = stmt
            .query_map(rusqlite::params![slug, id], |r| r.get::<_, String>(0))
            .context("revoked skills: other ids")?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for other in others {
            if !is_revoked(conn, &other)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(Target {
        skill_id: id.to_string(),
        slug,
    }))
}

/// Does the database say a folder named `slug` is something other than the
/// revoked skill (free mode, a live Scenery install, a tracked skill)?
fn held_by_something_else(conn: &Connection, slug: &str) -> Result<bool> {
    if crate::managed_paths::marker::free_mode_owns_slug(conn, slug) {
        return Ok(true);
    }
    let folded = fold_slug(slug);
    let mut markers = conn
        .prepare("SELECT slug, origin FROM managed_path_markers WHERE kind = 'skill'")
        .context("revoked skills: prepare markers")?;
    let rows = markers
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .context("revoked skills: markers")?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.iter().any(|(s, _)| fold_slug(s) == folded) {
        return Ok(true);
    }
    let mut tracked = conn
        .prepare("SELECT slug FROM tracked_skills")
        .context("revoked skills: prepare tracked")?;
    let tracked = tracked
        .query_map([], |r| r.get::<_, String>(0))
        .context("revoked skills: tracked")?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tracked.iter().any(|s| fold_slug(s) == folded))
}

/// The revoked skills this device must look for, after the identity rules.
fn targets(conn: &Connection, only: Option<&str>) -> Result<Vec<Target>> {
    let ids = match only {
        Some(id) => {
            if is_revoked(conn, id)? {
                vec![id.to_string()]
            } else {
                Vec::new()
            }
        }
        None => revoked_skill_ids(conn)?,
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ns = owner_namespace(conn);
    let mut out: Vec<Target> = Vec::new();
    for id in ids {
        let Some(t) = target_for(conn, ns.as_deref(), &id)? else {
            continue;
        };
        if held_by_something_else(conn, &t.slug)? {
            continue;
        }
        if !out.iter().any(|o| fold_slug(&o.slug) == fold_slug(&t.slug)) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Every entry in a client root named like one of `targets` (case and
/// normalization folded, as the file system does on macOS).
fn entries_for(targets: &[Target]) -> Vec<(Target, PathBuf)> {
    if targets.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(Target, PathBuf)> = Vec::new();
    for root in super::client_roots() {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for entry in names {
            let Some(name) = entry.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            let folded = fold_slug(&name);
            let Some(t) = targets.iter().find(|t| fold_slug(&t.slug) == folded) else {
                continue;
            };
            if fs::symlink_metadata(&entry).is_err() || out.iter().any(|(_, p)| p == &entry) {
                continue;
            }
            if scenery_mcp::ownership::ensure_not_native(&entry).is_err() {
                continue;
            }
            out.push((t.clone(), entry));
        }
    }
    out
}

/// Where the folder (or link) of the revoked skill `skill_id` still is, in any
/// client root, by the identity rules above. A database that cannot be read
/// answers `Err` (the caller must not take that as "gone").
pub fn present(state: &AppState, skill_id: &str) -> Result<Vec<PathBuf>> {
    let conn = open(state)?;
    let t = targets(&conn, Some(skill_id))?;
    drop(conn);
    Ok(entries_for(&t).into_iter().map(|(_, p)| p).collect())
}

/// The revoked registry id whose folder name is `slug`, if any (identity rules
/// above). Auto-manage asks before uploading a skill.
pub fn revoked_id_for_slug(state: &AppState, slug: &str) -> Result<Option<String>> {
    let conn = open(state)?;
    let folded = fold_slug(slug);
    Ok(targets(&conn, None)?
        .into_iter()
        .find(|t| fold_slug(&t.slug) == folded)
        .map(|t| t.skill_id))
}

/// Take every revoked skill that came back out of the client folders.
pub fn sweep(state: &AppState) -> ReappearReport {
    sweep_inner(state, None)
}

/// [`sweep`] for one revoked registry id (the revoke teardown).
pub fn sweep_one(state: &AppState, skill_id: &str) -> ReappearReport {
    sweep_inner(state, Some(skill_id))
}

fn sweep_inner(state: &AppState, only: Option<&str>) -> ReappearReport {
    let mut report = ReappearReport::default();
    if crate::managed_paths::pusher::reconciler_disabled() {
        return report;
    }
    let found = match open(state).and_then(|c| targets(&c, only)) {
        Ok(t) => entries_for(&t),
        Err(e) => {
            warn!(error = %e, "revoked skills: cannot read the revocations; retrying later");
            return report;
        }
    };
    if found.is_empty() {
        return report;
    }
    // The same lock as every skill removal and the put-back: a removal, a
    // turn on/off or a put-back of the same name never interleaves with this.
    let _lock =
        match crate::managed_paths::marker::try_lock_skill_removal(state.db_path.as_std_path()) {
            Ok(Some(l)) => l,
            Ok(None) => {
                report.busy = true;
                return report;
            }
            Err(e) => {
                warn!(error = %e, "revoked skills: cannot take the removal lock; retrying later");
                report.busy = true;
                return report;
            }
        };
    // Read again under the lock: a revoke lifted or an install made meanwhile.
    let found = match open(state).and_then(|c| targets(&c, only)) {
        Ok(t) => entries_for(&t),
        Err(e) => {
            warn!(error = %e, "revoked skills: cannot read the revocations; retrying later");
            return report;
        }
    };
    let journal = RestoreJournal::for_state(state);
    for (target, entry) in found {
        match move_out(state, &journal, &target, &entry) {
            Ok(backup) => {
                warn!(
                    slug = %target.slug,
                    skill_id = %target.skill_id,
                    path = %entry.display(),
                    backup = %backup.display(),
                    "revoked skill reappeared: moved out of the AI client folder (backed up)"
                );
                record(state, &target, &entry, &backup);
                report.moved.push(entry);
            }
            Err(Stay::Held { why, newly }) => {
                if newly {
                    warn!(
                        slug = %target.slug,
                        path = %entry.display(),
                        error = %why,
                        "revoked skill reappeared, but its folder cannot be moved out; it is left exactly as it is (nothing copied or deleted)"
                    );
                    record_held(state, &target, &entry);
                } else {
                    debug!(slug = %target.slug, path = %entry.display(), "revoked skill: the held folder is still where it was");
                }
                report.failed.push((entry, why));
            }
            Err(Stay::Gone) => {}
            Err(Stay::Failed(e)) => {
                warn!(
                    slug = %target.slug,
                    path = %entry.display(),
                    error = format!("{e:#}"),
                    "revoked skill reappeared, but it could not be backed up; left in place, retrying later"
                );
                report.failed.push((entry, format!("{e:#}")));
            }
        }
    }
    report
}

/// Why [`move_out`] left an entry where it is.
enum Stay {
    /// It holds a special entry (an online-only file and the like) and could
    /// not be renamed, or one backup of it was already made and it could not
    /// be removed: nothing was copied or deleted this time. `newly` says
    /// whether this is a change of state (reported) or not (quiet).
    Held { why: String, newly: bool },
    /// The backup or the move failed; the next pass retries.
    Failed(anyhow::Error),
    /// Nothing is there any more.
    Gone,
}

/// Journal, then move `entry` into a fresh backup folder. Returns the backup.
/// On any failure the journal entry is taken back and `entry` is where it was.
///
/// The move is one rename of the entry (a folder moves whole, links inside
/// as links). When the rename fails (another drive, a folder in use) a tree
/// that holds a special entry is never copied (the copy would open an
/// online-only file) and at most one backup is ever made of an entry while
/// it stays: the state is recorded in `sync_state` ([`reparse_hold`]), so the
/// next pass neither copies it again nor reports it again.
fn move_out(
    state: &AppState,
    journal: &RestoreJournal,
    target: &Target,
    entry: &Path,
) -> std::result::Result<PathBuf, Stay> {
    let db = state.db_path.as_std_path();
    // A folder holding a special entry, or one recorded earlier, is settled
    // first: moved whole into `reparse-held/`, removed (copied earlier),
    // or left as it is, quietly.
    match reparse_hold::pass(&reparse_hold::Mover {
        db,
        journal,
        slug: &target.slug,
        src: entry,
        source: JournalSource::Adopted,
        extra: serde_json::json!({
            "skill_id": target.skill_id,
            "found_by": REASON_REAPPEARED,
        }),
        who: "revoked skills",
    }) {
        reparse_hold::Pass::Normal => {}
        reparse_hold::Pass::Gone => return Err(Stay::Gone),
        reparse_hold::Pass::Moved(d) | reparse_hold::Pass::Removed(d) => return Ok(d),
        reparse_hold::Pass::Stays { why, newly } => return Err(Stay::Held { why, newly }),
    }
    let dest = journal.new_backup_dest(BACKUP_KIND, &target.slug);
    let dest_std = dest.as_std_path().to_path_buf();
    let parent = dest_std
        .parent()
        .context("revoked skills: backup path has no parent")
        .map_err(Stay::Failed)?
        .to_path_buf();
    fs::create_dir_all(&parent)
        .with_context(|| format!("revoked skills: creating {}", parent.display()))
        .map_err(Stay::Failed)?;
    journal
        .append(
            JournalEntry::new(
                JournalOp::FileDelete,
                JournalSource::Adopted,
                entry.to_string_lossy().to_string(),
            )
            .with_slug(&target.slug)
            .with_backup_path(dest.to_string())
            .with_detail(serde_json::json!({
                "reason": REASON_REAPPEARED,
                "skill_id": target.skill_id,
            })),
        )
        .context("revoked skills: journaling the backup")
        .map_err(Stay::Failed)?;
    let undo_journal = || {
        let d = dest.to_string();
        let _ = journal.remove_where(|e| e.backup_path.as_deref() == Some(d.as_str()));
        let _ = fs::remove_dir(&parent);
        if let Some(ts) = parent.parent() {
            let _ = fs::remove_dir(ts);
        }
    };
    let renamed = reparse_hold::rename(entry, &dest_std);
    if renamed.is_ok() {
        reparse_hold::clear(db, entry);
        return Ok(dest_std);
    }
    let rename_err = renamed.err().map(|e| e.to_string()).unwrap_or_default();
    // A special entry inside: never copied, never deleted.
    if let Some(why) = reparse_hold::held_reason(entry) {
        undo_journal();
        let why = format!("{why}; it could not be moved whole ({rename_err})");
        let newly = reparse_hold::note(
            db,
            entry,
            &reparse_hold::Hold::held(&why).at(entry, &target.slug),
        );
        return Err(Stay::Held { why, newly });
    }
    // Another file system (or a rename refused): copy, then delete.
    let src = match camino::Utf8Path::from_path(entry) {
        Some(p) => p,
        None => {
            undo_journal();
            return Err(Stay::Failed(anyhow::anyhow!(
                "revoked skills: path is not valid UTF-8: {}",
                entry.display()
            )));
        }
    };
    if let Err(e) = journal.backup_tree_to(src, &dest) {
        undo_journal();
        return Err(Stay::Failed(e));
    }
    // The backup is complete and journaled: a delete that fails part-way
    // loses nothing. It is recorded, so the next pass makes no second backup.
    if let Err(e) = reparse_hold::remove_entry(entry) {
        let why = format!("revoked skills: removing {}: {e}", entry.display());
        let newly = reparse_hold::note(
            db,
            entry,
            &reparse_hold::Hold::copied(&why, &dest_std, entry).at(entry, &target.slug),
        );
        return Err(Stay::Held { why, newly });
    }
    reparse_hold::clear(db, entry);
    Ok(dest_std)
}

/// Report an entry held in place once (see [`move_out`]): an audit event of
/// the hold, with the path masked.
fn record_held(state: &AppState, target: &Target, entry: &Path) {
    let path = entry.to_string_lossy().to_string();
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: REASON_REAPPEARED.into(),
            payload: serde_json::json!({
                "slug": target.slug,
                "skill_id": target.skill_id,
                "path": scenery_core::path_mask::mask_user_paths(&path),
                "reason": "skill_revoked",
                "action": reparse_hold::REASON_HELD,
            }),
        },
    );
}

fn record(state: &AppState, target: &Target, entry: &Path, backup: &Path) {
    let path = entry.to_string_lossy().to_string();
    crate::managed_paths::auto_manage::record_attempt(
        state,
        &target.slug,
        &path,
        "",
        crate::managed_paths::auto_manage::AttemptStatus::Revoked,
        Some(REASON_REAPPEARED),
    );
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: REASON_REAPPEARED.into(),
            payload: serde_json::json!({
                "slug": target.slug,
                "skill_id": target.skill_id,
                "path": scenery_core::path_mask::mask_user_paths(&path),
                "reason": "skill_revoked",
                "action": "moved_out_with_backup",
            }),
        },
    );
    info!(slug = %target.slug, backup = %backup.display(), "revoked skills: recorded the reappearance");
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "revoked_reappear_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "revoked_reappear_held_tests.rs"]
mod held_tests;
