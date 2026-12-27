//! Auto-manage takeover — removes a skill's original discovered
//! `source_path` (e.g. `~/.agents/skills/<slug>`) once a real Scenery
//! F2-managed copy of that skill is confirmed present on disk.
//!
//! # Why this exists
//!
//! Auto-managing a locally-discovered skill uploads it first
//! ([`crate::managed_paths::auto_manage`]); the registry copy is then installed
//! through the normal install path. Until a real managed copy is confirmed on
//! disk, the original `source_path` and whatever local copy already exists
//! must be left alone.
//!
//! The rule: **only remove `source_path` after the managed replacement is
//! verified on disk.** [`perform_if_pending`] is the single choke point that
//! enforces this: it is called right after the install in
//! `sync::reconciler::push_skill_to_claude` and from the phantom-artifact
//! branch in `sync::reconciler::do_install`.
//!
//! # Data-loss guard (backup before delete)
//!
//! The user's `source_path` is the only copy of whatever they authored —
//! adopting it must never be able to destroy it. Before
//! [`remove_source_path`] deletes anything it copies the original byte-for-
//! byte into the restore journal's backup area
//! (`<root_dir>/restore-backups/<ts>/adopted/<slug>/...`) via
//! [`scenery_core::restore_journal::RestoreJournal`] and records a
//! `source = adopted` journal entry pointing `backup_path` at that copy.
//! **The delete only happens if the backup + journal append both succeed.**
//! If either fails, the takeover aborts with an error, the original is left
//! completely untouched, and the pending-takeover record stays set so a
//! later call (retried adopt, next install) can try again.
//!
//! # Idempotency
//!
//! [`perform_if_pending`] is a no-op unless [`scenery_core::state::AppState::pending_adopt_takeover_source`]
//! has a row for the slug, so calling it speculatively on every completed
//! install is safe and cheap. Removal of `source_path` itself tolerates the
//! path already being gone (SSE redelivery, retried adopt) — no backup is
//! attempted in that case since there is nothing left to lose.
//!
//! # Source == destination
//!
//! Since the `~/.agents/skills` pivot, Scenery's canonical write location
//! is *also* one of the discoveries scan roots. A discovery found there has a
//! `source_path` equal to `push_skill`'s destination, and removing it would
//! destroy the managed copy instead of the thing it replaced. [`perform_if_pending`]
//! detects that case up front and no-ops, retiring the pending record — see
//! [`source_is_canonical_dest`].
//!
//! # Killswitch
//!
//! Honors `SCENERY_DISABLE_FILESYSTEM_RECONCILER` like the rest of the F2
//! pusher — set, this becomes a no-op.

use anyhow::{Context, Result};
use scenery_core::fs_retry;
use scenery_core::{
    restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal},
    state::AppState,
};
use std::{fs, path::Path};
use tracing::{debug, info, warn};

use super::pusher::managed_skill_present;

const ENV_DISABLE: &str = "SCENERY_DISABLE_FILESYSTEM_RECONCILER";

fn reconciler_disabled() -> bool {
    std::env::var_os(ENV_DISABLE).is_some()
}

/// If `slug` has a pending adopt-takeover recorded, and its managed copy is
/// now confirmed present on disk, remove the original discovered
/// `source_path` (and clear the pending record).
///
/// No-ops (returns `Ok(())`) in all of the following cases:
/// - the killswitch is set,
/// - there is no pending-takeover record for `slug`,
/// - the managed copy is not yet present on disk (a later call — e.g. the
///   next install attempt — will re-check).
///
/// Conservative by construction: the only path ever removed is the exact
/// `source_path` recorded for this slug, and only after the managed
/// replacement is verified present.
pub fn perform_if_pending(state: &AppState, slug: &str) -> Result<()> {
    if reconciler_disabled() {
        return Ok(());
    }

    let source_path = match state
        .pending_adopt_takeover_source(slug)
        .context("takeover: failed to read pending-takeover record")?
    {
        Some(p) => p,
        None => return Ok(()),
    };

    // Identity guard — MUST precede the presence check, which is trivially
    // true when source and destination are the same path.
    //
    // Since the pivot, `~/.agents/skills` is both the discoveries scan root
    // (`discoveries::extra_roots`) and `push_skill`'s destination
    // (`pusher::resolve_skills_dir`). For a discovery found there,
    // `source_path` IS the directory the managed copy gets written to, so
    // "the managed copy landed, remove the original" would delete the skill
    // that was just installed. Takeover has nothing to take over when source
    // is destination — retire the record so it cannot fire again on the next
    // install, and stop.
    if source_is_canonical_dest(slug, Path::new(&source_path)) {
        // Nothing to remove, but only claim success once the directory really
        // is managed (marker present). An unmarked directory here means the
        // push that should have converted it in place failed or has not run:
        // keep the pending record so a later install retries, and say so.
        if !scenery_mcp::ownership::is_scenery_managed(Path::new(&source_path)) {
            warn!(
                slug,
                source = %source_path,
                "adopt takeover: source_path is the canonical managed destination but is \
                 not yet Scenery-managed — adoption NOT complete, will retry on next install"
            );
            return Ok(());
        }
        state
            .clear_pending_adopt_takeover(slug)
            .context("takeover: failed to clear no-op pending-takeover record")?;
        info!(
            slug,
            source = %source_path,
            "adopt takeover: source_path is the canonical managed destination and is \
             managed — nothing to remove (adoption completed in place)"
        );
        return Ok(());
    }

    if !managed_skill_present(slug).context("takeover: failed to check managed copy presence")? {
        debug!(
            slug,
            "takeover: managed copy not yet present on disk — deferring removal"
        );
        return Ok(());
    }

    remove_source_path(state, slug, Path::new(&source_path)).with_context(|| {
        format!("takeover: failed to remove original source_path: {source_path}")
    })?;

    relink_if_claude_source(state, slug, Path::new(&source_path));

    state
        .clear_pending_adopt_takeover(slug)
        .context("takeover: failed to clear pending-takeover record")?;

    info!(
        slug,
        removed = %source_path,
        "adopt takeover: managed copy confirmed present — original discovered path removed"
    );
    Ok(())
}

/// A skill taken over from `~/.claude/skills/<slug>` leaves Claude Code with
/// nothing at that path (the push's link was refused while the user's real
/// directory sat there). Now that the original is backed up and gone, put the
/// link to the managed copy in its place. Best-effort: the next push heals it.
fn relink_if_claude_source(state: &AppState, slug: &str, source: &Path) {
    let Some(link) = super::paths::claude_skills_link_dir().map(|d| d.join(slug)) else {
        return;
    };
    let Some(canonical) = super::paths::agents_skills_dir().map(|d| d.join(slug)) else {
        return;
    };
    if source != link {
        return;
    }
    let copy_is_ours = rusqlite::Connection::open(&state.db_path)
        .map(|c| super::marker::db_owns_link_copy(&c, &canonical, &link))
        .unwrap_or(false);
    match super::links::link_dir(&canonical, &link, copy_is_ours) {
        Ok(mode) => {
            if let Ok(conn) = rusqlite::Connection::open(&state.db_path) {
                match mode {
                    super::links::LinkMode::Copy => {
                        super::marker::record_link_copy(&conn, &link, &canonical)
                    }
                    super::links::LinkMode::Link => super::marker::forget_link_copy(&conn, &link),
                }
            }
            let ok = super::projection_outcome::ProjectionOutcome::Ok;
            if let Err(e) = super::projection_outcome::record(state, slug, &ok) {
                warn!(slug, error = %e, "takeover: could not record the relinked projection");
            }
        }
        Err(e) => {
            warn!(slug, error = %e, "takeover: could not link the managed copy for Claude Code")
        }
    }
}

/// True iff `source_path` denotes the same location as
/// `agents_skills_dir()/<slug>` — i.e. removing it would delete the managed
/// copy rather than the thing it replaced.
///
/// Compared literally first, so a *symlink* sitting at the canonical path is
/// recognised without being followed (`canonicalize` would resolve it to its
/// target and miss the identity). The canonicalized comparison then covers
/// the equivalent-but-differently-spelled cases: `/var` vs `/private/var` on
/// macOS, a symlinked `$HOME`, `..` segments.
///
/// Fails **closed**: if the canonical root cannot be resolved, or neither
/// path can be canonicalized, this returns `false` and the normal
/// presence-gated path runs — which is the pre-existing behaviour, still
/// guarded by its own backup-before-delete.
pub(crate) fn source_is_canonical_dest(slug: &str, source_path: &Path) -> bool {
    let Some(dest) = super::paths::agents_skills_dir().map(|d| d.join(slug)) else {
        return false;
    };
    if source_path == dest {
        return true;
    }
    match (
        scenery_core::path_key::canonical(source_path),
        scenery_core::path_key::canonical(&dest),
    ) {
        (Ok(a), Ok(b)) => scenery_core::path_key::same_place(&a, &b),
        _ => false,
    }
}

/// Remove `path`, which may be a real directory, a regular file, or (per the
/// shared contract) a symlink a pre-Scenery installer created at the
/// discovered location.
///
/// A symlink is unlinked directly rather than followed, so this never
/// recurses into — or deletes — whatever the symlink points at. Absence is
/// treated as success (idempotent: already-removed dir, retried takeover).
///
/// **Never deletes without backing up first.** Unless `path` is already
/// absent or is a dangling symlink (nothing behind it to lose), the original
/// is copied byte-for-byte into the restore journal's backup area and a
/// journal entry is appended *before* anything is removed. If that backup
/// step fails for any reason, this returns `Err` and `path` is left
/// completely untouched — the caller's pending-takeover record is not
/// cleared, so a later retry can try again.
fn remove_source_path(state: &AppState, slug: &str, path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!(path = %path.display(), "takeover: source_path already absent (idempotent)");
            return Ok(());
        }
        Err(e) => return Err(e).context("failed to stat source_path"),
    };

    if scenery_core::links::is_link(path) && fs::metadata(path).is_err() {
        // Dangling symlink: whatever it once pointed at is already gone, so
        // there is no data behind it to lose. Unlink directly — no backup
        // needed or possible. Windows: a junction or folder symlink is
        // removed as a folder link, which `remove_file` cannot do.
        scenery_core::links::remove_link(path).context("failed to remove dangling symlink")?;
        debug!(
            path = %path.display(),
            "takeover: removed dangling symlink source_path (nothing to back up)"
        );
        return Ok(());
    }

    back_up_before_delete(&RestoreJournal::for_state(state), slug, path).with_context(|| {
        format!(
            "refusing to delete un-backed-up source_path: {}",
            path.display()
        )
    })?;

    remove_backed_up_copy(path)
}

/// Remove what `back_up_before_delete` has already backed up: a symlink is
/// unlinked (never followed), a directory removed, a file removed. The caller
/// must have written the backup and its journal entry first; nothing is
/// backed up here. An already absent path is not an error.
pub fn remove_backed_up_copy(path: &Path) -> Result<()> {
    let link_meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("failed to stat the copy"),
    };
    if scenery_core::links::is_link(path) {
        scenery_core::links::remove_link(path).context("failed to remove symlink")?;
    } else if link_meta.is_dir() {
        fs_retry::remove_dir_all(path).context("failed to remove directory")?;
    } else {
        fs::remove_file(path).context("failed to remove file")?;
    }
    Ok(())
}

/// Copy `path` into a fresh
/// `<root_dir>/restore-backups/<unique ts>/adopted/<slug>/` and append a
/// `source = adopted` restore-journal entry pointing at that copy — all
/// *before* the caller deletes anything. Returns the backup path.
///
/// The copy never follows symlinks (a link is backed up as a link), skips
/// FIFOs/sockets/devices, and is size-capped; see
/// [`scenery_core::safe_copy`]. The backup directory name is unique per call,
/// so two attempts in the same second can never merge into one directory.
///
/// Returns `Err` (and leaves no partial copy or journal entry) if either the
/// copy or the journal append fails, so the caller can treat backup failure as
/// a hard stop rather than proceeding to delete un-backed-up data.
pub fn back_up_before_delete(
    journal: &RestoreJournal,
    slug: &str,
    path: &Path,
) -> Result<camino::Utf8PathBuf> {
    back_up_before_delete_as(journal, slug, path, "adopt_takeover")
}

/// [`back_up_before_delete`] with the `reason` the journal entry carries in
/// its `detail` (`adopt_takeover` for a conversion, `sync_choose` for a copy
/// the user chose not to keep). Same entry shape either way: `file_delete`,
/// `adopted`, never tagged `local_managed`.
pub fn back_up_before_delete_as(
    journal: &RestoreJournal,
    slug: &str,
    path: &Path,
    reason: &str,
) -> Result<camino::Utf8PathBuf> {
    let dest = journal.new_backup_dest("adopted", slug);
    back_up_to(journal, slug, path, &dest, reason)?;
    Ok(dest)
}

/// [`back_up_before_delete`] into a caller-chosen, not-yet-existing `dest`
/// (the in-place conversion records `dest` in its crash-recovery intent before
/// any copying starts).
pub(super) fn back_up_before_delete_to(
    journal: &RestoreJournal,
    slug: &str,
    path: &Path,
    dest: &camino::Utf8Path,
) -> Result<()> {
    back_up_to(journal, slug, path, dest, "adopt_takeover")
}

fn back_up_to(
    journal: &RestoreJournal,
    slug: &str,
    path: &Path,
    dest: &camino::Utf8Path,
    reason: &str,
) -> Result<()> {
    let src = camino::Utf8Path::from_path(path)
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", path.display()))?;
    journal
        .backup_tree_to(src, dest)
        .with_context(|| format!("failed to back up {}", path.display()))?;

    if let Err(e) = journal.append(
        JournalEntry::new(
            JournalOp::FileDelete,
            JournalSource::Adopted,
            path.to_string_lossy().to_string(),
        )
        .with_slug(slug)
        .with_backup_path(dest.to_string())
        .with_detail(serde_json::json!({"reason": reason})),
    ) {
        return Err(e).context("failed to append restore-journal entry for adopt takeover backup");
    }

    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "takeover_tests.rs"]
mod tests;
