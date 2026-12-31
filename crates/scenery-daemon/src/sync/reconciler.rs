//! Desired-state reconciler.
//!
//! Consumes [`SyncEvent`]s from the SSE client channel and converges local
//! skill state:
//!
//! - `Install`    → download (or reuse cached), verify SHA-256, install, symlink.
//! - `Deactivate` → remove `active/` symlink; mark row in SQLite.
//! - `Purge`      → delete files; remove SQLite row.
//! - `Snapshot`   → diff vs. local state; enqueue derived events.
//!
//! After any state change [`Notifier`] fires `tools/list_changed` to all
//! connected shims.
//!
//! # Worker pool
//!
//! Install operations run in a pool of up to `MAX_CONCURRENT_INSTALLS`
//! concurrent `spawn_blocking` tasks.  Deactivate and Purge are serialised
//! (low volume).
//!
//! # Error handling
//!
//! On install failure: report `error` to the backend, retry once after 30s,
//! then give up and leave the installation in `error` state for the portal.

use anyhow::{Context, Result};
use scenery_core::fs_retry;
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::signed::Envelope;
use scenery_core::upload_guard::GuardedJsonExt;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::managed_paths::ManagedPathsPusher;
use crate::sync::sse_client::{
    InstallationRecord, McpInstallationRecord, PluginInstallationRecord, PluginSkillRef, SyncEvent,
};
use scenery_core::{
    auth::load_all_tokens,
    registry::RegistryClient,
    revocation::{self, RevocationEntry},
    state::{AppState, McpInstallRow, PassReader},
};
use scenery_mcp::aggregator::BackendRegistry;

/// One async mutex per skill_id (or mcp_server_id), used to serialize
/// operations on the same resource while letting different resources run in
/// parallel. The outer `std::sync::Mutex` is only held during the
/// get-or-insert lookup; the per-resource `tokio::sync::Mutex` guards the
/// actual work.
///
/// # Lock order
///
/// Keys are raw `skill_id`, raw `mcp_server_id`, or `"plugin:<slug>"`. The
/// per-resource mutexes are not reentrant, and the only path that ever
/// holds two at once is a plugin install, which takes them in this order:
///
/// 1. `"plugin:<slug>"` (held for the whole install), then
/// 2. each bundled `skill_id`, one at a time, released before the next.
///
/// Nothing may take a `"plugin:<slug>"` lock while holding a skill lock.
/// `spawn_revoke` for a skill therefore drops the skill lock *before* it
/// takes each plugin lock to strip the revoked skill from plugins.
pub(crate) type SkillLockMap = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

pub(crate) fn skill_lock(locks: &SkillLockMap, skill_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = locks.lock().expect("skill_locks mutex poisoned");
    map.entry(skill_id.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

// ── Constants ─────────────────────────────────────────────────────────────────

const MAX_CONCURRENT_INSTALLS: usize = 4;

// ── Phantom-artifact error ────────────────────────────────────────────────────

/// Returned by `do_install` when the skill has no downloadable artifact.
///
/// This covers skills adopted from local discovery: the catalog stub uses
/// `artifact_key="migrated/{slug}/0.0.0.cskill"` with no bytes ever uploaded
/// to object storage. Attempting to download would 404 and flap the row into a
/// confusing generic `error` state.
///
/// `handle_install` recognises this type and treats it as terminal — no retry,
/// a single clear `error` PATCH with an actionable message.
#[derive(Debug, thiserror::Error)]
#[error(
    "skill {skill_id}@{version} was adopted from a local path and has no downloadable artifact; \
     re-adopt on this device or wait for the publisher to release a distributable version"
)]
struct PhantomArtifactError {
    skill_id: String,
    version: String,
}

/// How long to wait before retrying a failed install.
const RETRY_DELAY_SECS: u64 = 30;

/// Coalesce interval: if multiple installs complete within this window, send
/// only one `tools/list_changed` notification.
const COALESCE_MS: u64 = 500;

// ── Reconciler state ──────────────────────────────────────────────────────────

/// Shared statistics updated by worker tasks and read by `doctor`.
#[derive(Debug, Default, Clone)]
pub struct ReconcilerStats {
    pub installed: u32,
    pub pending: u32,
    pub errors: u32,
    pub mcp_installs_handled: u32,
    pub mcp_deactivates_handled: u32,
    pub mcp_errors: u32,
}

/// Handle returned by [`spawn`], consumed by `doctor` output.
///
/// Also carries an [`tokio::task::AbortHandle`] for the spawned `run_loop`
/// task so [`crate::SyncController::ensure_started`] can cleanly tear down a
/// stale reconciler when on-disk credentials change out from under it (see
/// that function's doc comment) — cancelling the task rather than merely
/// dropping the handle, since `run_loop` is otherwise detached and keeps
/// running until its event channel closes.
#[derive(Clone)]
pub struct ReconcilerHandle {
    stats: Arc<Mutex<ReconcilerStats>>,
    task: tokio::task::AbortHandle,
}

impl ReconcilerHandle {
    /// Return a snapshot of the current reconciler statistics.
    pub fn stats(&self) -> ReconcilerStats {
        self.stats.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Abort the reconciler's `run_loop` task immediately.
    ///
    /// Used only when restarting the sync subsystem with fresh credentials
    /// (stale task must not keep processing events with the old device
    /// context in parallel with the new one).
    pub(crate) fn abort(&self) {
        self.task.abort();
    }
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Spawn the reconciler task and return a handle for status queries.
pub fn spawn(
    rx: mpsc::Receiver<SyncEvent>,
    state: Arc<AppState>,
    list_changed_tx: broadcast::Sender<()>,
    backend_registry: Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) -> ReconcilerHandle {
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));

    let registry_url = {
        // We read the registry URL from sync_state if available; otherwise the
        // reconciler falls back to the default production URL.
        // (The SSE config already has it — in a future refactor we'd pass it
        //  through SyncConfig.  For now we default to production.)
        std::env::var("SCENERY_REGISTRY_URL")
            .ok()
            .unwrap_or_else(|| scenery_core::DEFAULT_REGISTRY_URL.to_string())
    };

    // Note: we do NOT cache the access_token here.  The SSE client may refresh
    // the token at any time (on 401).  `report_installation_status` loads the
    // current token from SQLite each call so it always uses the latest value.

    let join = tokio::spawn(run_loop(
        rx,
        state,
        registry_url,
        list_changed_tx,
        stats.clone(),
        backend_registry,
        pusher,
    ));

    ReconcilerHandle {
        stats,
        task: join.abort_handle(),
    }
}

// ── Main reconciler loop ──────────────────────────────────────────────────────

async fn run_loop(
    mut rx: mpsc::Receiver<SyncEvent>,
    state: Arc<AppState>,
    registry_url: String,
    list_changed_tx: broadcast::Sender<()>,
    stats: Arc<Mutex<ReconcilerStats>>,
    backend_registry: Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    // Semaphore limits concurrent install workers.
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_INSTALLS));

    // Per-skill serialization. Operations on the *same* skill_id (install,
    // deactivate, purge) acquire the same lock before touching filesystem
    // or SQLite, so a fast POST + DELETE pair can't interleave and leave
    // orphan symlinks (the race the v1.0.35 snapshot cross-check catches
    // reactively). Different skill_ids stay parallel under the semaphore.
    let skill_locks: SkillLockMap = Arc::new(std::sync::Mutex::new(HashMap::new()));

    // Track install worker join handles so we can coalesce notifications.
    let mut install_tasks: tokio::task::JoinSet<bool> = tokio::task::JoinSet::new();

    // Notification coalescing: track whether a notification is pending.
    let mut notify_pending = false;
    let mut coalesce_deadline: Option<tokio::time::Instant> = None;

    loop {
        // How long until the coalesce deadline (if any).
        let coalesce_sleep = match coalesce_deadline {
            Some(deadline) => {
                let now = tokio::time::Instant::now();
                if deadline <= now {
                    Duration::ZERO
                } else {
                    deadline - now
                }
            }
            None => Duration::from_secs(3600), // effectively infinite
        };

        tokio::select! {
            // ── Incoming SSE event ────────────────────────────────────────
            event = rx.recv() => {
                let event = match event {
                    Some(e) => e,
                    None => {
                        info!("reconciler: event channel closed — stopping");
                        break;
                    }
                };

                dispatch_event(
                    event,
                    &state,
                    &registry_url,
                    &sem,
                    &skill_locks,
                    &stats,
                    &mut install_tasks,
                    &backend_registry,
                    list_changed_tx.clone(),
                    pusher.as_ref().map(Arc::clone),
                ).await;

                // Process any snapshot-derived events. The current event was
                // already dispatched above; if it was a snapshot,
                // dispatch_event spawned all derived events into install_tasks
                // before returning.
            }

            // ── Install worker completion ─────────────────────────────────
            maybe_result = install_tasks.join_next(), if !install_tasks.is_empty() => {
                if let Some(result) = maybe_result {
                    let changed = match result {
                        Ok(c) => c,
                        Err(e) => {
                            warn!(error = %e, "install worker panicked");
                            false
                        }
                    };
                    if changed {
                        fire_notification(&list_changed_tx, &mut notify_pending, &mut coalesce_deadline);
                    }
                }
            }

            // ── Coalesce deadline ─────────────────────────────────────────
            _ = tokio::time::sleep(coalesce_sleep), if notify_pending => {
                // Coalesce window elapsed — fire the notification.
                let _ = list_changed_tx.send(());
                notify_pending = false;
                coalesce_deadline = None;
            }
        }
    }
}

/// Spawn handler tasks for a single SSE event into `install_tasks`.
///
/// Every handler — install, deactivate, purge — acquires the per-skill
/// mutex before doing any work. Different skill_ids stay parallel under
/// the semaphore; rapid POST/DELETE/POST for the same skill_id is
/// serialized so the install/deactivate critical sections can't
/// interleave.
///
/// Snapshot events are not spawned directly; they fan out into derived
/// install/deactivate/purge events which are spawned the same way.
#[allow(clippy::too_many_arguments)]
/// Skill names in backend events are registry names. An adopted skill can
/// be registered under a different name than its folder (another user's
/// private skill held the folder name), so translate them to this device's
/// folder names first, recording any mapping a snapshot carries. Everything
/// downstream then works on folder names, as it always has.
///
/// REVOCATIONS are the exception: they stay keyed by REGISTRY id (`pdf` is the
/// org catalog's skill, `adam~pdf` is adam's private one living in folder
/// `pdf`). Mapping them onto folder names made a revoked catalog `pdf` hit the
/// private `pdf`. The teardown maps the registry id to its folder itself
/// ([`revoke_target_folder`]) and the install gates check the registry id
/// ([`registry_key_for`]).
pub(crate) fn localize_skill_names(event: SyncEvent, state: &AppState) -> SyncEvent {
    // Every lookup of this pass (one per snapshot record, several per record)
    // reads through one connection, and sees the mappings the pass records.
    let names = state.pass_reader();
    let local = |name: &str| names.skill_local_name(name);
    // The folder this installation sits under when the event names the tool
    // by another id than the one it was installed under.
    let local_for_install = |name: &str, installation_id: Uuid| {
        let mapped = local(name);
        if mapped != name {
            return mapped;
        }
        match install_folders(state, &names, installation_id, &mapped).as_slice() {
            [only] => only.clone(),
            // none, or several (the caller fans out): the id as mapped
            _ => mapped,
        }
    };
    match event {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            source,
        } => {
            let skill_id =
                match settle_private_local_name(state, &names, &skill_id, installation_id, &[]) {
                    PrivateName::Settled(folder) => folder,
                    // Left as sent: the install then refuses the bundle, whose
                    // name is not the id (`install_from_registry_blocking`).
                    PrivateName::Taken | PrivateName::NotApplicable => local(&skill_id),
                };
            SyncEvent::Install {
                installation_id,
                skill_id,
                version,
                source,
            }
        }
        SyncEvent::Deactivate {
            installation_id,
            skill_id,
            user_uninstall,
        } => SyncEvent::Deactivate {
            installation_id,
            skill_id: local_for_install(&skill_id, installation_id),
            user_uninstall,
        },
        SyncEvent::Purge {
            installation_id,
            skill_id,
        } => SyncEvent::Purge {
            installation_id,
            skill_id: local_for_install(&skill_id, installation_id),
        },
        SyncEvent::Snapshot {
            mut installations,
            mcp_installations,
            plugin_installations,
            revocations,
            org_policy,
            org_id,
        } => {
            // Catalog records for a folder held by a different registry skill
            // are dropped BEFORE any mapping is recorded or derived
            // install/purge events are built.
            installations.retain(|r| {
                let held = folder_held_by_other_registry_id_in(&names, &r.skill_id);
                if held {
                    warn!(skill_id = %r.skill_id, "reconciler: snapshot record ignored — folder held by a different registry skill");
                }
                !held
            });
            // A private record with no `local_slug` and no mapping yet (a
            // device that did not create the skill): its folder is settled
            // and recorded here, before anything is installed.
            let peers: Vec<String> = installations
                .iter()
                .flat_map(|r| std::iter::once(r.skill_id.clone()).chain(r.local_slug.clone()))
                .collect();
            installations.retain(|r| {
                if r.local_slug.is_some()
                    || !matches!(r.state.as_str(), "desired" | "installing" | "installed")
                {
                    return true;
                }
                let others: Vec<&str> = peers
                    .iter()
                    .map(String::as_str)
                    .filter(|p| *p != r.skill_id)
                    .collect();
                match settle_private_local_name(
                    state,
                    &names,
                    &r.skill_id,
                    r.installation_id,
                    &others,
                ) {
                    PrivateName::Taken => {
                        warn!(skill_id = %r.skill_id, "reconciler: snapshot record ignored, its folder name is held by a different skill");
                        false
                    }
                    PrivateName::Settled(_) | PrivateName::NotApplicable => true,
                }
            });
            for record in &mut installations {
                if let Some(folder) = record
                    .local_slug
                    .as_deref()
                    .filter(|f| *f != record.skill_id)
                {
                    if let Err(e) = names.record_skill_local_name(&record.skill_id, folder) {
                        warn!(skill_id = %record.skill_id, error = %e, "reconciler: failed to record skill local name");
                    }
                }
                record.skill_id = local(&record.skill_id);
            }
            SyncEvent::Snapshot {
                installations,
                mcp_installations,
                plugin_installations,
                revocations,
                org_policy,
                org_id,
            }
        }
        other => other,
    }
}

/// Does local folder `key` hold a skill registered under a different id (an
/// auto-managed private skill `<owner>~<key>`), while `key` itself has no
/// mapping, i.e. `key` names some OTHER registry skill?
fn folder_held_by_other_registry_id(state: &AppState, key: &str) -> bool {
    folder_held_by_other_registry_id_in(&state.pass_reader(), key)
}

/// [`folder_held_by_other_registry_id`] on a pass's connection.
fn folder_held_by_other_registry_id_in(names: &PassReader, key: &str) -> bool {
    names.skill_local_name(key) == key && names.registry_name_for_local(key).is_some()
}

/// What [`settle_private_local_name`] decided for one registry id.
#[derive(Debug, PartialEq, Eq)]
enum PrivateName {
    /// Not a private id without a folder: a catalog id, an id with a recorded
    /// mapping, or one this installation already sits under.
    NotApplicable,
    /// The mapping `registry id -> folder` is recorded.
    Settled(String),
    /// The folder name belongs to a different skill (or could not be checked,
    /// or recorded): nothing is mapped and the record is not installed.
    Taken,
}

/// A private registry id (`<owner>~<name>`) arriving with no `local_slug` and
/// no mapping, as on a device that did not create the skill: its folder is
/// `<name>`, recorded in `skill_local_names` before anything is installed, so
/// the install, its `installed_skills` row, the push and the updater all name
/// the same folder. The folder then meets every gate a `local_slug` folder
/// meets (held folder, capitals, tracked). A name an installed skill, another
/// mapping (both compared without case) or another record in the same
/// snapshot (`peers`) already uses is `Taken`: never overwritten.
fn settle_private_local_name(
    state: &AppState,
    names: &PassReader,
    registry_id: &str,
    installation_id: Uuid,
    peers: &[&str],
) -> PrivateName {
    use rusqlite::OptionalExtension;
    let Some((_, name)) = registry_id.split_once('~') else {
        return PrivateName::NotApplicable;
    };
    if name.contains('~')
        || scenery_core::safe_path::validate_component("skill_id", name).is_err()
        || names.skill_local_name(registry_id) != registry_id
        || !install_folders(state, names, installation_id, registry_id).is_empty()
    {
        return PrivateName::NotApplicable;
    }
    if peers.iter().any(|p| p.eq_ignore_ascii_case(name)) {
        return PrivateName::Taken;
    }
    let taken = names
        .conn()
        .map_err(|e| anyhow::anyhow!("{e}"))
        .and_then(|conn| {
            let installed = conn
                .query_row(
                    "SELECT 1 FROM installed_skills WHERE skill_id = ?1 COLLATE NOCASE LIMIT 1",
                    [name],
                    |_| Ok(()),
                )
                .optional()?;
            let mapped = conn
                .query_row(
                    "SELECT 1 FROM skill_local_names \
                 WHERE local_slug = ?1 COLLATE NOCASE AND registry_id != ?2 LIMIT 1",
                    [name, registry_id],
                    |_| Ok(()),
                )
                .optional()?;
            Ok::<_, anyhow::Error>(installed.is_some() || mapped.is_some())
        });
    match taken {
        Ok(false) => {}
        Ok(true) => return PrivateName::Taken,
        Err(e) => {
            warn!(skill_id = %registry_id, error = %e, "reconciler: cannot check the local name of a private skill; not installed");
            return PrivateName::Taken;
        }
    }
    if let Err(e) = names.record_skill_local_name(registry_id, name) {
        warn!(skill_id = %registry_id, error = %e, "reconciler: failed to record skill local name");
        return PrivateName::Taken;
    }
    PrivateName::Settled(name.to_string())
}

/// The local folder a revocation of registry skill `registry_key` tears down,
/// or `None` when that folder belongs to a different registry skill (revoking
/// catalog `pdf` must not remove the user's private `adam~pdf` kept in `pdf`).
fn revoke_target_folder(state: &AppState, registry_key: &str) -> Option<String> {
    if folder_held_by_other_registry_id(state, registry_key) {
        return None;
    }
    Some(state.skill_local_name(registry_key))
}

/// The registry id the revocation cache knows local folder `local` by.
pub(crate) fn registry_key_for(state: &AppState, local: &str) -> String {
    state
        .registry_name_for_local(local)
        .unwrap_or_else(|| local.to_string())
}

/// For a live install event: drop the pending removal of that tool (the
/// own-skill tombstone, the device-uninstall row). `false` when a device row
/// could not be cleared (state.db stayed locked); the caller then skips the
/// install. Any other event: `true`.
async fn clear_pending_removal(state: &Arc<AppState>, event: &SyncEvent) -> bool {
    use scenery_core::device_uninstall_outbox::{self as outbox, Kind};
    let (kind, ref_id, iid) = match event {
        SyncEvent::Install {
            skill_id,
            installation_id,
            ..
        } => (Kind::Skill, skill_id.clone(), installation_id.to_string()),
        SyncEvent::InstallMcp {
            mcp_server_id,
            installation_id,
            ..
        } => (
            Kind::Mcp,
            mcp_server_id.to_string(),
            installation_id.to_string(),
        ),
        SyncEvent::InstallPlugin {
            plugin_slug,
            installation_id,
            ..
        } => (
            Kind::Plugin,
            plugin_slug.clone(),
            installation_id.to_string(),
        ),
        _ => return true,
    };
    let st = Arc::clone(state);
    let r = tokio::task::spawn_blocking(move || {
        if kind == Kind::Skill && scenery_core::own_uninstall_outbox::clear(&st, &ref_id) {
            info!(skill_id = %ref_id, "reconciler: portal reinstall clears the pending-uninstall tombstone");
        }
        let r = outbox::clear(&st, kind, &ref_id, &iid);
        if let Ok(true) = r {
            info!(kind = kind.as_str(), id = %ref_id, "reconciler: portal reinstall clears the pending device removal");
        }
        r
    })
    .await;
    match r {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            warn!(error = %format!("{e:#}"), "reconciler: could not clear a pending device removal; the install waits for the next sync");
            false
        }
        Err(e) => {
            warn!(error = %e, "reconciler: clearing a pending device removal panicked; the install waits for the next sync");
            false
        }
    }
}

// Event handler fans out over shared reconciler state; grouping into a struct is churn without clarity.
#[allow(clippy::too_many_arguments)]
async fn dispatch_event(
    event: SyncEvent,
    state: &Arc<AppState>,
    registry_url: &str,
    sem: &Arc<tokio::sync::Semaphore>,
    skill_locks: &SkillLockMap,
    stats: &Arc<Mutex<ReconcilerStats>>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    backend_registry: &Arc<BackendRegistry>,
    list_changed_tx: broadcast::Sender<()>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    // Windows: skill events run. MCP and plugin events edit client configs
    // and plugin files, so they are held until the Clients plan: an MCP or
    // plugin revoke is recorded in the database only, every other MCP or
    // plugin event (and a snapshot's MCP and plugin work) is left as it is,
    // so it is still due when the gate opens, and nothing about it is
    // reported to the backend.
    let config_held =
        scenery_core::platform::require_client_config_ready("reconciler (MCP and plugin events)")
            .is_err();
    if config_held {
        match &event {
            SyncEvent::Revoke {
                artifact_type,
                artifact_key,
                version,
            } if artifact_type != "skill" => {
                record_revocation_only(state, artifact_type, artifact_key, version.as_deref())
                    .await;
                return;
            }
            other @ (SyncEvent::InstallMcp { .. }
            | SyncEvent::DeactivateMcp { .. }
            | SyncEvent::InstallPlugin { .. }
            | SyncEvent::DeactivatePlugin { .. }) => {
                debug!(event = event_kind(other), "reconciler: held on Windows");
                return;
            }
            _ => {}
        }
    }
    // A CATALOG event (key `K`, unmapped) for a folder the user's private skill
    // `<owner>~K` occupies must never act on that folder: an install would
    // fetch/overwrite it, a purge would delete the user's work. Refused here,
    // before localization maps `K` onto the folder.
    match &event {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            ..
        } if folder_held_by_other_registry_id(state, skill_id) => {
            warn!(
                skill_id = %skill_id, version = %version,
                "reconciler: install refused — the folder is held by a different registry skill (the user's own)"
            );
            report_installation_status(
                *installation_id,
                "error",
                Some("not installed: a skill with this name already exists on this device"),
                registry_url,
                state,
            )
            .await;
            return;
        }
        SyncEvent::Deactivate { skill_id, .. } | SyncEvent::Purge { skill_id, .. }
            if folder_held_by_other_registry_id(state, skill_id) =>
        {
            warn!(
                skill_id = %skill_id,
                "reconciler: deactivate/purge ignored — the folder is held by a different registry skill"
            );
            return;
        }
        _ => {}
    }
    // A live install event is an explicit request (a portal Reinstall): it
    // overrides a pending-uninstall tombstone or device removal. Snapshot-
    // derived installs never reach this function (they are filtered in the
    // snapshot diffs). A removal that cannot be cleared must not be installed
    // over (the drain would then deactivate the reinstall): the next snapshot
    // sees the reinstall and settles it.
    if !clear_pending_removal(state, &event).await {
        return;
    }
    if let SyncEvent::InstallMcp {
        mcp_server_id,
        source: Some(source),
        ..
    } = &event
    {
        super::plugin_bookkeeping::record_mcp_source(state, &mcp_server_id.to_string(), source);
    }
    // An uninstall or purge may name the tool by another id than the one it
    // was installed under; it acts on every folder the installation sits under.
    let targets = match &event {
        SyncEvent::Deactivate {
            installation_id,
            skill_id,
            ..
        }
        | SyncEvent::Purge {
            installation_id,
            skill_id,
        } => removal_targets(state, *installation_id, skill_id),
        _ => Vec::new(),
    };
    let event = localize_skill_names(event, state);
    match event {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            source,
        } => {
            spawn_install(
                installation_id,
                skill_id,
                version,
                source,
                state,
                registry_url,
                sem,
                skill_locks,
                stats,
                install_tasks,
                pusher,
            );
        }
        SyncEvent::Deactivate {
            installation_id,
            skill_id,
            user_uninstall,
        } => {
            let folders = if targets.is_empty() {
                vec![skill_id]
            } else {
                targets
            };
            for folder in folders {
                spawn_deactivate(
                    installation_id,
                    folder,
                    user_uninstall,
                    state,
                    registry_url,
                    skill_locks,
                    install_tasks,
                    pusher.clone(),
                );
            }
        }
        SyncEvent::Purge {
            installation_id,
            skill_id,
        } => {
            let folders = if targets.is_empty() {
                vec![skill_id]
            } else {
                targets
            };
            for folder in folders {
                spawn_purge(
                    installation_id,
                    folder,
                    state,
                    registry_url,
                    skill_locks,
                    install_tasks,
                );
            }
        }
        SyncEvent::InstallMcp {
            installation_id,
            mcp_server_id,
            mcp_server_name,
            package_source,
            version_pin,
            server_config,
            auth_type,
            gateway_server_id,
            gateway_url,
            signed,
            source: _,
        } => {
            spawn_install_mcp(
                installation_id,
                mcp_server_id,
                mcp_server_name,
                package_source,
                version_pin,
                server_config,
                auth_type,
                gateway_server_id,
                gateway_url,
                signed,
                state,
                registry_url,
                skill_locks,
                stats,
                install_tasks,
                backend_registry,
                list_changed_tx.clone(),
                pusher,
            );
        }
        SyncEvent::DeactivateMcp {
            installation_id,
            mcp_server_id,
        } => {
            spawn_deactivate_mcp(
                installation_id,
                mcp_server_id,
                state,
                registry_url,
                skill_locks,
                stats,
                install_tasks,
                backend_registry,
                pusher,
            );
        }
        SyncEvent::InstallPlugin {
            installation_id,
            plugin_slug,
            plugin_name,
            description,
            version,
            author,
            skills,
        } => {
            spawn_install_plugin(
                installation_id,
                plugin_slug,
                plugin_name,
                description,
                version,
                author,
                skills,
                state,
                registry_url,
                sem,
                skill_locks,
                stats,
                install_tasks,
            );
        }
        SyncEvent::DeactivatePlugin {
            installation_id,
            plugin_slug,
        } => {
            spawn_deactivate_plugin(
                installation_id,
                plugin_slug,
                state,
                registry_url,
                skill_locks,
                install_tasks,
            );
        }
        SyncEvent::SkillMerge { event } => {
            let (st, url) = (Arc::clone(state), registry_url.to_string());
            tokio::spawn(async move {
                match crate::managed_paths::skill_merge::handle_merge_event(&st, &url, event).await
                {
                    Ok(out) => info!(?out, "reconciler: skill_merge handled"),
                    Err(e) => warn!(error = %format!("{e:#}"), "reconciler: skill_merge failed"),
                }
            });
        }
        SyncEvent::Revoke {
            artifact_type,
            artifact_key,
            version,
        } => {
            spawn_revoke(
                artifact_type,
                artifact_key,
                version,
                state,
                skill_locks,
                install_tasks,
                backend_registry,
                pusher.as_ref().map(Arc::clone),
                false,
                true,
                0,
            );
        }
        SyncEvent::Unrevoke {
            artifact_type,
            artifact_key,
            version,
            signed,
        } => {
            spawn_unrevoke(
                artifact_type,
                artifact_key,
                version,
                signed,
                state,
                install_tasks,
            );
        }
        SyncEvent::Snapshot {
            installations,
            mcp_installations,
            plugin_installations,
            revocations,
            org_policy,
            org_id,
        } => {
            // The trust and revocation checks below run synchronously, with
            // no await between them: their `state.db` helpers share one
            // connection (`db_pass`), dropped before the next await.
            let revocation_plan = scenery_core::db_pass::in_pass(&state.db_path, || {
                // ── First verified snapshot pins the org (TOFU) ──────────────────
                {
                    let mut stmts: Vec<(&str, &scenery_core::signed::Envelope)> = Vec::new();
                    if let Some(env) = org_policy.as_ref().and_then(|p| p.signed.as_ref()) {
                        stmts.push((scenery_core::signed::TYP_ORG_POLICY, env));
                    }
                    for rec in mcp_installations.iter().flatten() {
                        if let Some(env) = rec.signed.as_ref() {
                            stmts.push((scenery_core::signed::TYP_MCP_SERVER, env));
                        }
                    }
                    super::trust_apply::pin_org_from_snapshot(state, org_id.as_deref(), &stmts);
                }

                // ── Org-policy reconcile (Card 3) ─────────────────────────────────
                //
                // `None` means the backend omitted the `org_policy` key entirely
                // (older backend) — leave persisted sync_state and any live
                // atomic untouched. Apply unconditionally (not gated on anything
                // below) so a daemon that reconnects after missing a live
                // `managed_paths_policy_update`/`inference_policy_update` delta
                // converges immediately from this snapshot instead of staying
                // stale until the next live toggle or a restart.
                if let Some(policy) = org_policy {
                    super::trust_apply::apply_org_policy_snapshot(state, &policy);
                }
                revocations
                    .as_deref()
                    .map(|revs| super::trust_apply::plan_revocations(state, revs))
            });

            // ── Revocation list reconcile (broadcast model) ──────────────────
            //
            // `None` means the backend omitted the `revocations` key
            // (older backend, before this feature shipped) — leave the
            // local cache untouched. `Some(list)` — even `Some(vec![])` —
            // is the backend's current set of revocations. Listed entries
            // are (re)asserted; since 2.2.0 an entry that merely drops out
            // of the list is NOT lifted — only a verified signed `cleared`
            // statement (carried by the entry, or by a live `unrevoke`)
            // lifts a revocation. Then converge anything still installed
            // locally that is revoked. Do this FIRST, before the install
            // reconciliation below, so a revoked artifact can never be
            // (re)installed by the same snapshot that is supposed to be
            // removing it.
            if let Some(plan) = revocation_plan {
                let state_for_replace = Arc::clone(state);
                // Fail-safe: entries are revoked unless they carry a verified
                // `cleared` statement; a dropped entry is NOT a clear (the
                // plan was made above, after the org policy, as before).
                let entries: Vec<RevocationEntry> = plan.active.clone();
                let cleared = plan.cleared.clone();
                // Decide what still needs teardown BEFORE the cache is
                // updated: an entry already cached whose artifact is gone was
                // applied by an earlier snapshot/event and must be a no-op
                // (no duplicate purge log or audit event).
                let (replace_result, already_applied) = {
                    let n = entries.len();
                    let active_for_merge = entries.clone();
                    match tokio::task::spawn_blocking(move || {
                        let seen = super::revoke_gate::entries_already_cached(
                            &state_for_replace,
                            &active_for_merge,
                        );
                        (
                            revocation::merge_snapshot(
                                &state_for_replace,
                                &active_for_merge,
                                &cleared,
                            ),
                            seen,
                        )
                    })
                    .await
                    {
                        Ok((r, seen)) => (Ok(r), seen),
                        Err(e) => (Err(e), vec![false; n]),
                    }
                };
                // `merge_snapshot` already wrote every active entry in ONE
                // transaction. Re-persisting per entry from each teardown task
                // meant dozens of serialized commits per snapshot, which on a
                // slow disk outlasted the 5s busy timeout ("database is
                // locked"). Only fall back to per-task persists if the merge
                // itself failed.
                let persisted_by_merge = matches!(replace_result, Ok(Ok(())));
                match replace_result {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        warn!(
                            error = format!("{e:#}"),
                            "reconciler: failed to persist revocation snapshot"
                        )
                    }
                    Err(e) => warn!(error = %e, "reconciler: revocation snapshot task panicked"),
                }

                // Teardown is idempotent and runs for EVERY entry on every
                // snapshot — a previous attempt may have been partial (the
                // client-projected content is removed non-fatally). The gate
                // only silences the log line and audit event when a repeat
                // pass finds nothing left to remove.
                //
                // Over an unchanged home an already-applied entry finds
                // nothing, and 90 of them cost about 1600 database opens and
                // 50 MB of reads per 5-minute snapshot: see `revoke_sweep`.
                // The fingerprint walk is blocking I/O with its own time
                // limit; a timeout or a panic means "everything is due".
                // Windows: an MCP or plugin entry's teardown edits a client
                // config, so it is skipped while configs are held; it is
                // never recorded as applied and stays due.
                {
                    let plan = {
                        let (st, en, seen) =
                            (Arc::clone(state), entries.clone(), already_applied.clone());
                        let walk = tokio::task::spawn_blocking(move || {
                            super::revoke_sweep::plan(&st, &en, &seen)
                        });
                        match tokio::time::timeout(super::revoke_sweep::MAX_WALK * 2, walk).await {
                            Ok(Ok(p)) => p,
                            _ => super::revoke_sweep::Plan::all_due(
                                entries.len(),
                                "fingerprint walk timed out",
                            ),
                        }
                    };
                    info!(
                        entries = entries.len(),
                        due = plan.due.iter().filter(|d| **d).count(),
                        new_sweep = plan.new_sweep.as_deref().unwrap_or("no"),
                        "reconciler: revocation redelivery"
                    );
                    for (i, (rec, seen)) in entries.iter().zip(already_applied).enumerate() {
                        if !plan.due.get(i).copied().unwrap_or(true) {
                            continue;
                        }
                        if config_held && rec.artifact_type != "skill" {
                            continue;
                        }
                        spawn_revoke(
                            rec.artifact_type.clone(),
                            rec.artifact_key.clone(),
                            rec.version.clone(),
                            state,
                            skill_locks,
                            install_tasks,
                            backend_registry,
                            pusher.as_ref().map(Arc::clone),
                            seen,
                            !persisted_by_merge,
                            plan.generation,
                        );
                    }
                }
            }

            // ── Skill reconciliation (unchanged) ─────────────────────────────
            let derived = build_derived_events(installations, Arc::clone(state)).await;
            for d in derived {
                match d {
                    SyncEvent::Install {
                        installation_id,
                        skill_id,
                        version,
                        source,
                    } => {
                        spawn_install(
                            installation_id,
                            skill_id,
                            version,
                            source,
                            state,
                            registry_url,
                            sem,
                            skill_locks,
                            stats,
                            install_tasks,
                            pusher.as_ref().map(Arc::clone),
                        );
                    }
                    SyncEvent::Deactivate {
                        installation_id,
                        skill_id,
                        user_uninstall,
                    } => {
                        spawn_deactivate(
                            installation_id,
                            skill_id,
                            user_uninstall,
                            state,
                            registry_url,
                            skill_locks,
                            install_tasks,
                            pusher.as_ref().map(Arc::clone),
                        );
                    }
                    SyncEvent::Purge {
                        installation_id,
                        skill_id,
                    } => {
                        spawn_purge(
                            installation_id,
                            skill_id,
                            state,
                            registry_url,
                            skill_locks,
                            install_tasks,
                        );
                    }
                    SyncEvent::Snapshot { .. } => {
                        // Nested snapshots not expected; ignore.
                    }
                    SyncEvent::InstallMcp { .. }
                    | SyncEvent::DeactivateMcp { .. }
                    | SyncEvent::InstallPlugin { .. }
                    | SyncEvent::DeactivatePlugin { .. }
                    | SyncEvent::Revoke { .. }
                    | SyncEvent::SkillMerge { .. }
                    | SyncEvent::Unrevoke { .. } => {}
                }
            }

            // ── MCP reconciliation ───────────────────────────────────────────
            //
            // `None` means the backend did not emit the `mcp_installations`
            // key at all (old backend, backwards compat) — do NOT treat that
            // as "desired state is zero servers", which would wipe existing
            // installs. `Some(records)` is real desired state from a backend
            // that does emit the key, even when `records` is empty (a device
            // with zero MCP installs) — reconcile against it, including
            // removing every local install as orphans.
            //
            // Windows: the MCP and plugin work below (installs, removals,
            // their status reports and outbox settling) is held while client
            // configs are.
            if config_held {
                return;
            }
            if mcp_installations.is_none() {
                // No list: pending removals are only verified.
                let st = Arc::clone(state);
                let _ = tokio::task::spawn_blocking(move || {
                    super::removal_settle::mcp(&st, None);
                })
                .await;
            }
            if let Some(records) = mcp_installations {
                super::plugin_bookkeeping::record_mcp_sources(state, &records);
                let mcp_derived = build_derived_mcp_events(
                    records,
                    Arc::clone(state),
                    Arc::clone(backend_registry),
                    pusher.as_ref().map(Arc::clone),
                )
                .await;
                for d in mcp_derived {
                    match d {
                        SyncEvent::InstallMcp {
                            installation_id,
                            mcp_server_id,
                            mcp_server_name,
                            package_source,
                            version_pin,
                            server_config,
                            auth_type,
                            gateway_server_id,
                            gateway_url,
                            signed,
                            source: _,
                        } => {
                            spawn_install_mcp(
                                installation_id,
                                mcp_server_id,
                                mcp_server_name,
                                package_source,
                                version_pin,
                                server_config,
                                auth_type,
                                gateway_server_id,
                                gateway_url,
                                signed,
                                state,
                                registry_url,
                                skill_locks,
                                stats,
                                install_tasks,
                                backend_registry,
                                list_changed_tx.clone(),
                                pusher.as_ref().map(Arc::clone),
                            );
                        }
                        SyncEvent::DeactivateMcp {
                            installation_id,
                            mcp_server_id,
                        } => {
                            spawn_deactivate_mcp(
                                installation_id,
                                mcp_server_id,
                                state,
                                registry_url,
                                skill_locks,
                                stats,
                                install_tasks,
                                backend_registry,
                                pusher.as_ref().map(Arc::clone),
                            );
                        }
                        _ => {}
                    }
                }
            }

            // ── Plugin reconciliation (RB1) ──────────────────────────────────
            //
            // An empty `plugin_installations` vec means the backend did not
            // emit the key (old backend, backwards compat, mirrors the MCP
            // guard above) — do NOT treat it as "desired state is zero
            // plugins", that would remove every governed plugin on a stale
            // backend. Only reconcile when the vec is non-empty.
            //
            // Installs are dispatched through `spawn_install_plugin`, the
            // exact same function the live `install_plugin` SSE event uses
            // (see `SyncEvent::InstallPlugin` arm above) — no separate
            // snapshot-only install path.
            if plugin_installations.is_empty() {
                let st = Arc::clone(state);
                let _ = tokio::task::spawn_blocking(move || {
                    super::removal_settle::plugins(&st, None);
                })
                .await;
            }
            if !plugin_installations.is_empty() {
                let plugin_derived = plugin_snapshot_diff(state, plugin_installations).await;
                for d in plugin_derived.events {
                    match d {
                        SyncEvent::InstallPlugin {
                            installation_id,
                            plugin_slug,
                            plugin_name,
                            description,
                            version,
                            author,
                            skills,
                        } => {
                            spawn_install_plugin(
                                installation_id,
                                plugin_slug,
                                plugin_name,
                                description,
                                version,
                                author,
                                skills,
                                state,
                                registry_url,
                                sem,
                                skill_locks,
                                stats,
                                install_tasks,
                            );
                        }
                        SyncEvent::DeactivatePlugin {
                            installation_id,
                            plugin_slug,
                        } => {
                            spawn_deactivate_plugin(
                                installation_id,
                                plugin_slug,
                                state,
                                registry_url,
                                skill_locks,
                                install_tasks,
                            );
                        }
                        _ => {}
                    }
                }
                // Orphans and `state == "removed"` rows: locked local purge,
                // no PATCH callback (see `spawn_purge_plugin` doc comment).
                for slug in plugin_derived.silent_purges {
                    spawn_purge_plugin(slug, state, skill_locks, install_tasks);
                }
            }
        }
    }
}

/// Windows hold: persist a live revoke in the database only (no teardown).
async fn record_revocation_only(
    state: &Arc<AppState>,
    artifact_type: &str,
    artifact_key: &str,
    version: Option<&str>,
) {
    let (st, at, ak, ver) = (
        Arc::clone(state),
        artifact_type.to_string(),
        artifact_key.to_string(),
        version.map(str::to_string),
    );
    match tokio::task::spawn_blocking(move || {
        revocation::upsert_revocation(&st, &at, &ak, ver.as_deref())
    })
    .await
    {
        Ok(Ok(())) => info!(
            artifact_type,
            artifact_key, "reconciler: revocation recorded; local teardown held on Windows"
        ),
        Ok(Err(e)) => warn!(
            error = format!("{e:#}"),
            artifact_type, artifact_key, "reconciler: failed to persist revocation"
        ),
        Err(e) => warn!(error = %e, "reconciler: revoke persist task panicked"),
    }
}

/// Short name of an event, for the log.
fn event_kind(event: &SyncEvent) -> &'static str {
    match event {
        SyncEvent::Install { .. } => "install",
        SyncEvent::Deactivate { .. } => "deactivate",
        SyncEvent::Purge { .. } => "purge",
        SyncEvent::InstallMcp { .. } => "install_mcp",
        SyncEvent::DeactivateMcp { .. } => "deactivate_mcp",
        SyncEvent::InstallPlugin { .. } => "install_plugin",
        SyncEvent::DeactivatePlugin { .. } => "deactivate_plugin",
        SyncEvent::SkillMerge { .. } => "skill_merge",
        SyncEvent::Revoke { .. } => "revoke",
        SyncEvent::Unrevoke { .. } => "unrevoke",
        SyncEvent::Snapshot { .. } => "snapshot",
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_install(
    installation_id: Uuid,
    skill_id: String,
    version: String,
    source: Option<String>,
    state: &Arc<AppState>,
    registry_url: &str,
    sem: &Arc<tokio::sync::Semaphore>,
    skill_locks: &SkillLockMap,
    stats: &Arc<Mutex<ReconcilerStats>>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let sem_clone = Arc::clone(sem);
    let stats_clone = Arc::clone(stats);
    let lock = skill_lock(skill_locks, &skill_id);

    increment_pending(stats);

    install_tasks.spawn(async move {
        // Serialize against any in-flight deactivate/purge/install for the
        // same skill. Acquired before the semaphore so a stalled per-skill
        // queue doesn't burn a semaphore permit.
        let _skill_guard = lock.lock_owned().await;
        let _permit = sem_clone.acquire().await;
        handle_install(
            installation_id,
            &skill_id,
            &version,
            source.as_deref(),
            &st,
            &reg_url,
            &stats_clone,
            pusher.as_deref(),
        )
        .await
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_deactivate(
    installation_id: Uuid,
    skill_id: String,
    user_uninstall: bool,
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let lock = skill_lock(skill_locks, &skill_id);

    install_tasks.spawn(async move {
        let _skill_guard = lock.lock_owned().await;
        handle_deactivate_with(
            installation_id,
            &skill_id,
            user_uninstall,
            &st,
            &reg_url,
            pusher.as_deref(),
        )
        .await
    });
}

fn spawn_purge(
    installation_id: Uuid,
    skill_id: String,
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
    install_tasks: &mut tokio::task::JoinSet<bool>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let lock = skill_lock(skill_locks, &skill_id);

    install_tasks.spawn(async move {
        let _skill_guard = lock.lock_owned().await;
        handle_purge(installation_id, &skill_id, &st, &reg_url).await
    });
}

// ── MCP install/deactivate spawners ──────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn spawn_install_mcp(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    mcp_server_name: String,
    package_source: String,
    version_pin: Option<String>,
    server_config: Option<serde_json::Value>,
    auth_type: String,
    gateway_server_id: Option<String>,
    gateway_url: Option<String>,
    signed: Option<Envelope>,
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
    stats: &Arc<Mutex<ReconcilerStats>>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    backend_registry: &Arc<BackendRegistry>,
    list_changed_tx: broadcast::Sender<()>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let stats_clone = Arc::clone(stats);
    let br = Arc::clone(backend_registry);
    // Key the per-resource lock by mcp_server_id to prevent races on the same
    // server (e.g. rapid install → deactivate → install).
    let lock = skill_lock(skill_locks, &mcp_server_id.to_string());

    install_tasks.spawn(async move {
        let _guard = lock.lock_owned().await;
        handle_install_mcp(
            installation_id,
            mcp_server_id,
            mcp_server_name,
            package_source,
            version_pin,
            server_config,
            auth_type,
            gateway_server_id,
            gateway_url,
            signed,
            &st,
            &reg_url,
            &stats_clone,
            &br,
            list_changed_tx,
            pusher.as_deref(),
        )
        .await
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_deactivate_mcp(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
    stats: &Arc<Mutex<ReconcilerStats>>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    backend_registry: &Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let stats_clone = Arc::clone(stats);
    let br = Arc::clone(backend_registry);
    let lock = skill_lock(skill_locks, &mcp_server_id.to_string());

    install_tasks.spawn(async move {
        let _guard = lock.lock_owned().await;
        handle_deactivate_mcp(
            installation_id,
            mcp_server_id,
            &st,
            &reg_url,
            &stats_clone,
            &br,
            pusher,
        )
        .await
    });
}

// ── Plugin install/deactivate handlers ──────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn spawn_install_plugin(
    installation_id: Uuid,
    plugin_slug: String,
    plugin_name: String,
    description: String,
    version: String,
    author: String,
    skills: Vec<PluginSkillRef>,
    state: &Arc<AppState>,
    registry_url: &str,
    sem: &Arc<tokio::sync::Semaphore>,
    skill_locks: &SkillLockMap,
    stats: &Arc<Mutex<ReconcilerStats>>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    let sem_clone = Arc::clone(sem);
    let stats_clone = Arc::clone(stats);
    // Namespaced ("plugin:<slug>") so a plugin can never share a lock with a
    // skill or MCP server of the same name/id — those callers key by raw
    // skill_id / mcp_server_id with no prefix (see spawn_install /
    // spawn_install_mcp above). Serializes the live `install_plugin` SSE
    // handler against the snapshot-derived one (RB1: both now dispatch
    // through this same function) plus any concurrent deactivate for the
    // same slug — install_plugin_bundle does an unlocked remove_dir_all +
    // rewrite of the plugin source tree, so two concurrent installs for the
    // same slug could otherwise interleave and mix versions.
    let lock = skill_lock(skill_locks, &format!("plugin:{plugin_slug}"));
    let locks = Arc::clone(skill_locks);

    increment_pending(stats);

    install_tasks.spawn(async move {
        // Acquired before the semaphore, same rationale as spawn_install: a
        // stalled per-plugin queue shouldn't burn a semaphore permit. Lock
        // order: this plugin lock first, then each bundled skill's lock
        // inside do_install_plugin (see `SkillLockMap`).
        let _plugin_guard = lock.lock_owned().await;
        let _permit = sem_clone.acquire().await;
        handle_install_plugin(
            installation_id,
            &plugin_slug,
            &plugin_name,
            &description,
            &version,
            &author,
            &skills,
            &st,
            &reg_url,
            &stats_clone,
            &locks,
        )
        .await
    });
}

/// Install a governed plugin as a self-contained Claude Code plugin: ensure each
/// bundled skill is present in local state (downloading if needed — without a
/// standalone native-skill push), assemble the bundle, and register/enable it in
/// the local `scenery` marketplace.
#[allow(clippy::too_many_arguments)]
async fn handle_install_plugin(
    installation_id: Uuid,
    plugin_slug: &str,
    plugin_name: &str,
    description: &str,
    version: &str,
    author: &str,
    skills: &[PluginSkillRef],
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<Mutex<ReconcilerStats>>,
    skill_locks: &SkillLockMap,
) -> bool {
    // Read before anything is written: see `report_plugin_install_failure`.
    let replacing = replaces_installed_plugin(plugin_slug, version).await;

    // Revoke overrides desired state — see the matching check in
    // `handle_install_mcp` for why this must also live at the live-event
    // choke point, not just in the Snapshot arm's pre-dispatch reconcile.
    // Checked at the version being installed so a version-scoped revoke
    // blocks it (a whole-plugin revoke still matches every version).
    {
        let state_check = Arc::clone(state);
        let slug_check = plugin_slug.to_string();
        let version_check = version.to_string();
        let revoked = tokio::task::spawn_blocking(move || {
            revocation::is_revoked(&state_check, "plugin", &slug_check, Some(&version_check))
        })
        .await
        // Fail closed: if the revocation list can't be read, don't install.
        .unwrap_or(Ok(true))
        .unwrap_or_else(|e| {
            warn!(error = %e, "reconciler: revocation check failed; refusing install");
            true
        });
        if revoked {
            warn!(
                plugin_slug,
                "reconciler: install blocked — plugin is revoked"
            );
            report_plugin_install_failure(
                installation_id,
                replacing,
                "blocked: plugin revoked by administrator",
                registry_url,
                state,
            )
            .await;
            decrement_pending_inc_errors(stats);
            return false;
        }
    }

    match do_install_plugin(
        installation_id,
        plugin_slug,
        plugin_name,
        description,
        version,
        author,
        skills,
        state,
        registry_url,
        skill_locks,
    )
    .await
    {
        Ok(()) => {
            decrement_pending_inc_installed(stats);
            {
                let st = Arc::clone(state);
                let (slug, iid, ver) = (
                    plugin_slug.to_string(),
                    installation_id.to_string(),
                    version.to_string(),
                );
                let _ = tokio::task::spawn_blocking(move || {
                    super::plugin_bookkeeping::installed(&st, &slug, &iid, &ver)
                })
                .await;
            }
            report_plugin_installation_status(
                installation_id,
                "installed",
                None,
                registry_url,
                state,
            )
            .await;
            true
        }
        Err(e) => {
            warn!(plugin_slug, error = %e, "reconciler: plugin install failed");
            report_plugin_install_failure(
                installation_id,
                replacing,
                &e.to_string(),
                registry_url,
                state,
            )
            .await;
            decrement_pending_inc_errors(stats);
            false
        }
    }
}

/// Is another version of this plugin installed here? Yes when it cannot be
/// told: a failure reported for an installed plugin would remove it.
async fn replaces_installed_plugin(plugin_slug: &str, version: &str) -> bool {
    let (slug, version) = (plugin_slug.to_string(), version.to_string());
    tokio::task::spawn_blocking(move || {
        is_replacement(
            crate::managed_paths::list_governed_plugins(),
            &slug,
            &version,
        )
    })
    .await
    .unwrap_or(true)
}

fn is_replacement(
    local: Result<std::collections::HashMap<String, String>>,
    slug: &str,
    version: &str,
) -> bool {
    local
        .map(|local| local.get(slug).is_some_and(|v| v != version))
        .unwrap_or(true)
}

/// Report a failed plugin install, unless it was to replace an installed
/// version: the backend leaves `error` rows out of the snapshot and the runner
/// purges a plugin the snapshot no longer lists, so reporting would remove the
/// working version. Unreported, the row stays wanted and the next snapshot
/// tries again.
async fn report_plugin_install_failure(
    installation_id: Uuid,
    replacing: bool,
    error_message: &str,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    if replacing {
        warn!(
            installation_id = %installation_id,
            error = error_message,
            "reconciler: plugin version change failed; the installed version stays"
        );
        return;
    }
    report_plugin_installation_status(
        installation_id,
        "error",
        Some(error_message),
        registry_url,
        state,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn do_install_plugin(
    installation_id: Uuid,
    plugin_slug: &str,
    plugin_name: &str,
    description: &str,
    version: &str,
    author: &str,
    skills: &[PluginSkillRef],
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
) -> Result<()> {
    // 1. For each bundled skill: refuse it if revoked, make sure the exact
    //    referenced version is present in local state, and read that
    //    version's content. Downloads happen on a blocking thread; no
    //    native-skill push — the skill lives only inside the plugin bundle
    //    (self-contained model).
    //
    //    The caller holds `"plugin:<slug>"`; each skill's own lock is taken
    //    here (plugin → skill, the documented order) so the gate, download
    //    and read cannot interleave with a `spawn_revoke` purging the same
    //    skill. It is released before the next skill.
    let mut bundled = Vec::with_capacity(skills.len());
    for skill in skills {
        let skill_guard = skill_lock(skill_locks, &skill.skill_id).lock_owned().await;

        let revoked = {
            let st = Arc::clone(state);
            let sid = skill.skill_id.clone();
            let ver = skill.version.clone();
            tokio::task::spawn_blocking(move || {
                revocation::is_revoked(&st, "skill", &sid, Some(&ver))
            })
            .await
            .context("plugin: revocation check task panicked")?
            .context("plugin: revocation check failed")?
        };
        if revoked {
            warn!(
                plugin_slug,
                skill_id = %skill.skill_id,
                version = %skill.version,
                "reconciler: bundled skill is revoked — left out of the plugin"
            );
            scenery_core::audit::write_audit_event_direct(
                &state.db_path,
                &scenery_core::audit::AuditEvent {
                    event_type: "plugin_skill_blocked".to_string(),
                    payload: serde_json::json!({
                        "plugin_slug": plugin_slug,
                        "plugin_version": version,
                        "skill_id": skill.skill_id,
                        "skill_version": skill.version,
                        "reason": "revoked",
                    }),
                },
            );
            drop(skill_guard);
            continue;
        }

        let already = check_version_local(state, &skill.skill_id, &skill.version)
            .await
            .unwrap_or(false);
        if !already {
            let st = Arc::clone(state);
            let reg = registry_url.to_string();
            let sid = skill.skill_id.clone();
            let ver = skill.version.clone();
            tokio::task::spawn_blocking(move || {
                install_from_registry_blocking(&st, &reg, &sid, None, &ver, installation_id)
            })
            .await
            .context("plugin: skill download task panicked")?
            .with_context(|| {
                format!("plugin: failed to install bundled skill {}", skill.skill_id)
            })?;
        }

        // Read the exact version that passed the gate above — never
        // `active/`, which can point at a different (possibly revoked)
        // version of the same skill.
        let version_dir = state
            .root_dir
            .join("skills")
            .join(&skill.skill_id)
            .join("versions")
            .join(&skill.version);
        let skill_md = std::fs::read(version_dir.join("SKILL.md")).with_context(|| {
            format!(
                "plugin: cannot read SKILL.md for bundled skill {}@{}",
                skill.skill_id, skill.version
            )
        })?;
        let tree = scenery_core::pack::collect_tree_files(version_dir.as_std_path());
        drop(skill_guard);
        let executables = tree
            .iter()
            .filter(|f| f.executable)
            .map(|f| f.rel.clone())
            .collect();
        let files = tree.into_iter().map(|f| (f.rel, f.bytes)).collect();
        bundled.push(crate::managed_paths::BundledSkill {
            skill_id: skill.skill_id.clone(),
            version: skill.version.clone(),
            skill_md,
            files,
            executables,
        });
    }

    // 1b. Imported plugins carry their whole source tree in the registry
    //     (components) — fetch and write it verbatim. Empty for
    //     Scenery-published plugins, which bundle registry skills above.
    //     A private (not yet published) import is served only to its owner,
    //     so the fetch identifies the runner.
    let st = Arc::clone(state);
    let reg = registry_url.to_string();
    let access_token = tokio::task::spawn_blocking(move || {
        load_all_tokens(&st)
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|r| r.registry_url == reg)
                    .map(|r| r.access_token)
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let imported =
        fetch_plugin_version_files(state, registry_url, plugin_slug, version, &access_token)
            .await
            .with_context(|| format!("plugin {plugin_slug}@{version}: content not accepted"))?;

    // 2. Materialize + register the plugin (direct file writes) off the async
    //    executor — the marketplace pusher does synchronous filesystem I/O.
    let bundle = crate::managed_paths::PluginBundle {
        slug: plugin_slug.to_string(),
        name: plugin_name.to_string(),
        description: description.to_string(),
        version: version.to_string(),
        author: author.to_string(),
        skills: bundled,
        files: imported.files,
        executables: imported.executables,
    };
    let bundled_refs: Vec<(String, String)> = bundle
        .skills
        .iter()
        .map(|s| (s.skill_id.clone(), s.version.clone()))
        .collect();
    tokio::task::spawn_blocking(move || crate::managed_paths::install_plugin_bundle(&bundle))
        .await
        .context("plugin: marketplace write task panicked")?
        .context("plugin: failed to write plugin into scenery marketplace")?;

    // 3. Close the race with a skill revoke that landed after a skill passed
    //    its gate above: the revoke may have looked for plugins carrying the
    //    skill before this one was written. Re-check now that the bundle
    //    (and its bundled-skills record) is on disk; any revoke persisted
    //    after this point finds the plugin through the record instead.
    //    We still hold `"plugin:<slug>"`, which `remove_bundled_skill`
    //    requires.
    if !bundled_refs.is_empty() {
        let st = Arc::clone(state);
        let slug = plugin_slug.to_string();
        tokio::task::spawn_blocking(move || {
            for (sid, ver) in bundled_refs {
                if revocation::is_revoked(&st, "skill", &sid, Some(&ver)).unwrap_or(true) {
                    if let Err(e) = crate::managed_paths::remove_bundled_skill(&slug, &sid) {
                        warn!(plugin_slug = %slug, skill_id = %sid, error = %e,
                            "reconciler: failed to strip skill revoked during plugin install");
                    }
                }
            }
        })
        .await
        .context("plugin: post-install revocation check task panicked")?;
    }

    info!(
        plugin_slug,
        version, "reconciler: plugin installed into /plugin list"
    );
    Ok(())
}

use super::plugin_verify::ImportedPluginContent;

/// Fetch a plugin version's source tree from the registry and verify it
/// against the signed `plugin_version.v1` statement. It is empty for a
/// Scenery-published plugin, which bundles registry skills instead. Any
/// failure (network, signature, hash, caps) is an error and nothing is
/// written; `handle_install_plugin` decides whether to report it.
/// `access_token` is sent when non-empty: private plugins are served only to
/// their owner, org-published ones to anyone.
async fn fetch_plugin_version_files(
    state: &Arc<AppState>,
    registry_url: &str,
    slug: &str,
    version: &str,
    access_token: &str,
) -> Result<ImportedPluginContent> {
    // M1: slug and version are one URL path segment each.
    let url = format!(
        "{}/api/runner/plugins/{}/versions/{}",
        registry_url.trim_end_matches('/'),
        scenery_core::safe_path::encode_segment(slug),
        scenery_core::safe_path::encode_segment(version)
    );
    let client = scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("failed to build plugin content client")?;
    let req = if access_token.is_empty() {
        client.get(&url)
    } else {
        client.get(&url).bearer_auth(access_token)
    };
    let resp = req
        .send_tracked()
        .await
        .with_context(|| format!("plugin content fetch failed for {slug}"))?;
    anyhow::ensure!(
        resp.status().is_success(),
        "plugin content fetch returned HTTP {}",
        resp.status()
    );
    let body: serde_json::Value = resp
        .json()
        .await
        .context("plugin content response is not valid JSON")?;
    let st = Arc::clone(state);
    let (slug, version) = (slug.to_string(), version.to_string());
    tokio::task::spawn_blocking(move || {
        super::plugin_verify::verify_plugin_content(&st, &slug, &version, &body)
    })
    .await
    .context("plugin verify task panicked")?
}

fn spawn_deactivate_plugin(
    installation_id: Uuid,
    plugin_slug: String,
    state: &Arc<AppState>,
    registry_url: &str,
    skill_locks: &SkillLockMap,
    install_tasks: &mut tokio::task::JoinSet<bool>,
) {
    let st = Arc::clone(state);
    let reg_url = registry_url.to_string();
    // Same "plugin:<slug>" namespaced lock spawn_install_plugin takes —
    // serializes against a concurrent install/deactivate for the same slug
    // from either the live SSE event or the snapshot-derived diff.
    let lock = skill_lock(skill_locks, &format!("plugin:{plugin_slug}"));
    install_tasks.spawn(async move {
        let _plugin_guard = lock.lock_owned().await;
        let slug = plugin_slug.clone();
        let st_rm = Arc::clone(&st);
        let res = tokio::task::spawn_blocking(move || {
            crate::managed_paths::uninstall_plugin_bundle(&plugin_slug)?;
            super::plugin_bookkeeping::removed(&st_rm, &plugin_slug);
            Ok::<(), anyhow::Error>(())
        })
        .await;
        match res {
            Ok(Ok(())) => {
                report_plugin_installation_status(
                    installation_id,
                    "deactivated",
                    None,
                    &reg_url,
                    &st,
                )
                .await;
                true
            }
            Ok(Err(e)) => {
                warn!(plugin_slug = %slug, error = %e, "reconciler: plugin deactivate failed");
                false
            }
            Err(e) => {
                warn!(plugin_slug = %slug, error = %e, "reconciler: plugin deactivate task panicked");
                false
            }
        }
    });
}

/// Locked, unreported local purge for a governed plugin — used for the two
/// snapshot-diff cases where there is nothing to tell the backend: an
/// orphan (the row is gone from the catalog entirely, no `installation_id`
/// even exists to PATCH against) and `state == "removed"` (the backend
/// already knows). Mirrors the MCP diff's own orphan/`"removed"` handling
/// (direct local mutation, no PATCH callback), except here the mutation is
/// deferred to this locked handler instead of happening inline in the pure
/// diff function — `install_plugin_bundle`/`uninstall_plugin_bundle` do an
/// unlocked `remove_dir_all` + rewrite of the plugin source tree, so running
/// this outside the `"plugin:<slug>"` lock could race a concurrent live
/// `install_plugin` for the same slug (RB1 fix round 2).
fn spawn_purge_plugin(
    plugin_slug: String,
    state: &Arc<AppState>,
    skill_locks: &SkillLockMap,
    install_tasks: &mut tokio::task::JoinSet<bool>,
) {
    let lock = skill_lock(skill_locks, &format!("plugin:{plugin_slug}"));
    let st = Arc::clone(state);
    install_tasks.spawn(async move {
        let _plugin_guard = lock.lock_owned().await;
        let slug = plugin_slug.clone();
        let res = tokio::task::spawn_blocking(move || {
            crate::managed_paths::uninstall_plugin_bundle(&plugin_slug)?;
            super::plugin_bookkeeping::removed(&st, &plugin_slug);
            Ok::<(), anyhow::Error>(())
        })
        .await;
        match res {
            Ok(Ok(())) => {
                info!(
                    plugin_slug = %slug,
                    "reconciler: plugin purged from local state (snapshot orphan/removed)"
                );
                true
            }
            Ok(Err(e)) => {
                warn!(plugin_slug = %slug, error = %e, "reconciler: plugin purge failed");
                false
            }
            Err(e) => {
                warn!(plugin_slug = %slug, error = %e, "reconciler: plugin purge task panicked");
                false
            }
        }
    });
}

// ── Revoke handler (broadcast model) ──────────────────────────────────────────

/// Handle one `Revoke` event, or one entry of a snapshot's revocation list.
///
/// Spawns a task that:
/// 1. persists the revocation locally (idempotent upsert — redundant but
///    harmless for a snapshot-derived entry, which already went through
///    `revocation::replace_all` in the `Snapshot` arm above; load-bearing
///    for the live `revoke` SSE event, which never goes through
///    `replace_all`);
/// 2. tears the artifact down immediately if present, reusing the exact
///    same local-removal primitives purge/deactivate already use
///    (`purge_skill_blocking`, `teardown_mcp_server_locally`,
///    `uninstall_plugin_bundle`) — all three are already no-ops when
///    nothing is installed, which is what makes this idempotent and
///    race-safe against a concurrent install. A version-scoped revoke only
///    tears down what is (or, for an unpinned MCP server, may be) that
///    version, so revoke and reinstall of another version do not flap.
///    For a skill it then strips it from every plugin Scenery bundled
///    it into (per the plugin bundled-skills record), after releasing the
///    skill lock — see the lock order on [`SkillLockMap`];
/// 3. emits a `<artifact_type>_revoked` audit event through the runner
///    audit pipeline (`audit_events` table → `POST /api/runner/audit`),
///    unconditionally — the backend wants to see every daemon converge,
///    not just the ones that had something locally to remove.
///
/// `already_applied` is true for a snapshot redelivery of a revocation that
/// was already in the local cache. Teardown still runs in full (an earlier
/// pass may have been partial), but if it finds nothing to remove the
/// `artifact revoked` log line and the audit event are suppressed. If it DOES
/// remove something on such a repeat pass, it logs at WARN and audits with
/// `repeat_pass: true`, since that means a previous attempt was incomplete.
///
/// Locked on the same key an install/deactivate for this artifact would
/// use, so a revoke can never interleave with — and lose to — a concurrent
/// install of the very thing it's removing.
#[allow(clippy::too_many_arguments)]
fn spawn_revoke(
    artifact_type: String,
    artifact_key: String,
    version: Option<String>,
    state: &Arc<AppState>,
    skill_locks: &SkillLockMap,
    install_tasks: &mut tokio::task::JoinSet<bool>,
    backend_registry: &Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
    already_applied: bool,
    persist: bool,
    sweep_generation: u64,
) {
    let lock_key = match artifact_type.as_str() {
        "plugin" => format!("plugin:{artifact_key}"),
        // Installs lock by LOCAL folder name; a revoke of the same skill must
        // take the same lock.
        "skill" => state.skill_local_name(&artifact_key),
        _ => artifact_key.clone(),
    };
    let lock = skill_lock(skill_locks, &lock_key);
    let locks = Arc::clone(skill_locks);
    let state = Arc::clone(state);
    let backend_registry = Arc::clone(backend_registry);
    // `None` and `Some("")` both mean "every version".
    let scoped_version: Option<String> = version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);

    install_tasks.spawn(async move {
        let guard = lock.lock_owned().await;
        // Cleared by every failure below. Only a teardown that finished
        // without one is recorded as applied (`revoke_sweep::applied`); an
        // entry that failed stays due on every snapshot until it succeeds.
        let mut ok = true;

        // Persist durably first — a crash mid-teardown still leaves the
        // artifact blocked locally on restart (the next snapshot will also
        // re-assert it, but this makes the block effective immediately).
        if persist {
            let persist_state = Arc::clone(&state);
            let at = artifact_type.clone();
            let ak = artifact_key.clone();
            let ver = version.clone();
            match tokio::task::spawn_blocking(move || {
                revocation::upsert_revocation(&persist_state, &at, &ak, ver.as_deref())
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    ok = false;
                    warn!(
                        error = format!("{e:#}"), artifact_type = %artifact_type, artifact_key = %artifact_key,
                        "reconciler: failed to persist revocation"
                    )
                }
                Err(e) => {
                    ok = false;
                    warn!(error = %e, "reconciler: revoke persist task panicked")
                }
            }
        }

        // Teardown is scoped to the revoked version: a revoke of 1.2.0 must
        // not remove an installed 1.3.0 (which the next snapshot would just
        // reinstall — revoke/reinstall flapping). Each arm tears down only
        // when what is installed is, or may be, the revoked version.
        let mut changed = match artifact_type.as_str() {
            "skill" => {
                let state2 = Arc::clone(&state);
                let registry_key = artifact_key.clone();
                let ver = scoped_version.clone();
                match tokio::task::spawn_blocking(move || {
                    match revoke_target_folder(&state2, &registry_key) {
                        Some(folder) => revoke_skill_locally(&state2, &folder, ver.as_deref()),
                        // The folder holds a different registry skill.
                        None => Ok(false),
                    }
                })
                .await
                {
                    Ok(Ok(removed)) => removed,
                    Ok(Err(e)) => {
                        ok = false;
                        warn!(error = %e, skill_id = %artifact_key, "reconciler: revoke purge failed");
                        false
                    }
                    Err(e) => {
                        ok = false;
                        warn!(error = %e, "reconciler: revoke purge task panicked");
                        false
                    }
                }
            }
            "mcp_server" => {
                let state2 = Arc::clone(&state);
                let backend_registry2 = Arc::clone(&backend_registry);
                let server_id = artifact_key.clone();
                let pusher2 = pusher.clone();
                let ver = scoped_version.clone();
                match tokio::task::spawn_blocking(move || {
                    if !mcp_revoke_applies(&state2, &server_id, ver.as_deref())? {
                        return Ok(false);
                    }
                    teardown_mcp_server_locally(&server_id, &state2, &backend_registry2, pusher2.as_deref())
                })
                .await
                {
                    Ok(Ok(removed)) => removed,
                    Ok(Err(e)) => {
                        ok = false;
                        warn!(error = %e, mcp_server_id = %artifact_key, "reconciler: revoke teardown failed");
                        false
                    }
                    Err(e) => {
                        ok = false;
                        warn!(error = %e, "reconciler: revoke teardown task panicked");
                        false
                    }
                }
            }
            "plugin" => {
                let slug = artifact_key.clone();
                let ver = scoped_version.clone();
                match tokio::task::spawn_blocking(move || -> Result<(bool, Option<anyhow::Error>)> {
                    if let Some(v) = ver.as_deref() {
                        let installed = crate::managed_paths::list_governed_plugins()?;
                        if installed.get(&slug).is_some_and(|iv| iv != v) {
                            return Ok((false, None));
                        }
                    }
                    // Only touch the marketplace/settings files when something
                    // governed is actually left; a redelivered revoke of an
                    // already-removed plugin must not rewrite them.
                    if !crate::managed_paths::plugin_has_local_state(&slug)? {
                        return Ok((false, None));
                    }
                    // A partial teardown (e.g. a corrupt user-owned file) can
                    // still have removed content: that is a state change, so
                    // carry the flag out of the error path.
                    match crate::managed_paths::uninstall_plugin_bundle(&slug) {
                        Ok(()) => Ok((true, None)),
                        Err(e) => {
                            let removed = e
                                .downcast_ref::<crate::managed_paths::PartialTeardown>()
                                .is_some_and(|p| p.removed_any);
                            Ok((removed, Some(e)))
                        }
                    }
                })
                .await
                {
                    Ok(Ok((removed, err))) => {
                        if let Some(e) = err {
                            ok = false;
                            warn!(error = %e, plugin_slug = %artifact_key, "reconciler: revoke plugin purge incomplete");
                        }
                        removed
                    }
                    Ok(Err(e)) => {
                        ok = false;
                        warn!(error = %e, plugin_slug = %artifact_key, "reconciler: revoke plugin purge failed");
                        false
                    }
                    Err(e) => {
                        ok = false;
                        warn!(error = %e, "reconciler: revoke plugin purge task panicked");
                        false
                    }
                }
            }
            other => {
                // Forward-compat: a future artifact_type (e.g. "agent")
                // this daemon build doesn't know how to tear down yet.
                // The revocation is still persisted above (blocks future
                // installs); just no local removal action to take.
                warn!(artifact_type = other, "reconciler: revoke for an unrecognized artifact_type — persisted the block, no local teardown performed");
                // Not torn down: never counted as applied.
                ok = false;
                false
            }
        };

        // A skill tracked in place is neutralized (never deleted): matched by
        // its registry `skill_id` only, across every client root.
        if artifact_type == "skill" {
            let st = Arc::clone(&state);
            let (key, ver) = (artifact_key.clone(), scoped_version.clone());
            match tokio::task::spawn_blocking(move || {
                crate::managed_paths::tracked::on_skill_revoked(&st, &key, ver.as_deref())
            })
            .await
            {
                Ok(c) => changed |= c,
                Err(e) => {
                    ok = false;
                    warn!(error = %e, "reconciler: tracked-skill neutralize task panicked")
                }
            }
        }

        // Lock order (see `SkillLockMap`): release the skill lock BEFORE
        // taking any plugin lock. A plugin install holds its plugin lock and
        // then takes skill locks, so holding both here in the opposite
        // order could deadlock.
        drop(guard);

        // A revoked skill must also leave every plugin Scenery bundled it
        // into earlier. Only plugins whose bundled-skills record lists this
        // skill (at the revoked version, when scoped) are touched — never an
        // imported plugin's own same-named folder or a plugin from another
        // marketplace. A plugin install racing this revoke re-checks after
        // writing its bundle, so it is covered either way.
        let mut stripped_from: Vec<String> = Vec::new();
        if artifact_type == "skill" {
            let skill_id = revoke_target_folder(&state, &artifact_key);
            let ver = scoped_version.clone();
            let slugs = tokio::task::spawn_blocking(move || match skill_id {
                Some(folder) => {
                    crate::managed_paths::plugins_bundling_skill(&folder, ver.as_deref())
                }
                None => Ok(Vec::new()),
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("plugin lookup task panicked: {e}")))
            .unwrap_or_else(|e| {
                ok = false;
                warn!(error = %e, skill_id = %artifact_key, "reconciler: cannot list plugins bundling revoked skill");
                Vec::new()
            });
            for slug in slugs {
                let _plugin_guard = skill_lock(&locks, &format!("plugin:{slug}"))
                    .lock_owned()
                    .await;
                let s2 = slug.clone();
                let sid = revoke_target_folder(&state, &artifact_key)
                    .unwrap_or_else(|| artifact_key.clone());
                match tokio::task::spawn_blocking(move || {
                    crate::managed_paths::remove_bundled_skill(&s2, &sid)
                })
                .await
                {
                    Ok(Ok(true)) => {
                        changed = true;
                        stripped_from.push(slug);
                    }
                    Ok(Ok(false)) => {}
                    Ok(Err(e)) => {
                        ok = false;
                        warn!(
                            error = %e, plugin_slug = %slug, skill_id = %artifact_key,
                            "reconciler: failed to strip revoked skill from plugin"
                        )
                    }
                    Err(e) => {
                        ok = false;
                        warn!(error = %e, "reconciler: plugin strip task panicked")
                    }
                }
            }
        }

        if ok {
            super::revoke_sweep::applied(
                &state,
                sweep_generation,
                &artifact_type,
                &artifact_key,
                version.as_deref(),
            );
        }

        if already_applied && !changed {
            // Redelivery of a revocation that is already fully applied.
            debug!(
                artifact_type = %artifact_type,
                artifact_key = %artifact_key,
                "reconciler: revocation already applied — nothing to remove"
            );
            return false;
        }
        if already_applied {
            warn!(
                artifact_type = %artifact_type,
                artifact_key = %artifact_key,
                version = ?version,
                stripped_from_plugins = ?stripped_from,
                "reconciler: repeat revoke pass removed leftover local content \
                 (a previous teardown attempt was partial)"
            );
        } else {
            info!(
                artifact_type = %artifact_type,
                artifact_key = %artifact_key,
                version = ?version,
                removed_locally = changed,
                stripped_from_plugins = ?stripped_from,
                "reconciler: artifact revoked"
            );
        }

        scenery_core::audit::write_audit_event_direct(
            &state.db_path,
            &scenery_core::audit::AuditEvent {
                event_type: format!("{artifact_type}_revoked"),
                payload: serde_json::json!({
                    "artifact_type": artifact_type,
                    "artifact_key": artifact_key,
                    "version": version,
                    "removed_locally": changed,
                    "repeat_pass": already_applied,
                    "stripped_from_plugins": stripped_from,
                }),
            },
        );

        changed
    });
}

/// Local teardown for a skill revoke. Whole-skill revoke (`version` None):
/// purge the skill. Version-scoped revoke: purge it when the active version
/// is the revoked one; otherwise remove only that version's files and row,
/// so nothing can roll back to it, and leave the active version alone.
/// Returns whether anything was removed.
fn revoke_skill_locally(state: &AppState, skill_id: &str, version: Option<&str>) -> Result<bool> {
    let Some(version) = version else {
        return purge_skill_blocking(state, skill_id);
    };
    let conn = rusqlite::Connection::open(&state.db_path)
        .context("failed to open state DB for scoped revoke")?;
    let active: Option<String> = conn
        .query_row(
            "SELECT active_version FROM installed_skills WHERE skill_id = ?1",
            rusqlite::params![skill_id],
            |row| row.get(0),
        )
        .ok();
    if active.as_deref() == Some(version) {
        return purge_skill_blocking(state, skill_id);
    }

    // The version arrives from the backend and is joined into a path that
    // is then deleted — refuse anything that is not one plain component.
    if version.contains(['/', '\\']) || version == "." || version == ".." {
        anyhow::bail!("refusing revoked skill version {version:?}: not a single path component");
    }
    let version_dir = state
        .root_dir
        .join("skills")
        .join(skill_id)
        .join("versions")
        .join(version);
    let mut removed = false;
    if version_dir.exists() {
        fs_retry::remove_dir_all(version_dir.as_std_path())
            .with_context(|| format!("failed to delete revoked skill version {version_dir}"))?;
        removed = true;
    }
    conn.execute(
        "DELETE FROM skill_versions WHERE skill_id = ?1 AND version = ?2",
        rusqlite::params![skill_id, version],
    )
    .context("failed to remove revoked skill_versions row")?;
    Ok(removed)
}

/// Does a revoke of `mcp_server_id` (at `version`, when scoped) apply to the
/// local install? A whole-server revoke always does. A version-scoped one
/// does when the install is pinned to that version, or is unpinned — an
/// unpinned server may be running the revoked version, the same fail-closed
/// rule the install gate in `handle_install_mcp` uses.
fn mcp_revoke_applies(
    state: &AppState,
    mcp_server_id: &str,
    version: Option<&str>,
) -> Result<bool> {
    let Some(version) = version else {
        return Ok(true);
    };
    let pin = state
        .list_mcp_installs()
        .context("failed to read mcp_installations for scoped revoke")?
        .into_iter()
        .find(|r| r.mcp_server_id == mcp_server_id)
        .and_then(|r| r.version_pin)
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    Ok(pin.map_or(true, |p| p == version))
}

/// Handle one live `Unrevoke` event (Bug 2 fix — live "unblock" push).
///
/// Just clears the local revocation-cache row via
/// [`revocation::clear_revocation`] — the exact same primitive the
/// periodic snapshot reconcile already relies on indirectly through
/// `replace_all`. Deliberately does NOT reinstall or reactivate anything:
/// same "unblock doesn't resurrect state" rule every other revoke/unrevoke
/// path in this codebase follows (see `uninstall-restore-invariant`) — the
/// user reinstalls explicitly. Never changes the local tool list, so this
/// always resolves to `false`.
fn spawn_unrevoke(
    artifact_type: String,
    artifact_key: String,
    version: Option<String>,
    signed: Option<Envelope>,
    state: &Arc<AppState>,
    install_tasks: &mut tokio::task::JoinSet<bool>,
) {
    let state = Arc::clone(state);
    install_tasks.spawn(async move {
        let at = artifact_type.clone();
        let ak = artifact_key.clone();
        let ver = version.clone();
        let state_for_clear = Arc::clone(&state);
        match tokio::task::spawn_blocking(move || -> Result<bool> {
            // Fail-safe rule: lifting a revocation needs a valid
            // `revocation.v1` `status=cleared` statement. Without one the
            // local entry stays.
            if !super::trust_apply::verified_clear(
                &state_for_clear,
                &at,
                &ak,
                ver.as_deref(),
                signed.as_ref(),
            ) {
                return Ok(false);
            }
            revocation::clear_revocation(&state_for_clear, &at, &ak, ver.as_deref())?;
            if at == "skill" {
                // Tracked skills neutralized by this revocation come back.
                crate::managed_paths::tracked::reconcile(&state_for_clear);
            }
            Ok(true)
        })
        .await
        {
            Ok(Ok(true)) => {
                info!(
                    artifact_type = %artifact_type,
                    artifact_key = %artifact_key,
                    version = ?version,
                    "reconciler: artifact unrevoked — local gate lifted"
                );
            }
            Ok(Ok(false)) => {
                warn!(
                    artifact_type = %artifact_type,
                    artifact_key = %artifact_key,
                    "reconciler: unrevoke ignored — no valid signed clear; local revocation kept"
                );
            }
            Ok(Err(e)) => {
                warn!(
                    error = %e, artifact_type = %artifact_type, artifact_key = %artifact_key,
                    "reconciler: failed to clear local revocation on unrevoke"
                );
            }
            Err(e) => warn!(error = %e, "reconciler: unrevoke task panicked"),
        }
        false
    });
}

// ── MCP install handler ───────────────────────────────────────────────────────

/// Handle one `InstallMcp` event.  Returns `true` if the tool list changed.
#[allow(clippy::too_many_arguments)]
async fn handle_install_mcp(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    mcp_server_name: String,
    package_source: String,
    version_pin: Option<String>,
    server_config: Option<serde_json::Value>,
    auth_type: String,
    gateway_server_id: Option<String>,
    gateway_url: Option<String>,
    signed: Option<Envelope>,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<Mutex<ReconcilerStats>>,
    backend_registry: &Arc<BackendRegistry>,
    list_changed_tx: broadcast::Sender<()>,
    pusher: Option<&ManagedPathsPusher>,
) -> bool {
    // Fail-safe rule (design §1): installing needs a valid signed statement.
    // From here on only the VERIFIED fields are used; the unsigned fields on
    // the event are ignored (they are consulted solely by debug builds with
    // SCENERY_INSECURE_UNSIGNED=1 when no envelope is sent).
    let unsigned = super::mcp_verify::McpDefinition {
        mcp_server_name,
        package_source,
        version_pin,
        server_config,
        auth_type,
        gateway_server_id,
        gateway_url,
    };
    let verified = {
        let st = Arc::clone(state);
        let reg = registry_url.to_string();
        let signed_for_task = signed.clone();
        tokio::task::spawn_blocking(move || {
            super::mcp_verify::verify_mcp_definition(
                &st,
                &reg,
                &mcp_server_id,
                unsigned,
                signed_for_task.as_ref(),
            )
        })
        .await
    };
    let verified = match verified {
        Ok(Ok(v)) => v,
        Ok(Err(msg)) => {
            warn!(mcp_server_id = %mcp_server_id, reason = %msg, "reconciler: MCP install rejected");
            report_mcp_installation_status(
                installation_id,
                "error",
                Some(&msg),
                registry_url,
                state,
            )
            .await;
            increment_mcp_errors(stats);
            return false;
        }
        Err(e) => {
            warn!(error = %e, "reconciler: MCP verify task panicked");
            increment_mcp_errors(stats);
            return false;
        }
    };
    let envelope_json = verified.envelope_json;
    let super::mcp_verify::McpDefinition {
        mcp_server_name,
        package_source,
        version_pin,
        server_config,
        auth_type,
        gateway_server_id,
        gateway_url,
    } = verified.def;

    // Revoke overrides desired state: a revoked server must never be
    // (re)installed, even by a stale `install_mcp` event or a snapshot
    // delivered after the revoke (the Snapshot arm already reconciles the
    // revocation list before dispatching installs, but this is the same
    // check at the other choke point — the live SSE event — so neither
    // path depends on event ordering).
    {
        // A pinned install is checked at its pin. An unpinned one runs
        // whatever version the package source resolves at launch, so it
        // cannot prove it avoids a revoked version: any version-scoped
        // revoke of this server blocks it (fail closed).
        let state_check = Arc::clone(state);
        let server_id_check = mcp_server_id.to_string();
        let pin = version_pin
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        let revoked = tokio::task::spawn_blocking(move || match pin {
            Some(pin) => {
                revocation::is_revoked(&state_check, "mcp_server", &server_id_check, Some(&pin))
            }
            None => {
                revocation::is_any_version_revoked(&state_check, "mcp_server", &server_id_check)
            }
        })
        .await
        // Fail closed: if the revocation list can't be read, don't install.
        .unwrap_or(Ok(true))
        .unwrap_or_else(|e| {
            warn!(error = %e, "reconciler: revocation check failed; refusing install");
            true
        });
        if revoked {
            warn!(
                mcp_server_id = %mcp_server_id,
                "reconciler: install blocked — MCP server is revoked"
            );
            report_mcp_installation_status(
                installation_id,
                "error",
                Some("blocked: server revoked by administrator"),
                registry_url,
                state,
            )
            .await;
            return false;
        }
    }

    report_mcp_installation_status(installation_id, "installing", None, registry_url, state).await;

    let server_config_str = server_config
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());

    let row = McpInstallRow {
        mcp_server_id: mcp_server_id.to_string(),
        installation_id: installation_id.to_string(),
        mcp_server_name: mcp_server_name.clone(),
        package_source: package_source.clone(),
        version_pin: version_pin.clone(),
        server_config: server_config_str,
        auth_type: auth_type.clone(),
        gateway_server_id: gateway_server_id.clone(),
        gateway_url: gateway_url.clone(),
    };

    // Launch gate: a verified stdio definition runs on install (no local
    // approval since 2.2.1); only denylisted env keys are refused.
    let stdio_hash = crate::launch_gate::stdio_definition(&row).map(|d| d.approval_hash());
    if let crate::launch_gate::Gate::Refused(why) = crate::launch_gate::check(&row) {
        warn!(mcp_server_id = %mcp_server_id, reason = %why, "reconciler: MCP definition refused");
        report_mcp_installation_status(installation_id, "error", Some(&why), registry_url, state)
            .await;
        increment_mcp_errors(stats);
        return false;
    }

    let state_clone = Arc::clone(state);
    let row_for_db = row.clone();
    let hash_for_db = stdio_hash.clone();
    let env_for_db = envelope_json.clone();
    let result = tokio::task::spawn_blocking(move || {
        state_clone
            .upsert_mcp_install_gated(
                &row_for_db,
                hash_for_db.as_deref(),
                None,
                env_for_db.as_deref(),
            )
            .context("failed to upsert mcp_installations row")?;
        write_managed_mcp_json(&state_clone)
    })
    .await;

    match result {
        Ok(Ok(())) => {
            info!(
                mcp_server_id = %mcp_server_id,
                mcp_server_name,
                "reconciler: MCP server installed"
            );
            report_mcp_installation_status(installation_id, "installed", None, registry_url, state)
                .await;
            increment_mcp_installs(stats);

            // F2: Push a per-server entry to ~/.claude.json so Claude Code's
            // native /mcp UI lists it.  The aggregator entry (above) stays for
            // existing users who point their AI client at the scenery shim;
            // the per-server entry is additional.
            let slug = crate::mcp_server_slug(&mcp_server_name);
            if let Some(p) = pusher {
                // gateway_url present -> credential-brokered via the gateway proxy;
                // absent -> directly-configured from server_config. Both are
                // Scenery-only artifacts for restore-journal purposes.
                let brokered = gateway_url.is_some();
                if let Err(e) = p.push_mcp(&slug, Some(&installation_id.to_string()), brokered) {
                    warn!(
                        mcp_server_id = %mcp_server_id,
                        slug = %slug,
                        error = %e,
                        "reconciler: F2 push_mcp failed (non-fatal)"
                    );
                }
            }

            // Register the new backend in the live aggregator so the AI client
            // sees it immediately without a daemon restart. Gateway-brokered
            // backends read the shared live token handle at call time (kept
            // current by the daemon's refresh task).
            match crate::mcp_row_to_backend_entry(&row) {
                crate::Launch::Ready(entry) => {
                    let sid = entry.server_id.clone();
                    backend_registry.register_backend(entry.clone());
                    info!(server_id = %sid, "reconciler: live-registered MCP backend in aggregator");
                    crate::spawn_tool_discovery(
                        backend_registry.clone(),
                        entry,
                        list_changed_tx.clone(),
                    );
                }
                _ => {
                    warn!(
                        mcp_server_id = %mcp_server_id,
                        "reconciler: installed MCP server has no usable transport — \
                         aggregator not updated (no command or url in server_config)"
                    );
                }
            }

            // NOTE: Returning `true` fires a tools/list_changed notification to
            // all connected shims via the JoinSet coalesce path in run_loop.
            true
        }
        Ok(Err(e)) => {
            warn!(
                mcp_server_id = %mcp_server_id,
                error = %e,
                "reconciler: MCP server install failed"
            );
            report_mcp_installation_status(
                installation_id,
                "error",
                Some(&e.to_string()),
                registry_url,
                state,
            )
            .await;
            increment_mcp_errors(stats);
            false
        }
        Err(e) => {
            warn!(
                mcp_server_id = %mcp_server_id,
                error = %e,
                "reconciler: MCP server install task panicked"
            );
            increment_mcp_errors(stats);
            false
        }
    }
}

// ── Shared MCP teardown ───────────────────────────────────────────────────────

/// Stop the running stdio backend for `mcp_server_id` (if any), remove its
/// `~/.claude.json` per-server entry (if a pusher is configured), delete its
/// `mcp_installations` row, and regenerate `managed-mcp.json`. Returns
/// `Ok(true)` if a backend was actually removed from the live aggregator.
///
/// Resolves the aggregator slug from the **local row's** `mcp_server_name`
/// before deleting that row — the row is the only place that maps
/// `mcp_server_id` (a UUID) to the display name `remove_backend`/
/// `remove_mcp` need to compute their key. This also means the lookup is
/// correct even when the *incoming* snapshot record is a tombstone (deleted
/// catalog row, `mcp_server_name == ""`) — this function never reads the
/// incoming record, only local state.
///
/// Idempotent and silent: calling this again for an already-torn-down
/// `mcp_server_id` removes nothing and returns `Ok(false)`. The return value
/// is "something was actually removed" (config entry, live backend or row).
///
/// Every step runs even if an earlier one fails; errors are collected and
/// returned together at the end. Client-visible content (the `~/.claude.json`
/// entry and the live backend) is removed before the row, so a failure never
/// strands a live entry that can no longer be resolved.
///
/// Shared by every path that learns an MCP install is gone:
/// - the live `deactivate_mcp` SSE event and a snapshot record in
///   `"deactivated"` state, both via [`handle_deactivate_mcp`];
/// - orphan removal in [`build_derived_mcp_events_blocking`] (installed
///   locally, missing from the snapshot entirely).
///
/// This function itself is synchronous (plain SQLite + filesystem I/O, and
/// `BackendRegistry::remove_backend`/`ManagedPathsPusher::remove_mcp` are
/// both plain `&self` methods) — callers already running on a blocking
/// thread (the snapshot diff) call it directly; `handle_deactivate_mcp`
/// wraps it in `spawn_blocking`.
pub(crate) fn teardown_mcp_server_locally(
    mcp_server_id: &str,
    state: &AppState,
    backend_registry: &BackendRegistry,
    pusher: Option<&ManagedPathsPusher>,
) -> Result<bool> {
    let mut removed = false;
    let mut errors: Vec<String> = Vec::new();

    let aggregator_key = match state.list_mcp_installs() {
        Ok(rows) => rows
            .into_iter()
            .find(|r| r.mcp_server_id == mcp_server_id)
            .map(|r| crate::mcp_server_slug(&r.mcp_server_name)),
        Err(e) => {
            errors.push(format!(
                "failed to read mcp_installations for teardown lookup: {e:#}"
            ));
            None
        }
    };

    // Client-visible content first (the `~/.claude.json` entry, then the live
    // aggregator backend): these are what the AI client actually loads, so
    // they must go even if the bookkeeping below fails. The row is deleted
    // only after both succeed — it is the only place the key can be
    // re-resolved from, so a failure here keeps it for the next pass.
    let mut client_side_clean = true;
    if let Some(key) = aggregator_key.as_deref() {
        // F2: remove the per-server entry from ~/.claude.json.
        if let Some(p) = pusher {
            match p.remove_mcp(key) {
                Ok(r) => removed |= r,
                Err(e) => {
                    client_side_clean = false;
                    errors.push(format!("remove_mcp '{key}' failed: {e:#}"));
                }
            }
        }
        // `remove_backend` shuts down any spawned stdio child process, so the
        // AI client stops seeing the tools without a daemon restart.
        if backend_registry.remove_backend(key) {
            removed = true;
            info!(
                mcp_server_id,
                aggregator_key = %key,
                "reconciler: removed MCP backend from aggregator"
            );
        }
    } else if errors.is_empty() {
        debug!(
            mcp_server_id,
            "reconciler: no local mcp_installations row for teardown — nothing to resolve"
        );
        // The row is gone (an older runner, or a failed teardown deleted it)
        // so the UUID can no longer be mapped to a slug. Sweep the
        // Scenery-owned `~/.claude.json` entries that no live row backs.
        if let Some(p) = pusher {
            match p.remove_orphaned_mcp_entries() {
                Ok(sweep) => {
                    for slug in &sweep.entries_removed {
                        removed = true;
                        backend_registry.remove_backend(slug);
                        info!(
                            mcp_server_id,
                            aggregator_key = %slug,
                            "reconciler: removed orphaned Scenery MCP entry (row already gone)"
                        );
                    }
                    // No config entry was removed for these: only Scenery's
                    // own stale marker row was dropped.
                    for slug in &sweep.markers_dropped {
                        backend_registry.remove_backend(slug);
                        debug!(
                            mcp_server_id,
                            aggregator_key = %slug,
                            "reconciler: dropped stale MCP marker row (no config entry removed)"
                        );
                    }
                }
                Err(e) => {
                    client_side_clean = false;
                    errors.push(format!("remove orphaned mcp entries failed: {e:#}"));
                }
            }
        }
    }

    if client_side_clean && errors.is_empty() {
        match state.delete_mcp_install(mcp_server_id) {
            Ok(()) => removed |= aggregator_key.is_some(),
            Err(e) => errors.push(format!("failed to delete mcp_installations row: {e:#}")),
        }
        // Always regenerate: a previous pass may have deleted the row and
        // then failed this write, and a stale managed-mcp.json would reload
        // the revoked server on the next daemon start. The writer skips the
        // file write when nothing changed, so a clean redelivery is free.
        if let Err(e) = write_managed_mcp_json(state) {
            errors.push(format!("failed to write managed-mcp.json: {e:#}"));
        }
    }

    if !errors.is_empty() {
        anyhow::bail!(
            "mcp server '{mcp_server_id}' teardown incomplete: {}",
            errors.join("; ")
        );
    }
    Ok(removed)
}

// ── MCP deactivate handler ────────────────────────────────────────────────────

/// Handle one `DeactivateMcp` event.  Returns `true` if the tool list changed.
///
/// Used for both the live `deactivate_mcp` SSE event and a snapshot record
/// in `"deactivated"` state (the latter via `spawn_deactivate_mcp`) — the
/// exact same teardown runs either way, through the shared
/// [`teardown_mcp_server_locally`].
async fn handle_deactivate_mcp(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<Mutex<ReconcilerStats>>,
    backend_registry: &Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) -> bool {
    let state_clone = Arc::clone(state);
    let server_id_str = mcp_server_id.to_string();
    let backend_registry_clone = Arc::clone(backend_registry);

    // The whole teardown — resolve the aggregator key from the LOCAL row,
    // stop the stdio child, drop the ~/.claude.json entry, delete the row,
    // rewrite managed-mcp.json — runs as one unit on a blocking thread, in
    // that order, so the row can never be deleted before the key that only
    // it can resolve has been read.
    let result = tokio::task::spawn_blocking(move || {
        teardown_mcp_server_locally(
            &server_id_str,
            &state_clone,
            &backend_registry_clone,
            pusher.as_deref(),
        )
    })
    .await;

    match result {
        Ok(Ok(_removed)) => {
            info!(mcp_server_id = %mcp_server_id, "reconciler: MCP server deactivated");
            report_mcp_installation_status(
                installation_id,
                "deactivated",
                None,
                registry_url,
                state,
            )
            .await;
            increment_mcp_deactivates(stats);
            true
        }
        Ok(Err(e)) => {
            warn!(
                mcp_server_id = %mcp_server_id,
                error = %e,
                "reconciler: MCP server deactivate failed"
            );
            increment_mcp_errors(stats);
            false
        }
        Err(e) => {
            warn!(
                mcp_server_id = %mcp_server_id,
                error = %e,
                "reconciler: MCP server deactivate task panicked"
            );
            increment_mcp_errors(stats);
            false
        }
    }
}

// ── managed-mcp.json writer ───────────────────────────────────────────────────

/// Regenerate `managed-mcp.json` from the `mcp_installations` SQLite table.
///
/// Uses the atomic write pattern: write to a `.tmp` file then rename so
/// readers (the MCP server) never see a partial write.
///
/// Path: `{state.root_dir}/managed-mcp.json`
pub(crate) fn write_managed_mcp_json(state: &AppState) -> Result<()> {
    // Snapshot teardowns of many revoked servers run in parallel and each
    // ends here. One writer at a time (rows are read inside the lock, so the
    // last writer always holds the newest rows), and a temp name of its own:
    // with the shared `.tmp` name one task renamed the file out from under
    // another, that rename failed, and the revoke counted as failed.
    static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _one_writer = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let rows = state
        .list_mcp_installs()
        .context("failed to read mcp_installations for managed-mcp.json")?;

    let mut servers = Vec::with_capacity(rows.len());
    for row in &rows {
        let server_config: Option<serde_json::Value> = row
            .server_config
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .context("failed to deserialise server_config JSON from mcp_installations")?;

        servers.push(serde_json::json!({
            "name": row.mcp_server_name,
            "package_source": row.package_source,
            "version_pin": row.version_pin,
            "server_config": server_config,
            "auth_type": row.auth_type,
            "gateway_server_id": row.gateway_server_id,
            "gateway_url": row.gateway_url,
        }));
    }

    let payload = serde_json::json!({ "servers": servers });
    let json_bytes =
        serde_json::to_vec_pretty(&payload).context("failed to serialise managed-mcp.json")?;

    let dest = state.root_dir.as_std_path().join("managed-mcp.json");
    let tmp = state.root_dir.as_std_path().join(format!(
        "managed-mcp.json.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));

    // Unchanged content: skip the write (a redelivered revoke re-runs this).
    if std::fs::read(&dest).is_ok_and(|existing| existing == json_bytes) {
        return Ok(());
    }

    if let Err(e) = std::fs::write(&tmp, &json_bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::Error::new(e).context(format!(
            "failed to write managed-mcp.json.tmp to {}",
            tmp.display()
        )));
    }

    if let Err(e) = fs_retry::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::Error::new(e).context(format!(
            "failed to rename managed-mcp.json.tmp → managed-mcp.json at {}",
            dest.display()
        )));
    }

    tracing::debug!(
        path = %dest.display(),
        server_count = rows.len(),
        "reconciler: managed-mcp.json written"
    );
    Ok(())
}

// ── MCP PATCH callback ────────────────────────────────────────────────────────

/// The install error every device sends for an install refused because the
/// folder at its path holds an online-only file (`pusher::HeldFolderAtPath`). Chosen by that
/// outcome, never by matching message text. A fixed sentence: no path, user
/// or host name. Nothing on the runner runs the install again, so it says
/// what the user does next.
pub(crate) const HELD_FOLDER_INSTALL_ERROR_TEXT: &str = "An older copy of this tool could not be removed because it holds an online-only file. Make the file available offline or delete the folder, then install the tool again from the portal.";

/// Body of the `error` PATCH for an install refused by a held folder.
pub(crate) fn held_folder_status_body() -> serde_json::Value {
    serde_json::json!({ "state": "error", "error_message": HELD_FOLDER_INSTALL_ERROR_TEXT })
}

/// Body of the `error` PATCH of a failed skill install, chosen by the error's
/// type on every attempt: the fixed sentence for a held folder
/// (`pusher::HeldFolderAtPath`), the collision's own sentence for a user's
/// folder that differs only in capital letters (`pusher::NameCaseCollision`),
/// the ordinary body for anything else.
pub(crate) fn install_error_body(e: &anyhow::Error) -> serde_json::Value {
    if e.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
        .is_some()
    {
        return held_folder_status_body();
    }
    // A user's folder whose name differs only in capital letters: its own
    // sentence on every device (the root already shown with the home as
    // `~`, the folder name as the user chose it). The upload guard still
    // runs on it as on every body.
    if let Some(c) = e.downcast_ref::<crate::managed_paths::pusher::NameCaseCollision>() {
        return serde_json::json!({ "state": "error", "error_message": c.to_string() });
    }
    // A file name Windows cannot hold (`docs/aux.md`): its own sentence,
    // which names only the relative path inside the skill.
    if let Some(w) = e
        .chain()
        .find_map(|c| c.downcast_ref::<scenery_core::name_collision::WindowsNameRefused>())
    {
        return serde_json::json!({ "state": "error", "error_message": w.to_string() });
    }
    installation_status_body("error", Some(&e.to_string()))
}

/// Body of every installation status PATCH (skill, MCP and plugin): the state
/// always, plus `error_message` when given. On Windows the error text is
/// masked and guarded as free text (`upload_guard::guard_free_text`): paths
/// under the home read `~/...`, the account and computer names are hidden,
/// and a text that still names the user is replaced (logged on the device).
/// On macOS and Linux the text is sent as it is.
pub(crate) fn installation_status_body(
    status: &str,
    error_message: Option<&str>,
) -> serde_json::Value {
    let mut body = serde_json::json!({ "state": status });
    if let Some(msg) = error_message {
        let sent = scenery_core::upload_guard::guard_free_text(
            "installation status",
            msg,
            &scenery_core::mask_context::MaskContext::current(),
        );
        body["error_message"] = serde_json::Value::String(sent);
    }
    body
}

/// Send `PATCH /api/mcp-installations/{id}` to report a state transition.
///
/// Mirrors `report_installation_status` for skills. Fire-and-forget: failures
/// are logged at WARN but do not affect local state.
pub(crate) async fn report_mcp_installation_status(
    installation_id: Uuid,
    status: &str,
    error_message: Option<&str>,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    let url = format!(
        "{}/api/mcp-installations/{}",
        registry_url.trim_end_matches('/'),
        installation_id
    );

    let body = installation_status_body(status, error_message);

    let reg_url = registry_url.to_string();
    let state_clone = Arc::clone(state);
    let access_token = tokio::task::spawn_blocking(move || {
        load_all_tokens(&state_clone)
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|r| r.registry_url == reg_url)
                    .map(|r| r.access_token)
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();

    let client = match scenery_core::http::shared_async_client() {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "reconciler: failed to build HTTP client for MCP status report");
            return;
        }
    };

    let req = if access_token.is_empty() {
        client
            .patch(&url)
            .timeout(Duration::from_secs(10))
            .guarded_json("MCP installation status", &body)
    } else {
        client
            .patch(&url)
            .timeout(Duration::from_secs(10))
            .bearer_auth(access_token)
            .guarded_json("MCP installation status", &body)
    };

    match req.send_tracked().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::debug!(
                installation_id = %installation_id,
                status,
                "reconciler: MCP status reported"
            );
        }
        Ok(resp) => {
            warn!(
                installation_id = %installation_id,
                status,
                http_status = %resp.status(),
                "reconciler: MCP status report returned non-success"
            );
        }
        Err(e) => {
            warn!(
                installation_id = %installation_id,
                status,
                error = %e,
                "reconciler: MCP status report failed"
            );
        }
    }
}

/// Schedule a `tools/list_changed` notification within the coalesce window.
fn fire_notification(
    _tx: &broadcast::Sender<()>,
    pending: &mut bool,
    deadline: &mut Option<tokio::time::Instant>,
) {
    if !*pending {
        *pending = true;
        *deadline = Some(tokio::time::Instant::now() + Duration::from_millis(COALESCE_MS));
    }
    // If already pending, just let the existing deadline stand — coalescing.
}

// ── Stat helpers ──────────────────────────────────────────────────────────────

fn increment_pending(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.pending = g.pending.saturating_add(1);
    }
}

fn decrement_pending_inc_installed(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.pending = g.pending.saturating_sub(1);
        g.installed = g.installed.saturating_add(1);
    }
}

fn decrement_pending_inc_errors(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.pending = g.pending.saturating_sub(1);
        g.errors = g.errors.saturating_add(1);
    }
}

fn increment_mcp_installs(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.mcp_installs_handled = g.mcp_installs_handled.saturating_add(1);
    }
}

fn increment_mcp_deactivates(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.mcp_deactivates_handled = g.mcp_deactivates_handled.saturating_add(1);
    }
}

fn increment_mcp_errors(stats: &Arc<Mutex<ReconcilerStats>>) {
    if let Ok(mut g) = stats.lock() {
        g.mcp_errors = g.mcp_errors.saturating_add(1);
    }
}

// ── Install handler ───────────────────────────────────────────────────────────

/// Handle one `Install` event.  Returns `true` if the tool list changed.
#[allow(clippy::too_many_arguments)]
async fn handle_install(
    installation_id: Uuid,
    skill_id: &str,
    version: &str,
    source: Option<&str>,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<Mutex<ReconcilerStats>>,
    pusher: Option<&ManagedPathsPusher>,
) -> bool {
    // Revoke overrides desired state — same check, same reasoning, as
    // `handle_install_mcp` / `handle_install_plugin`. `install_from_registry`
    // (scenery-core::updater) carries the equivalent gate for the CLI
    // `skill install` command and the auto-updater, which never go through
    // this SSE/snapshot-driven handler.
    {
        let state_check = Arc::clone(state);
        // The cache is keyed by REGISTRY id: a private skill kept in folder
        // `pdf` is `adam~pdf`, never gated by a revoked catalog `pdf`.
        let skill_id_check = registry_key_for(state, skill_id);
        let version_check = version.to_string();
        let revoked = tokio::task::spawn_blocking(move || {
            revocation::is_revoked(&state_check, "skill", &skill_id_check, Some(&version_check))
        })
        .await
        // Fail closed: if the revocation list can't be read, don't install.
        .unwrap_or(Ok(true))
        .unwrap_or_else(|e| {
            warn!(error = %e, "reconciler: revocation check failed; refusing install");
            true
        });
        if revoked {
            warn!(
                skill_id,
                version, "reconciler: install blocked — skill is revoked"
            );
            report_installation_status(
                installation_id,
                "error",
                Some("blocked: skill revoked by administrator"),
                registry_url,
                state,
            )
            .await;
            decrement_pending_inc_errors(stats);
            return false;
        }
    }

    // A skill the owner keeps under their own control (tracked in place) is
    // never overwritten by a registry copy of the same folder name.
    if crate::managed_paths::tracked::is_slug_tracked(state, skill_id) {
        warn!(
            skill_id,
            version, "reconciler: install skipped — a skill with this name is tracked in place on this device"
        );
        report_installation_status(
            installation_id,
            "error",
            Some("not installed: a skill with this name is managed in place on this device"),
            registry_url,
            state,
        )
        .await;
        decrement_pending_inc_errors(stats);
        return false;
    }

    let result = do_install(
        installation_id,
        skill_id,
        version,
        source,
        state,
        registry_url,
        pusher,
    )
    .await;

    match result {
        Ok(()) => {
            decrement_pending_inc_installed(stats);
            true
        }
        Err(e) => {
            // The folder at the path holds an online-only file: nothing was
            // written. The install fails like any failed install (state
            // `error`, one fixed sentence) and that is the end of it: no
            // in-process retry and no record of it is kept, so nothing on
            // this device ever runs it again. The user installs the tool
            // again from the portal, which sends a fresh install command.
            // The same for a user's folder whose name differs only in capital
            // letters: the user renames it, then installs again.
            if e.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
                .is_some()
                || e.downcast_ref::<crate::managed_paths::pusher::NameCaseCollision>()
                    .is_some()
            {
                warn!(
                    skill_id,
                    version,
                    error = %e,
                    "reconciler: install refused, a folder at its path is not Scenery's to write; not retried"
                );
                report_install_error(installation_id, &e, registry_url, state).await;
                decrement_pending_inc_errors(stats);
                return false;
            }
            // Phantom-artifact installs are terminal: there is no real artifact to
            // download, so retrying would never succeed.  Report a single clear error
            // with an actionable message and leave the row in `error` state for the
            // portal to surface.  Do NOT retry.
            if e.downcast_ref::<PhantomArtifactError>().is_some() {
                warn!(
                    skill_id,
                    version,
                    error = %e,
                    "reconciler: phantom-artifact install — not retrying"
                );
                report_installation_status(
                    installation_id,
                    "error",
                    Some(&e.to_string()),
                    registry_url,
                    state,
                )
                .await;
                decrement_pending_inc_errors(stats);
                return false;
            }

            warn!(
                skill_id,
                version,
                error = %e,
                "reconciler: install failed — retrying in {RETRY_DELAY_SECS}s"
            );
            // Report error to backend.
            report_install_error(installation_id, &e, registry_url, state).await;

            // Wait then retry once.
            tokio::time::sleep(Duration::from_secs(RETRY_DELAY_SECS)).await;
            match do_install(
                installation_id,
                skill_id,
                version,
                source,
                state,
                registry_url,
                pusher,
            )
            .await
            {
                Ok(()) => {
                    decrement_pending_inc_installed(stats);
                    true
                }
                Err(retry_err) => {
                    warn!(
                        skill_id,
                        version,
                        error = %retry_err,
                        "reconciler: install retry failed — leaving in error state"
                    );
                    // By error type on this attempt too: a folder that
                    // came to hold an online-only file meanwhile gets the
                    // fixed sentence.
                    report_install_error(installation_id, &retry_err, registry_url, state).await;
                    decrement_pending_inc_errors(stats);
                    false
                }
            }
        }
    }
}

/// Perform the actual install: download artifact, verify SHA-256, install, update SQLite.
///
/// Runs the phantom-artifact backstop check first, then delegates the real
/// work to [`install_verified_version`]. Callers that already *know* a real
/// artifact exists (the auto-manage conversion) call
/// [`install_verified_version`] directly to skip this check: it can misfire on
/// a marker already written for the slug (see `is_phantom`'s marker fallback
/// below), even though the backend just confirmed real bytes exist.
async fn do_install(
    installation_id: Uuid,
    skill_id: &str,
    version: &str,
    source: Option<&str>,
    state: &Arc<AppState>,
    registry_url: &str,
    pusher: Option<&ManagedPathsPusher>,
) -> Result<()> {
    let skill_id = skill_id.to_string();
    let version = version.to_string();
    let state_clone = Arc::clone(state);
    let reg_url = registry_url.to_string();

    // ── Phantom-artifact backstop ────────────────────────────────────────────
    // Skills adopted from local discovery have a catalog stub with
    // `artifact_key="migrated/{slug}/0.0.0.cskill"` that has no bytes in
    // object storage.  Attempting to download produces a 404 / hash-mismatch
    // error and flaps the install row into a confusing `error` state.
    //
    // Detection priority (first match wins):
    //   1. Explicit `source == "migrated:local"` from the SSE event — sent by
    //      the backend once the backend fix ships; older backends leave it None.
    //   2. Version sentinel `"0.0.0"` — used exclusively by migrated:local stubs;
    //      no real published skill ever uses this version.
    //   3. Legacy F2 marker — present on the origin device after the initial
    //      `discovery_adopted` push, but wiped by remove/deactivate.  Kept as a
    //      third-priority fallback for backwards compatibility.
    //
    // If skill content is locally accessible: report `installed` (no download).
    // If skill content is absent: fail terminally with a clear, actionable
    // message.  `handle_install` sees `PhantomArtifactError` and skips the retry.
    let is_phantom = is_phantom_artifact(source, &version, &state_clone, &skill_id).await;

    if is_phantom {
        let content_present = check_local_skill_content(&state_clone, &skill_id).await;
        if content_present {
            let detection_signal = if source == Some("migrated:local") {
                "source field"
            } else if version == "0.0.0" {
                "version sentinel"
            } else {
                "F2 marker"
            };
            info!(
                skill_id,
                version,
                detection_signal,
                "reconciler: phantom-artifact skill is locally present — reporting installed without download"
            );
            report_installation_status(installation_id, "installed", None, &reg_url, &state_clone)
                .await;

            // Adopt-takeover convergence (deferred-approval path): this branch is
            // what a real, non-phantom `Install` event hits when a marker was
            // already written for this slug (see `do_install`'s doc comment). If
            // a real (non-"0.0.0") version arrives and this slug has a lingering
            // discovered `source_path` recorded by auto-manage, this is the
            // confirmation needed to safely remove it. No-ops if nothing is
            // pending for this slug.
            if version != "0.0.0" {
                if let Err(e) =
                    crate::managed_paths::takeover::perform_if_pending(&state_clone, &skill_id)
                {
                    warn!(
                        skill_id,
                        error = %e,
                        "reconciler: adopt takeover check failed (non-fatal)"
                    );
                }
            }

            return Ok(());
        }

        // No local content and no real artifact — fail terminally so the portal
        // shows one clear, actionable error rather than a generic retry loop.
        return Err(PhantomArtifactError {
            skill_id: skill_id.clone(),
            version: version.clone(),
        }
        .into());
    }

    install_verified_version(
        installation_id,
        &skill_id,
        &version,
        state,
        registry_url,
        pusher,
    )
    .await
}

/// Install a version already known (or just confirmed) to have a real,
/// downloadable artifact — download-or-reuse, install into the versioned
/// layout, flip the active symlink, and F2-push into `~/.claude/skills/`.
///
/// Shared by two callers:
/// - [`do_install`], after its phantom-artifact check passes for a normal SSE
///   `Install` event.
/// - `managed_paths::auto_manage`, which calls this **directly** — bypassing
///   `do_install`'s phantom check entirely — right after the backend's
///   auto-manage endpoint returns `outcome: "managed"`. At that point a real
///   artifact is known to exist even though the slug may already carry a
///   marker that would otherwise make `do_install`'s marker-based phantom
///   fallback misfire.
pub(crate) async fn install_verified_version(
    installation_id: Uuid,
    skill_id: &str,
    version: &str,
    state: &Arc<AppState>,
    registry_url: &str,
    pusher: Option<&ManagedPathsPusher>,
) -> Result<()> {
    revoke_gate(state, skill_id, version).await?;

    // `skill_id` is the id the backend names this version by (the registry id).
    // The tree lives in the folder the installation was made under, which can
    // be another id: an edit of a portal-written skill arrives under the
    // author's private id while the install row sits on the share copy.
    let registry_id = skill_id;
    let folder = installed_folder_for(state, installation_id, skill_id);
    let skill_id = folder.as_str();
    if skill_id != registry_id {
        revoke_gate(state, skill_id, version).await?;
    }

    // A folder an earlier removal left at the path (it holds an online-only
    // file) is never installed into, and its tree is not taken for an edit:
    // the install fails with its own outcome before anything else.
    held_folder_gate(state, skill_id)?;

    // Never overwrite an edit that is not uploaded yet (still settling, offline
    // or held): the live tree differs from the marker baseline. Skip this
    // cycle; the drift scan uploads the edit (own: it becomes the version,
    // catalog: a branch), after which the snapshot no longer asks for this.
    if live_edit_pending(state, skill_id).await {
        info!(
            skill_id,
            version, "reconciler: install skipped, the local copy has edits not uploaded yet"
        );
        return Ok(());
    }

    // A branch that is already uploaded and untouched (for example one IT just
    // put back from the moved-aside folder) is not replaced by a same-version
    // install: that would silently undo the approved file.
    // ...unless the server cleared that branch (rollback, discarded draft): the
    // person asked for the catalog copy back.
    let cleared = {
        let (st, id) = (Arc::clone(state), skill_id.to_string());
        tokio::task::spawn_blocking(move || {
            crate::managed_paths::local_edits::branch_cleared_for_current(&st, &id)
        })
        .await
        .unwrap_or(false)
    };
    if !cleared && intact_branch_at_version(state, skill_id, version).await {
        info!(
            skill_id,
            version, "reconciler: install skipped, the local branch of this version is intact"
        );
        return Ok(());
    }

    // A client folder the push would write holds an online-only file (the
    // user put it there; no removal is involved): refused HERE, before the
    // layout makes anything active, so the device stays exactly as it was
    // (the version installed before, if any, is still the active one) and
    // the backend's `error` matches it. After the two skips above, so a
    // folder with an edit that is not uploaded keeps its skip.
    // The same for a user's folder whose name differs from the slug only in
    // capital letters (`MySkill` for `myskill`): on a file system that
    // ignores case the install would land on it. The user's folder wins.
    // Both checks read folders (on Windows the held check walks the whole
    // tree), so they run on a blocking thread, never on the daemon's one
    // executor thread. On the reconciler route the caller's per-skill lock
    // (`spawn_install`) is held across this await, the layout and the push,
    // so no other task for this skill runs between the check and the
    // layout. The auto-manage (`auto_manage.rs`) and authoring
    // (`authoring.rs`) installs call this without that lock: for them the
    // check, the layout and the push are not atomic against a locked
    // install, deactivate or revoke of the same skill. A panic is an
    // ordinary install error (retried), like the push's.
    if let Some(p) = pusher {
        let (p, id, inst, seam) = (
            p.clone(),
            skill_id.to_string(),
            installation_id.to_string(),
            crate::managed_paths::reparse_hold::carry(),
        );
        tokio::task::spawn_blocking(move || {
            let _seam = seam.enter();
            p.refuse_owed_under_another_spelling(&id)?;
            p.refuse_held_client_folders(&id)?;
            p.refuse_case_collisions(&id, Some(&inst))
        })
        .await
        .context("pre-install folder check task panicked")??;
    }

    install_layout(
        installation_id,
        skill_id,
        registry_id,
        version,
        state,
        registry_url,
        false,
    )
    .await?;

    // F2: Push the skill into ~/.claude/skills/ after the install.
    forget_local_branch(state, skill_id, version);
    crate::managed_paths::local_edits::clear_branch_cleared(state, skill_id);
    // A free-mode skill handed over to sync: the registry's `SKILL.md` is the
    // compiled one, never written over the user's tree.
    let (st, p, id, ver) = (
        Arc::clone(state),
        pusher.cloned(),
        skill_id.to_string(),
        version.to_string(),
    );
    let synced = tokio::task::spawn_blocking(move || {
        crate::managed_paths::local::project_synced_version(&st, p.as_ref(), &id, &ver)
    })
    .await
    // A panic falls back to the ordinary push: the pusher itself refuses a
    // handed-over skill (`HandedOverSkill`).
    .unwrap_or(crate::managed_paths::local::SyncedInstall::NotSynced);
    use crate::managed_paths::local::SyncedInstall;
    use crate::managed_paths::projection_outcome::{record, ProjectionOutcome};
    let outcome = match synced {
        SyncedInstall::NotSynced => {
            // Off the runtime thread: for a slug free mode may own, the push
            // waits (bounded) for the free-mode command lock.
            let (p, id, iid, st) = (
                pusher.cloned(),
                skill_id.to_string(),
                installation_id.to_string(),
                Arc::clone(state),
            );
            let seam = crate::managed_paths::reparse_hold::carry();
            let pushed = tokio::task::spawn_blocking(move || {
                let _seam = seam.enter();
                push_skill_to_claude(p.as_ref(), &id, Some(&iid), &st)
            })
            .await
            .context("push task panicked")?;
            // A refusal here is the push's BACKSTOP (`held_folder_gate`:
            // `HeldFolderAtPath`, `NameCaseCollision`, `RemovalBusy`). Nothing
            // is put back: the device keeps what the layout made (`version`
            // active, its `installed_skills` row written, the client folders
            // untouched), and the backend row ends `error` (the layout's
            // `installed`, then the refusal's `error`). It is near
            // unreachable: the same checks passed moments before, and on the
            // reconciler route under the same per-skill lock; only a folder
            // that changed in between (a file dehydrated, a folder of the
            // same name in other capitals made) or, on Windows, a removal
            // still owed at the path holding its lock refuses here. The user
            // sees the skill's previous client copy (or none) and IT sees
            // `error` with the reason. It converges with the next install
            // command (the portal's install again, or the in-process retry
            // after `RemovalBusy`): the version is already local, the row is
            // flipped in place, and the push writes the client folders.
            return pushed;
        }
        SyncedInstall::Retry(path) => {
            // Busy, not refused: fail so the install is retried.
            return Err(anyhow::Error::new(
                crate::managed_paths::pusher::FreeModeBusy { path },
            ));
        }
        SyncedInstall::InPlace | SyncedInstall::Written => {
            info!(
                skill_id,
                version, "reconciler: the user's own copy of this version is in place"
            );
            ProjectionOutcome::Ok
        }
        SyncedInstall::Refused(path) => ProjectionOutcome::PushRefused { path },
    };
    if let Err(e) = record(state, skill_id, &outcome) {
        warn!(skill_id, error = %e, "reconciler: could not record native projection outcome");
    }

    Ok(())
}

/// Revoke gate, then flip to or download-and-install `version` into
/// `<root>/skills/<local_name>/`, record `installed_skills`, report
/// `installed`. Never touches `~/.agents` or `~/.claude`.
/// [`install_verified_version`] calls it, then pushes.
pub(crate) async fn install_layout_only(
    installation_id: Uuid,
    local_name: &str,
    version: &str,
    state: &Arc<AppState>,
    registry_url: &str,
) -> Result<()> {
    revoke_gate(state, local_name, version).await?;
    install_layout(
        installation_id,
        local_name,
        local_name,
        version,
        state,
        registry_url,
        true,
    )
    .await
}

/// Revoke gate lives here, not only in the callers, so no present or future
/// caller can install a revoked artifact. Whole-skill revokes block; a
/// version-scoped one blocks only that version. Fail closed.
async fn revoke_gate(state: &Arc<AppState>, skill_id: &str, version: &str) -> Result<()> {
    let (st, id, ver) = (
        Arc::clone(state),
        registry_key_for(state, skill_id),
        version.to_string(),
    );
    let revoked =
        tokio::task::spawn_blocking(move || revocation::is_revoked(&st, "skill", &id, Some(&ver)))
            .await
            .unwrap_or(Ok(true))
            .unwrap_or_else(|e| {
                warn!(error = %e, "reconciler: revocation check failed; refusing install");
                true
            });
    if revoked {
        warn!(
            skill_id,
            version, "reconciler: install blocked — skill is revoked"
        );
        anyhow::bail!("install of {skill_id}@{version} blocked: skill is revoked");
    }
    Ok(())
}

/// The versioned layout part of an install: flip `active` to a version that
/// is already local, or download and install it, then report `installed`.
/// `record_row` also makes sure the `installed_skills` row exists after a
/// flip (a flip alone only updates an existing row).
async fn install_layout(
    installation_id: Uuid,
    skill_id: &str,
    registry_id: &str,
    version: &str,
    state: &Arc<AppState>,
    registry_url: &str,
    record_row: bool,
) -> Result<()> {
    let skill_id = skill_id.to_string();
    let version = version.to_string();
    let state_clone = Arc::clone(state);
    let reg_url = registry_url.to_string();

    // Check if this version is already installed locally — if so, just flip symlink.
    let already_local = check_version_local(&state_clone, &skill_id, &version).await?;
    if already_local {
        info!(
            skill_id,
            version, "reconciler: version already local — flipping symlink"
        );
        flip_active_symlink(Arc::clone(&state_clone), skill_id.clone(), version.clone()).await?;
        if record_row {
            let (st, id, ver) = (Arc::clone(state), skill_id.clone(), version.clone());
            tokio::task::spawn_blocking(move || {
                record_installed_row(&st, &id, &ver, installation_id)
            })
            .await
            .context("record installed_skills task panicked")??;
        }
        report_installation_status(installation_id, "installed", None, &reg_url, &state_clone)
            .await;
        return Ok(());
    }

    // Report "installing" to backend.
    report_installation_status(installation_id, "installing", None, &reg_url, &state_clone).await;

    // Clone reg_url before moving into closure.
    let reg_url_for_install = reg_url.clone();
    let skill_id_for_install = skill_id.clone();
    let registry_id_for_install = registry_id.to_string();
    let version_for_install = version.clone();

    // Download + install on blocking thread.
    tokio::task::spawn_blocking(move || {
        install_from_registry_blocking(
            &state_clone,
            &reg_url_for_install,
            &skill_id_for_install,
            Some(&registry_id_for_install),
            &version_for_install,
            installation_id,
        )
    })
    .await
    .context("install_blocking task panicked")??;

    report_installation_status(installation_id, "installed", None, &reg_url, state).await;
    Ok(())
}

/// Make sure `installed_skills` has `skill_id` at `version` with this
/// installation id (the flip path only updates an existing row).
fn record_installed_row(
    state: &AppState,
    skill_id: &str,
    version: &str,
    installation_id: Uuid,
) -> Result<()> {
    let install_root = skill_install_root(state, skill_id)?;
    let conn = rusqlite::Connection::open(&state.db_path)
        .context("failed to open state DB to record the install")?;
    conn.execute(
        "INSERT INTO installed_skills (skill_id, active_version, install_root, channel, current_status) \
         VALUES (?1, ?2, ?3, 'stable', 'active') \
         ON CONFLICT(skill_id) DO UPDATE SET active_version = excluded.active_version, \
           current_status = 'active'",
        rusqlite::params![skill_id, version, install_root.as_str()],
    )
    .context("failed to record installed_skills")?;
    conn.execute(
        "UPDATE installed_skills SET installation_id = ?1, source = 'registry', deactivated = 0 \
         WHERE skill_id = ?2",
        rusqlite::params![installation_id.to_string(), skill_id],
    )
    .context("failed to record installation_id")?;
    Ok(())
}

/// `Err(HeldFolderAtPath)` when `~/.agents/skills/<slug>` is a folder a
/// removal left in place that still holds an online-only file
/// (`reparse_hold::held_at`). Inline, like `registry_key_for`: one indexed
/// `sync_state` read, and a classify pass only when a hold is recorded.
fn held_folder_gate(state: &Arc<AppState>, slug: &str) -> Result<()> {
    let Some(dir) = crate::managed_paths::paths::agents_skills_dir().map(|d| d.join(slug)) else {
        return Ok(());
    };
    if crate::managed_paths::reparse_hold::held_at(state.db_path.as_std_path(), &dir) {
        return Err(anyhow::Error::new(
            crate::managed_paths::pusher::HeldFolderAtPath { path: dir },
        ));
    }
    Ok(())
}

/// Does the managed skill dir for `slug` hold edits that differ from its marker
/// baseline (plan 4.5.1)?
async fn live_edit_pending(state: &Arc<AppState>, slug: &str) -> bool {
    let (st, slug) = (Arc::clone(state), slug.to_string());
    tokio::task::spawn_blocking(move || {
        let Ok(conn) = rusqlite::Connection::open(&st.db_path) else {
            return false;
        };
        let dirty = crate::managed_paths::local_edits::marker_path_for_slug(&conn, &slug)
            .is_some_and(|path| {
                crate::managed_paths::local_edits::tree_is_dirty(
                    &conn,
                    &path,
                    std::path::Path::new(&path),
                )
            });
        // Visible, not silent: the drift report and `scenery doctor` list a
        // skill whose update is blocked, so a permanently held one shows up.
        if dirty {
            crate::managed_paths::local_edits::mark_update_blocked(&st, &slug);
        } else {
            crate::managed_paths::local_edits::clear_update_blocked(&st, &slug);
        }
        dirty
    })
    .await
    .unwrap_or(true)
}

/// Is `version` already the active one, and does the skill hold a local branch
/// whose live tree is exactly what was uploaded?
async fn intact_branch_at_version(state: &Arc<AppState>, skill_id: &str, version: &str) -> bool {
    let (st, id, ver) = (Arc::clone(state), skill_id.to_string(), version.to_string());
    tokio::task::spawn_blocking(move || {
        let Ok(conn) = rusqlite::Connection::open(&st.db_path) else {
            return false;
        };
        let active: Option<String> = conn
            .query_row(
                "SELECT active_version FROM installed_skills WHERE skill_id = ?1",
                [&id],
                |r| r.get(0),
            )
            .ok();
        if active.as_deref() != Some(ver.as_str()) {
            return false;
        }
        let Some(local) = crate::managed_paths::local_edits::load(&conn, &id) else {
            return false;
        };
        let (true, Some(uploaded)) = (local.branch_state == "branch", local.uploaded_tree) else {
            return false;
        };
        crate::managed_paths::local_edits::marker_path_for_slug(&conn, &id).is_some_and(|path| {
            scenery_core::skill_tree::survey(std::path::Path::new(&path))
                .is_ok_and(|s| s.tree_hash == uploaded)
        })
    })
    .await
    .unwrap_or(false)
}

/// A registry version was just installed: the device runs a plain version
/// again, so any recorded local branch (Phase 9a) no longer applies.
fn forget_local_branch(state: &AppState, skill_id: &str, version: &str) {
    if let Ok(conn) = rusqlite::Connection::open(&state.db_path) {
        crate::managed_paths::local_edits::reset_branch(&conn, skill_id, Some(version));
    }
}

/// F2 helper: read the installed skill's SKILL.md from disk and push it into
/// `~/.claude/skills/<skill_id>/`.
///
/// Non-fatal: all failures are logged at WARN.  The install itself already
/// succeeded; the push is a best-effort Claude Code native-UI integration.
/// `Err` only when free mode's record of the slug was busy
/// (`FreeModeBusy`): nothing was written and the install is retried.
fn push_skill_to_claude(
    pusher: Option<&ManagedPathsPusher>,
    skill_id: &str,
    installation_id: Option<&str>,
    state: &Arc<AppState>,
) -> Result<()> {
    use crate::managed_paths::projection_outcome::{record, ProjectionOutcome};
    let record_outcome = |outcome: ProjectionOutcome| {
        if let Err(e) = record(state, skill_id, &outcome) {
            warn!(skill_id, error = %e, "reconciler: could not record native projection outcome");
        }
    };
    let p = match pusher {
        Some(p) => p,
        None => {
            // No pusher (filesystem reconciler disabled in the DAEMON's
            // environment): nothing is projected, so nothing to wait for.
            record_outcome(ProjectionOutcome::Ok);
            return Ok(());
        }
    };

    let active_dir = state.root_dir.join("skills").join(skill_id).join("active");
    let skill_md_path = active_dir.join("SKILL.md");

    let skill_md_bytes = match std::fs::read(&skill_md_path) {
        Ok(b) => b,
        Err(e) => {
            warn!(
                skill_id,
                error = %e,
                "reconciler: F2 cannot read SKILL.md for push — skipping"
            );
            record_outcome(ProjectionOutcome::PushFailed {
                detail: format!("cannot read {skill_md_path}: {e}"),
            });
            return Ok(());
        }
    };

    // Every file of the installed version (prompts/, scripts/, references/,
    // assets/, notes...), with its executable bit, so the managed copy is the
    // whole skill and not just its SKILL.md.
    let referenced = scenery_core::pack::collect_tree_files(active_dir.as_std_path());

    // Adopt of the canonical directory itself (source_path ==
    // ~/.agents/skills/<slug>): convert the user's directory to managed in
    // place. Every other install keeps the collision refusal.
    let adopt_in_place = state
        .pending_adopt_takeover_source(skill_id)
        .ok()
        .flatten()
        .is_some_and(|src| {
            crate::managed_paths::takeover::source_is_canonical_dest(
                skill_id,
                std::path::Path::new(&src),
            )
        });
    let push_result = p.push_skill_files(
        skill_id,
        installation_id,
        &skill_md_bytes,
        &referenced,
        adopt_in_place,
    );
    match push_result {
        Ok(push) => record_outcome(match push.link_refused {
            Some(path) => ProjectionOutcome::LinkRefused { path },
            None => ProjectionOutcome::Ok,
        }),
        Err(e)
            if e.downcast_ref::<crate::managed_paths::pusher::FreeModeBusy>()
                .is_some()
                || e.downcast_ref::<crate::managed_paths::pusher::RemovalBusy>()
                    .is_some() =>
        {
            warn!(skill_id, error = %e, "reconciler: the skill's folder is busy; the install is retried");
            return Err(e);
        }
        Err(e) => {
            if let Some(h) = e.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>() {
                // Nothing was written: the install fails (state `error`).
                record_outcome(ProjectionOutcome::PushRefused {
                    path: h.path.clone(),
                });
                return Err(e);
            }
            if let Some(c) = e.downcast_ref::<crate::managed_paths::pusher::NameCaseCollision>() {
                // The same: the user's folder is left as it is.
                record_outcome(ProjectionOutcome::PushRefused {
                    path: c.root.join(&c.existing),
                });
                return Err(e);
            }
            warn!(
                skill_id,
                error = %e,
                "reconciler: F2 push_skill failed (non-fatal)"
            );
            record_outcome(
                if let Some(c) = e.downcast_ref::<crate::managed_paths::pusher::CollisionRefused>()
                {
                    ProjectionOutcome::PushRefused {
                        path: c.path.clone(),
                    }
                } else if let Some(h) =
                    e.downcast_ref::<crate::managed_paths::pusher::HandedOverSkill>()
                {
                    // The user's own tree, handed over from free mode.
                    ProjectionOutcome::PushRefused {
                        path: h.path.clone(),
                    }
                } else if let Some(f) =
                    e.downcast_ref::<crate::managed_paths::pusher::FreeModeSkill>()
                {
                    // Free mode owns the folder until the hand-over: a refusal
                    // like a collision, not a failure to retry.
                    ProjectionOutcome::PushRefused {
                        path: f.path.clone(),
                    }
                } else {
                    ProjectionOutcome::PushFailed {
                        detail: format!("{e:#}"),
                    }
                },
            );
            return Ok(());
        }
    }

    // Adopt-takeover convergence (immediate-publish + any other normal
    // install of an already-managed slug): the managed copy we just wrote is
    // exactly the confirmation `managed_paths::takeover::perform_if_pending`
    // needs before removing the slug's original discovered `source_path`.
    // No-ops unless a takeover is actually pending for this slug.
    if let Err(e) = crate::managed_paths::takeover::perform_if_pending(state, skill_id) {
        warn!(
            skill_id,
            error = %e,
            "reconciler: adopt takeover check failed (non-fatal)"
        );
    }
    Ok(())
}

/// Return true if `managed_path_markers` has a `kind='skill'` row for this slug
/// at the canonical managed location (`~/.agents/skills/<slug>`).
///
/// The row is the signal "Scenery already owns this skill's directory" — for
/// example because F1 migrated it from local disk. In that case the registry
/// has no artifact to download. It is matched by path, not by slug alone: a
/// row for the same slug at some other location (a user's own copy that
/// happens to share the name) does not prove Scenery owns the canonical one.
async fn marker_present_for_slug(state: &Arc<AppState>, slug: &str) -> bool {
    let Some(canonical) = crate::managed_paths::paths::agents_skills_dir() else {
        return false;
    };
    let path = canonical.join(slug).to_string_lossy().to_string();
    let state_clone = Arc::clone(state);
    let slug = slug.to_string();
    tokio::task::spawn_blocking(
        move || match rusqlite::Connection::open(&state_clone.db_path) {
            Ok(conn) => marker_row_at(&conn, &slug, &path),
            Err(_) => false,
        },
    )
    .await
    .unwrap_or(false)
}

/// True when a `kind='skill'` marker row for `slug` sits exactly at `path`.
fn marker_row_at(conn: &rusqlite::Connection, slug: &str, path: &str) -> bool {
    crate::managed_paths::marker::marker_key(conn, path)
        .and_then(|key| {
            conn.query_row(
                "SELECT 1 FROM managed_path_markers WHERE kind = 'skill' AND slug = ?1 AND path = ?2 LIMIT 1",
                rusqlite::params![slug, key],
                |r| r.get::<_, i64>(0),
            )
        })
        .is_ok()
}

/// Decide whether an `Install` event targets a phantom (byte-less) artifact.
///
/// Signals, in priority order: explicit `source == "migrated:local"`, the
/// `"0.0.0"` version sentinel, and — for older backends — the F2 marker.
///
/// The F2 marker alone is deliberately NOT enough: it only means "Scenery put
/// a copy on this disk", which is equally true of a skill the user installed
/// from the registry and then uninstalled (leftover marker, e.g. from a runner
/// that did not clean up the native dir). Treating that as phantom reports the
/// skill `installed` without downloading anything, so the backend records an
/// "adopted from a local path" install with no artifact and every later
/// registry install of the slug fails. The marker therefore only counts while
/// an adopt-publish takeover is pending for the slug (the one flow that
/// legitimately has a marked local copy before the real artifact lands).
async fn is_phantom_artifact(
    source: Option<&str>,
    version: &str,
    state: &Arc<AppState>,
    skill_id: &str,
) -> bool {
    if source == Some("migrated:local") || version == "0.0.0" {
        return true;
    }
    if !marker_present_for_slug(state, skill_id).await {
        return false;
    }
    let state_clone = Arc::clone(state);
    let slug = skill_id.to_string();
    tokio::task::spawn_blocking(move || {
        matches!(
            state_clone.pending_adopt_takeover_source(&slug),
            Ok(Some(_))
        )
    })
    .await
    .unwrap_or(false)
}

/// Check whether skill content is locally accessible on this device.
///
/// Returns `true` if either:
/// - Scenery's versioned layout has an `active/` entry for the skill
///   (`<root>/skills/{id}/active/`), or
/// - Claude Code's native skills directory holds the skill
///   (`~/.claude/skills/{id}/`).
///
/// Used by the phantom-artifact backstop to decide whether to report
/// `installed` (content present) or fail terminally (genuinely absent).
/// Returns `false` on any I/O error, treating absence as false.
async fn check_local_skill_content(state: &Arc<AppState>, skill_id: &str) -> bool {
    // Scenery versioned layout — active symlink points at the installed version.
    let active_dir = state.root_dir.join("skills").join(skill_id).join("active");
    if active_dir.exists() {
        return true;
    }

    // Claude Code native skills directory (~/.claude/skills/<slug>/).
    // Resolve via scenery_core::home::home_dir() — the same resolver used by the F2 pusher —
    // so the path is correct on macOS, Linux, and future targets.
    if let Some(home) = scenery_core::home::home_dir() {
        let claude_skill_dir = home.join(".claude").join("skills").join(skill_id);
        if claude_skill_dir.exists() {
            return true;
        }
    }

    false
}

/// Check if a specific version of a skill is already installed in the versioned
/// directory layout (i.e. `skills/{skill_id}/versions/{version}/` exists).
async fn check_version_local(state: &Arc<AppState>, skill_id: &str, version: &str) -> Result<bool> {
    let version_dir = state
        .root_dir
        .join("skills")
        .join(skill_id)
        .join("versions")
        .join(version);
    Ok(version_dir.exists())
}

/// Point `active` at `version_dir` (see [`scenery_core::links::set_active`]).
fn link_active_dir(version_dir: &camino::Utf8Path, active_dir: &camino::Utf8Path) -> Result<()> {
    scenery_core::links::set_active(version_dir.as_std_path(), active_dir.as_std_path())?;
    Ok(())
}

/// Flip the `active/` symlink to point at an already-installed version directory.
async fn flip_active_symlink(
    state: Arc<AppState>,
    skill_id: String,
    version: String,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let install_root = state.root_dir.join("skills").join(&skill_id);
        let version_dir = install_root.join("versions").join(&version);
        let active_dir = install_root.join("active");

        link_active_dir(&version_dir, &active_dir)
            .with_context(|| format!("failed to create active symlink for {skill_id}@{version}"))?;

        // Update SQLite row.
        let conn = rusqlite::Connection::open(&state.db_path)
            .context("failed to open state DB for symlink flip")?;
        conn.execute(
            "UPDATE installed_skills \
             SET active_version = ?1, deactivated = 0, deactivated_at = NULL, \
                 current_status = 'active' \
             WHERE skill_id = ?2",
            rusqlite::params![version, skill_id],
        )
        .context("failed to update installed_skills after symlink flip")?;

        // ~/.claude/skills/<id> is owned by the F2 pusher (see managed_paths
        // module) — installer no longer writes there, and neither does this
        // flip path. The reconciler's install handler invokes push_skill
        // separately for desired-state-installed skills.
        let _ = &active_dir;

        Ok(())
    })
    .await
    .context("flip_active_symlink task panicked")?
}

/// Download the artifact from the registry CDN and install it into the versioned layout.
/// Called from a `spawn_blocking` context.
fn install_from_registry_blocking(
    state: &AppState,
    registry_url: &str,
    skill_id: &str,
    registry_id: Option<&str>,
    version: &str,
    installation_id: Uuid,
) -> Result<()> {
    use scenery_core::installer::{install_unpacked_skill, InstallMode};
    use scenery_manifest::SkillPackage;

    // M1: both names become file names below.
    scenery_core::safe_path::validate_component("skill_id", skill_id)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    scenery_core::safe_path::validate_component("version", version)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let registry = RegistryClient::new(registry_url).with_stored_auth(state);

    // `skill_id` is the LOCAL folder name. A private skill is registered as
    // `<owner_namespace>~<slug>`: the registry (artifact URL, signed statement)
    // knows it by that id, never by the bare folder name, which would fetch the
    // org catalog's skill of the same name.
    // The caller knows the id the backend named when it differs from the folder
    // (an edit delivered under the author's private id to a share copy's folder).
    let registry_id = match registry_id {
        Some(r) if r != skill_id => r.to_string(),
        _ => state
            .registry_name_for_local(skill_id)
            .unwrap_or_else(|| skill_id.to_string()),
    };
    scenery_core::safe_path::validate_component("registry_id", &registry_id)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Fetch artifact metadata (download URL + signed statement).
    let meta = registry
        .fetch_artifact_metadata(&registry_id, version)
        .with_context(|| {
            format!("failed to fetch artifact metadata for {registry_id}@{version}")
        })?;

    // M2: the digest and size come from the verified `skill_artifact.v1`
    // payload, never from the unsigned fields beside it.
    let (sha256, size) =
        scenery_core::verifier::verify_skill_artifact(state, &registry_id, version, &meta)
            .with_context(|| {
                format!("artifact for {registry_id}@{version} is not validly signed")
            })?;

    // Download to a temp path.
    let tmp_path = state
        .root_dir
        .join("tmp")
        .join(format!("{skill_id}-{version}-{installation_id}.cskill.tmp"));

    registry
        .download_artifact(
            &meta.download_url,
            &sha256,
            size.min(scenery_core::registry::MAX_ARTIFACT_BYTES),
            &tmp_path,
        )
        .with_context(|| format!("artifact download failed for {skill_id}@{version}"))?;

    // Unpack the .cskill archive into a fresh, empty directory (H2).
    let unpack_dir = state
        .root_dir
        .join("tmp")
        .join(format!("{skill_id}-{version}-{installation_id}-unpacked"));
    let _ = fs_retry::remove_dir_all(unpack_dir.as_std_path());
    std::fs::create_dir(&unpack_dir)
        .with_context(|| format!("failed to create unpack dir {unpack_dir}"))?;

    unpack_cskill_archive(&tmp_path, &unpack_dir)
        .with_context(|| format!("failed to unpack .cskill for {skill_id}@{version}"))?;

    // Clean up the downloaded archive.
    let _ = std::fs::remove_file(&tmp_path);

    // Load and validate the unpacked bundle.
    let mut pkg = SkillPackage::load_from_dir(&unpack_dir).with_context(|| {
        format!("failed to load unpacked skill bundle for {skill_id}@{version}")
    })?;
    align_manifest_version(&mut pkg, version);

    // The installer keys the folder and the row by the bundle's own name: a
    // bundle named otherwise than the folder it was asked for would land
    // elsewhere, where nothing that follows looks for it.
    if pkg.manifest.id != skill_id {
        let _ = fs_retry::remove_dir_all(unpack_dir.as_std_path());
        anyhow::bail!(
            "the bundle for {registry_id}@{version} is named {}, not {skill_id}; not installed",
            pkg.manifest.id
        );
    }

    // Install into the versioned layout.
    install_unpacked_skill(state, &pkg, InstallMode::Copy)
        .with_context(|| format!("install_unpacked_skill failed for {skill_id}@{version}"))?;

    // Record installation_id and source in the SQLite row.
    let conn = rusqlite::Connection::open(&state.db_path)
        .context("failed to open state DB after install")?;
    let updated = conn
        .execute(
            "UPDATE installed_skills SET installation_id = ?1, source = 'registry', deactivated = 0 \
             WHERE skill_id = ?2",
            rusqlite::params![installation_id.to_string(), skill_id],
        )
        .context("failed to record installation_id after install")?;
    if updated == 0 {
        anyhow::bail!("no installed_skills row for {skill_id} after installing {version}");
    }

    // Clean up unpack directory.
    let _ = fs_retry::remove_dir_all(unpack_dir.as_std_path());

    info!(
        skill_id,
        version, "reconciler: skill installed from registry"
    );
    Ok(())
}

use scenery_core::safe_unpack::unpack_cskill_archive;

/// A private version the portal or an upload made is named `<base>+local.<who>.<hash>`
/// or `<base>+<hash>`, but its artifact keeps the SKILL.md version of the tree it
/// was saved from (`<base>`). Installing by the manifest would write the edit
/// over `versions/<base>` and record `<base>` as the active version, so the
/// delivered version would never match the backend's and the snapshot would
/// fetch it again each time. When the two differ only in build metadata, the
/// requested version wins. Any other mismatch is left to the installer.
fn align_manifest_version(pkg: &mut scenery_manifest::SkillPackage, requested: &str) {
    let Ok(want) = semver::Version::parse(requested) else {
        return;
    };
    let have = &pkg.manifest.version;
    if want.build.is_empty()
        || have.major != want.major
        || have.minor != want.minor
        || have.patch != want.patch
        || have.pre != want.pre
    {
        return;
    }
    pkg.manifest.version = want;
}

// ── Deactivate handler ────────────────────────────────────────────────────────

/// Handle one `Deactivate` event.  Returns `true` if the tool list changed.
#[cfg(test)]
async fn handle_deactivate(
    installation_id: Uuid,
    skill_id: &str,
    state: &Arc<AppState>,
    registry_url: &str,
    pusher: Option<&ManagedPathsPusher>,
) -> bool {
    handle_deactivate_with(
        installation_id,
        skill_id,
        false,
        state,
        registry_url,
        pusher,
    )
    .await
}

/// [`handle_deactivate`]. `user_uninstall` is set by the backend when the OWNER
/// uninstalled their own private skill from the portal: an auto-managed own
/// skill is then removed for good (own-skill teardown: files, links, markers,
/// journal; a removed-own backup only if the tree has unuploaded edits), and
/// the backend has already archived it. Revoke/kill and snapshot catch-up send
/// `false` and use the plain removal, exactly as before.
async fn handle_deactivate_with(
    installation_id: Uuid,
    skill_id: &str,
    user_uninstall: bool,
    state: &Arc<AppState>,
    registry_url: &str,
    pusher: Option<&ManagedPathsPusher>,
) -> bool {
    let skill_id = skill_id.to_string();
    let skill_id_for_pusher = skill_id.clone();
    let state_clone = Arc::clone(state);
    let reg_url = registry_url.to_string();

    let result =
        tokio::task::spawn_blocking(move || deactivate_skill_blocking(&state_clone, &skill_id))
            .await;

    match result {
        Ok(Ok(())) => {
            report_installation_status(installation_id, "deactivated", None, &reg_url, state).await;

            // F2: Remove the skill from ~/.claude/skills/.
            if let Some(p) = pusher {
                // Blocking file work (and the skill-removal flock): keep it
                // off the runtime thread.
                let st = state.clone();
                let p = p.clone();
                let sid = skill_id_for_pusher.clone();
                let torn_down = tokio::task::spawn_blocking(move || {
                    teardown_after_deactivate(&st, &p, &sid, user_uninstall)
                })
                .await
                .unwrap_or_else(|e| Err(anyhow::anyhow!("teardown task failed: {e}")));
                if let Err(e) = torn_down {
                    warn!(
                        skill_id = %skill_id_for_pusher,
                        error = %e,
                        "reconciler: F2 remove_skill failed (non-fatal)"
                    );
                }
            }

            true
        }
        Ok(Err(e)) => {
            warn!(error = %e, "reconciler: deactivate failed");
            false
        }
        Err(e) => {
            warn!(error = %e, "reconciler: deactivate task panicked");
            false
        }
    }
}

/// The client-side teardown of a deactivation, after the state row is
/// deactivated. A user uninstall fails closed on a failed edit backup; an
/// IT-driven deactivation removes the skill regardless (kill switch) and
/// reports what it could not do ([`report_revoke_outcome`]: a failed backup,
/// or a folder left in place because it holds an online-only file).
fn teardown_after_deactivate(
    state: &AppState,
    pusher: &ManagedPathsPusher,
    skill_id: &str,
    user_uninstall: bool,
) -> Result<Option<crate::managed_paths::pusher::RemoveOutcome>> {
    let slug = state.skill_local_name(skill_id);
    if user_uninstall {
        crate::managed_paths::own_uninstall::uninstall_projection(state, &slug)?;
        return Ok(None);
    }
    let out = pusher.remove_skill_for_revoke(&slug)?;
    report_revoke_outcome(state, skill_id, &out);
    Ok(Some(out))
}

/// The folder an install is made in: the one this installation already sits
/// under, else the one the id maps to, else the id itself.
fn installed_folder_for(state: &AppState, installation_id: Uuid, skill_id: &str) -> String {
    let names = state.pass_reader();
    let mapped = names.skill_local_name(skill_id);
    if mapped != skill_id {
        return mapped;
    }
    match install_folders(state, &names, installation_id, &mapped).as_slice() {
        [only] => only.clone(),
        _ => mapped,
    }
}

/// The folders this installation's records sit under, found by the records'
/// own stored paths: rows whose `install_root` lies inside this runner's
/// `skills/` root (Scenery-managed). One match is the answer; with several,
/// the record whose folder is the one the event names wins, else every match
/// is returned (and logged): an uninstall or purge acts on all of them rather
/// than on none. No match: empty.
fn install_folders(
    state: &AppState,
    names: &PassReader,
    installation_id: Uuid,
    named: &str,
) -> Vec<String> {
    let skills_root = state.root_dir.join("skills");
    let mut folders: Vec<String> = names
        .installed_folders_for_installation(&installation_id.to_string())
        .into_iter()
        .filter(|(folder, root)| {
            std::path::Path::new(root).starts_with(skills_root.as_std_path())
                && std::path::Path::new(root)
                    .file_name()
                    .and_then(|n| n.to_str())
                    == Some(folder)
        })
        .map(|(folder, _)| folder)
        .collect();
    if folders.len() > 1 {
        if folders.iter().any(|f| f == named) {
            return vec![named.to_string()];
        }
        warn!(
            installation_id = %installation_id,
            count = folders.len(),
            "reconciler: several install records claim one installation id; acting on every managed match"
        );
    }
    folders.sort();
    folders
}

/// Folders an uninstall or purge event acts on (see [`install_folders`]).
fn removal_targets(state: &AppState, installation_id: Uuid, skill_id: &str) -> Vec<String> {
    let names = state.pass_reader();
    let mapped = names.skill_local_name(skill_id);
    if mapped != skill_id {
        return vec![mapped];
    }
    let found = install_folders(state, &names, installation_id, &mapped);
    if found.is_empty() {
        vec![mapped]
    } else {
        found
    }
}

/// `<root>/skills/<skill_id>`, refusing any id that is not one plain path
/// component (M1) so a hostile id can never reach `remove_dir_all`.
fn skill_install_root(state: &AppState, skill_id: &str) -> Result<camino::Utf8PathBuf> {
    let skills = state.root_dir.join("skills");
    let joined = scenery_core::safe_path::safe_join(skills.as_std_path(), skill_id)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    camino::Utf8PathBuf::from_path_buf(joined)
        .map_err(|p| anyhow::anyhow!("non-UTF-8 skill path: {}", p.display()))
}

/// Takes `active` out of the way for a deactivation: a link is removed as a
/// link, a real folder or file is moved aside (never deleted). A kill switch
/// never stops on what sits there: when that fails, for any reason (an
/// online-only file, a mounted volume, a FIFO, a locked folder), a warning
/// names the folder, the entry is left as it is (never deleted, never read),
/// and the deactivation goes on. What keeps a deactivated skill from running
/// is its `installed_skills` row, not the absence of `active`.
fn clear_active_for_deactivate(active: &std::path::Path, skill_id: &str) {
    if let Err(e) = scenery_core::installer::clear_active_entry(active) {
        warn!(
            skill_id,
            path = %active.display(),
            error = %e,
            "reconciler: could not clear the active entry; it is left as it is and the skill is deactivated anyway"
        );
    }
}

fn deactivate_skill_blocking(state: &AppState, skill_id: &str) -> Result<()> {
    let install_root = skill_install_root(state, skill_id)?;
    let active_dir = install_root.join("active");

    clear_active_for_deactivate(active_dir.as_std_path(), skill_id);

    let now = scenery_core::timefmt::now_rfc3339();
    let conn = rusqlite::Connection::open(&state.db_path)
        .context("failed to open state DB for deactivate")?;
    conn.execute(
        "UPDATE installed_skills \
         SET deactivated = 1, deactivated_at = ?1, current_status = 'deactivated' \
         WHERE skill_id = ?2",
        rusqlite::params![now, skill_id],
    )
    .context("failed to mark skill as deactivated in SQLite")?;

    // F2 pusher owns ~/.claude/skills/<id>; the deactivate event also fires
    // `ManagedPathsPusher::remove_skill` via the pusher hook in
    // `handle_deactivate` further up the dispatch path.

    info!(skill_id, "reconciler: skill deactivated");
    Ok(())
}

// ── Purge handler ─────────────────────────────────────────────────────────────

/// Handle one `Purge` event.  Returns `true` if the tool list changed.
async fn handle_purge(
    installation_id: Uuid,
    skill_id: &str,
    state: &Arc<AppState>,
    registry_url: &str,
) -> bool {
    let skill_id = skill_id.to_string();
    let state_clone = Arc::clone(state);
    let reg_url = registry_url.to_string();

    let result =
        tokio::task::spawn_blocking(move || purge_skill_blocking(&state_clone, &skill_id)).await;

    match result {
        Ok(Ok(_)) => {
            report_installation_status(installation_id, "removed", None, &reg_url, state).await;
            true
        }
        Ok(Err(e)) => {
            warn!(error = %e, "reconciler: purge failed");
            false
        }
        Err(e) => {
            warn!(error = %e, "reconciler: purge task panicked");
            false
        }
    }
}

/// Tell IT that a revoke removed a skill whose local edits could not be backed
/// up first (the kill switch won). Sent through the runner audit pipeline
/// (`POST /runner/audit` on the next flush). Carries the skill id and a fixed
/// reason only: the full error, with local paths, stays in the local log.
pub(crate) fn record_revoke_backup_failure(state: &AppState, skill_id: &str) {
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_revoke_backup_failed".to_string(),
            payload: serde_json::json!({
                "skill_id": skill_id,
                "reason": "skill removed by revoke; the backup of its local edits failed",
            }),
        },
    );
}

/// Tell IT what an IT-driven removal (revoke, purge, deactivate, upstream
/// delete) could not do: a failed edit backup ([`record_revoke_backup_failure`])
/// and a folder left in place because it holds a special file such as an
/// online-only file. The latter is `skill_removal_incomplete` `{skill_id,
/// reason}` (no path, user or host name), queued once per hold through the
/// durable audit queue in the same transaction as the hold's `it_told` flag
/// (`reparse_hold::tell_it`); a failed write is retried by the next removal
/// or `reparse_hold::revisit_all`. When that hold clears,
/// `skill_removal_completed` follows once. An entry left in a client skills
/// folder that could not be listed (`RemoveOutcome::unreadable`) is
/// `skill_removal_incomplete` with reason `unreadable_client_folder`, once
/// per entry (`pusher::tell_it_unreadable`). The installation status itself is
/// unchanged (`deactivated` / `removed`).
pub(crate) fn report_revoke_outcome(
    state: &AppState,
    skill_id: &str,
    out: &crate::managed_paths::pusher::RemoveOutcome,
) {
    if out.backup_failure.is_some() {
        record_revoke_backup_failure(state, skill_id);
    }
    if let Some(inc) = &out.incomplete {
        crate::managed_paths::reparse_hold::tell_it(
            state.db_path.as_std_path(),
            &inc.path,
            &inc.slug,
            skill_id,
        );
    }
    if let Some(left) = &out.unreadable {
        crate::managed_paths::pusher::tell_it_unreadable(
            state.db_path.as_std_path(),
            left,
            skill_id,
        );
    }
}

/// Idempotent teardown of everything a skill has locally: the internal
/// install dir, the SQLite rows, and the client-projected content (the
/// `~/.agents/skills/<slug>` dir, its marker row and the `~/.claude/skills`
/// link). Returns whether anything was actually removed, and logs only then,
/// so redelivered revocations are cheap and silent when nothing is left.
///
/// Every step runs even if an earlier one failed — the client projection is
/// what the AI clients actually load, so it must be removed even when the
/// internal dir cannot be. The SQLite rows are kept when the internal dir
/// could not be deleted (they are the retry marker); errors are collected and
/// returned together at the end.
///
/// The projection is keyed by the LOCAL slug (`skill_local_name`), which can
/// differ from the registry `skill_id`; both are removed when they differ.
fn purge_skill_blocking(state: &AppState, skill_id: &str) -> Result<bool> {
    let mut removed = false;
    let mut errors: Vec<String> = Vec::new();
    // Read before anything is deleted.
    let local_slug = state.skill_local_name(skill_id);

    let install_root = skill_install_root(state, skill_id)?;
    let mut dir_ok = true;
    if install_root.exists() {
        match fs_retry::remove_dir_all(install_root.as_std_path()) {
            Ok(()) => removed = true,
            Err(e) => {
                dir_ok = false;
                errors.push(format!("failed to delete skill dir {install_root}: {e}"));
            }
        }
    }

    if dir_ok {
        match purge_skill_rows(state, skill_id) {
            Ok(n) => removed |= n > 0,
            Err(e) => errors.push(format!("{e:#}")),
        }
    }

    // F2 pusher owns `~/.agents/skills/<slug>` and the `~/.claude/skills`
    // link. A failure here is NOT swallowed: it leaves the skill live in
    // Claude Code / Cursor, so the caller must know the teardown is partial.
    let pusher = crate::managed_paths::ManagedPathsPusher::new(state);
    let mut slugs = vec![local_slug];
    if slugs[0] != skill_id {
        slugs.push(skill_id.to_string());
    }
    for slug in &slugs {
        // Purge is revoke-driven: the kill switch wins over the edit backup
        // (a failed backup is logged at error level by the pusher).
        match pusher.remove_skill_for_revoke(slug) {
            Ok(r) => {
                // A folder left in place is not removed: the report says so.
                removed |= r.removed && r.incomplete.is_none();
                report_revoke_outcome(state, skill_id, &r);
            }
            Err(e) => errors.push(format!("F2 remove_skill '{slug}' failed: {e:#}")),
        }
    }

    if !errors.is_empty() {
        anyhow::bail!(
            "skill '{skill_id}' teardown incomplete: {}",
            errors.join("; ")
        );
    }
    if removed {
        info!(skill_id, "reconciler: skill purged");
    }
    Ok(removed)
}

/// Delete the skill's SQLite rows; returns how many rows were removed.
fn purge_skill_rows(state: &AppState, skill_id: &str) -> Result<usize> {
    let conn =
        rusqlite::Connection::open(&state.db_path).context("failed to open state DB for purge")?;
    let a = conn
        .execute(
            "DELETE FROM installed_skills WHERE skill_id = ?1",
            rusqlite::params![skill_id],
        )
        .context("failed to remove skill from SQLite")?;
    let b = conn
        .execute(
            "DELETE FROM skill_versions WHERE skill_id = ?1",
            rusqlite::params![skill_id],
        )
        .context("failed to remove skill_versions from SQLite")?;
    Ok(a + b)
}

// ── Snapshot diff ─────────────────────────────────────────────────────────────

/// Diff a snapshot against local SQLite state and return derived events.
async fn build_derived_events(
    installations: Vec<InstallationRecord>,
    state: Arc<AppState>,
) -> Vec<SyncEvent> {
    tokio::task::spawn_blocking(move || build_derived_events_blocking(installations, &state))
        .await
        .unwrap_or_else(|e| {
            warn!(error = %e, "reconciler: snapshot diff task panicked");
            vec![]
        })
}

pub(crate) fn build_derived_events_blocking(
    installations: Vec<InstallationRecord>,
    state: &AppState,
) -> Vec<SyncEvent> {
    // One connection for every lookup of the pass (several per record). The
    // uninstall guards read on it (`is_tombstoned_on`, `is_pending_on`), so
    // it waits out another connection's commit as their own opens did.
    let reader = state.pass_reader();
    let conn = match reader.wait_for_writers() {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "reconciler: cannot open DB for snapshot diff");
            return vec![];
        }
    };

    // Portal reinstalls of tools removed here drop their pending removals
    // before anything is derived (see `removal_settle`).
    super::removal_settle::skills(state, &installations);
    #[cfg(test)]
    pass_tests::after_settle(state);

    // Build a map of locally installed skills: skill_id → (version, deactivated).
    let local_state = load_local_skill_state(conn);

    let mut events = Vec::new();

    for record in &installations {
        // Phase 9a: remember who owns each skill (own | catalog), which decides
        // what a local edit becomes.
        crate::managed_paths::local_edits::note_snapshot(
            conn,
            &record.skill_id,
            record.authorship.as_deref(),
            record.branch_state.as_deref(),
            record.base_version.as_deref(),
        );
        // Skip records with a non-semver version sentinel — the artifact
        // endpoint requires a concrete version and would 404. The backend
        // should have resolved "latest" before sending; if it didn't, the
        // safest action is to leave the row alone rather than spin in a
        // retry loop.
        if record.version.is_empty() || record.version == "latest" {
            warn!(
                skill_id = %record.skill_id,
                state = %record.state,
                version = %record.version,
                "reconciler: snapshot row has unresolved version — skipping"
            );
            continue;
        }

        match record.state.as_str() {
            // "desired", "installing", and "installed" all mean the same thing
            // from the runner's perspective: this skill should be present and
            // active locally at this version. If it isn't, install. The state
            // is the desired-state machine on the backend, not the runner's
            // job to enforce — the runner reports its own actual state.
            "desired" | "installing" | "installed" => {
                // The runner considers a skill "locally installed" only when
                // the DB flag agrees *and* the on-disk `active/` symlink is
                // present at the right version. Without the filesystem check
                // a prior race (deactivate beats install task) can leave the
                // DB in `active` while the symlink is gone — we'd then skip
                // the install event and the skill would silently stay broken.
                let db_match = local_state
                    .get(&record.skill_id)
                    .map(|(ver, deactivated)| ver == &record.version && !deactivated)
                    .unwrap_or(false);
                let fs_match = state
                    .root_dir
                    .join("skills")
                    .join(&record.skill_id)
                    .join("active")
                    .exists();
                let locally_satisfied = db_match && fs_match;
                let backend_in_sync = record.state == "installed";
                // `branch_state: none` alone never replaces an uploaded edit: only an
                // explicit order does (`restore_edit` on this row, read in the SSE
                // handler, which sets the per-tree flag the install checks).
                if record.branch_state.as_deref() == Some("none")
                    && crate::managed_paths::local_edits::load(conn, &record.skill_id)
                        .is_some_and(|l| l.branch_state == "branch")
                    && !crate::managed_paths::local_edits::branch_cleared_for_current(
                        state,
                        &record.skill_id,
                    )
                {
                    debug!(
                        skill_id = %record.skill_id,
                        "reconciler: server reports no branch but gave no order to drop the edit; keeping it"
                    );
                }
                // A catalog skill the user has edited is a BRANCH (Phase 9a): a
                // different catalog version is never installed over it (the
                // edit would be lost from disk). Resolved by a merge or by
                // discarding the branch (9b), or by the backend resetting the
                // branch (a rollback), which the snapshot reports.
                let on_branch = record.branch_state.as_deref() == Some("branch")
                    && crate::managed_paths::local_edits::load(conn, &record.skill_id)
                        .is_some_and(|l| l.branch_state == "branch")
                    && local_state
                        .get(&record.skill_id)
                        .is_some_and(|(ver, _)| ver != &record.version);
                // The backend may have cleared the branch (a change request was
                // approved, or a rollback) while this device still holds edits
                // that were never uploaded: never install over those. The drift
                // scan uploads them first, and the next snapshot converges.
                let unsynced_edits = !on_branch
                    && record.state != "deactivated"
                    && crate::managed_paths::skill_merge::has_unsynced_branch_edits_on(
                        conn,
                        &record.skill_id,
                    );
                if unsynced_edits {
                    debug!(
                        skill_id = %record.skill_id,
                        "reconciler: local branch has edits that were not uploaded; not installing over them"
                    );
                    continue;
                }
                if on_branch {
                    debug!(
                        skill_id = %record.skill_id,
                        version = %record.version,
                        "reconciler: catalog version differs from the local branch; not installing over it"
                    );
                    continue;
                }

                // Skip only when both sides already agree. If the skill is
                // locally installed but the backend's desired-state row is
                // still "desired" or "installing" (e.g. this daemon paired
                // with a previous registry, sees the skill on disk, and the
                // new registry's installation_id has never been confirmed),
                // emit an Install event anyway — the handler will short-
                // circuit via check_version_local and PATCH "installed" with
                // the snapshot's installation_id, converging the row.
                // A skill the user uninstalled whose backend archive is not
                // confirmed yet must not come back from a stale snapshot row.
                if scenery_core::own_uninstall_outbox::is_tombstoned_on(conn, &record.skill_id) {
                    debug!(
                        skill_id = %record.skill_id,
                        "reconciler: snapshot install skipped — uninstalled by the user, archive pending"
                    );
                } else if scenery_core::device_uninstall_outbox::is_pending_on(
                    conn,
                    scenery_core::device_uninstall_outbox::Kind::Skill,
                    &record.skill_id,
                    &record.installation_id.to_string(),
                ) {
                    debug!(
                        skill_id = %record.skill_id,
                        "reconciler: snapshot install skipped — removed from this device by the user, deactivation pending"
                    );
                } else if !(locally_satisfied && backend_in_sync) {
                    events.push(SyncEvent::Install {
                        installation_id: record.installation_id,
                        skill_id: record.skill_id.clone(),
                        version: record.version.clone(),
                        // Propagate source so the phantom-artifact backstop in
                        // do_install can use the explicit signal when available.
                        source: record.source.clone(),
                    });
                }
            }
            "deactivated" => {
                // Should be deactivated. Generate a deactivate event when
                // either the SQLite flag *or* the filesystem disagree with
                // the desired state — install and deactivate tasks can
                // race in the reconciler, leaving a `deactivated=1` flag
                // alongside an orphaned `active/` symlink (and matching
                // ~/.claude/skills entry). Without a filesystem cross-check
                // we'd silently leak the skill into Claude Code despite
                // the portal saying it's removed.
                let db_active = local_state
                    .get(&record.skill_id)
                    .map(|(_, deactivated)| !deactivated)
                    .unwrap_or(false);
                // Something the deactivation can clear: a link, or a real
                // folder or file. An entry it cannot clear (an online-only
                // file, a FIFO) was already left in place by a deactivation
                // that marked the row; asking again would never end.
                let fs_active = matches!(
                    scenery_core::reparse::classify(
                        state
                            .root_dir
                            .join("skills")
                            .join(&record.skill_id)
                            .join("active")
                            .as_std_path()
                    ),
                    Ok(scenery_core::reparse::Entry::Link(_)
                        | scenery_core::reparse::Entry::Dir
                        | scenery_core::reparse::Entry::File)
                );

                if db_active || fs_active {
                    events.push(SyncEvent::Deactivate {
                        installation_id: record.installation_id,
                        skill_id: record.skill_id.clone(),
                        // A snapshot cannot tell an uninstall from a revoke.
                        user_uninstall: false,
                    });
                }
            }
            "removed" => {
                // Should be purged; if locally present, enqueue purge.
                if local_state.contains_key(&record.skill_id) {
                    events.push(SyncEvent::Purge {
                        installation_id: record.installation_id,
                        skill_id: record.skill_id.clone(),
                    });
                }
            }
            "error" => {
                // Backend recorded the last install attempt failed. Don't
                // auto-retry from the snapshot — the row will be retried when
                // the user re-issues an install (which flips state to
                // "desired") or the reconciler's in-process retry path runs.
            }
            other => {
                warn!(
                    skill_id = %record.skill_id,
                    state = other,
                    "reconciler: unknown installation state in snapshot — skipping"
                );
            }
        }
    }

    events
}

// ── MCP snapshot diff ─────────────────────────────────────────────────────────

/// Async wrapper: diff MCP snapshot records vs local SQLite and return derived
/// events, tearing down orphans (see [`teardown_mcp_server_locally`]) along
/// the way.
///
/// `records` is the `Some(...)` payload already unwrapped by the caller
/// (`dispatch_event`'s `SyncEvent::Snapshot` arm) — an empty vec here is a
/// legitimate "this device desires zero MCP servers" and must still run
/// orphan detection against every local row. The `None` ("old backend, no
/// key") case is handled one level up and never reaches this function.
async fn build_derived_mcp_events(
    records: Vec<McpInstallationRecord>,
    state: Arc<AppState>,
    backend_registry: Arc<BackendRegistry>,
    pusher: Option<Arc<ManagedPathsPusher>>,
) -> Vec<SyncEvent> {
    tokio::task::spawn_blocking(move || {
        build_derived_mcp_events_blocking(records, &state, &backend_registry, pusher.as_deref())
    })
    .await
    .unwrap_or_else(|e| {
        warn!(error = %e, "reconciler: MCP snapshot diff task panicked");
        vec![]
    })
}

/// Diff a slice of MCP snapshot records against the local `mcp_installations`
/// SQLite table and return the minimal set of `InstallMcp`/`DeactivateMcp`
/// events needed to converge state.
///
/// Orphans — local rows whose `mcp_server_id` is **not** in the snapshot at
/// all (the catalog row was deleted from the backend while the daemon was
/// offline) — are torn down directly here via
/// [`teardown_mcp_server_locally`], the same shared teardown
/// [`handle_deactivate_mcp`] uses for the live `deactivate_mcp` SSE event and
/// for a snapshot record in `"deactivated"` state. There is no
/// `installation_id` left to usefully PATCH for an orphan (the row is gone
/// from the catalog entirely — mirrors how the sibling plugin-snapshot diff
/// silently purges its own orphans with no backend callback), so this calls
/// the teardown directly instead of going through the event→PATCH path.
///
/// A `"deactivated"` record is **not** torn down here — only a
/// `DeactivateMcp` event is emitted. Deleting the row in this function
/// before that event reaches `handle_deactivate_mcp` would make the
/// aggregator key (which only the local row can resolve, via
/// `mcp_server_name`) unresolvable by the time the handler runs, leaving the
/// stdio child running until the daemon restarts — this was the kill-switch
/// bug the Option<Vec<_>>/teardown-ordering fix addresses.
pub(crate) fn build_derived_mcp_events_blocking(
    records: Vec<McpInstallationRecord>,
    state: &AppState,
    backend_registry: &BackendRegistry,
    pusher: Option<&ManagedPathsPusher>,
) -> Vec<SyncEvent> {
    super::removal_settle::mcp(state, Some(&records));

    // Load current local state: mcp_server_id → installation_id (string).
    let local_rows = match state.list_mcp_installs() {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "reconciler: cannot read mcp_installations for snapshot diff");
            return vec![];
        }
    };

    // Build a set of mcp_server_ids present in the snapshot for orphan detection.
    let snapshot_ids: std::collections::HashSet<String> = records
        .iter()
        .map(|r| r.mcp_server_id.to_string())
        .collect();

    // Remove orphans (local rows absent from the snapshot): stop any running
    // stdio child, drop the ~/.claude.json entry, delete the row, rewrite
    // managed-mcp.json — the full shared teardown, not just a row delete.
    for local in &local_rows {
        if !snapshot_ids.contains(&local.mcp_server_id) {
            match teardown_mcp_server_locally(&local.mcp_server_id, state, backend_registry, pusher)
            {
                Ok(_) => {
                    info!(
                        mcp_server_id = %local.mcp_server_id,
                        "reconciler: removed orphan MCP install (not in snapshot)"
                    );
                }
                Err(e) => {
                    warn!(
                        mcp_server_id = %local.mcp_server_id,
                        error = %e,
                        "reconciler: failed to tear down orphan mcp_installations row"
                    );
                }
            }
        }
    }

    // Build a set of currently-installed mcp_server_ids for fast lookup.
    // Computed from `local_rows`, captured before the orphan teardown loop
    // above ran — that is fine: orphans are by definition absent from
    // `records`, so they can never match an arm in the loop below.
    let installed_ids: std::collections::HashSet<String> =
        local_rows.iter().map(|r| r.mcp_server_id.clone()).collect();
    let approval_rows = state.mcp_approval_rows().unwrap_or_default();

    let mut events: Vec<SyncEvent> = Vec::new();
    let mut any_deactivation = false;

    for record in &records {
        let server_id_str = record.mcp_server_id.to_string();
        match record.state.as_str() {
            // "desired", "installing", "installed" → server should be present locally.
            // "pending_approval" is a state only a 2.2.0 runner reported; it is
            // treated like "desired" so the install runs and activates it.
            "desired" | "installing" | "installed" | "pending_approval" => {
                // The user removed it from this device and the backend has
                // not confirmed the deactivation yet: never reinstall it. A
                // row still here means the local teardown stopped part-way;
                // finish it (the handler also reports `deactivated`).
                if scenery_core::device_uninstall_outbox::is_pending(
                    state,
                    scenery_core::device_uninstall_outbox::Kind::Mcp,
                    &server_id_str,
                    &record.installation_id.to_string(),
                ) {
                    if installed_ids.contains(&server_id_str) {
                        events.push(SyncEvent::DeactivateMcp {
                            installation_id: record.installation_id,
                            mcp_server_id: record.mcp_server_id,
                        });
                    }
                    continue;
                }
                if !installed_ids.contains(&server_id_str) {
                    events.push(SyncEvent::InstallMcp {
                        installation_id: record.installation_id,
                        mcp_server_id: record.mcp_server_id,
                        mcp_server_name: record.mcp_server_name.clone(),
                        package_source: record.package_source.clone(),
                        version_pin: record.version_pin.clone(),
                        server_config: record.server_config.clone(),
                        auth_type: record.auth_type.clone(),
                        gateway_server_id: record.gateway_server_id.clone(),
                        gateway_url: record.gateway_url.clone(),
                        signed: record.signed.clone(),
                        source: record.source.clone(),
                    });
                } else if record.state == "pending_approval"
                    || statement_changed(&approval_rows, &server_id_str, record.signed.as_ref())
                {
                    // Same server, but either the backend still holds it as
                    // `pending_approval` from a 2.2.0 runner (the prompt is
                    // gone: re-run the install so it activates and the backend
                    // is told `installed`), or a new signed statement arrived
                    // (an edit, or a row stored before 2.2.0 that was never
                    // verified): run it through the install handler again so
                    // it is verified, gated and re-registered.
                    events.push(SyncEvent::InstallMcp {
                        installation_id: record.installation_id,
                        mcp_server_id: record.mcp_server_id,
                        mcp_server_name: record.mcp_server_name.clone(),
                        package_source: record.package_source.clone(),
                        version_pin: record.version_pin.clone(),
                        server_config: record.server_config.clone(),
                        auth_type: record.auth_type.clone(),
                        gateway_server_id: record.gateway_server_id.clone(),
                        gateway_url: record.gateway_url.clone(),
                        signed: record.signed.clone(),
                        source: record.source.clone(),
                    });
                }
            }
            "deactivated" => {
                // Teardown is deferred to `handle_deactivate_mcp` (shared
                // with the live SSE event) — do NOT delete the row here.
                // See this function's doc comment.
                if installed_ids.contains(&server_id_str) {
                    events.push(SyncEvent::DeactivateMcp {
                        installation_id: record.installation_id,
                        mcp_server_id: record.mcp_server_id,
                    });
                }
            }
            "removed" => {
                // Fully deleted on the backend; remove the local row and skip emitting an event.
                if installed_ids.contains(&server_id_str) {
                    if let Err(e) = state.delete_mcp_install(&server_id_str) {
                        warn!(
                            mcp_server_id = %server_id_str,
                            error = %e,
                            "reconciler: failed to remove 'removed' mcp_installations row in snapshot"
                        );
                    } else {
                        info!(
                            mcp_server_id = %server_id_str,
                            "reconciler: purged MCP server from local state (snapshot state=removed)"
                        );
                        any_deactivation = true;
                        // No event emitted: the server is gone, nothing to report to the backend.
                    }
                }
            }
            other => {
                warn!(
                    mcp_server_id = %server_id_str,
                    state = other,
                    "reconciler: unknown MCP installation state in snapshot — skipping"
                );
            }
        }
    }

    // Regenerate managed-mcp.json for the `"removed"` branch's direct
    // mutations above. Orphan teardowns already rewrote it themselves
    // (inside `teardown_mcp_server_locally`); `"deactivated"` makes no
    // mutation here at all (deferred to `handle_deactivate_mcp`).
    if any_deactivation {
        if let Err(e) = write_managed_mcp_json(state) {
            warn!(error = %e, "reconciler: failed to write managed-mcp.json after snapshot MCP diff");
        }
    }

    events
}

/// Has the backend sent a statement for an installed server that differs from
/// the one stored with the local row? Only a present envelope counts (an
/// unsigned record never triggers a re-install).
#[allow(clippy::type_complexity)]
fn statement_changed(
    rows: &std::collections::HashMap<String, (Option<String>, Option<String>, Option<String>)>,
    server_id: &str,
    incoming: Option<&Envelope>,
) -> bool {
    let Some(incoming) = incoming else {
        return false;
    };
    let stored = rows
        .get(server_id)
        .and_then(|(_, _, env)| env.as_deref())
        .and_then(|e| serde_json::from_str::<Envelope>(e).ok());
    stored.map_or(true, |s| s.statement != incoming.statement)
}

/// Result of diffing snapshot plugin records against local governed-plugin
/// state: events to dispatch through the normal (locked) install/deactivate
/// handlers, plus slugs to uninstall locally with **no backend report**
/// (orphans and `state == "removed"` rows — see [`build_derived_plugin_events_blocking`]).
#[derive(Debug, Default, Clone)]
pub(crate) struct PluginDiff {
    pub events: Vec<SyncEvent>,
    /// Governed plugin slugs to purge locally with no PATCH callback —
    /// mirrors the MCP diff's own orphan/`"removed"` handling, which mutates
    /// `mcp_installations` directly with no event because there is nothing
    /// to tell the backend (either the row is gone from the catalog
    /// entirely, or the backend already knows). Execution is deferred to the
    /// caller (a locked `spawn_purge_plugin`, keyed the same as
    /// `spawn_install_plugin`/`spawn_deactivate_plugin`) — this function
    /// itself performs no filesystem mutation.
    pub silent_purges: Vec<String>,
}

/// Diff snapshot plugin records against the local governed-plugin state
/// (`installed_plugins.json`, read via `list_governed_plugins`) and return
/// the [`PluginDiff`] needed to converge — the plugin-snapshot analogue of
/// `build_derived_mcp_events` above (RB1). There is no
/// `mcp_installations`-style SQLite table for plugins: `installed_plugins.json`
/// itself is the durable local record.
///
/// **This function is pure — it performs no filesystem mutation.** It only
/// reads `installed_plugins.json` (via `list_governed_plugins`) and computes
/// what should happen; every actual install/uninstall is executed by the
/// caller through the `"plugin:<slug>"`-locked handlers
/// (`spawn_install_plugin`, `spawn_deactivate_plugin`, `spawn_purge_plugin`).
/// A prior version of this function called `uninstall_plugin_bundle`
/// directly and unlocked for orphans/`"deactivated"`/`"removed"` — that
/// raced a locked live `install_plugin` writing the same plugin tree
/// (`install_plugin_bundle` does an unlocked-by-design `remove_dir_all` +
/// rewrite, so two concurrent mutations for the same slug could interleave
/// and corrupt it). See RB1 fix round 2.
///
/// Removal semantics mirror the MCP diff exactly: a governed plugin absent
/// from the snapshot entirely (orphan — deleted from the backend catalog
/// while offline) is queued into `silent_purges`, `state == "deactivated"`
/// emits `DeactivatePlugin` so the backend PATCH callback fires once the
/// locked handler actually uninstalls it, and `state == "removed"` is queued
/// into `silent_purges` (no event — the backend already knows, exactly like
/// the MCP diff's `"removed"` arm). `list_governed_plugins` only ever
/// returns entries registered under the `scenery` marketplace, so a
/// plugin the user installed manually from elsewhere is never touched by
/// this diff.
/// The snapshot's plugin diff, with the runner's bookkeeping: installation
/// ids backfilled for plugins already here, and plugins the user removed from
/// this device held back while their deactivation is queued (see
/// `plugin_bookkeeping`).
async fn plugin_snapshot_diff(
    state: &Arc<AppState>,
    records: Vec<PluginInstallationRecord>,
) -> PluginDiff {
    let mut diff = build_derived_plugin_events(records.clone()).await;
    let st = Arc::clone(state);
    tokio::task::spawn_blocking(move || {
        super::plugin_bookkeeping::backfill_installed_plugins(&st, &records);
        super::plugin_bookkeeping::hold_pending_removals(&st, &records, &mut diff);
        diff
    })
    .await
    .unwrap_or_else(|e| {
        warn!(error = %e, "reconciler: plugin bookkeeping task panicked");
        PluginDiff::default()
    })
}

/// [`plugin_snapshot_diff`] for tests (blocking).
#[cfg(all(test, unix))]
pub(crate) fn plugin_snapshot_diff_blocking_for_test(
    state: &AppState,
    records: Vec<PluginInstallationRecord>,
) -> PluginDiff {
    let mut diff = build_derived_plugin_events_blocking(records.clone());
    super::plugin_bookkeeping::backfill_installed_plugins(state, &records);
    super::plugin_bookkeeping::hold_pending_removals(state, &records, &mut diff);
    diff
}

async fn build_derived_plugin_events(records: Vec<PluginInstallationRecord>) -> PluginDiff {
    tokio::task::spawn_blocking(move || build_derived_plugin_events_blocking(records))
        .await
        .unwrap_or_else(|e| {
            warn!(error = %e, "reconciler: plugin snapshot diff task panicked");
            PluginDiff::default()
        })
}

pub(crate) fn build_derived_plugin_events_blocking(
    records: Vec<PluginInstallationRecord>,
) -> PluginDiff {
    // An empty records slice means "old backend — no plugin_installations
    // key". Treat as a no-op: do not remove existing installs. The caller in
    // dispatch_event already guards `if !plugin_installations.is_empty()`
    // before calling the async wrapper; this guard makes the function safe
    // to call directly from tests with an empty slice.
    if records.is_empty() {
        return PluginDiff::default();
    }

    let local = match crate::managed_paths::list_governed_plugins() {
        Ok(m) => m,
        Err(e) => {
            warn!(error = %e, "reconciler: cannot read installed_plugins.json for snapshot diff");
            return PluginDiff::default();
        }
    };

    let snapshot_slugs: std::collections::HashSet<&str> =
        records.iter().map(|r| r.plugin_slug.as_str()).collect();

    let mut events: Vec<SyncEvent> = Vec::new();
    let mut silent_purges: Vec<String> = Vec::new();

    // Orphans: governed plugins installed locally but absent from the
    // snapshot entirely (backend catalog row deleted while offline) — mirrors
    // MCP's orphan removal for mcp_installations, except the actual mutation
    // happens in the locked `spawn_purge_plugin` handler, not here.
    for slug in local.keys() {
        if !snapshot_slugs.contains(slug.as_str()) {
            silent_purges.push(slug.clone());
        }
    }

    for record in &records {
        match record.state.as_str() {
            // "desired", "installing", "installed" → plugin should be present locally.
            "desired" | "installing" | "installed" => {
                // A governed plugin with registry skills but no
                // bundled-skills record was written by an older daemon; a
                // skill revoke could not find it to strip the skill.
                // Reinstall it once through the gated path, which writes
                // the record.
                let legacy = local.contains_key(&record.plugin_slug)
                    && !record.skills.is_empty()
                    && !crate::managed_paths::has_bundled_skill_record(&record.plugin_slug)
                        .unwrap_or(true);
                if local.get(&record.plugin_slug) != Some(&record.version) || legacy {
                    events.push(SyncEvent::InstallPlugin {
                        installation_id: record.installation_id,
                        plugin_slug: record.plugin_slug.clone(),
                        plugin_name: record.plugin_name.clone(),
                        description: record.description.clone(),
                        version: record.version.clone(),
                        author: record.author.clone(),
                        skills: record.skills.clone(),
                    });
                }
                // Installed at the named version: no event needed.
            }
            "deactivated" => {
                // Should be removed locally. If it's still installed, queue a
                // DeactivatePlugin — the locked handler performs the actual
                // uninstall and reports the PATCH callback.
                if local.contains_key(&record.plugin_slug) {
                    events.push(SyncEvent::DeactivatePlugin {
                        installation_id: record.installation_id,
                        plugin_slug: record.plugin_slug.clone(),
                    });
                }
            }
            "removed" => {
                // Fully deleted on the backend; purge locally with no report
                // — nothing to tell the backend, it already knows. Same
                // no-event treatment as an orphan.
                if local.contains_key(&record.plugin_slug) {
                    silent_purges.push(record.plugin_slug.clone());
                }
            }
            other => {
                warn!(
                    plugin_slug = %record.plugin_slug,
                    state = other,
                    "reconciler: unknown plugin installation state in snapshot — skipping"
                );
            }
        }
    }

    PluginDiff {
        events,
        silent_purges,
    }
}

/// Load all locally installed skills as a map: skill_id → (version, deactivated).
fn load_local_skill_state(conn: &rusqlite::Connection) -> HashMap<String, (String, bool)> {
    let mut stmt =
        match conn.prepare("SELECT skill_id, active_version, deactivated FROM installed_skills") {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, "reconciler: failed to prepare local state query");
                return HashMap::new();
            }
        };

    let rows: Vec<(String, String, bool)> = match stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2).map(|v| v != 0).unwrap_or(false),
            ))
        })
        .and_then(|iter| iter.collect::<rusqlite::Result<Vec<_>>>())
    {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "reconciler: failed to read local skill state");
            return HashMap::new();
        }
    };

    rows.into_iter()
        .map(|(id, ver, deactivated)| (id, (ver, deactivated)))
        .collect()
}

// ── Backend status reporting ──────────────────────────────────────────────────

/// Send `PATCH /api/installations/{id}` to report a state transition.
///
/// Loads the current access token from SQLite on each call so it always uses
/// the latest value — the SSE client may refresh the token at any time.
/// Fire-and-forget: failures are logged at WARN but do not affect local state.
async fn report_installation_status(
    installation_id: Uuid,
    status: &str,
    error_message: Option<&str>,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    let url = format!(
        "{}/api/installations/{}",
        registry_url.trim_end_matches('/'),
        installation_id
    );
    patch_state(
        url,
        installation_id,
        status,
        error_message,
        registry_url,
        state,
    )
    .await;
}

/// Report a **plugin** installation's terminal state to the backend. Plugin
/// parent rows live in a different table than skill installs, so they have a
/// dedicated runner-facing endpoint (`PATCH /plugin-installations/{id}/state`).
async fn report_plugin_installation_status(
    installation_id: Uuid,
    status: &str,
    error_message: Option<&str>,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    let url = format!(
        "{}/api/plugin-installations/{}/state",
        registry_url.trim_end_matches('/'),
        installation_id
    );
    patch_state(
        url,
        installation_id,
        status,
        error_message,
        registry_url,
        state,
    )
    .await;
}

/// PATCH a `{ "state": ... }` payload (with optional `error_message`) to an
/// installation-status endpoint, authenticating with the stored access token.
/// Failures are logged and swallowed — status reporting is best-effort.
async fn patch_state(
    url: String,
    installation_id: Uuid,
    status: &str,
    error_message: Option<&str>,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    let body = installation_status_body(status, error_message);
    patch_body(url, installation_id, status, body, registry_url, state).await;
}

/// Report a failed skill install: state `error` with [`install_error_body`].
async fn report_install_error(
    installation_id: Uuid,
    e: &anyhow::Error,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    let url = format!(
        "{}/api/installations/{}",
        registry_url.trim_end_matches('/'),
        installation_id
    );
    let body = install_error_body(e);
    patch_body(url, installation_id, "error", body, registry_url, state).await;
}

/// PATCH `body` to an installation-status endpoint (see [`patch_state`]).
async fn patch_body(
    url: String,
    installation_id: Uuid,
    status: &str,
    body: serde_json::Value,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    // Load the current access token fresh from SQLite.
    let reg_url = registry_url.to_string();
    let state_clone = Arc::clone(state);
    let access_token = tokio::task::spawn_blocking(move || {
        load_all_tokens(&state_clone)
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|r| r.registry_url == reg_url)
                    .map(|r| r.access_token)
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();

    // Use an async client here (we are already in an async context).
    let client = match scenery_core::http::shared_async_client() {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "reconciler: failed to build HTTP client for status report");
            return;
        }
    };

    let req = if access_token.is_empty() {
        client
            .patch(&url)
            .timeout(Duration::from_secs(10))
            .guarded_json("installation status", &body)
    } else {
        client
            .patch(&url)
            .timeout(Duration::from_secs(10))
            .bearer_auth(access_token)
            .guarded_json("installation status", &body)
    };

    match req.send_tracked().await {
        Ok(resp) if resp.status().is_success() => {
            tracing::debug!(installation_id = %installation_id, status, "reconciler: status reported");
        }
        Ok(resp) => {
            warn!(
                installation_id = %installation_id,
                status,
                http_status = %resp.status(),
                "reconciler: status report returned non-success"
            );
        }
        Err(e) => {
            warn!(
                installation_id = %installation_id,
                status,
                error = %e,
                "reconciler: status report failed"
            );
        }
    }
}

// ── Test-only re-exports ──────────────────────────────────────────────────────
//
// These thin wrappers expose private functions to the sibling test modules
// without making them part of the public library API.

#[cfg(test)]
pub(crate) fn write_managed_mcp_json_for_test(state: &AppState) -> anyhow::Result<()> {
    write_managed_mcp_json(state)
}

#[cfg(test)]
pub(crate) fn build_derived_mcp_events_blocking_for_test(
    records: Vec<crate::sync::sse_client::McpInstallationRecord>,
    state: &AppState,
    backend_registry: &BackendRegistry,
) -> Vec<SyncEvent> {
    build_derived_mcp_events_blocking(records, state, backend_registry, None)
}

#[cfg(test)]
pub(crate) fn build_derived_plugin_events_blocking_for_test(
    records: Vec<PluginInstallationRecord>,
) -> PluginDiff {
    build_derived_plugin_events_blocking(records)
}

#[cfg(test)]
pub(crate) async fn report_mcp_installation_status_for_test(
    installation_id: Uuid,
    status: &str,
    error_message: Option<&str>,
    registry_url: &str,
    state: &Arc<AppState>,
) {
    report_mcp_installation_status(installation_id, status, error_message, registry_url, state)
        .await;
}

/// Test entry point: the unsigned fields are signed with the test key (and
/// the device is paired against `registry_url`'s origin) so install tests keep
/// exercising install behavior rather than signature plumbing.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_install_mcp_for_test(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    mcp_server_name: String,
    package_source: String,
    version_pin: Option<String>,
    server_config: Option<serde_json::Value>,
    auth_type: String,
    gateway_server_id: Option<String>,
    gateway_url: Option<String>,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<std::sync::Mutex<ReconcilerStats>>,
    backend_registry: &Arc<BackendRegistry>,
) -> bool {
    crate::test_support::pair_device(state, registry_url);
    let signed = crate::test_support::sign_mcp(
        registry_url,
        &mcp_server_id.to_string(),
        &mcp_server_name,
        &package_source,
        version_pin.as_deref(),
        server_config.as_ref(),
        &auth_type,
        gateway_server_id.as_deref(),
        gateway_url.as_deref(),
        crate::test_support::next_seq(),
    );
    handle_install_mcp_with_signed_for_test(
        installation_id,
        mcp_server_id,
        mcp_server_name,
        package_source,
        version_pin,
        server_config,
        auth_type,
        gateway_server_id,
        gateway_url,
        Some(signed),
        state,
        registry_url,
        stats,
        backend_registry,
        None, // pusher: tests don't need F2 push
    )
    .await
}

/// As [`handle_install_mcp_for_test`] with the envelope supplied by the test
/// (including `None` for the unsigned-rejection tests).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_install_mcp_with_signed_for_test(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    mcp_server_name: String,
    package_source: String,
    version_pin: Option<String>,
    server_config: Option<serde_json::Value>,
    auth_type: String,
    gateway_server_id: Option<String>,
    gateway_url: Option<String>,
    signed: Option<Envelope>,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<std::sync::Mutex<ReconcilerStats>>,
    backend_registry: &Arc<BackendRegistry>,
    pusher: Option<&ManagedPathsPusher>,
) -> bool {
    let (list_changed_tx, _) = broadcast::channel(16);
    handle_install_mcp(
        installation_id,
        mcp_server_id,
        mcp_server_name,
        package_source,
        version_pin,
        server_config,
        auth_type,
        gateway_server_id,
        gateway_url,
        signed,
        state,
        registry_url,
        stats,
        backend_registry,
        list_changed_tx,
        pusher,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn handle_deactivate_mcp_for_test(
    installation_id: Uuid,
    mcp_server_id: Uuid,
    state: &Arc<AppState>,
    registry_url: &str,
    stats: &Arc<std::sync::Mutex<ReconcilerStats>>,
    backend_registry: &Arc<BackendRegistry>,
) -> bool {
    handle_deactivate_mcp(
        installation_id,
        mcp_server_id,
        state,
        registry_url,
        stats,
        backend_registry,
        None, // pusher: tests don't need F2 remove
    )
    .await
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "reconciler_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "reconciler_pass_tests.rs"]
mod pass_tests;

#[cfg(test)]
#[path = "reconciler_held_tests.rs"]
mod held_tests;

#[cfg(test)]
#[path = "reconciler_case_tests.rs"]
mod case_tests;

#[cfg(all(test, windows))]
#[path = "reconciler_windows_tests.rs"]
mod windows_tests;

#[cfg(test)]
#[path = "reconciler_backstop_tests.rs"]
mod backstop_tests;

#[cfg(test)]
#[path = "mcp_reconciler_tests.rs"]
mod mcp_tests;

#[cfg(test)]
#[path = "plugin_reconciler_tests.rs"]
mod plugin_tests;

#[cfg(test)]
#[path = "revoke_reconciler_tests.rs"]
mod revoke_tests;

// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
#[path = "own_off_revoke_tests.rs"]
mod own_off_revoke_tests;

#[cfg(test)]
#[path = "revocation_scope_tests.rs"]
mod revocation_scope_tests;

#[cfg(test)]
#[path = "revoke_redelivery_tests.rs"]
mod revoke_redelivery_tests;

#[cfg(test)]
#[path = "signed_mcp_tests.rs"]
mod signed_mcp_tests;

#[cfg(test)]
#[path = "revoke_sweep_tests.rs"]
mod revoke_sweep_tests;

#[cfg(all(test, windows))]
#[path = "revoke_sweep_windows_tests.rs"]
mod revoke_sweep_windows_tests;

#[cfg(all(test, windows))]
#[path = "revoke_sweep_one_handle_windows_tests.rs"]
pub(crate) mod revoke_sweep_one_handle_windows_tests;

/// Remove `managed-mcp.json.tmp*` left by a crash between the write and the
/// rename. Call at daemon start, before anything writes the file.
pub(crate) fn clean_stale_managed_mcp_temp(root: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        if e.file_name()
            .to_string_lossy()
            .starts_with("managed-mcp.json.tmp")
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod status_body_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const ERR: &str = r"failed to write C:\Users\alice\.claude.json: access denied";

    #[test]
    fn the_state_is_sent_and_no_error_means_no_error_message() {
        let body = installation_status_body("installed", None);
        assert_eq!(body, serde_json::json!({"state": "installed"}));
    }

    #[cfg(unix)]
    #[test]
    fn unix_sends_the_error_text_as_it_is() {
        let body = installation_status_body("failed", Some(ERR));
        assert_eq!(body["state"], "failed");
        assert_eq!(body["error_message"], ERR);
    }

    /// Windows sends the error masked: the path as `~/...`, no account name.
    #[cfg(windows)]
    #[test]
    fn windows_sends_the_error_masked_and_keeps_the_state() {
        let _ctx = scenery_core::mask_context::MaskContext::set_for_test(win_ctx());
        let body = installation_status_body(
            "failed",
            Some(r"failed: C:\Users\Alice Smith\.agents\skills\x locked"),
        );
        assert_eq!(body["state"], "failed");
        assert_eq!(body["error_message"], "failed: ~/.agents/skills/x locked");
        let sent = body.to_string().to_lowercase();
        assert!(!sent.contains("alice") && !sent.contains("smith"), "{sent}");
    }

    #[cfg(windows)]
    fn win_ctx() -> scenery_core::mask_context::MaskContext {
        scenery_core::mask_context::MaskContext {
            homes: vec![r"C:\Users\Alice Smith".to_string()],
            user_names: vec!["alice".to_string(), "Alice Smith".to_string()],
            host_names: vec!["DESKTOP-7Q2".to_string()],
        }
    }

    /// The MCP status PATCH on Windows carries the error masked, not the path.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_mcp_status_patch_carries_no_path() {
        let _ctx = scenery_core::mask_context::MaskContext::set_for_test(win_ctx());
        let dir = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let id = Uuid::new_v4();
        let mut server = mockito::Server::new_async().await;
        let m = server
            .mock("PATCH", format!("/api/mcp-installations/{id}").as_str())
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "state": "failed",
                "error_message": "failed to write ~/.claude.json: access denied",
            })))
            .with_status(200)
            .expect(1)
            .create_async()
            .await;
        report_mcp_installation_status_for_test(
            id,
            "failed",
            Some(r"failed to write C:\Users\Alice Smith\.claude.json: access denied"),
            &server.url(),
            &state,
        )
        .await;
        m.assert_async().await;
    }
}
