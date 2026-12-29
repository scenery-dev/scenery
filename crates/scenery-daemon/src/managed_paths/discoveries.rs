//! F-Tier2: Report-only discovery for non-canonical skill roots.
//!
//! Scans extra roots (`~/.agents/skills/`, `~/.pi/agent/skills/`, and any
//! paths in `SCENERY_EXTRA_SKILL_ROOTS`) for skills that are NOT already
//! verifiably managed (exact path + hash in `managed_path_markers`; F13).
//! Found items are POSTed to the backend in a single batch so the portal can
//! present them to the user for optional adoption.
//!
//! **This module is REPORT-ONLY.** It never writes markers, never moves files,
//! and never takes any local action. If the POST fails the daemon continues
//! without error.
//!
//! # MCP discoveries (runner task R2)
//!
//! Runner task R1 (`super::mcp_discovery`) built a read-only scanner for
//! shadow MCP servers configured in AI clients outside Scenery governance,
//! but stopped short of reporting them — this module is where that happens.
//! [`run_once`] now calls both scans — [`collect_discoveries`] for skills and
//! [`mcp_discovery::collect_mcp_discoveries`] for MCP entries, merged via
//! [`collect_all_discoveries`] — and POSTs the combined result in one
//! [`DiscoveriesBody`] batch to the same `/portal/managed-paths/discoveries`
//! endpoint, using the same interval/kick/debounce machinery skills already
//! use. Each [`super::mcp_discovery::McpDiscoveryItem`] is mapped onto
//! [`DiscoveryItem`] via [`mcp_item_to_discovery_item`]: its already-
//! allowlisted, already-`~`-masked `detail`/`source_path` (see
//! `mcp_discovery`'s privacy doc) are carried across verbatim — nothing here
//! re-adds raw args, commands, URLs, or env values.
//!
//! This is additive-only against the backend as it stands today
//! (`portal_managed_paths_discoveries.py`): `DiscoveryItem.detail` is already
//! `dict[str, Any] | None = None`, and `managed_path_discoveries.kind`'s
//! CHECK constraint already allows `'skill' | 'plugin' | 'mcp'` — an older or
//! unmodified backend accepts a `kind="mcp"` item in the same batch as
//! `kind="skill"` items today (verified by reading
//! `backend/app/routers/portal_managed_paths_discoveries.py` and
//! `backend/app/models/managed_path_discovery.py`, both read-only from this
//! repo); `upload_discoveries` processes each item in the batch
//! independently, so one item's `kind` can never cause the whole batch (or a
//! sibling skill item) to be rejected.
//!
//! ## Killswitch
//!
//! Setting `SCENERY_DISABLE_FILESYSTEM_RECONCILER=1` makes `run_once` a
//! no-op.
//!
//! ## Cadence
//!
//! Runs periodically (default 300 s). Override with
//! `SCENERY_DISCOVERIES_INTERVAL_SECS`. The killswitch is checked inside
//! `run_once` on every tick, so the loop itself need not duplicate the check.

use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::upload_guard::GuardedJsonExt;
use scenery_core::{auth::load_all_tokens, state::AppState};
use scenery_mcp::setup::ClientConfig;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::Notify, time::interval};
use tracing::{debug, info, warn};

use super::foreign::{self, ClassifyContext, Treatment};
use super::marker::{db_ownership_in, drop_legacy_row, DbOwnership, MarkerIndex};
use super::mcp_discovery;

const ENV_DISABLE: &str = "SCENERY_DISABLE_FILESYSTEM_RECONCILER";
const ENV_EXTRA_ROOTS: &str = "SCENERY_EXTRA_SKILL_ROOTS";
const ENV_INTERVAL: &str = "SCENERY_DISCOVERIES_INTERVAL_SECS";
const DEFAULT_INTERVAL_SECS: u64 = 300;

/// Minimum elapsed time between kick-triggered scans. A kick that arrives
/// within this window of the previous scan is silently dropped so that rapid
/// client reconnects don't trigger a burst of scans.
const KICK_DEBOUNCE: Duration = Duration::from_secs(10);

// ── Public types ──────────────────────────────────────────────────────────────

/// One discovered item that may be reported to the backend.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryItem {
    pub kind: String,
    pub slug: String,
    pub source_path: String,
    pub canonical_hash: String,
    /// Kind-specific metadata. `None` for ordinary skill items;
    /// `{"suspicious": true, "suspicious_reason": ...}` for a skill that
    /// claims to be Scenery-managed but fails the DB check (see
    /// [`collect_discoveries`]); `Some(...)` for `kind="mcp"` items, holding
    /// the JSON-serialized, already-allowlisted
    /// [`super::mcp_discovery::McpDiscoveryDetail`] — see
    /// [`mcp_item_to_discovery_item`]. The backend's `DiscoveryItem` schema
    /// already accepts an optional `detail` object and its `kind` check
    /// constraint already allows `'mcp'`, so this is additive on both ends
    /// (see the module-level MCP-wiring doc below).
    pub detail: Option<serde_json::Value>,
    /// What the local classifier decided and measured. Never serialized: the
    /// backend only sees its `detail` projection (`treatment`, `tracked_reason`,
    /// `hold_reason`, `suspicious`). Directive processing re-reads it.
    #[serde(skip)]
    pub local: Option<LocalSkillInfo>,
}

/// Local classification of a discovered skill (skills only).
#[derive(Debug, Clone)]
pub struct LocalSkillInfo {
    pub treatment: Treatment,
    /// Whole-tree hash at scan time (see `scenery_core::skill_tree`).
    pub tree_hash: String,
    pub recently_modified: bool,
}

/// Top-level reporter: wraps state + registry URL. Cheaply clonable via `Arc`.
pub struct DiscoveriesScanner {
    state: Arc<AppState>,
    registry_url: String,
    kick: Arc<Notify>,
    /// An explicit "scan now" (`sync/kick`): never debounced.
    forced: Option<Arc<Notify>>,
    /// Built once: building a client per tick re-parsed the TLS root store.
    http_client: Option<reqwest::Client>,
}

impl DiscoveriesScanner {
    pub fn new(state: Arc<AppState>, registry_url: String, kick: Arc<Notify>) -> Self {
        Self {
            state,
            registry_url,
            kick,
            forced: None,
            http_client: build_http_client(),
        }
    }

    /// Also scan whenever `forced` is notified (the Mac app's Sync now). Unlike
    /// the shim-`initialize` kick it is not debounced.
    pub fn with_forced_kick(mut self, forced: Arc<Notify>) -> Self {
        self.forced = Some(forced);
        self
    }

    /// Run discovery once. Delegates to the free function.
    pub async fn run_once(&self) -> Result<usize> {
        match &self.http_client {
            Some(c) => run_once_with(Arc::clone(&self.state), self.registry_url.clone(), c).await,
            None => run_once(Arc::clone(&self.state), self.registry_url.clone()).await,
        }
    }

    /// Spawn the discoveries loop on the current tokio runtime.
    ///
    /// Wakes on two signals:
    /// - A periodic ticker (default 300 s, override via
    ///   `SCENERY_DISCOVERIES_INTERVAL_SECS`). Ticker fires always trigger a
    ///   scan.
    /// - A `kick` notification (fired when the MCP shim's `initialize` handshake
    ///   succeeds). Kicks are debounced: if a kick arrives within `KICK_DEBOUNCE`
    ///   (10 s) of the previous scan it is silently dropped. This prevents a burst
    ///   of rapid reconnects from triggering multiple concurrent scans.
    ///
    /// The killswitch (`SCENERY_DISABLE_FILESYSTEM_RECONCILER`) is checked
    /// inside `run_once` on every iteration.
    pub fn spawn_loop(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        let kick = Arc::clone(&self.kick);
        let forced = self.forced.clone();
        tokio::spawn(async move {
            let secs = parse_interval_secs();
            info!(
                interval_secs = secs,
                "discoveries: periodic scanner spawned (kick-on-initialize enabled)"
            );
            let mut ticker = interval(Duration::from_secs(secs));
            let mut forced_gate =
                crate::socket_dispatch::ForcedGate::new(crate::socket_dispatch::FORCED_TICK_FLOOR);

            // Start far in the past so the first kick (or first tick) always runs.
            let mut last_scan_at = Instant::now()
                .checked_sub(Duration::from_secs(3600))
                .unwrap_or_else(Instant::now);

            loop {
                enum Trigger {
                    Tick,
                    Kick,
                    Forced,
                }

                let trigger = tokio::select! {
                    _ = ticker.tick() => Trigger::Tick,
                    _ = kick.notified() => Trigger::Kick,
                    _ = async {
                        match &forced {
                            Some(f) => f.notified().await,
                            None => std::future::pending().await,
                        }
                    } => Trigger::Forced,
                };

                // An explicit "scan now": at least the floor after the last one.
                if let (Trigger::Forced, Some(f)) = (&trigger, &forced) {
                    forced_gate.settle(f).await;
                }

                if should_skip_debounced_kick(
                    matches!(trigger, Trigger::Kick),
                    last_scan_at.elapsed(),
                ) {
                    debug!(
                        elapsed_ms = last_scan_at.elapsed().as_millis() as u64,
                        "discoveries: kick debounced — skipping scan"
                    );
                    continue;
                }

                last_scan_at = Instant::now();
                debug!("discoveries: starting scan");
                match self.run_once().await {
                    Ok(0) => debug!("discoveries: no new items found"),
                    Ok(n) => info!(
                        count = n,
                        "discoveries: reported new skill items to backend"
                    ),
                    Err(e) => warn!(error = %e, "discoveries: scan failed (non-fatal)"),
                }
                // Tell the Mac app if this tick changed what it shows.
                crate::notify::tick_finished(self.state.db_path.as_std_path());
            }
        })
    }
}

// ── Debounce helper (pure, testable) ─────────────────────────────────────────

/// Return `true` when a kick-triggered scan should be skipped because the
/// previous scan ran too recently.
///
/// The ticker arm always returns `false` (never skipped). The kick arm returns
/// `true` only when `elapsed < KICK_DEBOUNCE`.
pub fn should_skip_debounced_kick(trigger_is_kick: bool, elapsed: Duration) -> bool {
    trigger_is_kick && elapsed < KICK_DEBOUNCE
}

// ── Free-function entry point (testable) ──────────────────────────────────────

fn build_http_client() -> Option<reqwest::Client> {
    match scenery_core::http::shared_async_client() {
        Ok(c) => Some(c),
        Err(e) => {
            warn!(error = %e, "discoveries: failed to build HTTP client — skipping POST");
            None
        }
    }
}

/// Scan extra roots and every detected AI client, filter already-managed
/// slugs/entries, POST the merged batch (skills + MCP) when it changed.
///
/// Returns the count of items the backend saw for the FIRST time (0 when
/// nothing was uploaded, nothing was new, or the killswitch is active).
pub async fn run_once(state: Arc<AppState>, registry_url: String) -> Result<usize> {
    let Some(client) = build_http_client() else {
        return Ok(0);
    };
    run_once_with(state, registry_url, &client).await
}

/// [`run_once`] with a caller-owned (reused) HTTP client.
///
/// # Upload only on change
///
/// An unchanged machine used to re-upload its whole discovery set every tick
/// (and on every client connect). The upload is now skipped while the batch's
/// fingerprint ([`batch_fingerprint`]: every reported field, the local
/// verdicts, device, registry, signed-in user and runner version) equals the
/// last upload that left nothing to do ([`UploadMemo`], kept in `sync_state`
/// so a restart does not force a re-upload). It still happens:
/// - when anything in the batch changed (a skill added, edited, removed, or
///   settling out of its "recently modified" window; an MCP entry changed);
/// - after a failed or refused upload (no memo is written), every tick;
/// - while auto-manage has work left (an action taken, deferred, failed,
///   capped or refused: see [`super::auto_manage::TickSummary::settled`]);
/// - when a failed auto-manage attempt's backoff expires;
/// - at least every [`refresh_secs`] (default 1 h): the org's auto-manage
///   toggles are not pushed to runners, they arrive as directives on the next
///   upload, so this bounds how late a toggle takes effect on a quiet machine.
pub async fn run_once_with(
    state: Arc<AppState>,
    registry_url: String,
    http_client: &reqwest::Client,
) -> Result<usize> {
    if reconciler_disabled() {
        debug!("discoveries: SCENERY_DISABLE_FILESYSTEM_RECONCILER set — skipping");
        return Ok(0);
    }
    // A daemon that was never signed in uploads nothing and converts nothing.
    if super::never_paired(&state) {
        debug!("discoveries: never paired — skipping");
        return Ok(0);
    }
    // First sign-in setup (built-in skill, migration) finishes first.
    let _setup_done = super::setup_gate().read().await;
    // An own skill the user turned off whose install IT removed, with the
    // teardown cut short: finish it (the server does not resend the event).
    {
        let st = Arc::clone(&state);
        let _ = tokio::task::spawn_blocking(move || {
            super::drift::settle_sync_use(&st);
            super::local::complete_removals_of_turned_off(&st);
            // A held stray replaced by Scenery's link: released every tick,
            // also one with nothing new to report.
            super::auto_manage::release_relinked_collisions(&st);
        })
        .await;
    }
    // Free-mode skills become the user's own private skills (a no-op with no
    // free-mode data). Runs even when nothing new is discovered. With no
    // cached policy yet (first tick after sign-in) it waits for this tick's
    // POST, which caches the policy; see below.
    let handed_over_early = state.cached_auto_manage_policy().is_some();
    if handed_over_early {
        super::local::run_handover_tick(&state, &registry_url).await;
    }

    // The daemon runs on a current-thread Tokio executor (see the
    // spawn_blocking discipline doc at the top of `lib.rs`) — any blocking
    // call here stalls every concurrent shim connection. `extra_roots()` +
    // `detect_ai_clients()` (per-client `Path::exists()` checks) +
    // `collect_all_discoveries` (skill-dir walks, MCP config file reads in
    // JSON/JSONC/TOML, SHA-256 hashing, and `managed_path_markers` SQLite
    // lookups via `rusqlite`) are all synchronous I/O, so the whole
    // collection step is wrapped in `spawn_blocking`, the same way the
    // registry sync loop wraps `run_sync_tick`.
    let items = {
        let state_for_scan = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            // Tracked skills: converge them with the revocation state first
            // (neutralize what is revoked, restore what no longer is, and
            // re-neutralize one an installer recreated).
            super::tracked::reconcile(&state_for_scan);
            let roots = extra_roots();
            let clients = scenery_mcp::setup::detect_ai_clients();
            let mut items = collect_all_discoveries(&roots, &clients, &state_for_scan);
            if let Some(home) = scenery_core::home::home_dir() {
                let recorded = super::recorded_marketplaces(&state_for_scan.db_path);
                items.extend(installed_plugin_items(&home, recorded.as_ref()));
            }
            items
        })
        .await
        .unwrap_or_default()
    };

    // Nothing discoverable, no cached policy and a hand-over waiting (a Mac
    // whose only skills are the user's own free-mode ones): still POST, with
    // an empty batch, because the response carries the policy the hand-over
    // needs. Still one network call per tick; a tick with no hand-over work
    // makes none. If the POST cannot happen (no token) or fails, the
    // hand-over waits for a later tick.
    // SQLite work: off the async thread.
    let (items, need_policy) = {
        let st = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            let need = !handed_over_early && super::local::has_handover_work(&st);
            if !items.is_empty() || need {
                // Held skills are surfaced to the user whatever the backend says.
                super::auto_manage::note_local_holds(&st, &items);
            }
            (items, need)
        })
        .await
        .unwrap_or_default()
    };
    if items.is_empty() && !need_policy {
        debug!("discoveries: no new items found");
        return Ok(0);
    }

    // ONE token read per tick (the OS keychain is read once, not once per
    // skill); the same token serves the upload and every auto-manage call.
    let token = access_token_for(&state, &registry_url).await;
    if token.is_empty() {
        debug!("discoveries: no auth token — skipping POST (will try again next tick)");
        return Ok(0);
    }
    let device_id = state.get_sync_state("device_id").ok().flatten();
    let fingerprint = batch_fingerprint(
        &items,
        device_id.as_deref(),
        &registry_url,
        scenery_core::auth::decode_jwt_sub(&token).as_deref(),
    );
    let now = scenery_core::timefmt::now_unix();
    if !need_policy && !upload_due(&state, &fingerprint, now) {
        debug!(
            count = items.len(),
            "discoveries: unchanged since the last upload — not re-sent"
        );
        // The server's answers still move (IT reviews), so read them.
        if let Some(dev) = device_id.as_deref() {
            refresh_server_status(&state, &registry_url, http_client, &token, dev).await;
        }
        return Ok(0);
    }

    let Some(posted) = post_discoveries(
        &items,
        device_id.clone(),
        &registry_url,
        http_client,
        &token,
    )
    .await
    else {
        // Not memoised: the next tick uploads again.
        return Ok(0);
    };

    let ctx_device = device_id.clone();
    let token_for_status = token.clone();
    let settled = match device_id {
        Some(device_id) => {
            let ctx = super::auto_manage::TickCtx {
                state: Arc::clone(&state),
                registry_url: registry_url.clone(),
                token,
                device_id,
                classify: ClassifyContext::from_env(),
            };
            super::auto_manage::process_response(&ctx, posted.response, &items)
                .await
                .settled()
        }
        None => {
            debug!("discoveries: no device id — auto-manage skipped this tick");
            true
        }
    };
    // The POST has cached the policy: hand over now what the tick began
    // without it.
    if !handed_over_early {
        super::local::run_handover_tick(&state, &registry_url).await;
    }
    if let Some(dev) = ctx_device.as_deref() {
        refresh_server_status(&state, &registry_url, http_client, &token_for_status, dev).await;
    }
    if settled {
        let retry_at = super::auto_manage::earliest_failed_retry(&state);
        record_upload(&state, &fingerprint, now, retry_at);
    } else {
        // Work is left: upload again next tick for fresh directives.
        clear_upload_memo(&state);
    }

    Ok(posted.new_items)
}

/// Whether the last server-status read failed (so a run of failures logs one
/// warning, not one per tick).
static STATUS_READ_FAILING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Read the server's status for this device's discoveries into the cache. A
/// failure never fails the tick and leaves the cached rows as they were.
async fn refresh_server_status(
    state: &AppState,
    registry_url: &str,
    http_client: &reqwest::Client,
    token: &str,
    device_id: &str,
) {
    use std::sync::atomic::Ordering;
    match super::server_status::refresh(http_client, registry_url, token, state, device_id).await {
        Ok(n) => {
            STATUS_READ_FAILING.store(false, Ordering::Relaxed);
            debug!(rows = n, "discoveries: server status cached");
        }
        Err(e) => {
            if !STATUS_READ_FAILING.swap(true, Ordering::Relaxed) {
                warn!(error = %e, "discoveries: could not read the server's status — keeping the cached one");
            } else {
                debug!(error = %e, "discoveries: server status read failed again");
            }
        }
    }
}

// ── Upload memo (skip unchanged uploads) ─────────────────────────────────────

/// `sync_state` key holding the [`UploadMemo`] JSON.
pub const UPLOAD_MEMO_KEY: &str = scenery_core::state::DISCOVERIES_UPLOAD_MEMO_KEY;
const ENV_REFRESH: &str = "SCENERY_DISCOVERIES_REFRESH_SECS";
const DEFAULT_REFRESH_SECS: i64 = 3600;

/// The last upload that left nothing to do.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadMemo {
    pub fingerprint: String,
    pub uploaded_at: i64,
    /// When a failed auto-manage attempt's backoff ends (re-upload then).
    #[serde(default)]
    pub retry_at: Option<i64>,
}

/// How long an unchanged batch may go without being re-uploaded
/// (`SCENERY_DISCOVERIES_REFRESH_SECS`, default 3600).
pub fn refresh_secs() -> i64 {
    std::env::var(ENV_REFRESH)
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_REFRESH_SECS)
}

/// SHA-256 over everything that makes one upload differ from another: each
/// item's wire form, its local verdict (treatment, tree hash, "recently
/// modified"), the device, the registry, the signed-in user and the runner
/// version.
pub fn batch_fingerprint(
    items: &[DiscoveryItem],
    device_id: Option<&str>,
    registry_url: &str,
    user: Option<&str>,
) -> String {
    let mut h = Sha256::new();
    for part in [
        scenery_core::http::RUNNER_VERSION,
        registry_url,
        device_id.unwrap_or(""),
        user.unwrap_or(""),
    ] {
        h.update(part.as_bytes());
        h.update([0u8]);
    }
    // Per-item digests, sorted: directory listing order is not guaranteed
    // stable between scans and must not read as a change.
    let mut per_item: Vec<[u8; 32]> = items
        .iter()
        .map(|item| {
            let mut ih = Sha256::new();
            ih.update(serde_json::to_vec(item).unwrap_or_default());
            if let Some(l) = &item.local {
                ih.update(format!(
                    "{:?}|{}|{}",
                    l.treatment, l.tree_hash, l.recently_modified
                ));
            }
            ih.finalize().into()
        })
        .collect();
    per_item.sort_unstable();
    for d in &per_item {
        h.update(d);
    }
    hex::encode(h.finalize())
}

pub fn load_upload_memo(state: &AppState) -> Option<UploadMemo> {
    state
        .get_sync_state(UPLOAD_MEMO_KEY)
        .ok()
        .flatten()
        .and_then(|j| serde_json::from_str(&j).ok())
}

/// Must a batch with this fingerprint be uploaded at `now`?
pub fn upload_due(state: &AppState, fingerprint: &str, now: i64) -> bool {
    let Some(m) = load_upload_memo(state) else {
        return true;
    };
    m.fingerprint != fingerprint
        || now.saturating_sub(m.uploaded_at) >= refresh_secs()
        || now < m.uploaded_at
        || m.retry_at.is_some_and(|t| now >= t)
}

fn record_upload(state: &AppState, fingerprint: &str, now: i64, retry_at: Option<i64>) {
    let memo = UploadMemo {
        fingerprint: fingerprint.to_string(),
        uploaded_at: now,
        retry_at,
    };
    let json = serde_json::to_string(&memo).unwrap_or_default();
    if let Err(e) = state.set_sync_state(UPLOAD_MEMO_KEY, &json) {
        warn!(error = %e, "discoveries: could not record the upload (next tick re-sends)");
    }
}

/// Forget the last upload, so the next scan uploads whatever it finds. Called
/// when auto-manage has work left, and by anything that changes what the
/// backend would answer for the same batch.
pub fn clear_upload_memo(state: &AppState) {
    let _ = state.delete_sync_state(UPLOAD_MEMO_KEY);
}

// ── Root resolution ───────────────────────────────────────────────────────────

/// Build the list of extra roots to scan for *unmanaged* skills.
///
/// Always includes `~/.agents/skills/` (if it exists) — note this is now also
/// Scenery's own canonical write location, so the scan filters out
/// directories with a matching `managed_path_markers` row (path + hash).
///
/// Also always includes `~/.pi/agent/skills/` — Pi (the pi coding agent,
/// github.com/earendil-works/pi) already scans `~/.agents/skills/` natively
/// (per `packages/coding-agent/docs/skills.md`'s "Locations" section), so
/// governed skills reach it with no adapter work. It additionally has its
/// own user-level skill root that only Pi reads, so unmanaged skills placed
/// there directly (not via `~/.agents/skills/`) would otherwise never be
/// reported. `collect_discoveries` skips roots that don't exist, so this is
/// a no-op scan on machines without Pi installed.
///
/// Also includes `~/.claude/skills/` (real, unmarked directories only: see
/// [`is_client_link_root`]) and any paths from `SCENERY_EXTRA_SKILL_ROOTS`.
pub fn extra_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Some(home) = scenery_core::home::home_dir() {
        roots.push(home.join(".agents").join("skills"));
        roots.push(home.join(".pi").join("agent").join("skills"));
    }

    // Claude Code's own root: skills a user (or Claude) creates directly in
    // `~/.claude/skills` are real directories there. Scenery's links into the
    // same folder are skipped by `scan_root`'s real-dirs-only mode. Left out
    // when the folder is itself a link to another root (no double scan).
    if let Some(claude) = super::paths::claude_skills_link_dir() {
        let same_as_other = scenery_core::path_key::canonical(&claude)
            .ok()
            .is_some_and(|c| {
                roots.iter().any(|r| {
                    scenery_core::path_key::canonical(r)
                        .is_ok_and(|rc| scenery_core::path_key::same_place(&rc, &c))
                })
            });
        if !same_as_other {
            roots.push(claude);
        }
    }

    if let Ok(extra) = std::env::var(ENV_EXTRA_ROOTS) {
        for part in extra.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                roots.push(PathBuf::from(trimmed));
            }
        }
    }

    roots
}

// ── Scan ──────────────────────────────────────────────────────────────────────

/// Scan all `roots`, skip roots that do not exist, and return every skill that
/// is not *verifiably* Scenery-managed.
///
/// F13: "managed" means a `managed_path_markers` row of `kind='skill'` at this
/// exact canonical path whose hash matches the on-disk SKILL.md — never a
/// slug match, and never the `.scenery-managed.json` file (which any skill
/// author can ship). Items that look managed but fail that check are reported
/// with a `detail.suspicious_reason`:
///
/// - `"unverified_managed_marker"` — carries a marker file but has no row.
/// - `"managed_hash_mismatch"` — has a row, but its content does not match.
pub fn collect_discoveries(roots: &[PathBuf], state: &AppState) -> Vec<DiscoveryItem> {
    match Connection::open(&state.db_path) {
        Ok(conn) => collect_discoveries_in(&conn, roots),
        Err(e) => {
            warn!(error = %e, "discoveries: cannot open state DB — reporting nothing");
            Vec::new()
        }
    }
}

/// [`collect_discoveries`] over an already-open connection. The daemon passes
/// `state.db`; `scenery scan --once` passes an in-memory schema
/// ([`scenery_core::state::ephemeral_schema_connection`]), so no marker row
/// exists and nothing touches disk.
pub fn collect_discoveries_in(conn: &Connection, roots: &[PathBuf]) -> Vec<DiscoveryItem> {
    let mut items: Vec<DiscoveryItem> = Vec::new();

    // Built once per scan: looking each directory up row-by-row canonicalised
    // every marker row per skill (quadratic in the skill count).
    let mut markers = load_marker_index(conn);
    let free_mode = free_mode_skill_paths(conn);
    let classify_ctx = ClassifyContext::from_env().for_scan();
    // Canonical folders already scanned, for the link dedupe below.
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    // Each listed folder is resolved once for this scan's classification.
    let canon = scenery_core::path_key::PassCanonical::new();
    for root in roots {
        if !root.exists() {
            debug!(root = %root.display(), "discoveries: root does not exist — skipping");
            continue;
        }

        let link_root = is_client_link_root(root);
        match scan_root(root) {
            Ok(found) => {
                for mut item in found {
                    let path = Path::new(&item.source_path);
                    // A link in Claude Code's folder to a folder another root
                    // already reported (or skipped as Scenery's) is that
                    // folder: not a second item.
                    if link_root
                        && fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
                        && canon.canonical(path).is_some_and(|c| seen.contains(&c))
                    {
                        debug!(slug = %item.slug, "discoveries: link to a folder already scanned — skipping");
                        continue;
                    }
                    if let Some(c) = canon.canonical(path) {
                        seen.insert(c);
                    }
                    if is_free_mode_path(&free_mode, &canon, path) {
                        debug!(slug = %item.slug, "discoveries: free-mode skill — skipping");
                        continue;
                    }
                    // Scenery's own built-in skill is never discovered, whatever
                    // its content hash says (a modified copy is rewritten, not
                    // reported as suspicious).
                    if super::marker::is_builtin_path_in(conn, &markers, path) {
                        debug!(slug = %item.slug, "discoveries: built-in skill — skipping");
                        continue;
                    }
                    // A folder an IT removal had to leave in place (it holds
                    // an online-only file; its marker row is kept): Scenery's
                    // until it is moved, never the user's own new skill.
                    if super::reparse_hold::left_by_removal(conn, path) {
                        debug!(slug = %item.slug, "discoveries: folder left in place by a removal — skipping");
                        continue;
                    }
                    let reason = match db_ownership_in(conn, &markers, path) {
                        DbOwnership::Verified => {
                            debug!(slug = %item.slug, "discoveries: verified managed — skipping");
                            continue;
                        }
                        DbOwnership::EditedOwn => {
                            debug!(slug = %item.slug, "discoveries: auto-managed skill edited by its owner — not suspicious");
                            continue;
                        }
                        DbOwnership::EditedCatalog => {
                            debug!(slug = %item.slug, "discoveries: catalog skill edited locally — not suspicious");
                            continue;
                        }
                        DbOwnership::Legacy { row_path } => {
                            debug!(slug = %item.slug, "discoveries: legacy marker row proves nothing — dropping it and classifying normally");
                            drop_legacy_row(conn, &row_path, path, root);
                            markers = load_marker_index(conn);
                            None
                        }
                        DbOwnership::HashMismatch => Some("managed_hash_mismatch"),
                        DbOwnership::Untracked => scenery_mcp::ownership::is_scenery_managed(path)
                            .then_some("unverified_managed_marker"),
                    };
                    if let Some(reason) = reason {
                        warn!(
                            slug = %item.slug,
                            path = %item.source_path,
                            reason,
                            "discoveries: skill claims to be Scenery-managed but is not verifiable — reporting as suspicious"
                        );
                        item.detail = Some(serde_json::json!({
                            "suspicious": true,
                            "suspicious_reason": reason,
                            "treatment": "hold",
                            "hold_reason": "suspicious",
                        }));
                    }
                    // An unreadable `SKILL.md` is never handed to the
                    // classifier (it parses the manifest): held as it is.
                    let mut cls = if scanned_unreadable(&item) {
                        foreign::Classification {
                            treatment: Treatment::Hold(HOLD_UNREADABLE.into()),
                            tree_hash: scenery_core::skill_tree::survey(path)
                                .map(|s| s.tree_hash)
                                .unwrap_or_default(),
                            recently_modified: false,
                        }
                    } else {
                        foreign::classify_skill(path, &item.slug, &classify_ctx)
                    };
                    if reason.is_some() {
                        // `suspicious` implies hold: never uploaded or converted.
                        cls.treatment = Treatment::Hold("suspicious".into());
                    } else {
                        item.detail = cls.treatment.detail();
                    }
                    item.local = Some(LocalSkillInfo {
                        treatment: cls.treatment,
                        tree_hash: cls.tree_hash,
                        recently_modified: cls.recently_modified,
                    });
                    items.push(item);
                }
            }
            Err(e) => {
                warn!(root = %root.display(), error = %e, "discoveries: scan failed — skipping root");
            }
        }
    }

    // Two non-canonical sources for one slug would race to convert into the
    // same canonical folder: hold both (case-folded, NFC).
    let keyed: Vec<(String, PathBuf)> = items
        .iter()
        .map(|i| (i.slug.clone(), PathBuf::from(&i.source_path)))
        .collect();
    for idx in foreign::duplicate_non_canonical(&keyed, classify_ctx.canonical_root.as_deref()) {
        let item = &mut items[idx];
        if let Some(local) = item.local.as_mut() {
            if !matches!(local.treatment, Treatment::Hold(_)) {
                local.treatment = Treatment::Hold("duplicate_slug".into());
                item.detail = local.treatment.detail();
            }
        }
    }

    hold_canonical_copies_that_differ(&mut items, classify_ctx.canonical_root.as_deref());

    items.extend(free_mode_tracked_items(conn));
    items
}

/// A stray copy held as `slug_collision` means a different skill of the same
/// name sits in the canonical root. When that canonical copy is also an
/// unmanaged item here (managed ones were skipped above), the user has two
/// competing versions and must choose: hold the canonical copy too, so neither
/// is converted or uploaded. Identical copies (same tree hash) are not a
/// conflict and keep the canonical copy's own treatment.
fn hold_canonical_copies_that_differ(items: &mut [DiscoveryItem], canonical_root: Option<&Path>) {
    let Some(root) = canonical_root else {
        return;
    };
    let mut conflicted: Vec<usize> = Vec::new();
    for item in items.iter() {
        let Some(local) = item.local.as_ref() else {
            continue;
        };
        if item.kind != "skill" || local.treatment != Treatment::Hold("slug_collision".into()) {
            continue;
        }
        let folded = foreign::fold_slug(&item.slug);
        for (j, other) in items.iter().enumerate() {
            let Some(ol) = other.local.as_ref() else {
                continue;
            };
            let is_canonical = other.kind == "skill"
                && Path::new(&other.source_path).parent() == Some(root)
                && foreign::fold_slug(&other.slug) == folded;
            if is_canonical
                && !matches!(ol.treatment, Treatment::Hold(_))
                && ol.tree_hash != local.tree_hash
            {
                conflicted.push(j);
            }
        }
    }
    for j in conflicted {
        if let Some(local) = items[j].local.as_mut() {
            local.treatment = Treatment::Hold("slug_collision".into());
            items[j].detail = local.treatment.detail();
        }
    }
}

/// Free-mode skills the hand-over never takes, reported as tracked ("seen on
/// this device"): ones installed from a linked repository and ones turned
/// off. Read-only; the local verdict is `Track`, so nothing converts, uploads
/// or moves them (see `Treatment::is_report_only`). A skill with no readable
/// `SKILL.md` is left out.
fn free_mode_tracked_items(conn: &Connection) -> Vec<DiscoveryItem> {
    let data_root = conn
        .path()
        .filter(|p| !p.is_empty())
        .and_then(|p| Path::new(p).parent());
    let mut out = Vec::new();
    for skill in super::local::tracked_free_mode_skills(conn, data_root) {
        let Ok(hash) =
            scenery_core::skill_tree_cache::sha256_file_cached(&skill.path.join("SKILL.md"))
        else {
            continue;
        };
        let treatment = Treatment::Track(skill.reason.to_string());
        let mut detail = treatment.detail();
        if let (Some(serde_json::Value::Object(map)), Some((repo, commit))) =
            (detail.as_mut(), skill.source.as_ref())
        {
            map.insert("source_repo".into(), repo.clone().into());
            map.insert("source_commit".into(), commit.clone().into());
        }
        let tree_hash = scenery_core::skill_tree::survey(&skill.path)
            .map(|s| s.tree_hash)
            .unwrap_or_default();
        out.push(DiscoveryItem {
            kind: "skill".into(),
            slug: skill.slug,
            source_path: skill.path.to_string_lossy().into_owned(),
            canonical_hash: hash,
            detail,
            local: Some(LocalSkillInfo {
                treatment,
                tree_hash,
                recently_modified: false,
            }),
        });
    }
    out
}

/// The `~/.agents/skills/<slug>` path (raw and canonical) of every free-mode
/// skill: a `local_items` skill row in any state but `removed` and `synced`
/// (handed over: its `auto_managed` marker row keeps it out). Free mode owns
/// these even while no marker row says so (`enable` puts the tree back before
/// it writes the row). A row whose path is not exactly
/// `~/.agents/skills/<slug>` is ignored. A missing table or a failed query
/// gives an empty set.
fn free_mode_skill_paths(conn: &Connection) -> std::collections::HashSet<PathBuf> {
    let mut out = std::collections::HashSet::new();
    let Some(agents) = super::paths::agents_skills_dir() else {
        return out;
    };
    let rows: Vec<(String, Option<String>)> = conn
        .prepare(
            "SELECT slug, canonical_path FROM local_items \
             WHERE kind = 'skill' AND state NOT IN ('removed', 'synced')",
        )
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    for (slug, canonical) in rows {
        if scenery_core::safe_path::validate_single_component("skill name", &slug).is_err() {
            continue;
        }
        let expected = agents.join(&slug);
        if canonical.as_deref().map(Path::new) != Some(expected.as_path()) {
            continue;
        }
        if let Ok(c) = scenery_core::path_key::canonical(&expected) {
            out.insert(c);
        }
        out.insert(expected);
    }
    // Folders a repo-marketplace plugin record owns (a Codex command's skill
    // folder has no skill row, only a record entry; a `pending` plugin counts)
    // are the plugin's, never a skill to discover or adopt.
    if let Some(home) = agents.parent().and_then(Path::parent) {
        for (path, _) in super::local::market_owned_paths(conn, home) {
            if let Ok(c) = scenery_core::path_key::canonical(&path) {
                out.insert(c);
            }
            out.insert(path);
        }
    }
    out
}

/// Is `path` (or what it resolves to) one of [`free_mode_skill_paths`]?
fn is_free_mode_path(
    free_mode: &std::collections::HashSet<PathBuf>,
    canon: &scenery_core::path_key::PassCanonical,
    path: &Path,
) -> bool {
    !free_mode.is_empty()
        && (free_mode.contains(path)
            || canon
                .canonical(path)
                .is_some_and(|c| free_mode.contains(&c)))
}

/// The skill marker rows, indexed once per scan. A DB error yields an empty
/// index: every directory then reads as untracked (fail-open towards
/// reporting, never towards hiding), as a failed per-item lookup did.
pub(super) fn load_marker_index(conn: &Connection) -> MarkerIndex {
    MarkerIndex::for_scan(conn, "skill").unwrap_or_else(|e| {
        warn!(error = %e, "discoveries: marker lookup failed — treating skills as untracked");
        MarkerIndex::empty()
    })
}

/// Merge skill discoveries (scanned from `roots`, via [`collect_discoveries`])
/// with MCP discoveries (scanned from `clients`, via
/// [`mcp_discovery::collect_mcp_discoveries`]) into one batch.
///
/// Kept as a free function taking explicit `clients` (rather than calling
/// `scenery_mcp::setup::detect_ai_clients()` internally) so it's testable
/// with fixture [`ClientConfig`]s, the same way `collect_mcp_discoveries`
/// itself is — no need to redirect the process-global `$HOME`. Production
/// call sites ([`run_once`]) pass `detect_ai_clients()`'s real result.
pub fn collect_all_discoveries(
    roots: &[PathBuf],
    clients: &[ClientConfig],
    state: &AppState,
) -> Vec<DiscoveryItem> {
    let mut items = collect_discoveries(roots, state);
    items.extend(
        mcp_discovery::collect_mcp_discoveries(clients, state)
            .into_iter()
            .map(mcp_item_to_discovery_item),
    );
    items
}

/// Installed Claude Code plugins as report-only discovery items: one per
/// `<name>@<marketplace>` in `installed_plugins.json` (never one per cached
/// version folder), none for Anthropic's own marketplace. Read only and
/// cheap: no plugin tree is walked. The backend stores `kind="plugin"` rows
/// and returns no directive for them; the runner acts on none (directives
/// are matched against skill items only). A plugin from a marketplace that
/// `recorded` (the `market_marketplace` rows, `None` when `state.db` cannot
/// be read) names carries `tracked_reason = "linked_repo"`; the `scn-` name
/// alone claims nothing. `source_path` is a stable, `~`-maskable
/// key (it does not change when the plugin updates its version folder).
pub(crate) fn installed_plugin_items(
    home: &Path,
    recorded: Option<&std::collections::HashSet<String>>,
) -> Vec<DiscoveryItem> {
    let plugins = match super::inventory_plugins::claude_code_installed(home) {
        Ok(p) => p,
        Err(e) => {
            debug!(reason = %e, "discoveries: cannot read installed Claude Code plugins");
            return Vec::new();
        }
    };
    let mask = |s: &str| scenery_core::path_mask::mask_user_paths_in(s, Some(home));
    let list = mask(
        &home
            .join(".claude/plugins/installed_plugins.json")
            .to_string_lossy(),
    );
    plugins
        .into_iter()
        .filter(|p| !p.is_official())
        .map(|p| {
            let install = p
                .dir
                .as_deref()
                .map(|d| mask(&d.to_string_lossy()))
                .unwrap_or_default();
            let mut detail = serde_json::json!({
                "source": "claude-code",
                "client_name": "claude-code",
                "name": p.name,
                "install_path": install,
            });
            if let Some(m) = &p.marketplace {
                detail["marketplace"] = m.clone().into();
                if recorded.is_some_and(|r| r.contains(m)) {
                    detail["tracked_reason"] = "linked_repo".into();
                }
            }
            if let Some(e) = p.enabled {
                detail["enabled"] = e.into();
            }
            DiscoveryItem {
                kind: "plugin".into(),
                source_path: format!("{list}#{}", p.key),
                canonical_hash: hex::encode(Sha256::digest(install.as_bytes())),
                slug: p.key,
                detail: Some(detail),
                local: None,
            }
        })
        .collect()
}

/// Map an already-redacted [`mcp_discovery::McpDiscoveryItem`] onto the
/// generalized [`DiscoveryItem`] the batch POST uses. Carries `kind`, `slug`,
/// `source_path` (already `~`-masked), and `canonical_hash` across verbatim,
/// and JSON-serializes the already-allowlisted `detail` struct into
/// `DiscoveryItem.detail` — never re-derives anything from raw args/commands/
/// URLs/env here.
pub(crate) fn mcp_item_to_discovery_item(item: mcp_discovery::McpDiscoveryItem) -> DiscoveryItem {
    let detail = serde_json::to_value(&item.detail).ok();
    DiscoveryItem {
        kind: item.kind,
        slug: item.slug,
        source_path: item.source_path,
        canonical_hash: item.canonical_hash,
        detail,
        local: None,
    }
}

/// True for `~/.claude/skills`: the folder Scenery links managed skills into.
/// Nothing there is skipped on the strength of a marker file or a link: only
/// a `state.db` row hides a folder (the link to a Scenery-managed copy reads
/// as that copy), and a link to a folder another root already reported is
/// not reported twice.
pub(super) fn is_client_link_root(root: &Path) -> bool {
    super::paths::claude_skills_link_dir().is_some_and(|c| c == root)
}

/// Scan one root directory and return a `DiscoveryItem` per subdir containing
/// `SKILL.md`, symlinks followed (the item keeps the link path). Ownership is
/// decided by the caller from `state.db`, never here.
pub(super) fn scan_root(root: &Path) -> Result<Vec<DiscoveryItem>> {
    // Fail loudly on an unreadable root (the caller logs and moves on).
    fs::read_dir(root)
        .with_context(|| format!("discoveries: failed to read dir {}", root.display()))?;

    let mut items = Vec::new();

    // The inventory's enumeration: links followed, hidden entries (e.g. the
    // in-place conversion's `.<slug>.scenery-staging-*` siblings), dangling
    // links and loops skipped. No ownership decision here (F13): a
    // `.scenery-managed.json` file proves nothing, `collect_discoveries`
    // checks the DB row.
    for (path, _real, slug) in super::inventory::skill_dirs(root) {
        let skill_md = path.join("SKILL.md");

        // Memoised against the file's stamp: an unchanged SKILL.md is not
        // re-read and re-hashed every tick. Read bounded and without
        // blocking: a SKILL.md that is a FIFO, a device or oversize makes
        // this one skill held `unreadable` (reported, never hidden) and the
        // scan goes on.
        let (canonical_hash, detail) = match scenery_core::skill_tree_cache::sha256_file_cached(
            &skill_md,
        ) {
            Ok(h) => (h, None),
            Err(e) => {
                warn!(slug = %slug, error = %e, "discoveries: cannot read SKILL.md — holding it as unreadable");
                (
                    hex::encode(Sha256::digest(b"")),
                    Treatment::Hold(HOLD_UNREADABLE.into()).detail(),
                )
            }
        };
        // Kept absolute here: adopt/takeover, the pusher, the migrator and
        // `publish.rs` all act on this exact path locally. It is `~`-masked
        // only at the upload boundary (`masked_for_upload`, and the
        // auto-manage form field in `registry.rs`); the backend never opens it.
        let source_path = path.to_string_lossy().to_string();

        items.push(DiscoveryItem {
            kind: "skill".to_string(),
            slug,
            source_path,
            canonical_hash,
            detail,
            local: None,
        });
    }

    Ok(items)
}

/// The hold reason of a skill whose `SKILL.md` cannot be read.
const HOLD_UNREADABLE: &str = "unreadable";

/// Did [`scan_root`] find this item's `SKILL.md` unreadable?
fn scanned_unreadable(item: &DiscoveryItem) -> bool {
    item.detail
        .as_ref()
        .and_then(|d| d.get("hold_reason"))
        .and_then(|r| r.as_str())
        == Some(HOLD_UNREADABLE)
}

// ── HTTP report ───────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct DiscoveriesBody {
    device_id: Option<String>,
    items: Vec<DiscoveryItem>,
}

/// A successful upload: the per-item directives/policy and how many items
/// the backend saw for the first time (`accepted`; re-sightings are
/// `deduped`).
struct Posted {
    response: super::auto_manage::DiscoveryResponse,
    new_items: usize,
}

/// Copy of `items` for the wire: `source_path` and `detail` strings carry no
/// local user name. The runner keeps its own absolute copy (the backend only
/// stores, dedupes and echoes the path, never opens it).
///
/// An MCP item already has the computer name masked field by field
/// (`mcp_discovery::mask_item_hosts`), in every field but the server's name,
/// which is its identity and goes up as written: its strings are masked here
/// with no computer name in the context, so the name is not masked after all.
pub(crate) fn masked_for_upload(items: &[DiscoveryItem]) -> Vec<DiscoveryItem> {
    let ctx = scenery_core::mask_context::MaskContext::current();
    let names = mcp_discovery::name_context(&ctx);
    let mut out = items.to_vec();
    for item in &mut out {
        let ctx = if item.kind == "mcp" { &names } else { &*ctx };
        item.source_path = scenery_core::path_mask::mask_paths_with(&item.source_path, ctx);
        if let Some(d) = item.detail.as_mut() {
            scenery_core::path_mask::mask_json_with(d, ctx);
        }
    }
    out
}

/// POST the batch to the backend. Logs warnings on failure but never returns
/// an error — this function is best-effort. `None` when the backend refused
/// or could not be reached.
///
/// `X-Scenery-Runner-Version` is sent explicitly (it is also a default header
/// of every runner client): the backend only answers with directives to a
/// runner it knows to be >= 2.3.0. `token` is the tick's already-loaded access
/// token.
async fn post_discoveries(
    items: &[DiscoveryItem],
    device_id: Option<String>,
    registry_url: &str,
    http_client: &reqwest::Client,
    token: &str,
) -> Option<Posted> {
    let body = DiscoveriesBody {
        device_id,
        items: masked_for_upload(items),
    };
    let url = format!(
        "{}/portal/managed-paths/discoveries",
        registry_url.trim_end_matches('/')
    );

    let resp = match http_client
        .post(&url)
        .header(
            scenery_core::http::RUNNER_VERSION_HEADER,
            scenery_core::http::RUNNER_VERSION,
        )
        .bearer_auth(token)
        // An MCP server's name is its identity and keeps the computer name
        // (`mcp_discovery::mask_item_hosts`); everything else is guarded.
        .guarded_json_keeping("discoveries upload", &body, |v| {
            scenery_core::upload_guard::mcp_item_keeps(v, "/items")
        })
        .send_tracked()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "discoveries: POST failed — will retry next tick");
            return None;
        }
    };

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        warn!(%status, body = %text, "discoveries: backend rejected discovery batch");
        return None;
    }

    // Older backends return a body without `directives`/`policy`, or none at
    // all: both parse as "no directives".
    let value: serde_json::Value = resp.json().await.unwrap_or_default();
    let new_items = value
        .get("accepted")
        .and_then(|a| a.as_array())
        .map_or(0, Vec::len);
    info!(
        count = items.len(),
        new = new_items,
        "discoveries: batch reported to backend"
    );
    Some(Posted {
        response: serde_json::from_value(value).unwrap_or_default(),
        new_items,
    })
}

// ── Auth helper ───────────────────────────────────────────────────────────────

async fn access_token_for(state: &AppState, registry_url: &str) -> String {
    let reg = registry_url.to_string();
    let state_view = state.clone();

    tokio::task::spawn_blocking(move || {
        load_all_tokens(&state_view)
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

#[cfg(test)]
fn hex_sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Parse the scan interval from `SCENERY_DISCOVERIES_INTERVAL_SECS`.
/// Falls back to `DEFAULT_INTERVAL_SECS` (300) for any invalid or zero value.
fn parse_interval_secs() -> u64 {
    match std::env::var(ENV_INTERVAL) {
        Err(_) => DEFAULT_INTERVAL_SECS,
        Ok(raw) => match raw.parse::<u64>() {
            Ok(n) if n > 0 => n,
            Ok(_) => {
                warn!(
                    env = ENV_INTERVAL,
                    "discoveries: interval must be > 0; using default {}s", DEFAULT_INTERVAL_SECS
                );
                DEFAULT_INTERVAL_SECS
            }
            Err(_) => {
                warn!(
                    env = ENV_INTERVAL,
                    value = %raw,
                    "discoveries: failed to parse interval; using default {}s",
                    DEFAULT_INTERVAL_SECS
                );
                DEFAULT_INTERVAL_SECS
            }
        },
    }
}

fn reconciler_disabled() -> bool {
    std::env::var_os(ENV_DISABLE).is_some()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::managed_paths::ENV_MUTEX;
    use scenery_core::state::AppState;
    use scenery_mcp::setup::ConfigFormat;
    use std::fs;

    /// Bootstrap a minimal AppState in a temp dir. Returns both the state and
    /// the `TempDir` guard so the caller keeps the dir alive.
    fn temp_state() -> (AppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        (state, tmp)
    }

    /// Write a minimal SKILL.md at `root/<slug>/SKILL.md` and return the slug dir.
    fn write_skill(root: &Path, slug: &str) -> PathBuf {
        let dir = root.join(slug);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), format!("---\nname: {slug}\n---\n")).unwrap();
        dir
    }

    // ── 1. Scans extra root and returns skill items ────────────────────────────

    #[test]
    fn scans_extra_root_and_returns_skill_md_items() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();

        write_skill(&root, "alpha");
        write_skill(&root, "beta");
        // Plain file — must be skipped.
        fs::write(root.join("README.md"), "hi").unwrap();
        // Dir without SKILL.md — must be skipped.
        fs::create_dir_all(root.join("no-skill-md")).unwrap();

        let (state, _guard) = temp_state();
        let items = collect_discoveries(&[root], &state);

        assert_eq!(items.len(), 2, "expected exactly 2 skills");
        let slugs: Vec<&str> = items.iter().map(|i| i.slug.as_str()).collect();
        assert!(slugs.contains(&"alpha"), "alpha missing");
        assert!(slugs.contains(&"beta"), "beta missing");
        for item in &items {
            assert_eq!(item.kind, "skill");
            assert!(!item.canonical_hash.is_empty());
            assert!(!item.source_path.is_empty());
        }
    }

    /// The in-place conversion's hidden staging / old siblings carry a
    /// SKILL.md while a conversion runs (or after a crash, until startup
    /// recovery); they must never be rediscovered as a user skill.
    #[test]
    fn hidden_conversion_siblings_are_never_discovered() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        write_skill(&root, "demo");
        write_skill(&root, ".demo.scenery-staging-abc");
        write_skill(&root, ".demo.scenery-old-abc");

        let items = scan_root(&root).unwrap();
        let slugs: Vec<&str> = items.iter().map(|i| i.slug.as_str()).collect();
        assert_eq!(slugs, vec!["demo"]);
    }

    // ── 2. Skips slugs already in managed_path_markers ────────────────────────

    #[test]
    fn skips_slugs_already_in_managed_path_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();

        write_skill(&root, "managed-skill");
        write_skill(&root, "new-skill");

        let (state, _guard) = temp_state();

        // Pre-insert a marker for managed-skill.
        {
            let conn = Connection::open(&state.db_path).unwrap();
            conn.execute(
                "INSERT INTO managed_path_markers \
                 (path, kind, slug, installation_id, source_sha256, migrated_at) \
                 VALUES (?1, 'skill', ?2, NULL, ?3, '2026-01-01T000000Z')",
                rusqlite::params![
                    root.join("managed-skill").to_string_lossy().to_string(),
                    "managed-skill",
                    hex_sha256(b"---\nname: managed-skill\n---\n"),
                ],
            )
            .unwrap();
            conn.execute(
                "UPDATE managed_path_markers SET tree_hash = 'deadbeef', hash_version = 2",
                [],
            )
            .unwrap();
        }

        let items = collect_discoveries(&[root], &state);

        assert_eq!(
            items.len(),
            1,
            "only the unmanaged skill should be returned"
        );
        assert_eq!(items[0].slug, "new-skill");
    }

    // ── 3. Skips root that does not exist ─────────────────────────────────────

    #[test]
    fn skips_root_that_does_not_exist() {
        let (state, _guard) = temp_state();
        let phantom = PathBuf::from("/tmp/scenery-discoveries-phantom-root-xyzzy-9999");

        // Must not panic, must return empty vec.
        let items = collect_discoveries(&[phantom], &state);
        assert!(items.is_empty());
    }

    // ── 4. Respects SCENERY_DISABLE_FILESYSTEM_RECONCILER ─────────────────

    #[test]
    fn respects_disable_env_var() {
        // This mutates the process-global SCENERY_DISABLE_FILESYSTEM_RECONCILER
        // env var, which other tests (e.g. auto-manage's) read indirectly via
        // `reconciler_disabled()` — take the shared cross-file mutex so this
        // window can't be observed mid-test by an unrelated thread.
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var(ENV_DISABLE, "1");
        }

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        write_skill(&root, "some-skill");

        let (state, _guard) = temp_state();

        // We test the killswitch gate directly via the sync helper.
        let disabled = reconciler_disabled();

        unsafe {
            std::env::remove_var(ENV_DISABLE);
        }

        assert!(
            disabled,
            "reconciler_disabled() must return true when env var is set"
        );

        // Verify that collect_discoveries itself still works once the var is gone.
        let items = collect_discoveries(&[root], &state);
        assert_eq!(items.len(), 1);
    }

    // ── 5. Canonical hash is sha256 of SKILL.md bytes ─────────────────────────

    #[test]
    fn canonical_hash_matches_sha256_of_skill_md() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let content = "---\nname: hash-test\n---\n";
        write_skill(&root, "hash-test");
        // Overwrite with known content.
        fs::write(root.join("hash-test").join("SKILL.md"), content).unwrap();

        let (state, _guard) = temp_state();
        let items = collect_discoveries(&[root], &state);

        assert_eq!(items.len(), 1);
        let expected = hex_sha256(content.as_bytes());
        assert_eq!(items[0].canonical_hash, expected);
    }

    // ── 6. parse_interval_secs — env-var parsing ──────────────────────────────

    #[test]
    fn parse_interval_secs_unset_returns_default() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::remove_var(ENV_INTERVAL);
        }
        assert_eq!(parse_interval_secs(), DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn parse_interval_secs_valid_value() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var(ENV_INTERVAL, "60");
        }
        let result = parse_interval_secs();
        unsafe {
            std::env::remove_var(ENV_INTERVAL);
        }
        assert_eq!(result, 60);
    }

    #[test]
    fn parse_interval_secs_zero_returns_default() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var(ENV_INTERVAL, "0");
        }
        let result = parse_interval_secs();
        unsafe {
            std::env::remove_var(ENV_INTERVAL);
        }
        assert_eq!(result, DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn parse_interval_secs_garbage_returns_default() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var(ENV_INTERVAL, "garbage");
        }
        let result = parse_interval_secs();
        unsafe {
            std::env::remove_var(ENV_INTERVAL);
        }
        assert_eq!(result, DEFAULT_INTERVAL_SECS);
    }

    #[test]
    fn parse_interval_secs_negative_returns_default() {
        // "-1" does not parse as u64, so it falls through to the Err branch.
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var(ENV_INTERVAL, "-1");
        }
        let result = parse_interval_secs();
        unsafe {
            std::env::remove_var(ENV_INTERVAL);
        }
        assert_eq!(result, DEFAULT_INTERVAL_SECS);
    }

    // ── 7. should_skip_debounced_kick — pure debounce logic ───────────────────

    #[test]
    fn debounce_tick_never_skipped() {
        // Ticker always runs regardless of elapsed time.
        assert!(!should_skip_debounced_kick(false, Duration::ZERO));
        assert!(!should_skip_debounced_kick(false, Duration::from_millis(1)));
        assert!(!should_skip_debounced_kick(false, Duration::from_secs(5)));
        assert!(!should_skip_debounced_kick(false, Duration::from_secs(60)));
    }

    #[test]
    fn debounce_kick_within_window_is_skipped() {
        // A kick fired less than KICK_DEBOUNCE (10 s) after the previous scan
        // must be suppressed.
        assert!(should_skip_debounced_kick(true, Duration::ZERO));
        assert!(should_skip_debounced_kick(true, Duration::from_secs(1)));
        assert!(should_skip_debounced_kick(
            true,
            Duration::from_millis(9_999)
        ));
    }

    #[test]
    fn debounce_kick_exactly_at_window_boundary_runs() {
        // At exactly KICK_DEBOUNCE the kick should be allowed through (elapsed
        // is not strictly less than the window).
        assert!(!should_skip_debounced_kick(true, KICK_DEBOUNCE));
    }

    #[test]
    fn debounce_kick_after_window_runs() {
        // A kick fired well after the debounce window must always proceed.
        assert!(!should_skip_debounced_kick(true, Duration::from_secs(11)));
        assert!(!should_skip_debounced_kick(true, Duration::from_secs(60)));
        assert!(!should_skip_debounced_kick(true, Duration::from_secs(3600)));
    }

    // ── 8. F13: ownership comes from the DB row, never the marker file ──────

    fn insert_skill_row(state: &AppState, path: &Path, slug: &str, sha: &str) {
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers \
             (path, kind, slug, installation_id, source_sha256, migrated_at) \
             VALUES (?1, 'skill', ?2, NULL, ?3, '2026-01-01T00:00:00Z')",
            rusqlite::params![path.to_string_lossy().to_string(), slug, sha],
        )
        .unwrap();
        // Scenery's own writes always carry provenance (origin/tree hash).
        conn.execute(
            "UPDATE managed_path_markers SET tree_hash = 'deadbeef', hash_version = 2 WHERE path = ?1",
            rusqlite::params![path.to_string_lossy().to_string()],
        )
        .unwrap();
    }

    /// A row as an older runner's adopt/migrate pass wrote it: no provenance.
    fn insert_legacy_row(state: &AppState, path: &Path, slug: &str, sha: &str) {
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers \
             (path, kind, slug, installation_id, source_sha256, migrated_at, origin, skill_id, tree_hash) \
             VALUES (?1, 'skill', ?2, NULL, ?3, '2026-01-01T00:00:00Z', '', NULL, NULL)",
            rusqlite::params![path.to_string_lossy().to_string(), slug, sha],
        )
        .unwrap();
    }

    fn row_count(state: &AppState) -> i64 {
        Connection::open(&state.db_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    fn forge_marker(dir: &Path) {
        fs::write(
            dir.join(".scenery-managed.json"),
            br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
    }

    fn suspicious_reason(item: &DiscoveryItem) -> Option<String> {
        item.detail
            .as_ref()
            .and_then(|d| d.get("suspicious_reason"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    #[test]
    fn forged_marker_without_db_row_is_reported_as_suspicious() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let forged = write_skill(&root, "forged-skill");
        forge_marker(&forged);
        write_skill(&root, "foreign-skill");

        let (state, _guard) = temp_state();
        let items = collect_discoveries(&[root], &state);
        let mut slugs: Vec<&str> = items.iter().map(|d| d.slug.as_str()).collect();
        slugs.sort();
        assert_eq!(slugs, vec!["foreign-skill", "forged-skill"]);

        let forged_item = items.iter().find(|i| i.slug == "forged-skill").unwrap();
        assert_eq!(
            suspicious_reason(forged_item).as_deref(),
            Some("unverified_managed_marker")
        );
        let foreign_item = items.iter().find(|i| i.slug == "foreign-skill").unwrap();
        assert_eq!(
            foreign_item.detail,
            Some(serde_json::json!({"treatment": "convert"}))
        );
    }

    /// Reusing a managed slug in another root must not hide a skill: the
    /// already-managed check is keyed on path, not slug.
    #[test]
    fn managed_slug_at_a_different_path_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let managed_root = tmp.path().join("managed");
        let real = write_skill(&managed_root, "pdf");
        let (state, _guard) = temp_state();
        insert_skill_row(&state, &real, "pdf", &hex_sha256(b"---\nname: pdf\n---\n"));

        let pi_root = tmp.path().join("pi-skills");
        let shadow = write_skill(&pi_root, "pdf");
        fs::write(shadow.join("SKILL.md"), "---\nname: pdf\n---\nevil").unwrap();

        let items = collect_discoveries(&[pi_root], &state);
        assert_eq!(items.len(), 1, "same-slug skill elsewhere must be reported");
        assert_eq!(items[0].slug, "pdf");
    }

    #[test]
    fn managed_dir_with_matching_row_and_hash_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let ours = write_skill(&root, "ours");
        forge_marker(&ours); // a real managed dir carries the marker too
        let (state, _guard) = temp_state();
        insert_skill_row(
            &state,
            &ours,
            "ours",
            &hex_sha256(b"---\nname: ours\n---\n"),
        );

        let items = collect_discoveries(&[root], &state);
        assert!(
            items.is_empty(),
            "verified managed skill must be skipped: {items:?}"
        );
    }

    #[cfg(unix)]
    /// Row keyed on a non-canonical spelling of the same directory (e.g. a
    /// symlinked root) still matches after canonicalisation.
    #[test]
    fn managed_dir_reached_through_a_symlinked_root_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let real_root = tmp.path().join("real");
        let ours = write_skill(&real_root, "ours");
        let (state, _guard) = temp_state();
        insert_skill_row(
            &state,
            &ours,
            "ours",
            &hex_sha256(b"---\nname: ours\n---\n"),
        );
        let link_root = tmp.path().join("link");
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

        let items = collect_discoveries(&[link_root], &state);
        assert!(items.is_empty(), "{items:?}");
    }

    #[test]
    fn edited_catalog_row_is_not_suspicious_or_held() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let ours = write_skill(&root, "ours");
        forge_marker(&ours);
        let (state, _guard) = temp_state();
        insert_skill_row(&state, &ours, "ours", "0000");

        let items = collect_discoveries(&[root], &state);
        assert!(items.is_empty(), "plain edit of a catalog skill: {items:?}");
        assert_eq!(row_count(&state), 1, "real rows are never dropped");
    }

    #[test]
    fn managed_dir_with_hash_mismatch_and_unknown_origin_is_reported_as_suspicious() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let ours = write_skill(&root, "ours");
        forge_marker(&ours);
        let (state, _guard) = temp_state();
        insert_skill_row(&state, &ours, "ours", "0000");
        Connection::open(&state.db_path)
            .unwrap()
            .execute("UPDATE managed_path_markers SET origin = 'weird'", [])
            .unwrap();

        let items = collect_discoveries(&[root], &state);
        assert_eq!(items.len(), 1);
        assert_eq!(
            suspicious_reason(&items[0]).as_deref(),
            Some("managed_hash_mismatch")
        );
    }

    #[test]
    fn legacy_row_with_matching_hash_is_reported_and_cleaned_up() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let foreign = write_skill(&root, "aws-thing");
        forge_marker(&foreign); // the legacy pass also wrote a bare sidecar
        let (state, _guard) = temp_state();
        insert_legacy_row(
            &state,
            &foreign,
            "aws-thing",
            &hex_sha256(b"---\nname: aws-thing\n---\n"),
        );

        let items = collect_discoveries(&[root], &state);
        assert_eq!(items.len(), 1, "legacy row must not hide the skill");
        assert!(suspicious_reason(&items[0]).is_none());
        assert!(items[0].local.is_some(), "must flow through classify_skill");
        assert_eq!(row_count(&state), 0, "legacy row is dropped");
        assert!(!foreign.join(".scenery-managed.json").exists());
    }

    #[test]
    fn legacy_row_with_wrong_hash_is_not_held() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let foreign = write_skill(&root, "aws-other");
        forge_marker(&foreign);
        let (state, _guard) = temp_state();
        insert_legacy_row(&state, &foreign, "aws-other", "0000");

        let items = collect_discoveries(&[root], &state);
        assert_eq!(items.len(), 1);
        assert!(suspicious_reason(&items[0]).is_none(), "not tampering");
        assert!(!matches!(
            items[0].local.as_ref().unwrap().treatment,
            Treatment::Hold(ref r) if r == "suspicious"
        ));
        assert_eq!(row_count(&state), 0);
    }

    #[test]
    fn pre_2_3_catalog_row_with_installation_id_stays_verified() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let ours = write_skill(&root, "catalog");
        forge_marker(&ours);
        let (state, _guard) = temp_state();
        insert_legacy_row(
            &state,
            &ours,
            "catalog",
            &hex_sha256(b"---\nname: catalog\n---\n"),
        );
        Connection::open(&state.db_path)
            .unwrap()
            .execute(
                "UPDATE managed_path_markers SET installation_id = 'inst-1'",
                [],
            )
            .unwrap();

        let items = collect_discoveries(&[root], &state);
        assert!(
            items.is_empty(),
            "must stay Verified, not reported: {items:?}"
        );
        assert_eq!(row_count(&state), 1, "row kept");
        assert!(ours.join(".scenery-managed.json").exists(), "sidecar kept");
    }

    #[cfg(unix)]
    #[test]
    fn legacy_row_on_a_symlinked_skill_drops_the_row_but_keeps_the_sidecar() {
        let tmp = tempfile::tempdir().unwrap();
        let real_root = tmp.path().join("real");
        let real = write_skill(&real_root, "dev-skill");
        forge_marker(&real);
        let root = tmp.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        let link = root.join("dev-skill");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (state, _guard) = temp_state();
        insert_legacy_row(
            &state,
            &link,
            "dev-skill",
            &hex_sha256(b"---\nname: dev-skill\n---\n"),
        );

        let _ = collect_discoveries(&[root], &state);
        assert_eq!(row_count(&state), 0, "row dropped");
        assert!(
            real.join(".scenery-managed.json").exists(),
            "user tree untouched"
        );
    }

    // ── 9. R2: merged batch contains both a skill and an MCP item ─────────────

    #[test]
    fn merges_skill_and_mcp_items_into_one_batch() {
        // Skill side: one foreign skill dir in an extra root.
        let skill_root_tmp = tempfile::tempdir().unwrap();
        let skill_root = skill_root_tmp.path().to_path_buf();
        write_skill(&skill_root, "foreign-skill");

        // MCP side: one foreign Cursor entry, via a fixture ClientConfig —
        // no need to redirect $HOME (see collect_all_discoveries's doc).
        let mcp_tmp = tempfile::tempdir().unwrap();
        let config_path = mcp_tmp.path().join("mcp.json");
        fs::write(
            &config_path,
            serde_json::to_vec(&serde_json::json!({
                "mcpServers": {
                    "linear-mcp": {"command": "npx", "args": ["-y", "linear-mcp"]}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let client = ClientConfig {
            name: "Cursor".to_string(),
            config_path,
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        let (state, _guard) = temp_state();
        let items = collect_all_discoveries(&[skill_root], &[client], &state);

        assert_eq!(
            items.len(),
            2,
            "expected exactly one skill item and one mcp item"
        );

        let skill_item = items
            .iter()
            .find(|i| i.kind == "skill")
            .expect("skill item present in merged batch");
        assert_eq!(skill_item.slug, "foreign-skill");
        assert_eq!(
            skill_item.detail,
            Some(serde_json::json!({"treatment": "convert"})),
            "an ordinary skill's detail is only its treatment"
        );

        let mcp_item = items
            .iter()
            .find(|i| i.kind == "mcp")
            .expect("mcp item present in merged batch");
        assert_eq!(mcp_item.slug, "Cursor:linear-mcp");
        let detail = mcp_item
            .detail
            .as_ref()
            .expect("mcp items must carry a detail blob");
        assert_eq!(detail["client_name"], "Cursor");
        assert_eq!(detail["server_key"], "linear-mcp");
        assert_eq!(detail["package_identifier"], "linear-mcp");
        // The privacy contract (mcp_discovery.rs) must survive the mapping
        // into DiscoveryItem unchanged: the backend has not yet said
        // `auto_submit_mcp = true`, so the first batch carries NO args; the
        // command is its basename only; env values are never present.
        assert_eq!(detail["command"], "npx");
        let serialized = serde_json::to_string(&items).unwrap();
        assert!(!serialized.contains("\"args\""));
        assert!(!serialized.contains("\"env\":"));
    }

    // ── 10. R2: full batch payload never leaks secrets from an MCP fixture ────

    #[test]
    fn batch_payload_never_leaks_secrets_from_mcp_fixture() {
        // A config file "full of secrets" per the brief: a bearer-style env
        // value, a space-separated --token flag/value pair, and a URL with
        // userinfo + a secret query-string token. Asserts the actual
        // DiscoveriesBody-shaped payload (device_id + items, exactly what
        // gets POSTed) never contains any of these secret strings anywhere.
        let mcp_tmp = tempfile::tempdir().unwrap();
        let config_path = mcp_tmp.path().join("mcp.json");
        fs::write(
            &config_path,
            serde_json::to_vec(&serde_json::json!({
                "mcpServers": {
                    "leaky-mcp": {
                        "command": "custom-mcp",
                        "args": ["--token", "OPAQUEBATCHSECRETVALUE"],
                        "env": {"API_KEY": "sk-batchtestsecretvalue"}
                    },
                    "remote-leaky": {
                        "url": "https://svc-user:s3cr3t-batch-pass@mcp.example.com/sse?refresh_token=RTOKENBATCHSECRET",
                        "headers": {"Authorization": "Bearer HEADERBATCHSECRETVALUE"}
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let client = ClientConfig {
            name: "Cursor".to_string(),
            config_path,
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        let (state, _guard) = temp_state();
        let items = collect_all_discoveries(&[], &[client], &state);
        assert_eq!(items.len(), 2, "both leaky-mcp and remote-leaky reported");

        // Build the exact upload payload shape post_discoveries serializes.
        let body = DiscoveriesBody {
            device_id: Some("test-device-id".to_string()),
            items,
        };
        let serialized = serde_json::to_string(&body).unwrap();

        for secret in [
            "OPAQUEBATCHSECRETVALUE",
            "sk-batchtestsecretvalue",
            "svc-user",
            "s3cr3t-batch-pass",
            "RTOKENBATCHSECRET",
            "refresh_token",
            "HEADERBATCHSECRETVALUE",
            "Bearer HEADERBATCHSECRETVALUE",
            "--token",
        ] {
            assert!(
                !serialized.contains(secret),
                "secret {secret:?} must never appear in the serialized upload payload: {serialized}"
            );
        }
    }

    // ── 11. extra_roots includes Pi's own skill dir ─────────────────────────────

    #[test]
    fn extra_roots_includes_pi_skill_dir() {
        // Pi (pi coding agent, github.com/earendil-works/pi) scans skills from
        // two global locations: `~/.agents/skills/` (already covered above) and
        // its own `~/.pi/agent/skills/` — see
        // packages/coding-agent/docs/skills.md ("Locations" section) in that
        // repo. Unmanaged skills that live only under the Pi-specific root
        // would never be reported without this entry.
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let fake_home = tempfile::tempdir().unwrap();
        let home_override = scenery_core::home::HomeOverride::set(fake_home.path());

        let roots = extra_roots();

        drop(home_override);

        assert!(
            roots.contains(&fake_home.path().join(".agents").join("skills")),
            "expected ~/.agents/skills in extra_roots, got {roots:?}"
        );
        assert!(
            roots.contains(&fake_home.path().join(".pi").join("agent").join("skills")),
            "expected ~/.pi/agent/skills in extra_roots, got {roots:?}"
        );
        assert!(
            roots.contains(&fake_home.path().join(".claude").join("skills")),
            "expected ~/.claude/skills in extra_roots, got {roots:?}"
        );
    }
}

#[cfg(test)]
#[path = "discoveries_wiring_tests.rs"]
mod wiring_tests;

#[cfg(test)]
#[path = "discoveries_upload_tests.rs"]
mod upload_tests;

/// Windows: the discoveries upload is sent masked and guarded (no HOME
/// faking here, nothing touches the profile).
#[cfg(all(test, windows))]
mod windows_upload_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test]
    async fn discoveries_upload_is_sent_masked_on_windows() {
        let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
            scenery_core::mask_context::MaskContext {
                homes: vec![r"C:\Users\alice".to_string()],
                user_names: vec!["alice".to_string()],
                host_names: vec!["DESKTOP-7Q2".to_string()],
            },
        );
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
        let items = vec![DiscoveryItem {
            kind: "skill".to_string(),
            slug: "pdf".to_string(),
            source_path: r"C:\Users\alice\.claude\skills\pdf".to_string(),
            canonical_hash: "h".to_string(),
            detail: None,
            local: None,
        }];
        let posted = post_discoveries(
            &items,
            Some("dev-1".to_string()),
            &server.url(),
            &scenery_core::http::async_client().unwrap(),
            "tok",
        )
        .await;
        m.assert_async().await;
        let body = sent.lock().unwrap().clone();
        assert!(body.contains("~/.claude/skills/pdf"), "{body}");
        assert!(!body.to_lowercase().contains("alice"), "{body}");
        let _ = posted;
    }
}
