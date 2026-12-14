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
//! | approve_required   | `awaiting_approval`         | `deleted`      |
//!
//! Quarantine moves the drifted file/dir to
//! `~/.claude/.scenery-quarantine/<ISO8601>/<kind>/<slug>/` and drops the
//! marker so the next desired-state snapshot triggers a fresh install from the
//! registry.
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
//!   the work is not lost), then today's path (quarantine / awaiting approval).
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
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::state::AppState;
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
        let http_client = scenery_core::http::async_client_builder()
            .timeout(Duration::from_secs(15))
            .build()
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
                                let action = match mode {
                                    PolicyMode::AuditOnly
                                    | PolicyMode::Warn
                                    | PolicyMode::Quarantine => "reported",
                                    PolicyMode::ApproveRequired => "awaiting_approval",
                                };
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
                        if mode == PolicyMode::Quarantine && quarantine_now {
                            warn!(slug = %outcome.slug, why, "drift: quarantining an edit that was never uploaded");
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
                    let action = match mode {
                        PolicyMode::Quarantine if !quarantine_now => {
                            debug!(slug = %outcome.slug, "drift: edit not uploaded yet; quarantine waits for the next scan");
                            "reported"
                        }
                        PolicyMode::Quarantine => match quarantine_item(&outcome) {
                            Ok(quarantined_to) => {
                                drop_marker(&self.state, &outcome.path).ok();
                                info!(
                                    slug = %outcome.slug,
                                    dest = %quarantined_to.display(),
                                    branch_uploaded,
                                    "drift: quarantined an edited catalog skill (strict mode)"
                                );
                                "quarantined"
                            }
                            Err(e) => {
                                warn!(slug = %outcome.slug, error = %e, "drift: quarantine failed; downgrading to reported");
                                "reported"
                            }
                        },
                        _ => "awaiting_approval",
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
                    let action = match mode {
                        PolicyMode::AuditOnly | PolicyMode::Warn => "reported",
                        PolicyMode::Quarantine => match quarantine_item(&outcome) {
                            Ok(quarantined_to) => {
                                drop_marker(&self.state, &outcome.path).ok();
                                info!(
                                    slug = %outcome.slug,
                                    kind = %outcome.kind,
                                    dest = %quarantined_to.display(),
                                    "drift: quarantined drifted item"
                                );
                                "quarantined"
                            }
                            Err(e) => {
                                warn!(
                                    slug = %outcome.slug,
                                    error = %e,
                                    "drift: quarantine failed; downgrading to reported"
                                );
                                "reported"
                            }
                        },
                        PolicyMode::ApproveRequired => "awaiting_approval",
                    };
                    to_report.push(DriftReportItem {
                        slug: outcome.slug,
                        kind: outcome.kind,
                        current_hash,
                        expected_hash: outcome.expected_hash,
                        action: action.to_string(),
                        detail: Some(serde_json::json!({"path": outcome.path})),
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
        let mut out = Vec::with_capacity(markers.len());
        for marker in markers {
            // Anthropic's official marketplace is never governed: a stale row
            // pointing into it is neither scanned nor reported (the startup
            // cleanup removes it).
            if matches!(marker.kind.as_str(), "skill" | "plugin")
                && ownership::is_anthropic_native_path(std::path::Path::new(&marker.path))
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
        let mut events = scrub_report_hashes(events);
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
        let resp = self
            .http_client
            .post(&url)
            .bearer_auth(token)
            .json(&body)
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
/// Always POSTs `/portal/managed-paths/drift/{id}/applied` so the admin queue
/// reflects the daemon's progress.
pub async fn handle_drift_resolution(
    state: Arc<AppState>,
    registry_url: String,
    drift_id: String,
    slug: String,
    kind: String,
    resolution: String,
) -> Result<()> {
    if reconciler_disabled() {
        return Ok(());
    }
    let client = scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .context("drift: failed to build HTTP client for resolution")?;

    let result = match resolution.as_str() {
        "accept_local" => accept_local(&state, &slug, &kind),
        "restore_canonical" => restore_canonical(&state, &slug, &kind),
        "reject" => Ok(()),
        other => {
            warn!(resolution = %other, "drift: unknown resolution — treating as no-op");
            Ok(())
        }
    };

    if let Err(e) = &result {
        warn!(slug = %slug, error = %e, "drift: resolution apply failed; ack-ing anyway so admin queue progresses");
    }

    // Ack the apply regardless — the row stays in 'applied' status and the
    // admin can re-investigate if the filesystem step failed.
    let token = {
        let reg = registry_url.clone();
        let state_clone = Arc::clone(&state);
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
    let url = format!(
        "{}/portal/managed-paths/drift/{}/applied",
        registry_url, drift_id
    );
    if !token.is_empty() {
        let resp = client.post(&url).bearer_auth(token).send_tracked().await;
        if let Err(e) = resp {
            warn!(error = %e, "drift: failed to ack applied to backend");
        }
    }
    result
}

fn accept_local(state: &AppState, slug: &str, kind: &str) -> Result<()> {
    let marker = find_marker_by_slug_kind(state, slug, kind)?
        .ok_or_else(|| anyhow::anyhow!("drift: no marker for slug={slug} kind={kind}"))?;
    refuse_free_mode(state, slug, kind, &marker, "accept_local")?;
    let current = match current_hash_for(&marker)? {
        Some(h) => h,
        None => {
            return Err(anyhow::anyhow!(
                "drift: cannot accept local for missing file ({slug})"
            ))
        }
    };
    let conn = Connection::open(state.db_path.as_std_path())?;
    conn.execute(
        "UPDATE managed_path_markers SET source_sha256 = ?1 WHERE path = ?2",
        rusqlite::params![current, marker.path],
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
    let marker = find_marker_by_slug_kind(state, slug, kind)?
        .ok_or_else(|| anyhow::anyhow!("drift: no marker for slug={slug} kind={kind}"))?;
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
    let survey = match scenery_core::skill_tree_cache::survey_cached(&dir) {
        Ok(s) => s,
        Err(e) => {
            // Not clean: a tree that cannot be hashed (size cap) cannot be
            // verified. It goes through the edit path, which reports it as not
            // tracked instead of showing it as Clean.
            warn!(slug = %marker.slug, error = %e, "drift: could not hash the skill tree; reporting it as edited");
            return edited(None);
        }
    };
    let tree = survey.tree_hash;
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
                fs::remove_dir_all(&dir)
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
/// 1. A symlink resolving to canonical.
/// 2. Absent — a surfacing failure the pusher heals on the next reconcile,
///    not tampering.
/// 3. A **real directory** whose `SKILL.md` hash matches the DB-verified
///    `expected_hash` — the legitimate `LinkMode::Copy` steady state on
///    hosts where a symlink could not be created (Windows without Developer
///    Mode). `link_dir` deliberately leaves this alone rather than
///    converting it on every run (see `links::link_dir`), so drift must
///    recognise it as healthy too, or every cycle would report false
///    `link_replaced` drift on a perfectly good install.
///
///    This runs on every clean skill every scan cycle (300s by default), so
///    it deliberately hashes only `SKILL.md` rather than doing a full
///    recursive tree compare (`links::dirs_identical`) — the latter is
///    O(entire tree) on both sides and cannot early-exit when the trees are
///    identical, which is the permanent steady state on a copy-mode host.
///    This matches the granularity `current_hash_for` already uses
///    everywhere else in drift detection: it too hashes only `SKILL.md`, so
///    a copy that diverges *only* in some other file (e.g. a bundled
///    reference doc) reads as intact here, same as it would for canonical.
///
/// Only a real directory whose `SKILL.md` diverges from canonical's returns
/// `false` — that is the actual tamper signal:
/// something outside Scenery is serving content to Claude Code under a
/// managed slug.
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
    // DB-verified (the caller only gets here from the Clean arm: row at its
    // exact path, hash matching), so a copy is ours iff its SKILL.md hashes
    // to that same value. Match `current_hash_for`'s single-file
    // granularity rather than a full recursive tree compare. The
    // `.scenery-managed.json` sidecar is not consulted: any skill author can
    // ship one.
    if let Ok(bytes) = fs::read(link.join("SKILL.md")) {
        if hex_sha256(&bytes) == expected_hash {
            return Ok(true);
        }
    }

    Ok(false)
}

// ── Quarantine ────────────────────────────────────────────────────────────────

fn quarantine_item(outcome: &DriftOutcome) -> Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("drift: HOME not resolvable"))?;
    let ts = scenery_core::timefmt::stamp_compact(scenery_core::timefmt::now());
    let dest_root = home
        .join(".claude")
        .join(".scenery-quarantine")
        .join(ts)
        .join(&outcome.kind);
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
            // Try rename first; fall back to copy+delete on cross-FS.
            if fs::rename(&src, &dest).is_err() {
                copy_dir_recursive(&src, &dest)?;
                fs::remove_dir_all(&src).ok();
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

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    scenery_core::safe_copy::copy_tree(src, dst).map(|_| ())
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
/// short secret could be brute-forced from it: it stays on the device.
fn scrub_report_hashes(mut events: Vec<DriftReportItem>) -> Vec<DriftReportItem> {
    for e in events.iter_mut().filter(|e| e.kind == "mcp") {
        e.current_hash.clear();
        e.expected_hash.clear();
    }
    events
}

/// Settle interrupted `sync choose --use` swaps ([`super::sync_use::recover`]).
pub(crate) fn settle_sync_use(state: &AppState) {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    for note in super::sync_use::recover(state.root_dir.as_std_path(), &home) {
        info!(note, "sync use: settled an interrupted swap");
    }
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
    let row_present: bool = conn
        .query_row(
            "SELECT 1 FROM managed_path_markers WHERE path = ?1",
            rusqlite::params![&outcome.path],
            |_| Ok(true),
        )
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
    conn.execute(
        "DELETE FROM managed_path_markers WHERE path = ?1",
        rusqlite::params![path],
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
