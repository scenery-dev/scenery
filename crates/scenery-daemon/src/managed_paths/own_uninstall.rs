//! Uninstall of the user's OWN auto-managed skills (owner decision 2026-11-18,
//! reverses "uninstall restores the original" of 2.3.x).
//!
//! Reachable from every user-driven uninstall: `scenery skill uninstall`, the
//! MCP `scenery_uninstall` tool, and a portal uninstall of the owner's own
//! private skill (the backend marks that `deactivate` event
//! `reason: "user_uninstall"`). NOT used by revoke / the kill switch, deactivate
//! catch-up or the registry-deleted path: those keep the plain
//! [`ManagedPathsPusher::remove_skill`].
//!
//! # Post-uninstall state
//!
//! - The skill is REMOVED: the `~/.agents/skills/<slug>` directory, every client
//!   link (`~/.claude/skills`, Antigravity), the marker file and
//!   `managed_path_markers` row. The user's original is NOT put back; the
//!   registry holds the uploaded bytes and the backend archives the private
//!   copy, so the portal's Reinstall brings it back.
//! - Journal entries of the conversion (`Adopted` backup / `Managed` push) are
//!   dropped, so a later whole-product `scenery uninstall` cannot replay a stale
//!   restore over a folder the user recreated. The backup files themselves stay
//!   on disk, and so does a `removed-own` backup entry.
//! - Edits not yet uploaded (local edits do not sync until a later phase) are
//!   never lost: [`ManagedPathsPusher::remove_skill`] copies a tree that differs
//!   from what Scenery wrote into `restore-backups/<ts>/removed-own/<slug>`
//!   first and refuses to delete if that copy fails. Unknown (no recorded hash)
//!   counts as edited.
//! - Nothing sticks: if the user later recreates a folder with the same name it
//!   is auto-managed again like any new skill (the backend unarchives the record).
//! - Tracked (git/dev/foreign-installer) skills are not converted and have no
//!   marker: this never touches their files, links or tracking row; the report
//!   says nothing was removed.

use super::pusher::ManagedPathsPusher;
use anyhow::Result;
use scenery_core::{
    installer::OwnSkillUninstall,
    restore_journal::{JournalOp, JournalSource, RestoreJournal},
    state::AppState,
};
use tracing::{info, warn};

/// User-driven uninstall of the native projection of `id` (a registry id like
/// `adam~pdf`, or the folder name). See the module docs.
pub fn uninstall_projection(state: &AppState, id: &str) -> Result<bool> {
    uninstall_projection_detailed(state, id).map(|(removed, _)| removed)
}

/// [`uninstall_projection`], also reporting the own auto-managed skill that was
/// torn down (for the backend archive call). `Err` leaves the skill as it was.
pub fn uninstall_projection_detailed(
    state: &AppState,
    id: &str,
) -> Result<(bool, Option<OwnSkillUninstall>)> {
    let slug = state.skill_local_name(id);
    scenery_core::safe_path::validate_single_component("skill slug", &slug)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let pusher = ManagedPathsPusher::new(state);
    // Everything about the skill (is it an auto-managed own skill, its
    // provenance and installation, whether it holds unuploaded edits, whether
    // the user turned it off and its tree is parked) is read by the removal
    // itself under the removal lock, right before it deletes anything, and
    // the backup (`removed-own`) is taken there. Nothing is read here first.
    let out = pusher.remove_skill_outcome(&slug)?;
    let Some(own) = out.own else {
        // Not an auto-managed own skill (catalog install, tracked, user
        // content): the ordinary teardown, which leaves anything not ours.
        return Ok((out.removed, None));
    };
    finish(state, &slug);
    info!(
        slug,
        local_edits = own.local_edits,
        "own-uninstall: own skill removed"
    );
    let skill_id = own
        .prov
        .skill_id
        .clone()
        .or_else(|| own.prov.skill_uuid.clone())
        .unwrap_or_else(|| id.to_string());
    Ok((
        out.removed,
        Some(OwnSkillUninstall {
            skill_id,
            local_edits: own.local_edits,
            local_slug: slug,
            installation_id: own.installation_id,
        }),
    ))
}

/// Bookkeeping once the files are gone: forget the pending takeover and the
/// auto-manage attempt rows, drop the conversion's journal entries (a
/// `removed-own` backup entry is kept), so nothing replays later.
fn finish(state: &AppState, slug: &str) {
    let _ = state.clear_pending_adopt_takeover(slug);
    if let Ok(conn) = rusqlite::Connection::open(&state.db_path) {
        let _ = conn.execute(
            "DELETE FROM auto_manage_attempts WHERE slug = ?1",
            rusqlite::params![slug],
        );
    }
    let journal = RestoreJournal::for_state(state);
    let _ = journal.remove_where(|e| {
        // The `removed-own` backup `remove_skill` just journaled stays.
        let keeps_edit_backup = matches!(
            e.detail.get("reason").and_then(|v| v.as_str()),
            Some("teardown_of_own_skill" | "replace_of_handed_over_skill")
        ) || e.detail.get("reason").and_then(|v| v.as_str())
            // A folder moved whole (it holds an online-only file): its
            // backup is the only copy, and restore puts it back by rename.
            == Some(super::reparse_hold::REASON_HELD);
        // The content `sync choose --use` replaced may hold edits that were
        // never uploaded; restore saves it to `edited/` (never to its path).
        let replaced_by_use =
            e.detail.get("role").and_then(|v| v.as_str()) == Some(super::sync_use::ROLE_REPLACED);
        // Free mode's backups stay: its record names them (restore).
        let free_mode = super::local::is_local_entry(e);
        e.slug.as_deref() == Some(slug)
            && matches!(e.source, JournalSource::Adopted | JournalSource::Managed)
            && e.op != JournalOp::ConfigEdit
            && !keeps_edit_backup
            && !replaced_by_use
            && !free_mode
    });
}

/// Called with an MCP server's aggregator key when the device outbox is about
/// to send its deactivation: the daemon stops the live backend (its stdio
/// child) so no AI client keeps its tools.
pub type McpRemovedHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Retry the backend calls of user uninstalls until each is confirmed: the
/// archive+deactivate of own skills (`own_uninstall_outbox`) and the
/// `deactivated` PATCH of catalog skills and MCP servers removed from this
/// device (`device_uninstall_outbox`). Both queues are in state.db, so they
/// survive restarts. Due entries are tried every [`RETRY_TICK`] and on each
/// `kick` (`sync/kick`: Sync now, or a CLI removal); each entry backs off on
/// its own schedule. One loop for both: no extra timer.
pub fn spawn_retry_loop(
    state: std::sync::Arc<AppState>,
    kick: std::sync::Arc<tokio::sync::Notify>,
    on_mcp_removed: McpRemovedHook,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RETRY_TICK);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                _ = kick.notified() => {}
            }
            retry_due(&state).await;
            retry_device_due(&state, &on_mcp_removed).await;
        }
    })
}

/// Entries back off on their own schedule and a new one kicks the loop at
/// once, so this only bounds how late a due retry can run. Kept long: the idle
/// daemon wakes for it even when both queues are empty.
const RETRY_TICK: std::time::Duration = std::time::Duration::from_secs(120);

/// One pass over the due entries. Returns how many were confirmed.
pub async fn retry_due(state: &std::sync::Arc<AppState>) -> usize {
    let st = std::sync::Arc::clone(state);
    let entries = tokio::task::spawn_blocking(move || scenery_core::own_uninstall_outbox::due(&st))
        .await
        .unwrap_or_default();
    let mut done = 0;
    for e in entries {
        let st = std::sync::Arc::clone(state);
        let skill = e.skill_id.clone();
        match tokio::task::spawn_blocking(move || {
            scenery_core::own_uninstall_outbox::process(&st, &e)
        })
        .await
        {
            Ok(Ok(true)) => {
                info!(skill_id = %skill, "own-uninstall: backend confirmed the archive");
                done += 1;
            }
            Ok(Ok(false)) => {}
            Ok(Err(err)) => {
                warn!(skill_id = %skill, error = %err, "own-uninstall: backend not reachable yet; will retry")
            }
            Err(err) => warn!(error = %err, "own-uninstall: retry task panicked"),
        }
    }
    done
}

/// One pass over the due device-uninstall entries. An MCP server's live
/// backend is stopped first (idempotent; the CLI that queued it cannot reach
/// the daemon's aggregator). Returns how many the backend confirmed.
pub async fn retry_device_due(
    state: &std::sync::Arc<AppState>,
    on_mcp_removed: &McpRemovedHook,
) -> usize {
    use scenery_core::device_uninstall_outbox as outbox;
    let st = std::sync::Arc::clone(state);
    let entries = tokio::task::spawn_blocking(move || outbox::due(&st))
        .await
        .unwrap_or_default();
    let mut done = 0;
    for e in entries {
        if e.kind == outbox::Kind::Mcp {
            on_mcp_removed(&e.local_name);
        }
        let st = std::sync::Arc::clone(state);
        let (kind, iid) = (e.kind.as_str(), e.installation_id.clone());
        match tokio::task::spawn_blocking(move || outbox::process(&st, &e)).await {
            Ok(Ok(true)) => {
                info!(kind, installation_id = %iid, "device-uninstall: backend confirmed the deactivation");
                done += 1;
            }
            Ok(Ok(false)) => {}
            Ok(Err(err)) => {
                warn!(kind, installation_id = %iid, error = %err, "device-uninstall: backend not reachable yet; will retry")
            }
            Err(err) => warn!(error = %err, "device-uninstall: retry task panicked"),
        }
    }
    done
}
