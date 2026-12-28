//! F3 drift detection + quarantine.
//!
//! Periodic scanner that reads every `managed_path_markers` row, recomputes the
//! current on-disk canonical hash, and compares it to the stored marker. Three
//! outcomes per item:
//!
//! - **CLEAN**: hashes match — no-op.
//! - **DRIFTED**: file exists but hash differs from the marker — emit event,
//!   take action per current `managed_paths_mode` policy.
//! - **DELETED**: marker present but file gone — emit `deleted` event; the
//!   marker is cleaned up so the next backend snapshot can re-trigger an install.
//!
//! ## Policy → action matrix
//!
//! | Mode               | DRIFTED action              | DELETED action |
//! |--------------------|-----------------------------|----------------|
//! | audit_only (def.)  | `reported`                  | `deleted`      |
//! | warn               | `reported` (UI badges it)   | `deleted`      |
//! | quarantine         | move aside + `quarantined`  | `deleted`      |
//! | approve_required   | move aside + `awaiting_approval` (`detail.moved_aside`) | `deleted` |
//!
//! Both strict modes move the drifted skill/plugin folder to
//! `~/.claude/.scenery-quarantine/<stamp>/<kind>/<slug>/` (with a
//! `<slug>.origin.json` record next to it) and drop the marker; the next
//! desired-state snapshot or self-heal puts the approved catalog copy at the
//! path. Quarantine needs no decision. In `approve_required` the copy waits for
//! IT: `put_back` returns it ([`super::put_back`]), `reject` leaves it moved
//! aside. If the move fails the item is only `reported`. A replaced link
//! (`link_replaced`) moves nothing and is only `reported` in every mode. An
//! MCP entry is the exception to the move in `approve_required`: the runner
//! cannot put an entry back yet, so it stays `awaiting_approval` in place.
//! Moved copies and their records are never touched by a mode switch.
//!
//! ## Skills: whole-tree drift and local edits (Phase 9a)
//!
//! A skill marker with `hash_version = 2` is compared by the whole-tree hash
//! (`scenery_core::skill_tree`), so an edit to ANY file, an added file or a
//! removed file is an edit. A v1 marker (only `SKILL.md` was compared) is
//! re-baselined to v2 once, if its `SKILL.md` still matches; otherwise it is an
//! edit. A skill edit is [`DriftStatus::EditedOwn`] (the user's own skill) or
//! [`DriftStatus::EditedCatalog`] (someone else's), decided by the snapshot's
//! `authorship` ([`super::local_edits`]):
//!
//! - own: uploaded as a new private version, always runs, in EVERY mode.
//! - catalog, `audit_only`/`warn`: uploaded as a branch, keeps running.
//! - catalog, `quarantine`/`approve_required`: uploaded as a branch first (so
//!   the work is not lost), then moved aside (waits up to 24 h for the upload).
//!
//! MCP and plugin drift are unchanged ([`DriftStatus::Drifted`]).
//!
//! The killswitch `SCENERY_DISABLE_FILESYSTEM_RECONCILER=1` makes every
//! public entry-point a no-op.

use super::marker::{ManagedPathMarker, Provenance};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::atomic_file;
use scenery_core::auth::load_all_tokens;
use scenery_core::fs_retry;
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::restore_journal::{JournalSource, RestoreJournal};
use scenery_core::state::AppState;
use scenery_core::upload_guard::GuardedJsonExt;
use scenery_mcp::ownership;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::interval;
use tracing::{debug, info, warn};

const DEFAULT_INTERVAL_SECS: u64 = 300;
const SCAN_BUDGET_SECS: u64 = 30;
const ENV_INTERVAL: &str = "SCENERY_DRIFT_SCAN_INTERVAL_SECS";
const ENV_DISABLE: &str = "SCENERY_DISABLE_FILESYSTEM_RECONCILER";

// ── Public types ──────────────────────────────────────────────────────────────

/// One outcome row produced by `scan_once`.
#[derive(Debug, Clone)]
pub struct DriftOutcome {
    pub slug: String,
    pub kind: String,
    pub path: String,
    pub expected_hash: String,
    pub current_hash: Option<String>,
    pub status: DriftStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftStatus {
    Clean,
    /// An MCP entry or plugin whose content changed.
    Drifted,
    /// A skill whose tree changed and whose owner is the user.
    EditedOwn,
    /// A skill whose tree changed and that belongs to the catalog.
    EditedCatalog,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMode {
    AuditOnly,
    Warn,
    Quarantine,
    ApproveRequired,
}

impl PolicyMode {
    pub fn from_str_or_default(s: &str) -> Self {
        match s {
            "warn" => PolicyMode::Warn,
            "quarantine" => PolicyMode::Quarantine,
            "approve_required" => PolicyMode::ApproveRequired,
            _ => PolicyMode::AuditOnly,
        }
    }
}

#[derive(Debug, Serialize)]
struct DriftReportItem {
    slug: String,
    kind: String,
    current_hash: String,
    expected_hash: String,
    action: String,
    detail: Option<Value>,
}

#[derive(Debug, Serialize)]
struct DriftReportBody {
    device_id: Option<String>,
    events: Vec<DriftReportItem>,
}

// ── Scanner ───────────────────────────────────────────────────────────────────

pub struct DriftScanner {
    state: Arc<AppState>,
    registry_url: String,
    http_client: reqwest::Client,
    /// `sync/kick` (Sync now): one cycle now, so a local edit uploads without waiting for the interval.
    forced_kick: Arc<tokio::sync::Notify>,
}

impl DriftScanner {
    pub fn new(state: Arc<AppState>, registry_url: String) -> Result<Self> {
        let http_client = scenery_core::http::shared_async_client()
            .context("drift: failed to build HTTP client")?;
        Ok(Self {
            state,
            registry_url,
            http_client,
            forced_kick: Arc::new(tokio::sync::Notify::new()),
        })
    }

    /// Share the `sync/kick` signal with this scanner.
    pub fn with_forced_kick(mut self, kick: Arc<tokio::sync::Notify>) -> Self {
        self.forced_kick = kick;
        self
    }

    /// Spawn the drift loop on the current tokio runtime.  Returns the task
    /// handle so callers can abort on shutdown.
    pub fn spawn_loop(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if reconciler_disabled() {
                info!("drift: SCENERY_DISABLE_FILESYSTEM_RECONCILER set — scanner disabled");
                return;
            }
            let secs = std::env::var(ENV_INTERVAL)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(DEFAULT_INTERVAL_SECS);
            let mut ticker = interval(Duration::from_secs(secs));
            // First tick fires immediately; skip it so we don't scan before the
            // daemon's pairing flow has completed.
            ticker.tick().await;
            info!(interval_secs = secs, "drift: scanner started");
            let mut forced_gate =
                crate::socket_dispatch::ForcedGate::new(crate::socket_dispatch::FORCED_TICK_FLOOR);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    _ = self.forced_kick.notified() => {
                        forced_gate.settle(&self.forced_kick).await;
                    }
                }
                let started = std::time::Instant::now();
                match tokio::time::timeout(Duration::from_secs(SCAN_BUDGET_SECS), self.run_cycle())
                    .await
                {
                    Ok(Ok(stats)) => {
                        debug!(
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            scanned = stats.scanned,
                            drifted = stats.drifted,
                            deleted = stats.deleted,
                            "drift: cycle complete"
                        );
                    }
                    Ok(Err(e)) => {
                        warn!(error = %e, "drift: cycle failed");
                    }
                    Err(_) => {
                        warn!("drift: cycle exceeded {SCAN_BUDGET_SECS}s budget — abandoning");
                    }
                }
            }
        })
    }

    /// Run one drift-scan cycle: scan, apply policy, report to backend.
    pub async fn run_cycle(&self) -> Result<CycleStats> {
        // A daemon that was never signed in reports nothing and writes nothing.
        if super::never_paired(&self.state) {
            return Ok(CycleStats::default());
        }
        // First sign-in setup (built-in skill, migration) finishes first.
        let _setup_done = super::setup_gate().read().await;
        super::builtin::refresh_if_modified(&self.state);
        // A `sync choose --use` cut off between its two renames leaves no
        // folder at the synced path: settle it before anything reads one.
        {
            let st = Arc::clone(&self.state);
            let _ = tokio::task::spawn_blocking(move || settle_sync_use(&st)).await;
        }
        let outcomes = self.scan_once()?;
        let mode = read_policy_mode(&self.state);
        let mut stats = CycleStats {
            scanned: outcomes.len(),
            ..Default::default()
        };

        let mut to_report: Vec<DriftReportItem> = Vec::new();
        // Read once: deleting the (almost always absent) flag of every clean
        // skill was one SQLite write transaction per skill per tick.
        let blocked: std::collections::HashSet<String> =
            super::local_edits::update_blocked_slugs(&self.state)
                .into_iter()
                .collect();

        for outcome in outcomes {
            match outcome.status {
                DriftStatus::Clean => {
                    if outcome.kind == "skill" && blocked.contains(&outcome.slug) {
                        super::local_edits::clear_update_blocked(&self.state, &outcome.slug);
                    }
                    // Content is intact, but Claude Code's link may have been
                    // replaced by a real directory — a distinct tamper signal
                    // from content drift, and invisible to hashing because the
                    // canonical file never changed.
                    if outcome.kind == "skill" {
                        match check_link_integrity(&outcome.slug, &outcome.expected_hash) {
                            Ok(true) => {}
                            Ok(false) => {
                                stats.drifted += 1;
                                // A replaced link moves nothing, so there is
                                // nothing for IT to put back: only reported.
                                let action = "reported";
                                warn!(
                                    slug = %outcome.slug,
                                    "drift: Claude Code skill link replaced by a real directory"
                                );
                                to_report.push(DriftReportItem {
                                    slug: outcome.slug,
                                    kind: outcome.kind,
                                    current_hash: String::new(),
                                    expected_hash: outcome.expected_hash,
                                    action: action.to_string(),
                                    detail: Some(serde_json::json!({
                                        "path": outcome.path,
                                        "reason": "link_replaced"
                                    })),
                                });
                            }
                            Err(e) => {
                                warn!(
                                    slug = %outcome.slug,
                                    error = %e,
                                    "drift: link integrity check failed"
                                );
                            }
                        }
                    }
                }
                DriftStatus::EditedOwn => {
                    // The user's OWN skill is never quarantined or moved aside,
                    // in any mode, strict included (plan 4.5.1, decision 13).
                    // The edit becomes a new private version (debounced: an edit
                    // still being typed waits for the next scan) and the new
                    // baseline, so it is reported once.
                    stats.drifted += 1;
                    let current_hash = outcome.current_hash.clone().unwrap_or_default();
                    let marker = marker_of(&outcome);
                    // Content the user just chose (`sync choose --use`) is not
                    // "still being typed": it goes up on this scan.
                    let now = super::local_edits::take_upload_now(&self.state, &marker.path);
                    let edit = super::local_edits::upload_edit(
                        &self.state,
                        &self.registry_url,
                        &marker,
                        now,
                    )
                    .await;
                    if let Some(item) =
                        edit_report_item(&outcome, current_hash, edit, "own_skill_edited")
                    {
                        to_report.push(item);
                    }
                }
                DriftStatus::EditedCatalog if mode_is_strict(mode) => {
                    // Strict: today's path (quarantine / awaiting approval). The
                    // edit is still uploaded as a branch first so the work is
                    // not lost, and the quarantined copy stays on disk too.
                    stats.drifted += 1;
                    let current_hash = outcome.current_hash.clone().unwrap_or_default();
                    let marker = marker_of(&outcome);
                    // The baseline is NOT moved (keep_baseline): the tree stays
                    // drifted until IT resolves it or the edit is restored, so
                    // the next scan does not see the edit as Clean and run it.
                    let uploaded = super::local_edits::upload_edit_keep_baseline(
                        &self.state,
                        &self.registry_url,
                        &marker,
                    )
                    .await;
                    use super::local_edits::EditOutcome;
                    // Quarantine once the work is saved (Stored/AlreadyUploaded),
                    // will never be (Held), or can never be (Failed: unhashable,
                    // unpackable; the quarantine dir keeps the files locally).
                    // A transient failure (offline, 5xx, 401, 426) keeps the tree
                    // and marker for the next scan, but only for the grace window
                    // (24 h from the first failure): then it is quarantined anyway.
                    // Either way the scan always reports it, with `not_uploaded`.
                    let branch_uploaded = matches!(
                        uploaded,
                        EditOutcome::Stored { .. } | EditOutcome::AlreadyUploaded
                    );
                    let not_uploaded: Option<String> = match &uploaded {
                        EditOutcome::Failed { reason } | EditOutcome::Retry { reason } => {
                            Some(reason.clone())
                        }
                        EditOutcome::Settling => Some("still being edited".to_string()),
                        EditOutcome::Held { reason } => Some(reason.clone()),
                        EditOutcome::Stored { .. } | EditOutcome::AlreadyUploaded => None,
                    };
                    let quarantine_now = match &uploaded {
                        EditOutcome::Stored { .. }
                        | EditOutcome::Held { .. }
                        | EditOutcome::AlreadyUploaded
                        | EditOutcome::Failed { .. } => true,
                        EditOutcome::Retry { .. } | EditOutcome::Settling => {
                            super::local_edits::upload_grace_expired(&self.state, &outcome.path)
                        }
                    };
                    if branch_uploaded || matches!(uploaded, EditOutcome::Held { .. }) {
                        super::local_edits::clear_first_upload_failure(&self.state, &outcome.path);
                    }
                    if let Some(why) = &not_uploaded {
                        if quarantine_now {
                            warn!(slug = %outcome.slug, why, "drift: moving aside an edit that was never uploaded");
                        } else if !branch_uploaded
                            && super::local_edits::should_warn_not_uploaded(
                                &self.state,
                                &outcome.path,
                            )
                        {
                            warn!(
                                slug = %outcome.slug,
                                why,
                                "drift: strict mode: an edit of this catalog skill is not uploaded yet (offline or failing); it will be retried every scan"
                            );
                        }
                    }
                    let (action, moved_aside) = if quarantine_now {
                        match quarantine_and_record(&self.state, &outcome) {
                            Ok(quarantined_to) => {
                                drop_marker(&self.state, &outcome.path).ok();
                                info!(
                                    slug = %outcome.slug,
                                    dest = %quarantined_to.display(),
                                    branch_uploaded,
                                    "drift: moved aside an edited catalog skill (strict mode)"
                                );
                                (moved_action(mode), true)
                            }
                            Err(e) => {
                                warn_move_aside_failed(&outcome.slug, &e);
                                ("reported", false)
                            }
                        }
                    } else {
                        debug!(slug = %outcome.slug, "drift: edit not uploaded yet; the move aside waits for the next scan");
                        ("reported", false)
                    };
                    to_report.push(DriftReportItem {
                        slug: outcome.slug,
                        kind: outcome.kind,
                        current_hash,
                        expected_hash: outcome.expected_hash,
                        action: action.to_string(),
                        detail: Some(serde_json::json!({
                            "path": outcome.path,
                            "reason": "catalog_skill_edited",
                            "branch_uploaded": branch_uploaded,
                            "not_uploaded": not_uploaded,
                            "moved_aside": moved_aside,
                        })),
                    });
                }
                DriftStatus::EditedCatalog => {
                    // Not strict: a BRANCH. A private version that keeps
                    // running, is scanned and only alerts; catalog updates do
                    // not overwrite it.
                    stats.drifted += 1;
                    let current_hash = outcome.current_hash.clone().unwrap_or_default();
                    let marker = marker_of(&outcome);
                    let edit = super::local_edits::upload_edit(
                        &self.state,
                        &self.registry_url,
                        &marker,
                        false,
                    )
                    .await;
                    if let Some(item) =
                        edit_report_item(&outcome, current_hash, edit, "catalog_skill_branched")
                    {
                        to_report.push(item);
                    }
                }
                DriftStatus::Drifted => {
                    stats.drifted += 1;
                    let current_hash = outcome.current_hash.clone().unwrap_or_default();
                    // approve_required moves the item aside exactly like quarantine
                    // (IT brings it back with `put_back`). An MCP entry is the one
                    // exception: the runner cannot put an entry back yet, so it is
                    // held for approval where it is.
                    let moves = match mode {
                        PolicyMode::Quarantine => true,
                        PolicyMode::ApproveRequired => outcome.kind != "mcp",
                        PolicyMode::AuditOnly | PolicyMode::Warn => false,
                    };
                    let mut moved_aside = false;
                    let action = if moves {
                        match quarantine_and_record(&self.state, &outcome) {
                            Ok(quarantined_to) => {
                                drop_marker(&self.state, &outcome.path).ok();
                                info!(
                                    slug = %outcome.slug,
                                    kind = %outcome.kind,
                                    dest = %quarantined_to.display(),
                                    "drift: moved aside a drifted item"
                                );
                                moved_aside = true;
                                moved_action(mode)
                            }
                            Err(e) => {
                                warn_move_aside_failed(&outcome.slug, &e);
                                "reported"
                            }
                        }
                    } else if mode == PolicyMode::ApproveRequired {
                        "awaiting_approval"
                    } else {
                        "reported"
                    };
                    let detail = if moved_aside {
                        serde_json::json!({"path": outcome.path, "moved_aside": true})
                    } else {
                        serde_json::json!({"path": outcome.path})
                    };
                    to_report.push(DriftReportItem {
                        slug: outcome.slug,
                        kind: outcome.kind,
                        current_hash,
                        expected_hash: outcome.expected_hash,
                        action: action.to_string(),
                        detail: Some(detail),
                    });
                }
                DriftStatus::Deleted => {
                    if !deletion_confirmed(&self.state, &outcome) {
                        continue;
                    }
                    stats.deleted += 1;
                    drop_marker(&self.state, &outcome.path).ok();
                    to_report.push(DriftReportItem {
                        slug: outcome.slug,
                        kind: outcome.kind,
                        current_hash: String::new(),
                        expected_hash: outcome.expected_hash,
                        action: "deleted".to_string(),
                        detail: Some(serde_json::json!({"path": outcome.path})),
                    });
                }
            }
        }

        // A catalog update skipped because the tree has edits that are not
        // uploaded yet (see the reconciler): report it so it is never silent.
        for slug in super::local_edits::update_blocked_slugs(&self.state) {
            to_report.push(DriftReportItem {
                slug,
                kind: "skill".to_string(),
                current_hash: String::new(),
                expected_hash: String::new(),
                action: "reported".to_string(),
                detail: Some(serde_json::json!({
                    "reason": "update_blocked_local_edits_not_uploaded",
                })),
            });
        }
        if !to_report.is_empty() {
            self.report(to_report).await?;
        }
        Ok(stats)
    }

    /// Pure scan — read every marker, compute current hash, classify outcome.
    /// Exposed so tests can drive it without spawning the loop.
    pub fn scan_once(&self) -> Result<Vec<DriftOutcome>> {
        let conn = Connection::open(self.state.db_path.as_std_path())
            .context("drift: failed to open state DB")?;
        let markers = list_markers(&conn)?;
        // Windows: an MCP or plugin marker names a client config entry or
        // plugin file; its drift handling writes there, so it is not scanned
        // while client configs are held (Clients plan).
        let configs_held = markers.iter().any(|m| m.kind != "skill")
            && scenery_core::platform::require_client_config_ready(
                "drift scan of MCP and plugin markers",
            )
            .is_err();
        let mut out = Vec::with_capacity(markers.len());
        for marker in markers {
            if configs_held && marker.kind != "skill" {
                continue;
            }
            // Anthropic's official marketplace is never governed: a stale row
            // pointing into it is neither scanned nor reported (the startup
            // cleanup removes it).
            if matches!(marker.kind.as_str(), "skill" | "plugin")
                && ownership::is_anthropic_native_path(std::path::Path::new(&marker.path))
            {
                continue;
            }
            // A folder an IT removal had to leave in place (it holds an
            // online-only file): never hashed (that would open the file),
            // uploaded or moved here; `reparse_hold::revisit_all` retries it.
            if marker.kind == "skill"
                && super::reparse_hold::left_by_removal(&conn, std::path::Path::new(&marker.path))
            {
                continue;
            }
            if marker.kind == "skill" {
                let prov = super::marker::marker_provenance(&conn, &marker.path);
                // The built-in `authoring-with-scenery` skill is Scenery-owned: it
                // is never drift-reported or quarantined. A modified copy is
                // simply re-written from the embedded content ([`super::builtin`]).
                // A free-mode skill (`local_managed`) belongs to free mode until
                // the hand-over: no hash, upload, link check, quarantine, report
                // or "deleted" drop.
                if prov.is_builtin() || prov.is_local_managed() {
                    continue;
                }
            }
            out.push(classify(&self.state, &conn, &marker));
        }
        Ok(out)
    }

    async fn report(&self, events: Vec<DriftReportItem>) -> Result<()> {
        let token = self.access_token().await;
        if token.is_empty() {
            debug!("drift: no auth token — skipping report (will retry next cycle)");
            return Ok(());
        }
        let mut events = scrub_report_hashes(&self.state, events);
        for e in &mut events {
            if let Some(d) = e.detail.as_mut() {
                scenery_core::path_mask::mask_json(d);
            }
        }
        let body = DriftReportBody {
            device_id: load_device_id(&self.state),
            events,
        };
        let url = format!("{}/portal/managed-paths/drift", self.registry_url);
        let mut req = self
            .http_client
            .post(&url)
            .timeout(Duration::from_secs(15))
            .bearer_auth(token);
        if let Some(id) = body.device_id.as_deref() {
            req = req.header("X-Device-ID", id);
        }
        // An MCP entry's slug is its key, its identity (Plan 3 ruling).
        let resp = req
            .guarded_json_keeping("drift report", &body, |v| {
                scenery_core::upload_guard::mcp_item_keeps(v, "/events")
            })
            .send_tracked()
            .await
            .context("drift: failed to POST drift report")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            warn!(%status, body = %text, "drift: backend rejected drift report");
        }
        Ok(())
    }

    async fn access_token(&self) -> String {
        let reg = self.registry_url.clone();
        let state = Arc::clone(&self.state);
        tokio::task::spawn_blocking(move || {
            load_all_tokens(&state)
                .ok()
                .and_then(|rows| {
                    rows.into_iter()
                        .find(|r| r.registry_url == reg)
                        .map(|r| r.access_token)
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }
}

/// The action reported for an item that was moved aside: quarantine needs no
/// decision, approve_required waits for IT (`put_back` or `reject`).
fn moved_action(mode: PolicyMode) -> &'static str {
    match mode {
        PolicyMode::ApproveRequired => "awaiting_approval",
        PolicyMode::Quarantine | PolicyMode::AuditOnly | PolicyMode::Warn => "quarantined",
    }
}

fn mode_is_strict(mode: PolicyMode) -> bool {
    matches!(mode, PolicyMode::Quarantine | PolicyMode::ApproveRequired)
}

/// The marker row an outcome was classified from (what `upload_edit` needs).
fn marker_of(o: &DriftOutcome) -> ManagedPathMarker {
    ManagedPathMarker {
        path: o.path.clone(),
        kind: o.kind.clone(),
        slug: o.slug.clone(),
        installation_id: None,
        source_sha256: o.expected_hash.clone(),
        migrated_at: String::new(),
    }
}

/// The backend report line for an uploaded (or held) skill edit; `None` for a
/// settling or retrying edit, which is reported once it resolves.
fn edit_report_item(
    o: &DriftOutcome,
    current_hash: String,
    edit: super::local_edits::EditOutcome,
    reason: &str,
) -> Option<DriftReportItem> {
    use super::local_edits::EditOutcome;
    let detail = match edit {
        EditOutcome::Stored {
            branch_state,
            version,
            conflict,
            update_available,
            scan_verdict,
            ..
        } => serde_json::json!({
            "path": o.path,
            "reason": reason,
            "branch_state": branch_state,
            "version": version,
            "conflict": conflict,
            "update_available": update_available,
            "scan_verdict": scan_verdict,
        }),
        EditOutcome::Held { reason: why } => {
            if why == "unchanged since it was held" {
                return None;
            }
            serde_json::json!({ "path": o.path, "reason": reason, "not_uploaded": why })
        }
        EditOutcome::Settling => {
            debug!(slug = %o.slug, "drift: skill edit still being typed; uploading on a later scan");
            return None;
        }
        EditOutcome::AlreadyUploaded => return None,
        EditOutcome::Failed { reason: why } => {
            // A tree that cannot be hashed (size cap), packed or secret-scanned
            // can never be uploaded: say so instead of looking clean.
            warn!(slug = %o.slug, why, "drift: skill edit cannot be uploaded; not tracked");
            serde_json::json!({ "path": o.path, "reason": reason, "not_uploaded": why })
        }
        EditOutcome::Retry { reason: why } => {
            debug!(slug = %o.slug, why, "drift: skill edit not uploaded yet; will retry");
            return None;
        }
    };
    Some(DriftReportItem {
        slug: o.slug.clone(),
        kind: o.kind.clone(),
        current_hash,
        expected_hash: o.expected_hash.clone(),
        action: "reported".to_string(),
        detail: Some(detail),
    })
}

#[derive(Debug, Default)]
pub struct CycleStats {
    pub scanned: usize,
    pub drifted: usize,
    pub deleted: usize,
}

// ── SSE resolution handler ────────────────────────────────────────────────────

/// Apply an admin-side resolution received via SSE.
///
/// `accept_local`     — bump marker's source_sha256 to the current on-disk hash.
/// `restore_canonical` — drop the file + marker; next snapshot will re-install.
/// `reject`           — no filesystem change.
///
/// `put_back`         — move the quarantined copy back and re-baseline it
///                      ([`super::put_back`]).
///
/// POSTs `/portal/managed-paths/drift/{id}/applied` so the admin queue reflects
/// the daemon's progress. The older resolutions ack even when the local step
/// failed; `put_back` acks only when the file is really back, because the ack
/// marks the row resolved.
pub async fn handle_drift_resolution(
    state: Arc<AppState>,
    registry_url: String,
    drift_id: String,
    slug: String,
    kind: String,
    resolution: String,
) -> Result<()> {
    handle_drift_resolution_for(
        state,
        registry_url,
        drift_id,
        slug,
        kind,
        resolution,
        DriftResolutionExtras::default(),
    )
    .await
}

/// The optional fields of a `put_back` event.
#[derive(Debug, Default, Clone)]
pub struct DriftResolutionExtras {
    /// The content IT approved (the drift row's `current_hash`).
    pub current_hash: Option<String>,
    /// The backend understands a failed ack (`{"ok": false, "reason": ...}`);
    /// an older one would mark the row applied, so a failure stays silent then.
    pub failure_ack: bool,
}

/// [`handle_drift_resolution`] with the optional event fields.
pub async fn handle_drift_resolution_for(
    state: Arc<AppState>,
    registry_url: String,
    drift_id: String,
    slug: String,
    kind: String,
    resolution: String,
    extras: DriftResolutionExtras,
) -> Result<()> {
    if reconciler_disabled() {
        return Ok(());
    }
    let result = match resolution.as_str() {
        "put_back" => {
            let (st, sl, kd) = (Arc::clone(&state), slug.clone(), kind.clone());
            let hash = extras.current_hash.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                super::put_back::put_back(&st, &sl, &kd, hash.as_deref())
            })
            .await
            .context("drift: put_back task failed")?;
            return match outcome {
                Ok(()) => {
                    send_ack(
                        &state,
                        &registry_url,
                        &drift_id,
                        Some(serde_json::json!({"ok": true})),
                    )
                    .await;
                    Ok(())
                }
                Err(e) => {
                    // The row must not be marked applied. A backend that knows
                    // failed acks keeps it open and shows the reason; any other
                    // stays silent, so the row stays open too.
                    // A refusal was logged once where it was decided; anything
                    // else is logged by the caller.
                    if extras.failure_ack {
                        let body = serde_json::json!({
                            "ok": false,
                            "reason": super::put_back::failure_reason(&e),
                            "code": super::put_back::failure_code(&e),
                        });
                        send_ack(&state, &registry_url, &drift_id, Some(body)).await;
                    }
                    Err(e)
                }
            };
        }
        "accept_local" => {
            let (st, sl, kd) = (Arc::clone(&state), slug.clone(), kind.clone());
            let hash = extras.current_hash.clone();
            let outcome =
                tokio::task::spawn_blocking(move || accept_local(&st, &sl, &kd, hash.as_deref()))
                    .await
                    .context("drift: accept_local task failed")?;
            if let Err(e) = &outcome {
                if e.downcast_ref::<super::put_back::PutBackRefused>()
                    .is_some()
                {
                    // Not applied: no success ack. A backend that knows failed
                    // acks keeps the row open and shows the reason.
                    if extras.failure_ack {
                        let body = serde_json::json!({
                            "ok": false,
                            "reason": super::put_back::failure_reason(e),
                            "code": super::put_back::failure_code(e),
                        });
                        send_ack(&state, &registry_url, &drift_id, Some(body)).await;
                    }
                    return outcome;
                }
            }
            outcome
        }
        "restore_canonical" => restore_canonical(&state, &slug, &kind),
        "reject" => Ok(()),
        other => {
            warn!(resolution = %other, "drift: unknown resolution — treating as no-op");
            Ok(())
        }
    };

    // A computer with no entry of that name has nothing to apply: quiet, and no
    // ack (its "done" must not close a row another computer still has to answer).
    if let Err(e) = &result {
        if e.downcast_ref::<NoMarker>().is_some() {
            debug!(slug = %slug, kind = %kind, "drift: resolution for an entry this computer does not have; ignored");
            return Ok(());
        }
        warn!(slug = %slug, error = %e, "drift: resolution apply failed; ack-ing anyway so admin queue progresses");
    }

    // Ack the apply regardless: the row stays in 'applied' status and the
    // admin can re-investigate if the filesystem step failed.
    send_ack(&state, &registry_url, &drift_id, None).await;
    result
}

/// POST the ack for `drift_id`. A body is sent only for `put_back`.
async fn send_ack(state: &Arc<AppState>, registry_url: &str, drift_id: &str, body: Option<Value>) {
    let Ok(client) = scenery_core::http::shared_async_client() else {
        return;
    };
    let token = {
        let reg = registry_url.to_string();
        let state_clone = Arc::clone(state);
        tokio::task::spawn_blocking(move || {
            load_all_tokens(&state_clone)
                .ok()
                .and_then(|rows| {
                    rows.into_iter()
                        .find(|r| r.registry_url == reg)
                        .map(|r| r.access_token)
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    };
    if token.is_empty() {
        return;
    }
    let url = format!("{registry_url}/portal/managed-paths/drift/{drift_id}/applied");
    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(15))
        .bearer_auth(token);
    if let Some(id) = load_device_id(state) {
        req = req.header("X-Device-ID", id);
    }
    if let Some(b) = body {
        req = req.guarded_json("drift ack", &b);
    }
    match req.send_tracked().await {
        Ok(resp) if !resp.status().is_success() => {
            warn!(status = %resp.status(), drift_id, "drift: the backend did not accept the ack");
        }
        Ok(_) => {}
        Err(e) => warn!(error = %e, "drift: failed to ack applied to backend"),
    }
}

/// `approved_hash` is what IT looked at (the event's `current_hash`). When it is
/// given and the item no longer matches it, the person edited again after the
/// review and the newer edit is not accepted. An event without it (an older
/// backend) is accepted as before: there is nothing to compare.
fn accept_local(
    state: &AppState,
    slug: &str,
    kind: &str,
    approved_hash: Option<&str>,
) -> Result<()> {
    let marker =
        find_marker_by_slug_kind(state, slug, kind)?.ok_or_else(|| no_marker(slug, kind))?;
    refuse_free_mode(state, slug, kind, &marker, "accept_local")?;
    let current = match current_hash_for(&marker)? {
        Some(h) => h,
        None => {
            return Err(anyhow::anyhow!(
                "drift: cannot accept local for missing file ({slug})"
            ))
        }
    };
    // An MCP entry's review is identified by the salted digest in the report; an
    // event without one cannot be checked, so it is not accepted blind.
    if kind == "mcp" && approved_hash.map_or(true, str::is_empty) {
        warn!(
            slug,
            "drift: accept_local of an mcp entry without a reviewed hash refused"
        );
        return Err(anyhow::Error::new(super::put_back::PutBackRefused(
            "This item could not be checked against what you reviewed. Review it again."
                .to_string(),
            super::put_back::FailureCode::NotCheckable,
        )));
    }
    if let Some(want) = approved_hash.filter(|h| !h.is_empty()) {
        let matches = match kind {
            "mcp" => device_bound_hash(state, &current) == want,
            _ => report_hash(kind, Path::new(&marker.path)).as_deref() == Some(want),
        };
        if !matches {
            warn!(
                slug,
                kind, "drift: accept_local refused: edited again after the review"
            );
            return Err(anyhow::Error::new(super::put_back::PutBackRefused(
                "The item was edited again after you reviewed it. Review the new version."
                    .to_string(),
                super::put_back::FailureCode::EditedAgain,
            )));
        }
    }
    let conn = Connection::open(state.db_path.as_std_path())?;
    let key = super::marker::marker_key(&conn, &marker.path)?;
    conn.execute(
        "UPDATE managed_path_markers SET source_sha256 = ?1 WHERE path = ?2",
        rusqlite::params![current, key],
    )?;
    if kind == "skill" {
        // The whole-tree baseline moves with it, or the next scan would see the
        // same edit again.
        if let Ok(s) = scenery_core::skill_tree::survey(Path::new(&marker.path)) {
            let _ = super::marker::set_tree_baseline(&conn, &marker.path, &s.tree_hash, &current);
        }
    }
    info!(slug, "drift: accepted local edit as new canonical");
    Ok(())
}

fn restore_canonical(state: &AppState, slug: &str, kind: &str) -> Result<()> {
    let marker =
        find_marker_by_slug_kind(state, slug, kind)?.ok_or_else(|| no_marker(slug, kind))?;
    refuse_free_mode(state, slug, kind, &marker, "restore_canonical")?;
    // The user's own skill is never discarded on an admin's say-so: its
    // "canonical" version is whatever the owner last wrote, and replacing it
    // with the registry copy would throw their work away.
    if kind == "skill" {
        let conn = Connection::open(state.db_path.as_std_path())?;
        let prov = super::marker::marker_provenance(&conn, &marker.path);
        let id = super::local_edits::registry_id_for(state, &marker, &prov);
        if prov.is_auto_managed()
            || super::local_edits::authorship(&conn, &id, &prov)
                == super::local_edits::Authorship::Own
        {
            anyhow::bail!(
                "drift: refusing restore_canonical for {slug}: it is the user's own \
                 (auto-managed) skill; their edits are not discarded"
            );
        }
    }
    // The directory being discarded may hold the user's edits (that is what
    // "drifted" means). Back it up through the restore journal first; if the
    // backup fails, nothing is removed.
    if matches!(marker.kind.as_str(), "skill" | "plugin") {
        back_up_before_restore(state, &marker)?;
    }
    // Drop the file and the marker. The next desired-state snapshot from the
    // backend will trigger a fresh install via the F2 pusher.
    remove_path_for(&marker)?;
    drop_marker(state, &marker.path)?;
    if kind == "mcp" {
        // The approved entry goes back at once: nothing else is coming for an
        // entry that is still installed (the desired state did not change).
        reinstall_approved_mcp(state, &marker);
    }
    if kind == "skill" {
        // "Restore canonical" of a branch discards it: the reinstall is a plain
        // registry version again.
        if let Ok(conn) = Connection::open(state.db_path.as_std_path()) {
            let prov = Provenance::default();
            let id = super::local_edits::registry_id_for(state, &marker, &prov);
            super::local_edits::reset_branch(&conn, &id, None);
        }
    }
    info!(
        slug,
        "drift: restored canonical (removed local; awaiting re-install via snapshot)"
    );
    Ok(())
}

/// Put the entry Scenery installed for `marker.slug` back into the client
/// config after a restore removed the edited one. Nothing to do when this
/// computer has no installed server of that name (the entry was the person's
/// own).
fn reinstall_approved_mcp(state: &AppState, marker: &ManagedPathMarker) {
    let rows = match state.list_mcp_installs() {
        Ok(r) => r,
        Err(e) => {
            warn!(slug = %marker.slug, error = %e, "drift: could not read installed MCP servers to restore the entry");
            return;
        }
    };
    let Some(row) = rows
        .iter()
        .find(|r| crate::mcp_server_slug(&r.mcp_server_name) == marker.slug)
    else {
        return;
    };
    let pusher = super::ManagedPathsPusher::new(state);
    if let Err(e) = pusher.push_mcp(
        &marker.slug,
        Some(&row.installation_id),
        row.gateway_url.is_some(),
    ) {
        warn!(slug = %marker.slug, error = %e, "drift: could not put the approved MCP entry back");
    }
}

/// A drift resolution never touches a free-mode skill (marker origin
/// `local_managed`): free mode owns its tree and its row until the hand-over.
/// Refused like an own skill: logged, and the resolution is still acked.
fn refuse_free_mode(
    state: &AppState,
    slug: &str,
    kind: &str,
    marker: &ManagedPathMarker,
    resolution: &str,
) -> Result<()> {
    if kind != "skill" {
        return Ok(());
    }
    let conn = Connection::open(state.db_path.as_std_path())?;
    if super::marker::marker_provenance(&conn, &marker.path).is_local_managed() {
        anyhow::bail!(
            "drift: refusing {resolution} for {slug}: it is managed in free mode; \
             Scenery syncs it shortly"
        );
    }
    Ok(())
}

/// Copy the skill/plugin directory a `restore_canonical` is about to delete
/// into `restore-backups/<unique ts>/drift/<slug>` and journal it. The entry is
/// `source = managed`: uninstall must not put a drifted edit back, but the
/// copy stays on disk and the journal says where it is.
fn back_up_before_restore(state: &AppState, marker: &ManagedPathMarker) -> Result<()> {
    use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};

    let dir = PathBuf::from(&marker.path);
    // Same guard `remove_path_for` applies; checked first so no pointless
    // backup of Anthropic-native content is taken.
    ownership::ensure_not_native(&dir)?;
    if fs::symlink_metadata(&dir).is_err() {
        return Ok(()); // already gone: nothing to lose
    }
    let src = camino::Utf8Path::from_path(&dir)
        .ok_or_else(|| anyhow::anyhow!("drift: path is not valid UTF-8: {}", dir.display()))?;
    let journal = RestoreJournal::for_state(state);
    let backup = journal
        .backup_tree_unique("drift", &marker.slug, src)
        .with_context(|| {
            format!(
                "drift: refusing to remove {} — could not back it up first",
                dir.display()
            )
        })?;
    journal
        .append(
            JournalEntry::new(
                JournalOp::FileDelete,
                JournalSource::Managed,
                dir.to_string_lossy().to_string(),
            )
            .with_slug(&marker.slug)
            .with_backup_path(backup.to_string())
            .with_detail(serde_json::json!({
                "reason": "drift_restore_canonical",
                "kind": marker.kind,
            })),
        )
        .context("drift: failed to journal the pre-restore backup")?;
    info!(slug = %marker.slug, backup = %backup, "drift: backed up local copy before restore_canonical");
    Ok(())
}

// ── Classification ────────────────────────────────────────────────────────────

fn classify(state: &AppState, conn: &Connection, marker: &ManagedPathMarker) -> DriftOutcome {
    if marker.kind == "skill" {
        return classify_skill(state, conn, marker);
    }
    let outcome_status;
    let current_hash = match current_hash_for(marker) {
        Ok(Some(h)) => {
            outcome_status = if h == marker.source_sha256 {
                DriftStatus::Clean
            } else {
                DriftStatus::Drifted
            };
            Some(h)
        }
        Ok(None) => {
            outcome_status = DriftStatus::Deleted;
            None
        }
        Err(e) => {
            warn!(slug = %marker.slug, error = %e, "drift: classify failed; treating as clean");
            outcome_status = DriftStatus::Clean;
            None
        }
    };
    DriftOutcome {
        slug: marker.slug.clone(),
        kind: marker.kind.clone(),
        path: marker.path.clone(),
        expected_hash: marker.source_sha256.clone(),
        current_hash,
        status: outcome_status,
    }
}

/// Skill drift by the whole-tree hash (see the module docs).
fn classify_skill(state: &AppState, conn: &Connection, marker: &ManagedPathMarker) -> DriftOutcome {
    use super::marker::{marker_provenance, set_tree_baseline, HASH_VERSION_TREE};
    let dir = PathBuf::from(&marker.path);
    let mk = |status, current: Option<String>| DriftOutcome {
        slug: marker.slug.clone(),
        kind: marker.kind.clone(),
        path: marker.path.clone(),
        expected_hash: marker.source_sha256.clone(),
        current_hash: current,
        status,
    };
    if !dir.join("SKILL.md").exists() {
        return mk(DriftStatus::Deleted, None);
    }
    let prov = marker_provenance(conn, &marker.path);
    let edited = |current: Option<String>| {
        let id = super::local_edits::registry_id_for(state, marker, &prov);
        match super::local_edits::authorship(conn, &id, &prov) {
            super::local_edits::Authorship::Own => mk(DriftStatus::EditedOwn, current),
            super::local_edits::Authorship::Catalog => mk(DriftStatus::EditedCatalog, current),
        }
    };
    let tree = match scenery_core::skill_tree_cache::survey_cached(&dir) {
        Ok(s) => s.tree_hash,
        Err(e) => {
            // Not clean: a tree that cannot be hashed (size cap) cannot be
            // verified. It goes through the edit path, which reports it as not
            // tracked instead of showing it as Clean.
            warn!(slug = %marker.slug, error = %e, "drift: could not hash the skill tree; reporting it as edited");
            return edited(None);
        }
    };
    // Same value `report_hash` gives for a skill.
    match (prov.hash_version, prov.tree_hash.as_deref()) {
        (Some(v), Some(baseline)) if v >= HASH_VERSION_TREE => {
            if tree == baseline {
                mk(DriftStatus::Clean, Some(tree))
            } else {
                edited(Some(tree))
            }
        }
        _ => {
            // A v1 marker: only SKILL.md was compared. Re-baseline it once, but
            // only if SKILL.md is still what was recorded; otherwise it is an edit.
            let md_sha = current_hash_for(marker).ok().flatten();
            if md_sha.as_deref() == Some(marker.source_sha256.as_str()) {
                if let Err(e) = set_tree_baseline(conn, &marker.path, &tree, &marker.source_sha256)
                {
                    warn!(slug = %marker.slug, error = %e, "drift: could not re-baseline a v1 marker");
                }
                mk(DriftStatus::Clean, Some(tree))
            } else {
                edited(Some(tree))
            }
        }
    }
}

/// The hash of a skill or plugin folder as the drift report carries it, and so
/// as IT's decision (`put_back`, `accept_local`) names it: a skill by its
/// whole-tree hash, a plugin by its manifest hash. The report builder, put_back
/// and accept_local all call this one function.
pub(crate) fn report_hash(kind: &str, dir: &Path) -> Option<String> {
    if kind == "skill" {
        return scenery_core::skill_tree_cache::survey_cached(dir)
            .ok()
            .map(|s| s.tree_hash);
    }
    let marker = ManagedPathMarker {
        path: dir.to_string_lossy().to_string(),
        kind: kind.to_string(),
        slug: String::new(),
        installation_id: None,
        source_sha256: String::new(),
        migrated_at: String::new(),
    };
    current_hash_for(&marker).ok().flatten()
}

/// Recompute the canonical hash for the file backing this marker.
/// Returns `Ok(None)` when the file is gone — that's a DELETED outcome.
pub fn current_hash_for(marker: &ManagedPathMarker) -> Result<Option<String>> {
    match marker.kind.as_str() {
        "skill" => {
            let skill_md = PathBuf::from(&marker.path).join("SKILL.md");
            if !skill_md.exists() {
                return Ok(None);
            }
            let hash = scenery_core::skill_tree_cache::sha256_file_cached(&skill_md).with_context(
                || format!("drift: failed to read skill at {}", skill_md.display()),
            )?;
            Ok(Some(hash))
        }
        "plugin" => {
            let manifest = PathBuf::from(&marker.path)
                .join(".claude-plugin")
                .join("plugin.json");
            if !manifest.exists() {
                return Ok(None);
            }
            let bytes = fs::read(&manifest).with_context(|| {
                format!(
                    "drift: failed to read plugin manifest at {}",
                    manifest.display()
                )
            })?;
            Ok(Some(hex_sha256(&bytes)))
        }
        "mcp" => {
            // marker.path is virtual: `<claude_json>:<slug>`. Pull the entry out
            // of the JSON object and hash its serialised form. We re-serialise
            // exactly how F2's pusher did so hashes stay comparable.
            let (json_path, slug) = split_mcp_path(&marker.path)?;
            if !json_path.exists() {
                return Ok(None);
            }
            let bytes = fs::read(&json_path)
                .with_context(|| format!("drift: failed to read {}", json_path.display()))?;
            let root: Value = serde_json::from_slice(&bytes)
                .with_context(|| format!("drift: malformed JSON at {}", json_path.display()))?;
            let entry = root.get("mcpServers").and_then(|s| s.get(&slug));
            match entry {
                None => Ok(None),
                Some(v) => Ok(Some(hex_sha256(v.to_string().as_bytes()))),
            }
        }
        other => {
            warn!(kind = %other, "drift: unknown marker kind — treating as clean");
            Ok(None)
        }
    }
}

fn split_mcp_path(path: &str) -> Result<(PathBuf, String)> {
    // Virtual path is "<absolute claude json path>:<slug>". The last colon is
    // the separator (paths on Unix can't contain colons in the segments F2
    // writes — claude.json is in $HOME).
    let idx = path
        .rfind(':')
        .ok_or_else(|| anyhow::anyhow!("drift: malformed mcp path: {path}"))?;
    let (json_str, slug_part) = path.split_at(idx);
    let slug = slug_part.trim_start_matches(':').to_string();
    Ok((PathBuf::from(json_str), slug))
}

fn remove_path_for(marker: &ManagedPathMarker) -> Result<()> {
    match marker.kind.as_str() {
        "skill" | "plugin" => {
            let dir = PathBuf::from(&marker.path);
            // Defense-in-depth: never delete Anthropic-native content, even if a
            // stale marker row points at it.
            ownership::ensure_not_native(&dir)?;
            if dir.exists() {
                fs_retry::remove_dir_all(&dir)
                    .with_context(|| format!("drift: failed to remove {}", dir.display()))?;
            }
            Ok(())
        }
        "mcp" => {
            let (json_path, slug) = split_mcp_path(&marker.path)?;
            // Never remove our own aggregator entry via drift.
            if ownership::is_scenery_mcp_key(&slug) {
                anyhow::bail!("drift: refusing to remove the scenery aggregator entry");
            }
            if !json_path.exists() {
                return Ok(());
            }
            let bytes = fs::read(&json_path)?;
            let mut root: Value = serde_json::from_slice(&bytes)?;
            if let Some(Value::Object(map)) = root.get_mut("mcpServers") {
                map.remove(&slug);
            }
            atomic_file::write_atomic(&json_path, &serde_json::to_vec_pretty(&root)?, Some(0o600))?;
            Ok(())
        }
        _ => Ok(()),
    }
}

// ── Link integrity ────────────────────────────────────────────────────────────

/// Verify Claude Code's link for `slug` still points at the canonical dir.
///
/// Content hashing alone cannot see a *link* being replaced — the canonical
/// file at `~/.agents/skills/<slug>` never changes, so a `Clean` classify()
/// result says nothing about what Claude Code is actually reading from
/// `~/.claude/skills/<slug>`. This is the complementary check.
///
/// `expected_hash` is canonical's already-known `SKILL.md` hash — the caller
/// only reaches this function from the `DriftStatus::Clean` arm of
/// `run_cycle`, where `outcome.expected_hash` (computed by `current_hash_for`)
/// is guaranteed to be canonical's current hash. Passing it in avoids
/// rehashing canonical here.
///
/// Three states at the Claude path are all "intact":
/// 1. A link resolving to canonical.
/// 2. Absent — a surfacing failure the pusher heals on the next reconcile,
///    not tampering.
/// 3. A **real directory** whose surveyed tree hashes like canonical's
///    (`skill_tree::survey`, the hash drift and uploads use; accepted: it
///    leaves out dot-directories, `node_modules`, noise, secret-named files
///    such as `.env` and the sidecar, so an edit only there is not drift
///    here, though `links::link_dir` still sees it and backs it up) — the
///    legitimate `LinkMode::Copy` steady state where no link can be made.
///    `link_dir` deliberately leaves this alone rather than converting it on
///    every run (see `links::link_dir`), so drift must recognise it as
///    healthy too, or every cycle would report false `link_replaced` drift.
///
/// Cost: this runs on every clean skill every scan cycle. A link costs what
/// it always did (`is_symlink`, then `points_at`), with no tree work. A copy
/// costs `SKILL.md`'s memoised hash (one `stat` when unchanged), then
/// `skill_tree_cache::survey_cached` of the copy and of canonical: each a
/// metadata-only stamp walk, with the content read and hashed only when the
/// stamp changed. Canonical is also stamped by `classify` in the same cycle.
/// So N unchanged copies cost 3N stamp walks per cycle (2N more than links), held
/// in the daemon's process-wide tree cache (`skill_tree_cache::global`,
/// at most 1024 folders).
///
/// Only a real directory whose tree differs from canonical's (or cannot be
/// read) returns `false`, reported as `link_replaced`; drift never replaces
/// it. The next `push_skill` (every push and every daemon start) replaces it
/// through `links::link_dir_recorded`, which backs up anything that is not
/// exactly the copy it last wrote (full-tree hash record), so an edit to a
/// copy is never lost, and an unedited copy replaced after a canonical
/// update takes no backup slot.
pub fn check_link_integrity(slug: &str, expected_hash: &str) -> Result<bool> {
    let (Some(canonical_root), Some(link_root)) = (
        super::paths::agents_skills_dir(),
        super::paths::claude_skills_link_dir(),
    ) else {
        return Ok(true);
    };

    let canonical = canonical_root.join(slug);
    let link = link_root.join(slug);

    if link.is_symlink() {
        return super::links::link_is_intact(&canonical, &link);
    }

    if !link.exists() {
        return Ok(true);
    }

    // A real directory sits where Claude Code expects a link. Canonical is
    // DB-verified (the caller only gets here from the Clean arm). The
    // `.scenery-managed.json` sidecar is not consulted: any skill author can
    // ship one. First the cheap check: a different `SKILL.md` is a
    // difference without walking anything.
    match scenery_core::skill_tree_cache::sha256_file_cached(&link.join("SKILL.md")) {
        Ok(h) if h == expected_hash => {}
        _ => return Ok(false),
    }
    let canonical_tree = scenery_core::skill_tree_cache::survey_cached(&canonical)
        .with_context(|| format!("drift: could not hash the skill tree of {slug}"))?;
    // "Cannot prove they match" is never "they match".
    Ok(scenery_core::skill_tree_cache::survey_cached(&link)
        .is_ok_and(|copy| copy.tree_hash == canonical_tree.tree_hash))
}

// ── Quarantine ────────────────────────────────────────────────────────────────

#[cfg(test)]
fn quarantine_item(outcome: &DriftOutcome) -> Result<PathBuf> {
    quarantine_item_in(outcome, None)
}

/// A move aside that left the folder where it is because it holds a special
/// entry (an online-only file and the like) that cannot be moved whole, or
/// because one copy of it was already made and it could not be removed:
/// nothing was copied or deleted this time. `newly` says whether this is a
/// change of state, so the caller reports it once.
#[derive(Debug)]
pub(crate) struct HeldInPlace {
    pub why: String,
    pub newly: bool,
}

impl std::fmt::Display for HeldInPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for HeldInPlace {}

/// The move aside, its failures logged once per change of state: a hold
/// already reported is a debug line.
fn warn_move_aside_failed(slug: &str, e: &anyhow::Error) {
    match e.downcast_ref::<HeldInPlace>() {
        Some(h) if !h.newly => {
            debug!(slug, why = %h.why, "drift: the held item is still where it was");
        }
        _ => warn!(slug, error = %e, "drift: move aside failed; downgrading to reported"),
    }
}

/// [`quarantine_item`]; with `db`, a folder that cannot be moved whole is
/// recorded ([`super::reparse_hold`]) so a later pass neither copies it again
/// nor reports it again.
fn quarantine_item_in(
    outcome: &DriftOutcome,
    ctx: Option<(&Path, &RestoreJournal)>,
) -> Result<PathBuf> {
    let home = scenery_core::home::home_dir()
        .ok_or_else(|| anyhow::anyhow!("drift: HOME not resolvable"))?;
    let mut ts = scenery_core::timefmt::stamp_compact(scenery_core::timefmt::now());
    let qroot = home.join(".claude").join(".scenery-quarantine");
    // The stamp has one-second resolution: a second move of the same file in
    // that second gets its own folder instead of colliding with the first.
    if fs::symlink_metadata(qroot.join(&ts).join(&outcome.kind).join(&outcome.slug)).is_ok() {
        ts = format!("{ts}-{}", scenery_core::safe_copy::unique_token());
    }
    let dest_root = qroot.join(ts).join(&outcome.kind);
    fs::create_dir_all(&dest_root).with_context(|| {
        format!(
            "drift: failed to create quarantine root {}",
            dest_root.display()
        )
    })?;

    match outcome.kind.as_str() {
        "skill" | "plugin" => {
            let src = PathBuf::from(&outcome.path);
            // Defense-in-depth: never move/delete Anthropic-native content.
            ownership::ensure_not_native(&src)?;
            if !src.exists() {
                return Ok(dest_root);
            }
            let dest = dest_root.join(&outcome.slug);
            let drop_root = || {
                let _ = fs_retry::remove_dir(&dest_root);
                if let Some(ts) = dest_root.parent() {
                    let _ = fs_retry::remove_dir(ts);
                }
            };
            // A folder that holds a special entry, or one recorded earlier,
            // is settled first: moved whole into `reparse-held/` (its
            // journal entry is its backup), removed (copied earlier), or
            // left as it is, quietly.
            if let Some((db, journal)) = ctx {
                match super::reparse_hold::pass(&super::reparse_hold::Mover {
                    db,
                    journal,
                    slug: &outcome.slug,
                    src: &src,
                    source: JournalSource::Adopted,
                    extra: serde_json::json!({ "found_by": "drift", "kind": outcome.kind }),
                    who: "drift",
                }) {
                    super::reparse_hold::Pass::Normal => {}
                    super::reparse_hold::Pass::Gone => {
                        drop_root();
                        return Ok(dest_root);
                    }
                    super::reparse_hold::Pass::Moved(d) | super::reparse_hold::Pass::Removed(d) => {
                        drop_root();
                        return Ok(d);
                    }
                    super::reparse_hold::Pass::Stays { why, newly } => {
                        drop_root();
                        return Err(anyhow::Error::new(HeldInPlace { why, newly }));
                    }
                }
            } else if let Some(why) = super::reparse_hold::held_reason(&src) {
                drop_root();
                return Err(anyhow::Error::new(HeldInPlace { why, newly: true }));
            }
            // Try rename first (the folder moves whole, links inside as
            // links); fall back to copy+delete on cross-FS.
            let db = ctx.map(|(db, _)| db);
            let renamed = super::reparse_hold::rename(&src, &dest);
            if renamed.is_ok() {
                return Ok(dest);
            }
            let rename_err = renamed.err().map(|e| e.to_string()).unwrap_or_default();
            // A special entry that appeared meanwhile: never copied (that
            // would open it), never deleted.
            if let Some(why) = super::reparse_hold::held_reason(&src) {
                drop_root();
                let why = format!("{why}; it could not be moved whole ({rename_err})");
                let newly = db.map_or(true, |db| {
                    super::reparse_hold::note(
                        db,
                        &src,
                        &super::reparse_hold::Hold::held(&why).at(&src, &outcome.slug),
                    )
                });
                return Err(anyhow::Error::new(HeldInPlace { why, newly }));
            }
            if let Err(e) = copy_dir_recursive(&src, &dest) {
                drop_root();
                return Err(e);
            }
            if let Err(e) = super::reparse_hold::remove_entry(&src) {
                // The copy is whole; the source stays. Recorded, so the next
                // pass makes no second copy.
                let why = format!(
                    "drift: moved a copy aside but could not remove {}: {e}",
                    src.display()
                );
                let newly = db.map_or(true, |db| {
                    super::reparse_hold::note(
                        db,
                        &src,
                        &super::reparse_hold::Hold::copied(&why, &dest, &src)
                            .at(&src, &outcome.slug),
                    )
                });
                return Err(anyhow::Error::new(HeldInPlace { why, newly }));
            }
            Ok(dest)
        }
        "mcp" => {
            let (json_path, slug) = split_mcp_path(&outcome.path)?;
            if ownership::is_scenery_mcp_key(&slug) {
                anyhow::bail!("drift: refusing to quarantine the scenery aggregator entry");
            }
            if !json_path.exists() {
                return Ok(dest_root);
            }
            let bytes = fs::read(&json_path)?;
            let mut root: Value = serde_json::from_slice(&bytes)?;
            // Snapshot the entry into the quarantine dir before mutating.
            let entry = root
                .get("mcpServers")
                .and_then(|s| s.get(&slug))
                .cloned()
                .unwrap_or(Value::Null);
            // The snapshot carries the entry's env secrets and headers.
            let dest = dest_root.join(format!("{slug}.json"));
            atomic_file::write_atomic(&dest, &serde_json::to_vec_pretty(&entry)?, Some(0o600))?;
            // Remove the entry from claude.json.
            if let Some(Value::Object(map)) = root.get_mut("mcpServers") {
                map.remove(&slug);
            }
            atomic_file::write_atomic(&json_path, &serde_json::to_vec_pretty(&root)?, Some(0o600))?;
            Ok(dest)
        }
        _ => Ok(dest_root),
    }
}

/// [`quarantine_item`] plus the record `put_back` needs to find the copy again.
fn quarantine_and_record(state: &AppState, outcome: &DriftOutcome) -> Result<PathBuf> {
    let journal = RestoreJournal::for_state(state);
    let dest = quarantine_item_in(outcome, Some((state.db_path.as_std_path(), &journal)))?;
    super::put_back::record_origin(
        state,
        &outcome.kind,
        &outcome.slug,
        &outcome.path,
        &outcome.current_hash.clone().unwrap_or_default(),
        &dest,
    );
    Ok(dest)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    scenery_core::safe_copy::copy_tree(src, dst).map(|_| ())
}

#[cfg(test)]
#[path = "drift_held_tests.rs"]
mod held_tests;

#[cfg(test)]
pub(super) fn quarantine_and_record_for_tests(
    state: &AppState,
    outcome: &DriftOutcome,
) -> Result<PathBuf> {
    quarantine_and_record(state, outcome)
}

#[cfg(test)]
pub(super) fn classify_for_tests(
    state: &AppState,
    conn: &Connection,
    marker: &ManagedPathMarker,
) -> DriftOutcome {
    classify(state, conn, marker)
}

#[cfg(test)]
pub(super) fn list_markers_for_tests(conn: &Connection) -> Vec<ManagedPathMarker> {
    list_markers(conn).unwrap_or_default()
}

// ── DB helpers ────────────────────────────────────────────────────────────────

fn list_markers(conn: &Connection) -> Result<Vec<ManagedPathMarker>> {
    let mut stmt = conn.prepare(
        "SELECT path, kind, slug, installation_id, source_sha256, migrated_at FROM managed_path_markers"
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ManagedPathMarker {
                path: row.get(0)?,
                kind: row.get(1)?,
                slug: row.get(2)?,
                installation_id: row.get(3)?,
                source_sha256: row.get(4)?,
                migrated_at: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Not an error worth a warning: a decision for a computer that has no such
/// entry (the server sends it to the computer that reported it, but an older
/// one may send it to all) is a quiet no-op.
#[derive(Debug)]
struct NoMarker(String);

impl std::fmt::Display for NoMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoMarker {}

fn no_marker(slug: &str, kind: &str) -> anyhow::Error {
    anyhow::Error::new(NoMarker(format!(
        "drift: no marker for slug={slug} kind={kind}"
    )))
}

fn find_marker_by_slug_kind(
    state: &AppState,
    slug: &str,
    kind: &str,
) -> Result<Option<ManagedPathMarker>> {
    let conn = Connection::open(state.db_path.as_std_path())?;
    let mut stmt = conn.prepare(
        "SELECT path, kind, slug, installation_id, source_sha256, migrated_at \
         FROM managed_path_markers WHERE slug = ?1 AND kind = ?2 LIMIT 1",
    )?;
    let result = stmt
        .query_row(rusqlite::params![slug, kind], |row| {
            Ok(ManagedPathMarker {
                path: row.get(0)?,
                kind: row.get(1)?,
                slug: row.get(2)?,
                installation_id: row.get(3)?,
                source_sha256: row.get(4)?,
                migrated_at: row.get(5)?,
            })
        })
        .ok();
    Ok(result)
}

/// An MCP entry's hash digests the raw entry, env secrets included, so a
/// short secret could be brute-forced from it: the raw hash stays on the
/// device. What IT reviews is identified by a salted digest instead (the salt is
/// random, kept in this device's state and never sent), which the device can
/// compare when the decision comes back and nobody else can reverse.
fn scrub_report_hashes(state: &AppState, mut events: Vec<DriftReportItem>) -> Vec<DriftReportItem> {
    for e in events.iter_mut().filter(|e| e.kind == "mcp") {
        e.current_hash = if e.current_hash.is_empty() {
            String::new()
        } else {
            device_bound_hash(state, &e.current_hash)
        };
        e.expected_hash.clear();
    }
    events
}

const MCP_HASH_SALT_KEY: &str = "drift_mcp_hash_salt";

/// `sha256(device salt | raw hash)`; the salt is created on first use.
pub(crate) fn device_bound_hash(state: &AppState, raw: &str) -> String {
    let salt = match state.get_sync_state(MCP_HASH_SALT_KEY) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => {
            let fresh = format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            );
            let _ = state.set_sync_state(MCP_HASH_SALT_KEY, &fresh);
            fresh
        }
    };
    hex_sha256(format!("{salt}|{raw}").as_bytes())
}

/// Settle interrupted `sync choose --use` swaps ([`super::sync_use::recover`]).
pub(crate) fn settle_sync_use(state: &AppState) {
    let Some(home) = scenery_core::home::home_dir() else {
        return;
    };
    for note in super::sync_use::recover(state.root_dir.as_std_path(), &home) {
        info!(note, "sync use: settled an interrupted swap");
    }
    super::put_back::settle_interrupted(state);
}

/// A skill that looks deleted is only reported as deleted when that still
/// holds under the lock `remove_skill` takes: otherwise a scan can land between
/// its directory removal and its row removal and report a teardown as a user
/// deletion. Under the lock the marker row is either still there with the
/// directory gone (a real deletion) or already gone (a finished teardown).
pub(crate) fn deletion_confirmed(state: &AppState, outcome: &DriftOutcome) -> bool {
    if outcome.kind != "skill" {
        return true;
    }
    // Never block: this runs on the daemon's runtime thread and a teardown
    // (possibly in the CLI process) can hold the lock for a while. A busy
    // lock means a removal is in flight, so the report is deferred.
    let _guard = match super::marker::try_lock_skill_removal(state.db_path.as_std_path()) {
        Ok(Some(g)) => g,
        Ok(None) => {
            debug!(slug = %outcome.slug, "drift: a skill removal is in flight; deferring the deleted report");
            return false;
        }
        Err(e) => {
            warn!(slug = %outcome.slug, error = %e, "drift: could not take the skill-removal lock; deferring the deleted report");
            return false;
        }
    };
    let Ok(conn) = Connection::open(state.db_path.as_std_path()) else {
        return false;
    };
    let row_present: bool = super::marker::marker_key(&conn, &outcome.path)
        .and_then(|key| {
            conn.query_row(
                "SELECT 1 FROM managed_path_markers WHERE path = ?1",
                rusqlite::params![key],
                |_| Ok(true),
            )
        })
        .unwrap_or(false);
    let confirmed = row_present && !Path::new(&outcome.path).join("SKILL.md").exists();
    if confirmed && outcome.kind == "skill" {
        // A free-mode skill handed over to sync that the user deleted: its
        // free-mode record becomes `removed` (backups kept), still under the
        // lock, so the name behaves like any deleted own skill. If that save
        // fails the deletion is not confirmed: the marker row stays and the
        // next cycle retries, so the row is never left `synced` with no
        // marker. The write waits briefly (it runs on the runtime thread);
        // the checks above keep the connection's default timeout.
        if conn.busy_timeout(NOTE_DELETED_BUSY_TIMEOUT).is_err() {
            return false;
        }
        return super::local::note_deleted_synced(
            &conn,
            state.root_dir.as_std_path(),
            &outcome.slug,
            Path::new(&outcome.path),
        );
    }
    confirmed
}

/// How long the free-mode record write of a confirmed deletion waits for a
/// busy `state.db` before the next cycle retries it.
const NOTE_DELETED_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

fn drop_marker(state: &AppState, path: &str) -> Result<()> {
    let conn = Connection::open(state.db_path.as_std_path())?;
    let key = super::marker::marker_key(&conn, path)?;
    conn.execute(
        "DELETE FROM managed_path_markers WHERE path = ?1",
        rusqlite::params![key],
    )?;
    Ok(())
}

fn read_policy_mode(state: &AppState) -> PolicyMode {
    match state.get_sync_state("managed_paths_mode") {
        Ok(Some(s)) => PolicyMode::from_str_or_default(&s),
        _ => PolicyMode::AuditOnly,
    }
}

fn load_device_id(state: &AppState) -> Option<String> {
    state.get_sync_state("device_id").ok().flatten()
}

fn reconciler_disabled() -> bool {
    std::env::var_os(ENV_DISABLE).is_some()
}

pub(super) fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "drift_tests.rs"]
mod drift_tests;

/// Windows: the drift report is sent masked and guarded (a signed-in state:
/// token in a temp data dir, keychain disabled).
#[cfg(all(test, windows))]
mod windows_upload_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn drift_report_is_sent_masked_on_windows() {
        let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
            scenery_core::mask_context::MaskContext {
                homes: vec![r"C:\Users\alice".to_string()],
                user_names: vec!["alice".to_string()],
                host_names: vec!["DESKTOP-7Q2".to_string()],
            },
        );
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        let dir = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let sent = Arc::new(std::sync::Mutex::new(String::new()));
        let sink = Arc::clone(&sent);
        let mut server = mockito::Server::new_async().await;
        let m = server
            .mock("POST", mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body_from_request(move |req| {
                let raw = req.body().map(|b| b.clone()).unwrap_or_default();
                *sink.lock().unwrap() = String::from_utf8_lossy(&raw).into_owned();
                b"{}".to_vec()
            })
            .expect(1)
            .create_async()
            .await;
        scenery_core::auth::save_tokens(&state, &server.url(), "tok", "ref").unwrap();
        let scanner = DriftScanner::new(Arc::clone(&state), server.url()).unwrap();
        assert_eq!(scanner.access_token().await, "tok", "the test is signed in");
        let item = DriftReportItem {
            slug: "pdf".to_string(),
            kind: "skill".to_string(),
            current_hash: "a".to_string(),
            expected_hash: "b".to_string(),
            action: "modified".to_string(),
            detail: Some(serde_json::json!({"path": r"C:\Users\alice\.agents\skills\pdf"})),
        };
        scanner.report(vec![item]).await.unwrap();
        m.assert_async().await;
        let body = sent.lock().unwrap().clone();
        assert!(body.contains("~/.agents/skills/pdf"), "{body}");
        assert!(!body.to_lowercase().contains("alice"), "{body}");
    }
}
