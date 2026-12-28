//! Persistent SSE client for the backend `/api/sync/events` stream.
//!
//! # Lifecycle
//!
//! [`run`] loops forever:
//! 1. Reads the current JWT and device id from the daemon's store.
//! 2. Opens an HTTP GET to `{registry_url}/api/sync/events` with auth headers.
//! 3. Streams lines, parses SSE events per RFC 8607.
//! 4. On each complete event: sends a [`SyncEvent`] to the reconciler and
//!    persists `last_event_id` to SQLite.
//! 5. On EOF, error, or watchdog timeout: exponential backoff (1s → 60s max),
//!    then reconnect.
//! 6. On HTTP 401: attempts token refresh via a new `AuthClient` call, then
//!    reconnects after the normal backoff. After more than
//!    `MAX_CONSECUTIVE_POST_REFRESH_UNAUTHORIZED` consecutive post-refresh 401s
//!    the client enters degraded mode (5 min, then 15 min retries) but never
//!    stops; only an explicit 403 `device_revoked`/`user_revoked` does.
//!
//! # Watchdog
//!
//! If no SSE line (including `: ping` keep-alive comments) is received for 60
//! seconds, the connection is treated as stale and rebuilt.
//!
//! # Backoff
//!
//! Reconnect delays: 1 s → 2 s → 4 s → 8 s → 16 s → 32 s → 60 s (capped).
//! A stream that stayed up for [`BackoffPolicy::stable_after`] resets the
//! delay. Any successful connect, however its stream ends, ends the 401 streak
//! and degraded mode.

use anyhow::{Context, Result};
use scenery_core::http::AsyncSendTrackedExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, info, warn};
use uuid::Uuid;

use scenery_core::safe_path::validate_component;
use scenery_core::signed::Envelope;

use crate::sync::SyncConfig;
use scenery_core::{
    auth::{load_tokens, record_refresh_failure, save_tokens, AuthClient},
    state::AppState,
};

// ── Constants ─────────────────────────────────────────────────────────────────

/// How long to wait with no data before treating the connection as dead.
const WATCHDOG_SECS: u64 = 60;

/// Longest SSE line / accumulated event payload accepted (M5). The stream is
/// dropped and re-established when exceeded; a snapshot is the largest legit
/// event.
pub(crate) const MAX_SSE_LINE: usize = 4 * 1024 * 1024;

/// One complete line out of the SSE byte stream.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SseLine {
    Text(String),
    /// A complete line that is not valid UTF-8: its event is dropped, the
    /// stream is kept.
    Invalid,
}

/// Splits the raw SSE byte stream into lines on `\n` *before* decoding, so a
/// multi-byte UTF-8 character split across network chunks is never mistaken
/// for invalid data (M5).
#[derive(Default)]
pub(crate) struct LineSplitter {
    buf: Vec<u8>,
}

impl LineSplitter {
    /// Feed one chunk; returns every line completed by it. Errors when a
    /// single unterminated line grows past [`MAX_SSE_LINE`].
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseLine>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // the '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            out.push(match String::from_utf8(line) {
                Ok(t) => SseLine::Text(t),
                Err(_) => SseLine::Invalid,
            });
        }
        anyhow::ensure!(
            self.buf.len() <= MAX_SSE_LINE,
            "SSE: line longer than {MAX_SSE_LINE} bytes"
        );
        Ok(out)
    }
}

/// Starting reconnect delay.
const BACKOFF_INIT_SECS: u64 = 1;

/// Starting delay once the post-refresh-401 streak has tripped (degraded
/// mode): 5 minutes, then 15. The SSE client NEVER stops on 401s alone — a
/// real revocation arrives as an explicit 403 (`device_revoked` /
/// `user_revoked`); a 401 streak can also be a backend redeploy or other
/// transient auth failure, and stopping there silently disabled kill-switch
/// delivery until a daemon restart.
const DEGRADED_BACKOFF_INIT_SECS: u64 = 300;

/// Cap for the degraded-mode delay.
const DEGRADED_BACKOFF_MAX_SECS: u64 = 900;

/// `sync_state` key stamped (RFC 3339 UTC) while the SSE client is in
/// degraded 401 mode; cleared on the next successful connect. Read by
/// `scenery auth status` / `doctor`.
pub const SSE_DEGRADED_KEY: &str = "sse_degraded_since";

/// Reconnect delay schedule. Production uses [`BackoffPolicy::default`];
/// tests inject millisecond-scale values (mockito/sockets do real I/O, so a
/// paused clock is not an option there).
#[derive(Clone, Copy, Debug)]
pub(crate) struct BackoffPolicy {
    pub init: Duration,
    pub max: Duration,
    pub degraded_init: Duration,
    pub degraded_max: Duration,
    /// How long a stream must stay up before its end resets the reconnect
    /// delay, so a backend that accepts and drops streams is not hammered.
    pub stable_after: Duration,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        Self {
            init: Duration::from_secs(BACKOFF_INIT_SECS),
            max: Duration::from_secs(BACKOFF_MAX_SECS),
            degraded_init: Duration::from_secs(DEGRADED_BACKOFF_INIT_SECS),
            degraded_max: Duration::from_secs(DEGRADED_BACKOFF_MAX_SECS),
            stable_after: Duration::from_secs(STABLE_STREAM_SECS),
        }
    }
}

/// A stream up for this long counts as stable (see
/// [`BackoffPolicy::stable_after`]).
const STABLE_STREAM_SECS: u64 = 10;

/// Maximum reconnect delay.
const BACKOFF_MAX_SECS: u64 = 60;
/// Fixed pause after an HTTP 426 (runner too old). No escalation: the only
/// remedy is `brew upgrade scenery`, so poll rarely.
const UPGRADE_REQUIRED_DELAY_SECS: u64 = 600;

/// How many consecutive "refresh, then retry, still 401" cycles to tolerate
/// before entering degraded mode (long capped backoff, never a stop) rather
/// than treating it as a transiently stale token. A single stale-token blip (the common
/// case: the access token merely expired) resolves on the very next retry,
/// so this is deliberately small — it exists to bound the revoked-user
/// case (refresh "succeeds" — the backend hands back a technically valid
/// token — but the very next request 401s again because the *account*,
/// not the token, is the problem) to a handful of attempts instead of
/// forever.
const MAX_CONSECUTIVE_POST_REFRESH_UNAUTHORIZED: u32 = 3;

// ── Entry point ───────────────────────────────────────────────────────────────

/// Run the SSE client loop (never returns unless the channel is closed).
///
/// `connected_tx` is set to `true` (once, permanently — never reset back to
/// `false`) the moment a connection attempt gets a successful (non-401, 2xx)
/// response from `/api/sync/events` — i.e. right where the `"SSE: connected
/// to {url}"` log line fires below, *before* the (potentially long-lived)
/// event stream is read. `SyncController::ensure_started` waits on this
/// (bounded) after (re)starting the subsystem to learn whether sync is
/// genuinely running rather than merely spawned (see that function's doc
/// comment for why "spawned" and "connected" used to be conflated). It is
/// intentionally a one-shot latch rather than a live up/down flag: a later
/// disconnect (watchdog, transient error, backoff) does not un-set it,
/// because `wait_for` on a `watch` channel only ever observes the *latest*
/// value — a producer that flipped true→false within the same scheduling
/// tick (as happens whenever a mocked SSE response closes immediately after
/// the connect, and in principle could happen with a real backend that
/// drops the connection right away) can race a waiter out of ever
/// observing the transient `true`. "Connected at least once since this
/// (re)start" is both race-free and exactly what `ensure_started` needs to
/// answer "is the credential-change restart it just performed working" —
/// ongoing health thereafter is `doctor`'s job, not `auth/reload`'s.
pub async fn run(
    config: SyncConfig,
    state: Arc<AppState>,
    tx: mpsc::Sender<SyncEvent>,
    connected_tx: watch::Sender<bool>,
) {
    run_with_policy(config, state, tx, connected_tx, BackoffPolicy::default()).await;
}

/// [`run`] with an injectable backoff schedule (tests).
pub(crate) async fn run_with_policy(
    config: SyncConfig,
    state: Arc<AppState>,
    tx: mpsc::Sender<SyncEvent>,
    connected_tx: watch::Sender<bool>,
    policy: BackoffPolicy,
) {
    let mut backoff = policy.init;
    let mut degraded_backoff = policy.degraded_init;
    let mut degraded = false;
    let mut last_event_id = config.last_event_id.clone();
    let mut current_token = config.token.clone();
    let mut current_device_id = config.device_id.clone();

    // Bug 1 (revoke-loop) state: tracks "refresh succeeded, but the very
    // next connect attempt STILL got a 401" across loop iterations, so a
    // revoked/deactivated account's refresh token — which keeps minting
    // technically-valid-but-useless access tokens — can't loop forever.
    // `post_refresh_unauthorized_streak` counts consecutive occurrences and
    // ends at the first successful connect. `awaiting_post_refresh_check` is
    // true only for the one attempt immediately following a successful
    // refresh (it is taken at the top of every iteration), so an UNRELATED
    // 401 much later never gets misattributed to the same streak.
    let mut post_refresh_unauthorized_streak: u32 = 0;
    let mut awaiting_post_refresh_check = false;

    loop {
        // Re-read `device_id` from the on-disk source of truth before every
        // connection attempt, instead of trusting the value this task was
        // spawned with. `auth pair`/`auth login` can write a fresh
        // `device_id` to `sync_state` at any time, including while this
        // very task is sleeping out a backoff after a failed attempt with
        // the OLD id. `SyncController::ensure_started` normally reacts to
        // that by tearing this task down and spawning a replacement with
        // the new credentials — but that is a separate, external path; it
        // must not be the *only* way a live connection recovers. Without
        // this re-read, a stale `X-Device-ID` 404s ("Device not found or
        // not owned by this user") on every retry, and since a 404 is never
        // a clean connect, the exponential backoff (1s -> 60s) never resets
        // — a self-inflicted reconnect storm that persists until something
        // external restarts the daemon. Falling back to the last-known
        // value on a read error keeps this a pure improvement over the
        // frozen `config.device_id` it replaces.
        if let Ok(Some(id)) = state.get_sync_state("device_id") {
            current_device_id = id;
        }
        // Same for the access token: the refresh loop rotates the stored one
        // every few minutes, so after a long-lived stream our copy has
        // usually expired and would cost a 401 and a refresh.
        if let Some(token) = stored_access_token(&config.registry_url, &state).await {
            if token != current_token {
                *config.live_token.write().await = token.clone();
                current_token = token;
            }
        }
        let follows_refresh = std::mem::take(&mut awaiting_post_refresh_check);

        let connected = connect(
            &config.registry_url,
            &current_token,
            &current_device_id,
            last_event_id.as_deref(),
        )
        .await;
        let result = match connected {
            Ok(resp) => {
                // Proof the credentials are good, however the stream ends (a
                // backend restart ends it with a read error): a LATER 401 is
                // a fresh problem, not a continuation of an old one.
                post_refresh_unauthorized_streak = 0;
                degraded_backoff = policy.degraded_init;
                if std::mem::take(&mut degraded) {
                    info!("SSE: connection recovered — leaving degraded mode");
                }
                clear_degraded_marker(&state);
                // Signal genuine connectivity — this is what `ensure_started`
                // waits on (with a bounded timeout) instead of returning as
                // soon as this task was merely spawned. See `run`'s doc
                // comment.
                let _ = connected_tx.send(true);

                let connected_at = Instant::now();
                let ended = stream(resp, last_event_id.clone(), Arc::clone(&state), &tx).await;
                if connected_at.elapsed() >= policy.stable_after {
                    backoff = policy.init;
                }
                ended
            }
            Err(failed) => failed,
        };

        match result {
            ConnectResult::Reconnect { new_last_id } => {
                if let Some(id) = new_last_id {
                    last_event_id = Some(id);
                }
            }
            ConnectResult::Unauthorized => {
                // Count this 401 toward the post-refresh streak ONLY if it
                // immediately follows a refresh this same loop attempted —
                // otherwise (first 401 ever, or one after an unrelated
                // generic-error retry) it starts a fresh streak at 1.
                if follows_refresh {
                    post_refresh_unauthorized_streak =
                        post_refresh_unauthorized_streak.saturating_add(1);
                } else {
                    post_refresh_unauthorized_streak = 1;
                }

                if post_refresh_unauthorized_streak > MAX_CONSECUTIVE_POST_REFRESH_UNAUTHORIZED
                    && !degraded
                {
                    // Repeated 401s right after successful refreshes. This
                    // MAY be a deleted/deactivated account, but it can just
                    // as well be a backend redeploy or transient auth
                    // failure, and a 401 is not an explicit revocation
                    // signal (those are 403 `device_revoked` /
                    // `user_revoked`, handled below). So never stop: drop to
                    // a long capped backoff, keep refreshing and retrying,
                    // and recover on the first successful connect. Warn once.
                    degraded = true;
                    warn!(
                        streak = post_refresh_unauthorized_streak,
                        "SSE: repeated 401s immediately after a successful token \
                         refresh — entering degraded mode (retrying every {}s-{}s). \
                         If this persists, run `scenery auth login` to re-authenticate.",
                        policy.degraded_init.as_secs(),
                        policy.degraded_max.as_secs()
                    );
                    let since = scenery_core::timefmt::now_rfc3339();
                    if let Err(e) = state.set_sync_state(SSE_DEGRADED_KEY, &since) {
                        warn!(error = %e, "SSE: failed to persist degraded marker");
                    }
                }

                // 401: try to refresh the JWT before reconnecting.
                info!("SSE: received 401 — attempting token refresh");
                match try_refresh_token(
                    &config.registry_url,
                    Arc::clone(&state),
                    &config.live_token,
                )
                .await
                {
                    Ok(new_token) => {
                        current_token = new_token;
                        info!(
                            backoff_ms = backoff.as_millis() as u64,
                            degraded, "SSE: token refreshed — will retry after backoff"
                        );
                        awaiting_post_refresh_check = true;
                        // Deliberately NOT resetting `backoff` and NOT
                        // skipping the sleep at the bottom of the loop — a
                        // 401/refresh cycle must never retry without
                        // backing off, even on an apparently-successful
                        // refresh. A revoked account's refresh "succeeds"
                        // every time, so skipping the delay here is exactly
                        // what turned this into an unbounded ~120ms-interval
                        // request storm before this fix.
                    }
                    Err(e) if scenery_core::auth::is_user_revoked_error(&e) => {
                        // Session already cleared by try_refresh_token.
                        info!(
                            "SSE: your Scenery account was removed or revoked by an admin — \
                             stopping sync. Run `scenery auth pair` to re-pair."
                        );
                        return;
                    }
                    Err(e) => {
                        warn!(error = %e, "SSE: token refresh failed — backing off");
                    }
                }
            }
            ConnectResult::ChannelClosed => {
                info!("SSE: reconciler channel closed — stopping SSE client");
                return;
            }
            ConnectResult::Revoked => {
                // Admin revoked this device (backend 403 + {"code":
                // "device_revoked"}) — permanent for this device_uuid/id,
                // per revocation-model-decisions (2026-10-06). Retrying
                // can never succeed again; there is no admin "restore"
                // any more, only a deliberate `scenery auth pair` that
                // mints a brand-new device identity. Clear the local
                // device_uuid/device_id now so: (a) `scenery auth
                // status`/`doctor` can tell the user plainly what
                // happened and what to do, and (b) the daemon's own
                // unattended register-on-startup path never again
                // presents this (now known-dead) identity — see
                // `AppState::mark_device_revoked`'s doc comment for why
                // that's safe and doesn't itself silently self-repair.
                //
                // Stop this task outright rather than backing off
                // forever: nothing is lost, because
                // `SyncController::ensure_started` tears this task down
                // and spawns a fresh one whenever `device_id` changes in
                // `sync_state` — exactly what a real re-pair does.
                if let Err(e) = state.mark_device_revoked() {
                    warn!(error = %e, "SSE: failed to persist device-revoked state locally");
                }
                // Kill switch for skills tracked in place (never deleted).
                crate::managed_paths::tracked::reconcile(&state);
                info!(
                    "SSE: device revoked by admin — stopping sync. \
                     Run `scenery auth pair` to re-pair as a new device."
                );
                return;
            }
            ConnectResult::UserRevoked => {
                // An admin revoked this user, which also revoked every one
                // of their devices — so this device identity is dead too.
                // Clear it like a device revoke; the way back is an admin
                // reinstating the user, then `auth login` + `auth pair`.
                if let Err(e) = state.mark_device_revoked() {
                    warn!(error = %e, "SSE: failed to persist device-revoked state locally");
                }
                if let Err(e) =
                    scenery_core::auth::handle_user_revoked(&state, &config.registry_url)
                {
                    warn!(error = %e, "SSE: failed to clear the revoked session");
                }
                crate::managed_paths::tracked::reconcile(&state);
                info!(
                    "SSE: your Scenery account was revoked by an admin — stopping sync. \
                     After an admin reinstates it, run `scenery auth login` then \
                     `scenery auth pair`."
                );
                return;
            }
            ConnectResult::UpgradeRequired => {
                // `send_tracked` already logged the 426 once and recorded it
                // for the CLI / MCP tools. Park for a long, fixed interval so
                // an outdated runner does not hammer the backend.
                info!(
                    delay_secs = UPGRADE_REQUIRED_DELAY_SECS,
                    "SSE: runner upgrade required (HTTP 426) — pausing sync stream"
                );
                tokio::time::sleep(Duration::from_secs(UPGRADE_REQUIRED_DELAY_SECS)).await;
                continue;
            }
            ConnectResult::Error(e) => {
                warn!(error = %e, backoff_ms = backoff.as_millis() as u64, "SSE: connection error — backing off");
            }
        }

        // Wait before reconnecting. Every non-terminal path funnels through
        // this sleep, so no failure mode can retry without backing off.
        if degraded {
            tokio::time::sleep(degraded_backoff).await;
            degraded_backoff = (degraded_backoff * 2).min(policy.degraded_max);
        } else {
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(policy.max);
        }
    }
}

/// The access token the daemon holds for `registry_url` right now: a rotation
/// the keychain would not take yet, else the stored one. `None` when there is
/// none or it cannot be read (the caller keeps the token it has).
async fn stored_access_token(registry_url: &str, state: &Arc<AppState>) -> Option<String> {
    let registry_url = registry_url.to_string();
    let state = Arc::clone(state);
    // The store may be the OS keychain: a blocking call.
    tokio::task::spawn_blocking(move || {
        crate::unsaved_access_token(&state, &registry_url).or_else(|| {
            load_tokens(&state, &registry_url)
                .ok()
                .flatten()
                .map(|row| row.access_token)
        })
    })
    .await
    .ok()
    .flatten()
}

/// Drop the persisted degraded marker, including one a previous daemon
/// process left behind.
fn clear_degraded_marker(state: &AppState) {
    if matches!(state.get_sync_state(SSE_DEGRADED_KEY), Ok(None)) {
        return;
    }
    if let Err(e) = state.delete_sync_state(SSE_DEGRADED_KEY) {
        warn!(error = %e, "SSE: failed to clear degraded marker");
    }
}

// ── Connection result ─────────────────────────────────────────────────────────

enum ConnectResult {
    /// Clean disconnect (EOF or watchdog).  Carry forward last_event_id.
    Reconnect { new_last_id: Option<String> },
    /// Server returned 401 — caller should refresh token then reconnect.
    Unauthorized,
    /// Downstream channel closed — caller should stop the loop.
    ChannelClosed,
    /// Server returned 403 with `{"code": "device_revoked"}` — caller
    /// should stop the loop permanently (see the `run()` match arm).
    Revoked,
    /// Server returned 403 with `{"code": "user_revoked"}` — the user's
    /// account was revoked (which also revoked this device). Terminal.
    UserRevoked,
    /// Server returned 426: this runner is older than the backend's minimum.
    /// Retrying faster cannot help; wait out a long fixed delay.
    UpgradeRequired,
    /// Any other connection or I/O error.
    Error(anyhow::Error),
}

/// Best-effort sniff of a 403 response body for the backend's device-
/// revocation signal (`portal_sync._reject_if_revoked` /
/// `portal_devices.register_device`): `{"detail": {"code":
/// "device_revoked", ...}, ...}`. Any other shape (older backend, a
/// generic 403, a body that isn't JSON at all) returns false and the
/// caller falls back to treating it like any other non-success status —
/// this is purely an optional fast path, never a correctness requirement.
pub(crate) fn is_device_revoked_body(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("detail").cloned().or(Some(v)))
        .and_then(|d| d.get("code").cloned())
        .and_then(|c| c.as_str().map(|s| s == "device_revoked"))
        .unwrap_or(false)
}

/// Same sniff for the user-revocation signal. The backend checks the user
/// before the device on `/sync/*` (`portal_sync._reject_if_inactive`), so a
/// revoked user's daemon gets `{"code": "user_revoked"}`, not
/// `device_revoked`, even though user revoke also revokes every device.
pub(crate) fn is_user_revoked_body(body: &str) -> bool {
    scenery_core::auth::is_user_revoked_body(body)
}

// ── SSE stream ────────────────────────────────────────────────────────────────

/// Open one SSE connection. `Ok` only for a successful (2xx) response, i.e.
/// the backend accepted the credentials.
async fn connect(
    registry_url: &str,
    token: &str,
    device_id: &str,
    last_event_id: Option<&str>,
) -> std::result::Result<reqwest::Response, ConnectResult> {
    let url = format!("{}/api/sync/events", registry_url.trim_end_matches('/'));
    debug!(url, device_id, "SSE: opening connection");

    // Build an async reqwest client (not the blocking one used elsewhere).
    // Do NOT set a request timeout — SSE streams are long-lived. Only the
    // connect_timeout is set to avoid hanging indefinitely on unreachable hosts.
    let client = match scenery_core::http::async_client_builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return Err(ConnectResult::Error(anyhow::anyhow!(
                "SSE: failed to build HTTP client: {e}"
            )))
        }
    };

    let mut req = client
        .get(&url)
        .bearer_auth(token)
        .header("X-Device-ID", device_id)
        .header("Accept", "text/event-stream")
        .header("Cache-Control", "no-cache");

    if let Some(id) = last_event_id {
        req = req.header("Last-Event-ID", id);
    }

    let resp = match req.send_tracked().await {
        Ok(r) => r,
        Err(e) => {
            return Err(ConnectResult::Error(anyhow::anyhow!(
                "SSE: HTTP request failed: {e}"
            )))
        }
    };

    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(ConnectResult::Unauthorized);
    }

    if resp.status() == reqwest::StatusCode::UPGRADE_REQUIRED {
        return Err(ConnectResult::UpgradeRequired);
    }

    if resp.status() == reqwest::StatusCode::FORBIDDEN {
        // Read the body (best-effort) before falling through to the
        // generic error path, so a device-revocation 403 gets the clean
        // "stop retrying" signal instead of backing off forever against a
        // backend that will never let this device_id back in.
        let body = resp.text().await.unwrap_or_default();
        if is_device_revoked_body(&body) {
            return Err(ConnectResult::Revoked);
        }
        if is_user_revoked_body(&body) {
            return Err(ConnectResult::UserRevoked);
        }
        return Err(ConnectResult::Error(anyhow::anyhow!(
            "SSE: server returned HTTP 403"
        )));
    }

    if !resp.status().is_success() {
        return Err(ConnectResult::Error(anyhow::anyhow!(
            "SSE: server returned HTTP {}",
            resp.status()
        )));
    }

    info!(device_id, "SSE: connected to {url}");
    Ok(resp)
}

/// Stream events from an open connection until EOF, watchdog, or error.
async fn stream(
    resp: reqwest::Response,
    last_event_id: Option<String>,
    state: Arc<AppState>,
    tx: &mpsc::Sender<SyncEvent>,
) -> ConnectResult {
    let mut new_last_id: Option<String> = last_event_id;
    let stream_result = stream_events(resp, state, tx, &mut new_last_id).await;

    match stream_result {
        Ok(StreamEnd::Eof) | Ok(StreamEnd::Watchdog) => {
            info!("SSE: stream ended — will reconnect");
            ConnectResult::Reconnect { new_last_id }
        }
        Ok(StreamEnd::ChannelClosed) => ConnectResult::ChannelClosed,
        Err(e) => ConnectResult::Error(e),
    }
}

// ── Line streaming and SSE parsing ───────────────────────────────────────────

enum StreamEnd {
    Eof,
    Watchdog,
    ChannelClosed,
}

/// Stream bytes from the SSE response, parse events, and send to the reconciler.
///
/// Collects SSE fields across newlines and dispatches a complete event when a
/// blank line is encountered (per RFC 8607 §9.2.6).
async fn stream_events(
    resp: reqwest::Response,
    state: Arc<AppState>,
    tx: &mpsc::Sender<SyncEvent>,
    last_event_id: &mut Option<String>,
) -> Result<StreamEnd> {
    use futures::StreamExt;

    let mut byte_stream = resp.bytes_stream();

    // Buffer for accumulated bytes (may span multiple chunks).
    let mut splitter = LineSplitter::default();
    // Set after an invalid-UTF-8 line: the rest of that event is ignored up
    // to the next blank line.
    let mut skip_event = false;
    // Current event fields.
    let mut event_type = String::new();
    let mut event_data = String::new();
    let mut event_id: Option<String> = None;

    let watchdog_duration = Duration::from_secs(WATCHDOG_SECS);
    let watchdog = tokio::time::sleep(watchdog_duration);
    // Pin the sleep future so we can reset it.
    tokio::pin!(watchdog);

    loop {
        tokio::select! {
            chunk = byte_stream.next() => {
                // Reset the watchdog whenever data arrives.
                watchdog.as_mut().reset(Instant::now() + watchdog_duration);

                let bytes = match chunk {
                    Some(Ok(b)) => b,
                    Some(Err(e)) => return Err(anyhow::anyhow!("SSE: stream read error: {e}")),
                    None => return Ok(StreamEnd::Eof),
                };

                // Split on bytes, decode per complete line.
                let lines = splitter.push(&bytes)?;
                for line in lines {
                    let text = match line {
                        SseLine::Text(t) => t,
                        SseLine::Invalid => {
                            warn!("SSE: dropping event with a non-UTF-8 line");
                            skip_event = true;
                            event_type.clear();
                            event_data.clear();
                            event_id = None;
                            continue;
                        }
                    };
                    let end = process_sse_line(
                        &text,
                        &mut skip_event,
                        &mut event_type,
                        &mut event_data,
                        &mut event_id,
                        last_event_id,
                        &state,
                        tx,
                    ).await?;
                    if let Some(e) = end {
                        return Ok(e);
                    }
                }
            }
            _ = &mut watchdog => {
                warn!("SSE: watchdog triggered — no data for {WATCHDOG_SECS}s, reconnecting");
                return Ok(StreamEnd::Watchdog);
            }
        }
    }
}

/// Process one SSE line.  Returns `Some(StreamEnd)` if the loop should stop.
#[allow(clippy::too_many_arguments)]
async fn process_sse_line(
    line: &str,
    skip_event: &mut bool,
    event_type: &mut String,
    event_data: &mut String,
    event_id: &mut Option<String>,
    last_event_id: &mut Option<String>,
    state: &AppState,
    tx: &mpsc::Sender<SyncEvent>,
) -> Result<Option<StreamEnd>> {
    // Blank line = dispatch event.
    if line.is_empty() {
        if std::mem::take(skip_event) {
            event_type.clear();
            event_data.clear();
            *event_id = None;
            return Ok(None);
        }
        if !event_data.is_empty() {
            let dispatch_result =
                dispatch_event(event_type, event_data, event_id, last_event_id, state, tx).await?;
            if dispatch_result {
                return Ok(Some(StreamEnd::ChannelClosed));
            }
        }
        // Reset for next event.
        event_type.clear();
        event_data.clear();
        *event_id = None;
        return Ok(None);
    }

    if *skip_event {
        return Ok(None);
    }

    // Comment line (keep-alive pings, etc.) — no action.
    if line.starts_with(':') {
        debug!("SSE: comment: {line}");
        return Ok(None);
    }

    // Field lines.
    if let Some(value) = line.strip_prefix("event:") {
        *event_type = value.trim_start().to_string();
    } else if let Some(value) = line.strip_prefix("data:") {
        let value = value.trim_start();
        anyhow::ensure!(
            event_data.len() + value.len() < MAX_SSE_LINE,
            "SSE: event payload larger than {MAX_SSE_LINE} bytes"
        );
        if !event_data.is_empty() {
            event_data.push('\n');
        }
        event_data.push_str(value);
    } else if let Some(value) = line.strip_prefix("id:") {
        *event_id = Some(value.trim_start().to_string());
    }
    // `retry:` field ignored (we control backoff ourselves).

    Ok(None)
}

/// Parse and dispatch one complete SSE event.
///
/// Returns `true` if the downstream channel is closed (caller should stop).
async fn dispatch_event(
    event_type: &str,
    event_data: &str,
    event_id: &Option<String>,
    last_event_id: &mut Option<String>,
    state: &AppState,
    tx: &mpsc::Sender<SyncEvent>,
) -> Result<bool> {
    debug!(event_type, "SSE: dispatching event");

    // F4 / Task 8: org-policy pushes. The backend sends a full signed
    // `org_policy.v1` envelope; policy is applied only from its verified
    // payload (both flags), never from the unsigned siblings. Applying also
    // flips the live third-party-inference atomic, so it takes effect
    // without a daemon restart.
    if event_type == "managed_paths_policy_update" || event_type == "inference_policy_update" {
        #[derive(serde::Deserialize)]
        struct PolicyEvent {
            #[serde(default)]
            mode: Option<String>,
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            signed: Option<Envelope>,
        }
        if let Ok(w) = serde_json::from_str::<PolicyEvent>(event_data) {
            let (mode, enabled) = if event_type == "managed_paths_policy_update" {
                (w.mode.as_deref(), None)
            } else {
                (None, w.enabled)
            };
            if crate::sync::trust_apply::apply_org_policy(state, w.signed.as_ref(), mode, enabled) {
                debug!(event_type, "org policy applied from verified statement");
            }
        }
    }

    // A rollback or discarded draft sends an ordinary `install`; the optional
    // `replace_local_edit` field says the person asked for the catalog copy back
    // over their uploaded edit. Recorded before the install is handled.
    if event_type == "install" {
        if let Some(skill_id) = install_replaces_local_edit(event_data) {
            crate::managed_paths::local_edits::mark_branch_cleared(state, &skill_id);
        }
    }

    // A snapshot row with `restore_edit` is the standing order (a Discard edit
    // or roll back this device missed): record it before the snapshot is read.
    if event_type == "snapshot" {
        for (skill_id, desired_at) in snapshot_restore_orders(event_data) {
            crate::managed_paths::local_edits::apply_restore_order(
                state,
                &skill_id,
                desired_at.as_deref(),
            );
        }
    }

    // F3: admin resolved a drift event. Apply the resolution locally and ack
    // the backend. Spawned as its own task so SSE dispatch isn't blocked on
    // the disk + HTTP round-trip.
    //
    // Windows: an MCP or plugin resolution is held (it edits a client config
    // or plugin file, Clients plan); it is not acked, so the backend keeps it
    // pending. Skill resolutions run.
    if event_type == "managed_paths_drift_resolution" {
        #[derive(serde::Deserialize)]
        struct WireDriftResolution {
            drift_id: String,
            slug: String,
            kind: String,
            resolution: String,
            /// The drift row's hash, when the backend sends it: picks the right
            /// quarantined copy of a file moved aside more than once.
            #[serde(default)]
            current_hash: Option<String>,
            /// The backend understands a failed `put_back` ack.
            #[serde(default)]
            failure_ack: bool,
        }
        match serde_json::from_str::<WireDriftResolution>(event_data) {
            Ok(w)
                if w.kind != "skill"
                    && scenery_core::platform::require_client_config_ready(
                        "drift resolution of an MCP or plugin entry",
                    )
                    .is_err() =>
            {
                debug!(drift_id = %w.drift_id, kind = %w.kind, "drift: resolution held on Windows; not acked");
            }
            Ok(w) => {
                let state_arc: Arc<AppState> = Arc::new(state.clone());
                let registry_url = state
                    .get_sync_state("registry_url")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                tokio::spawn(async move {
                    if registry_url.is_empty() {
                        warn!("drift: no registry_url in sync_state — cannot ack resolution");
                        return;
                    }
                    if let Err(e) = crate::managed_paths::drift::handle_drift_resolution_for(
                        state_arc,
                        registry_url,
                        w.drift_id,
                        w.slug,
                        w.kind,
                        w.resolution,
                        crate::managed_paths::drift::DriftResolutionExtras {
                            current_hash: w.current_hash,
                            failure_ack: w.failure_ack,
                        },
                    )
                    .await
                    {
                        if !crate::managed_paths::put_back::is_logged_refusal(&e) {
                            warn!(error = %e, "drift: resolution handler failed");
                        }
                    }
                });
            }
            Err(e) => {
                warn!(error = %e, "drift: malformed managed_paths_drift_resolution payload");
            }
        }
    }

    let parsed = match parse_sync_event(event_type, event_data) {
        Ok(e) => e,
        Err(e) => {
            warn!(event_type, error = %e, "SSE: failed to parse event — skipping");
            return Ok(false);
        }
    };

    // Persist last_event_id so reconnects resume correctly.
    if let Some(id) = event_id {
        *last_event_id = Some(id.clone());
        // Best-effort persist — do not abort on error.
        if let Err(e) = state.set_sync_state("last_event_id", id) {
            warn!(error = %e, "SSE: failed to persist last_event_id");
        }
    }

    // Forward to reconciler.
    match tx.send(parsed).await {
        Ok(()) => Ok(false),
        Err(_) => Ok(true), // channel closed
    }
}

// ── SyncEvent types ───────────────────────────────────────────────────────────

/// An event received over the SSE stream.
#[derive(Debug, Clone)]
pub enum SyncEvent {
    /// Full desired-state snapshot (sent on first connect and after long gaps).
    Snapshot {
        installations: Vec<InstallationRecord>,
        /// MCP installation desired-state from the snapshot payload.
        /// `None` when the backend is older and omits the key entirely —
        /// the reconciler must leave existing installs untouched.
        /// `Some(vec![])` is a real desired state of zero MCP servers —
        /// the reconciler must reconcile existing installs away. These two
        /// cases were conflated as a plain `Vec` (both collapsed to empty)
        /// until the fix for the kill-switch bug where an `Option<Vec<_>>`
        /// was introduced to tell them apart.
        mcp_installations: Option<Vec<McpInstallationRecord>>,
        /// Plugin installation desired-state from the snapshot payload
        /// (backend `plugin_installations` key — RB1). Delivers plugins
        /// durably to a device that wasn't connected when the live
        /// `install_plugin` SSE delta fired (a backfilled device, or any
        /// device reconnecting after a dropped delta). Empty when the
        /// backend is older and does not emit the key.
        plugin_installations: Vec<PluginInstallationRecord>,
        /// Durable artifact-revocation list (broadcast-model revoke).
        /// `None` when the backend omits the `revocations` key entirely
        /// (older backend) — the reconciler must leave the local revocation
        /// cache untouched in that case, exactly like `mcp_installations:
        /// None` above. `Some(vec![])` is a real "nothing is revoked right
        /// now" and must clear the local cache — that's how an admin
        /// "unblock" propagates: the entry just drops out of the list.
        revocations: Option<Vec<RevocationRecord>>,
        /// Org-policy flags (`managed_paths_mode`, `block_third_party_inference`)
        /// snapshot reconcile (Card 3). `None` when the backend omits the
        /// `org_policy` key entirely (older backend) — the reconciler must
        /// leave both the persisted `sync_state` and any live atomic
        /// untouched. Each field *inside* [`OrgPolicySnapshot`] carries the
        /// same "absent means no change" semantics independently, so a
        /// backend can report one flag without having to know the other's
        /// current value.
        org_policy: Option<OrgPolicySnapshot>,
        /// The org this snapshot is for. Compared with (or TOFU-pinned as)
        /// `sync_state.org_id`; statements must name the same org.
        org_id: Option<String>,
    },
    /// Immediately remove a revoked artifact (broadcast-model kill switch).
    /// `version: None` means "the whole artifact, every version" — the
    /// default scope when an admin revokes without pinning a version.
    Revoke {
        artifact_type: String,
        artifact_key: String,
        version: Option<String>,
    },
    /// Live "unblock" push (Bug 2 fix, broadcast-model revoke's mirror
    /// image). Before this, `unrevoke_artifact` sent nothing live — a
    /// connected daemon only converged on its next periodic
    /// `GET /api/sync/snapshot` poll or SSE reconnect (up to
    /// `SYNC_INTERVAL_SECS`, ~5 minutes). This clears the local revocation
    /// gate immediately. Does NOT reinstall anything — same "unblock
    /// doesn't resurrect state" rule every other revoke/unrevoke path in
    /// this codebase follows; the user reinstalls explicitly.
    Unrevoke {
        artifact_type: String,
        artifact_key: String,
        version: Option<String>,
        /// `scenery.revocation.v1` `status=cleared` statement. Without a
        /// valid one the local revocation stays.
        signed: Option<Envelope>,
    },
    /// Install (or re-activate) a specific skill version.
    Install {
        installation_id: Uuid,
        skill_id: String,
        version: String,
        /// Installation source, if the backend sends it. `"migrated:local"` signals that
        /// this skill was adopted from a local path and has no downloadable artifact in the
        /// registry (the catalog stub uses a phantom `migrated/<slug>/0.0.0.cskill` key).
        /// `None` when the backend does not yet include this field (older backend versions).
        source: Option<String>,
    },
    /// Deactivate a skill (keep files; remove active symlink).
    Deactivate {
        installation_id: Uuid,
        skill_id: String,
        /// The owner uninstalled their own private skill from the portal
        /// (`reason: "user_uninstall"`): remove it for good. Absent = false.
        user_uninstall: bool,
    },
    /// The portal's clean "Merge update" (Phase 9b): the server stored a merge of
    /// the catalog head into this device's branch; download and apply it.
    SkillMerge {
        event: crate::managed_paths::skill_merge::MergeEvent,
    },
    /// Purge a skill (delete files and SQLite row).
    Purge {
        installation_id: Uuid,
        skill_id: String,
    },
    /// Install (or re-configure) a managed MCP server.
    InstallMcp {
        installation_id: Uuid,
        mcp_server_id: Uuid,
        mcp_server_name: String,
        package_source: String,
        version_pin: Option<String>,
        server_config: Option<serde_json::Value>,
        auth_type: String,
        gateway_server_id: Option<String>,
        /// Full gateway proxy URL for a credential-brokered server. When set,
        /// the daemon connects here (with its own portal JWT) instead of the
        /// raw backend — the upstream URL and its credential stay server-side.
        gateway_url: Option<String>,
        /// Signed `mcp_server.v1` statement. Required to install.
        signed: Option<Envelope>,
        /// The backend's `source` of the installation (`plugin:<slug>` for a
        /// plugin's MCP server). `None` from a backend that does not send it.
        source: Option<String>,
    },
    /// Deactivate (remove) a managed MCP server.
    DeactivateMcp {
        installation_id: Uuid,
        mcp_server_id: Uuid,
    },
    /// Install a governed plugin as a self-contained Claude Code plugin
    /// (registered in the local `scenery` marketplace, bundling its skills).
    InstallPlugin {
        installation_id: Uuid,
        plugin_slug: String,
        plugin_name: String,
        description: String,
        version: String,
        author: String,
        skills: Vec<PluginSkillRef>,
    },
    /// Deactivate (remove) a governed plugin from Claude Code.
    DeactivatePlugin {
        installation_id: Uuid,
        plugin_slug: String,
    },
}

/// A skill reference carried by an `install_plugin` event.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PluginSkillRef {
    pub skill_id: String,
    pub version: String,
}

/// One entry in a [`SyncEvent::Snapshot`] skill installations list.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct InstallationRecord {
    pub installation_id: Uuid,
    pub skill_id: String,
    pub version: String,
    /// `"desired"` | `"installing"` | `"installed"` | `"deactivated"` | `"removed"` | `"error"`
    pub state: String,
    /// Installation source. `"migrated:local"` for locally-adopted skills with no artifact in
    /// the registry. `None` when the backend does not yet emit this field (older backends).
    #[serde(default)]
    pub source: Option<String>,
    /// The skill's folder name on this device, when it differs from
    /// `skill_id`: an adopted skill registered under its own name because
    /// another user's private skill held the folder name. `None` when they
    /// match (and from older backends).
    #[serde(default)]
    pub local_slug: Option<String>,
    /// Phase 9a: `"own"` (the user's own private skill) or `"catalog"`. Decides
    /// what an edit of the skill becomes (a new version or a branch). `None`
    /// from a backend older than 9a.
    #[serde(default)]
    pub authorship: Option<String>,
    /// `"none"` | `"own"` | `"branch"`: what the backend recorded for this
    /// device's install (runner >= 2.5.0 reports it).
    #[serde(default)]
    pub branch_state: Option<String>,
    #[serde(default)]
    pub base_version: Option<String>,
    /// The backend row's `desired_at` (RFC 3339): bumped whenever the portal
    /// (re)installs or updates this device's installation. Tells a portal
    /// reinstall from the installation the user removed here
    /// (`device_uninstall_outbox`). `None` from an older backend.
    #[serde(default)]
    pub desired_at: Option<String>,
}

/// One entry in a [`SyncEvent::Snapshot`] plugin installations list.
///
/// Mirrors the fields from a live `install_plugin` event payload (built by
/// the same `build_install_plugin_payload` the backend uses for the SSE
/// delta — see RB1 brief), plus a `state` field so the snapshot reconciler
/// knows the desired disposition, exactly like [`McpInstallationRecord`].
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PluginInstallationRecord {
    pub installation_id: Uuid,
    pub plugin_slug: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub skills: Vec<PluginSkillRef>,
    /// `"desired"` | `"installing"` | `"installed"` | `"deactivated"` | `"removed"`
    pub state: String,
    /// The backend row's `desired_at` (RFC 3339): bumped whenever the portal
    /// (re)installs or updates this device's installation. Tells a portal
    /// reinstall from the installation the user removed here
    /// (`device_uninstall_outbox`). `None` from an older backend.
    #[serde(default)]
    pub desired_at: Option<String>,
}

/// One entry in a [`SyncEvent::Snapshot`] MCP installations list.
///
/// Mirrors the fields from a live `install_mcp` event payload, plus a
/// `state` field so the snapshot reconciler knows the desired disposition.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct McpInstallationRecord {
    pub installation_id: Uuid,
    pub mcp_server_id: Uuid,
    pub mcp_server_name: String,
    pub package_source: String,
    pub version_pin: Option<String>,
    pub server_config: Option<serde_json::Value>,
    pub auth_type: String,
    pub gateway_server_id: Option<String>,
    /// Gateway proxy URL for credential-brokered servers. `#[serde(default)]`
    /// so snapshots from older backends parse with `None`.
    #[serde(default)]
    pub gateway_url: Option<String>,
    /// Signed `mcp_server.v1` statement for this record.
    #[serde(default)]
    pub signed: Option<Envelope>,
    /// `"desired"` | `"installing"` | `"installed"` | `"deactivated"` | `"removed"`
    pub state: String,
    /// The backend's `source` of the installation (`plugin:<slug>` for a
    /// plugin's MCP server). `None` from a backend that does not send it.
    #[serde(default)]
    pub source: Option<String>,
    /// The backend row's `desired_at` (RFC 3339): bumped whenever the portal
    /// (re)installs or updates this device's installation. Tells a portal
    /// reinstall from the installation the user removed here
    /// (`device_uninstall_outbox`). `None` from an older backend.
    #[serde(default)]
    pub desired_at: Option<String>,
}

/// One entry in a [`SyncEvent::Snapshot`] / live `revoke` revocation list.
///
/// `artifact_key` is the skill slug, the MCP server's UUID (as a string), or
/// the plugin slug — whatever `artifact_type` says it is. There is no FK or
/// typed union on the wire; the reconciler dispatches on `artifact_type`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RevocationRecord {
    pub artifact_type: String,
    pub artifact_key: String,
    /// `None` (or an absent field) means "the whole artifact, every version".
    #[serde(default)]
    pub version: Option<String>,
    /// `scenery.revocation.v1` statement. Optional for `revoked` (revoking
    /// needs no proof); required for a `cleared` entry to lift anything.
    #[serde(default)]
    pub signed: Option<Envelope>,
}

/// Org-policy flags carried by a [`SyncEvent::Snapshot`]'s `org_policy` key
/// (Card 3 — org-policy snapshot reconcile). Every field is independently
/// `Option`: a `None` field means the backend didn't report a value for it
/// in this snapshot (either an older backend that predates the field, or
/// simply nothing to say), and must NOT overwrite the existing persisted
/// value or live atomic. This mirrors the live SSE delta handlers
/// (`managed_paths_policy_update`, `inference_policy_update`) field-for-field
/// so a reconnecting/polling runner converges on exactly the state a live
/// toggle would have produced.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct OrgPolicySnapshot {
    #[serde(default)]
    pub managed_paths_mode: Option<String>,
    #[serde(default)]
    pub block_third_party_inference: Option<bool>,
    /// `scenery.org_policy.v1` statement. Org policy is applied only from its
    /// verified payload; the unsigned siblings above are ignored.
    #[serde(default)]
    pub signed: Option<Envelope>,
}

// ── Wire types (SSE JSON payloads) ────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
struct WireSnapshot {
    installations: Vec<InstallationRecord>,
    /// MCP installation desired-state list.  `#[serde(default)]` so a
    /// snapshot from an older backend that omits the key entirely parses
    /// to `None` rather than failing deserialization. A present-but-empty
    /// `"mcp_installations": []` parses to `Some(vec![])` — distinct from
    /// `None`, since the two mean different things to the reconciler (see
    /// `SyncEvent::Snapshot::mcp_installations`).
    #[serde(default)]
    mcp_installations: Option<Vec<McpInstallationRecord>>,
    /// Plugin installation desired-state list (RB1).  `#[serde(default)]` so
    /// snapshots from older backends (which do not emit the key) parse
    /// successfully with an empty vec rather than failing deserialization.
    #[serde(default)]
    plugin_installations: Vec<PluginInstallationRecord>,
    /// Durable artifact-revocation list (broadcast-model revoke).
    /// `#[serde(default)]` so a backend that doesn't yet emit this key
    /// parses to `None`, not `Some(vec![])` — see
    /// `SyncEvent::Snapshot::revocations`'s doc comment for why that
    /// distinction matters (it's the exact same `None` vs `Some(vec![])`
    /// pattern as `mcp_installations` above).
    #[serde(default)]
    revocations: Option<Vec<RevocationRecord>>,
    /// Org-policy flags (Card 3). `#[serde(default)]` so a snapshot from a
    /// backend that predates this field parses to `None` — "no change" —
    /// rather than failing deserialization.
    #[serde(default)]
    org_policy: Option<OrgPolicySnapshot>,
    /// Top-level org id (contract item 3).
    #[serde(default)]
    org_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WireRevoke {
    artifact_type: String,
    artifact_key: String,
    #[serde(default)]
    version: Option<String>,
    /// Not currently consumed — the daemon stamps its own local
    /// `revoked_at` on write. Present on the wire for forward-compat /
    /// future audit enrichment.
    #[allow(dead_code)]
    #[serde(default)]
    revoked_at: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WireUnrevoke {
    artifact_type: String,
    artifact_key: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    signed: Option<Envelope>,
}

#[derive(Debug, serde::Deserialize)]
struct WireInstall {
    installation_id: Uuid,
    skill_id: String,
    version: String,
    /// Optional source field; omitted by older backends → `None`.
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WireDeactivate {
    installation_id: Uuid,
    skill_id: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WirePurge {
    installation_id: Uuid,
    skill_id: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct WireInstallMcp {
    pub installation_id: Uuid,
    pub mcp_server_id: Uuid,
    pub mcp_server_name: String,
    pub package_source: String,
    pub version_pin: Option<String>,
    pub server_config: Option<serde_json::Value>,
    pub auth_type: String,
    pub gateway_server_id: Option<String>,
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub signed: Option<Envelope>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct WireDeactivateMcp {
    pub installation_id: Uuid,
    pub mcp_server_id: Uuid,
}

#[derive(Debug, serde::Deserialize)]
struct WireInstallPlugin {
    installation_id: Uuid,
    plugin_slug: String,
    #[serde(default)]
    plugin_name: String,
    #[serde(default)]
    description: String,
    version: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    skills: Vec<PluginSkillRef>,
}

#[derive(Debug, serde::Deserialize)]
struct WireDeactivatePlugin {
    installation_id: Uuid,
    plugin_slug: String,
}

/// Wire payload for the `state` event. The daemon ignores `state` events with
/// `kind == "mcp"` that it doesn't recognize — same pattern as skill state events.
#[derive(Debug, serde::Deserialize)]
struct WireState {
    kind: Option<String>,
}

/// Parse a snapshot payload (`{"installations": [...], "mcp_installations":
/// [...]}`) into a [`SyncEvent::Snapshot`].
///
/// Shared by the SSE `snapshot` event handler below and by the daemon's
/// periodic snapshot-reconcile tick (`run_sync_tick` in `scenery-daemon`'s
/// `lib.rs`), which calls `GET /api/sync/snapshot` as a safety net against a
/// dropped SSE delta. Both paths must produce identical `SyncEvent`s so they
/// converge through the exact same reconciler diff logic.
pub fn snapshot_event_from_json(data: &str) -> Result<SyncEvent> {
    let wire: WireSnapshot = serde_json::from_str(data)
        .with_context(|| format!("failed to parse snapshot payload: {data}"))?;
    Ok(SyncEvent::Snapshot {
        installations: wire
            .installations
            .into_iter()
            .filter(installation_record_ok)
            .collect(),
        mcp_installations: wire.mcp_installations,
        plugin_installations: wire
            .plugin_installations
            .into_iter()
            .filter(plugin_record_ok)
            .collect(),
        revocations: wire
            .revocations
            .map(|r| r.into_iter().filter(revocation_record_ok).collect()),
        org_policy: wire.org_policy,
        org_id: wire.org_id.filter(|s| !s.is_empty()),
    })
}

// ── M1: names from the wire must be single safe path components ──────────────

/// Validate `value`; on failure log and return `false` so the caller drops
/// the event or record.
fn name_ok(what: &str, value: &str) -> bool {
    match validate_component(what, value) {
        Ok(()) => true,
        Err(e) => {
            warn!(error = %e, "SSE: dropping record with an unsafe name");
            false
        }
    }
}

fn opt_name_ok(what: &str, value: Option<&str>) -> bool {
    value.map_or(true, |v| name_ok(what, v))
}

fn installation_record_ok(r: &InstallationRecord) -> bool {
    name_ok("skill_id", &r.skill_id)
        && name_ok("version", &r.version)
        && opt_name_ok("local_slug", r.local_slug.as_deref())
}

fn plugin_skill_refs_ok(skills: &[PluginSkillRef]) -> bool {
    skills
        .iter()
        .all(|s| name_ok("skill_id", &s.skill_id) && name_ok("version", &s.version))
}

fn plugin_record_ok(r: &PluginInstallationRecord) -> bool {
    name_ok("plugin_slug", &r.plugin_slug)
        && name_ok("version", &r.version)
        && plugin_skill_refs_ok(&r.skills)
}

/// A revocation key becomes a path for skills and plugins; the version is
/// optional (`None` / empty means every version).
fn revocation_ok(artifact_type: &str, key: &str, version: Option<&str>) -> bool {
    let key_ok = match artifact_type {
        "skill" | "plugin" | "mcp_server" => name_ok("artifact_key", key),
        _ => true,
    };
    key_ok && opt_name_ok("version", version.filter(|v| !v.trim().is_empty()))
}

fn revocation_record_ok(r: &RevocationRecord) -> bool {
    revocation_ok(&r.artifact_type, &r.artifact_key, r.version.as_deref())
}

pub(crate) fn parse_sync_event(event_type: &str, data: &str) -> Result<SyncEvent> {
    match event_type {
        "snapshot" => snapshot_event_from_json(data),
        "install" => {
            let wire: WireInstall = serde_json::from_str(data)
                .with_context(|| format!("failed to parse install event: {data}"))?;
            anyhow::ensure!(
                name_ok("skill_id", &wire.skill_id) && name_ok("version", &wire.version),
                "install event has an unsafe skill_id or version"
            );
            Ok(SyncEvent::Install {
                installation_id: wire.installation_id,
                skill_id: wire.skill_id,
                version: wire.version,
                source: wire.source,
            })
        }
        "deactivate" => {
            let wire: WireDeactivate = serde_json::from_str(data)
                .with_context(|| format!("failed to parse deactivate event: {data}"))?;
            anyhow::ensure!(
                name_ok("skill_id", &wire.skill_id),
                "deactivate event has an unsafe skill_id"
            );
            Ok(SyncEvent::Deactivate {
                installation_id: wire.installation_id,
                skill_id: wire.skill_id,
                user_uninstall: wire.reason.as_deref() == Some("user_uninstall"),
            })
        }
        "purge" => {
            let wire: WirePurge = serde_json::from_str(data)
                .with_context(|| format!("failed to parse purge event: {data}"))?;
            anyhow::ensure!(
                name_ok("skill_id", &wire.skill_id),
                "purge event has an unsafe skill_id"
            );
            Ok(SyncEvent::Purge {
                installation_id: wire.installation_id,
                skill_id: wire.skill_id,
            })
        }
        "install_mcp" => {
            let wire: WireInstallMcp = serde_json::from_str(data)
                .with_context(|| format!("failed to parse install_mcp event: {data}"))?;
            Ok(SyncEvent::InstallMcp {
                installation_id: wire.installation_id,
                mcp_server_id: wire.mcp_server_id,
                mcp_server_name: wire.mcp_server_name,
                package_source: wire.package_source,
                version_pin: wire.version_pin,
                server_config: wire.server_config,
                auth_type: wire.auth_type,
                gateway_server_id: wire.gateway_server_id,
                gateway_url: wire.gateway_url,
                signed: wire.signed,
                source: wire.source,
            })
        }
        "deactivate_mcp" => {
            let wire: WireDeactivateMcp = serde_json::from_str(data)
                .with_context(|| format!("failed to parse deactivate_mcp event: {data}"))?;
            Ok(SyncEvent::DeactivateMcp {
                installation_id: wire.installation_id,
                mcp_server_id: wire.mcp_server_id,
            })
        }
        "install_plugin" => {
            let wire: WireInstallPlugin = serde_json::from_str(data)
                .with_context(|| format!("failed to parse install_plugin event: {data}"))?;
            anyhow::ensure!(
                name_ok("plugin_slug", &wire.plugin_slug)
                    && name_ok("version", &wire.version)
                    && plugin_skill_refs_ok(&wire.skills),
                "install_plugin event has an unsafe slug, version or skill reference"
            );
            Ok(SyncEvent::InstallPlugin {
                installation_id: wire.installation_id,
                plugin_slug: wire.plugin_slug,
                plugin_name: wire.plugin_name,
                description: wire.description,
                version: wire.version,
                author: wire.author,
                skills: wire.skills,
            })
        }
        "deactivate_plugin" => {
            let wire: WireDeactivatePlugin = serde_json::from_str(data)
                .with_context(|| format!("failed to parse deactivate_plugin event: {data}"))?;
            anyhow::ensure!(
                name_ok("plugin_slug", &wire.plugin_slug),
                "deactivate_plugin event has an unsafe slug"
            );
            Ok(SyncEvent::DeactivatePlugin {
                installation_id: wire.installation_id,
                plugin_slug: wire.plugin_slug,
            })
        }
        "skill_merge" => {
            let ev: crate::managed_paths::skill_merge::MergeEvent = serde_json::from_str(data)
                .with_context(|| format!("failed to parse skill_merge event: {data}"))?;
            anyhow::ensure!(
                name_ok("skill_id", &ev.skill_id) && name_ok("version_id", &ev.version_id),
                "skill_merge event has an unsafe skill_id or version_id"
            );
            Ok(SyncEvent::SkillMerge { event: ev })
        }
        "revoke" => {
            // Broadcast-model kill switch: one event, fanned out to every
            // connected daemon in the org, for an admin revoking a skill,
            // MCP server, or plugin (whole-artifact or one version). See
            // `reconciler::spawn_revoke` for the teardown this triggers.
            let wire: WireRevoke = serde_json::from_str(data)
                .with_context(|| format!("failed to parse revoke event: {data}"))?;
            anyhow::ensure!(
                revocation_ok(
                    &wire.artifact_type,
                    &wire.artifact_key,
                    wire.version.as_deref()
                ),
                "revoke event has an unsafe key or version"
            );
            Ok(SyncEvent::Revoke {
                artifact_type: wire.artifact_type,
                artifact_key: wire.artifact_key,
                version: wire.version,
            })
        }
        "unrevoke" => {
            // Live "unblock" push (Bug 2 fix) — see `SyncEvent::Unrevoke`'s
            // doc comment. A brand-new event name is safe for runners that
            // predate it: the `other => anyhow::bail!(...)` arm below is
            // caught by `dispatch_event`, logged, and skipped, never
            // retried or crashed on.
            let wire: WireUnrevoke = serde_json::from_str(data)
                .with_context(|| format!("failed to parse unrevoke event: {data}"))?;
            anyhow::ensure!(
                revocation_ok(
                    &wire.artifact_type,
                    &wire.artifact_key,
                    wire.version.as_deref()
                ),
                "unrevoke event has an unsafe key or version"
            );
            Ok(SyncEvent::Unrevoke {
                artifact_type: wire.artifact_type,
                artifact_key: wire.artifact_key,
                version: wire.version,
                signed: wire.signed,
            })
        }
        "state" => {
            // The backend sends `state` events after PATCH-backs. Parse the `kind`
            // field and skip — reconciler state transitions are handled via PATCH
            // callbacks, not inbound state events. Log at DEBUG for observability.
            let wire: WireState = serde_json::from_str(data).unwrap_or(WireState { kind: None });
            let kind = wire.kind.as_deref().unwrap_or("unknown");
            debug!("SSE: received state event (kind={kind}) — no-op");
            // Return a no-op Snapshot with empty lists so the reconciler ignores
            // this without special-casing it. `mcp_installations: None` tells
            // the reconciler "no data in this event" (same meaning as an old
            // backend omitting the key) rather than "zero desired servers",
            // which would wipe existing MCP installs.
            Ok(SyncEvent::Snapshot {
                installations: vec![],
                mcp_installations: None,
                plugin_installations: vec![],
                revocations: None,
                org_policy: None,
                org_id: None,
            })
        }
        "managed_paths_policy_update" => {
            // F4: backend broadcasts this when the admin changes the org's
            // managed-paths enforcement mode.  Parse and stash the new mode in
            // the sync_state KV table so F3's reconciler can read it without
            // an extra API round-trip.
            //
            // Expected payload:
            //   {"org_id": "default", "mode": "quarantine", "updated_at": "..."}
            //
            // F3 reads `sync_state["managed_paths_mode"]` to decide whether to
            // quarantine, warn-only, or just audit unmanaged drops.
            // For F4 we only receive + persist — no filesystem action yet.
            #[derive(Debug, serde::Deserialize)]
            struct WireManagedPathsPolicy {
                mode: String,
                #[allow(dead_code)]
                org_id: Option<String>,
                #[allow(dead_code)]
                updated_at: Option<String>,
            }

            let wire: WireManagedPathsPolicy = serde_json::from_str(data).with_context(|| {
                format!("failed to parse managed_paths_policy_update event: {data}")
            })?;

            info!(mode = %wire.mode, "managed_paths: policy update received");

            // Return an empty snapshot so the reconciler produces no diff actions.
            // The caller (dispatch_event) persists the mode to sync_state because
            // it has access to AppState; parse_sync_event is a pure parser.
            Ok(SyncEvent::Snapshot {
                installations: vec![],
                mcp_installations: None,
                plugin_installations: vec![],
                revocations: None,
                org_policy: None,
                org_id: None,
            })
        }
        // Handled in `dispatch_event` (applied on disk, then acked). Nothing is
        // left for the reconciler, so it gets the same empty snapshot.
        "inference_policy_update" | "managed_paths_drift_resolution" => {
            // Task 8: handled in `dispatch_event` before this parser is
            // called (persist to sync_state + flip the live atomic) — no
            // reconciler action needed. Return an empty snapshot so the
            // reconciler produces no diff actions.
            Ok(SyncEvent::Snapshot {
                installations: vec![],
                mcp_installations: None,
                plugin_installations: vec![],
                revocations: None,
                org_policy: None,
                org_id: None,
            })
        }
        other => {
            anyhow::bail!("unknown SSE event type: '{other}'")
        }
    }
}

// ── Token refresh helper ──────────────────────────────────────────────────────

/// Attempt to refresh the stored JWT for `registry_url`.
///
/// Uses the existing token store (SQLite `auth_tokens`) and the SAME
/// persisted-backoff mechanism the daemon's periodic 60s token-refresh loop
/// (`refresh_one_tick` / `classify_refresh_failure` in
/// `scenery-daemon::lib`) already uses — `auth_tokens.
/// next_refresh_attempt_at` / `refresh_failures` / `last_refresh_status` are
/// one shared piece of state, not duplicated per call site. This matters for
/// bug-revoke-loop: before this, the SSE client called the bare, undetailed
/// `AuthClient::refresh` and tracked nothing durable, so a daemon RESTART
/// wiped out any notion of "this refresh token is dead" and re-entered the
/// tight loop from scratch. Now:
///   - a refresh attempt made while a prior failure's backoff window
///     (`next_refresh_attempt_at`) hasn't elapsed yet is skipped outright —
///     no network call — and this survives a restart, since the window is
///     read fresh from SQLite every time;
///   - a 401/403 from `/portal/auth/refresh` itself (the backend now
///     returns this for a revoked/inactive user, closing the loophole that
///     let refresh "succeed" forever) is classified via
///     `crate::classify_refresh_failure` and recorded via
///     `record_refresh_failure`, the exact exponential schedule (60s up to
///     1h) `refresh_one_tick` already uses for a dead refresh token.
///
/// On success, saves the new tokens back (which also clears the backoff
/// counters — see `save_tokens`), publishes the new access token to
/// `live_token` — so `SyncController::ensure_started`'s credential-
/// fingerprint comparison sees the token this connection is actually using
/// now, not a value frozen at spawn time (see the doc comment on
/// `SyncConfig::live_token`) — and returns the new access token.
async fn try_refresh_token(
    registry_url: &str,
    state: Arc<AppState>,
    live_token: &tokio::sync::RwLock<String>,
) -> Result<String> {
    let reg_url = registry_url.to_string();
    let state_clone = Arc::clone(&state);

    let new_access_token = tokio::task::spawn_blocking(move || {
        let row = load_tokens(&state_clone, &reg_url)
            .context("failed to load auth tokens for refresh")?
            .ok_or_else(|| anyhow::anyhow!("no stored token for {reg_url}"))?;

        // Honor the persisted backoff window set by a prior auth failure —
        // same guard `refresh_one_tick` applies, so the SSE path can't
        // hammer a refresh token the periodic loop already knows is dead
        // (or vice versa), and this holds across a daemon restart since the
        // window lives in SQLite, not in-process state.
        if let Some(next_at) = row.next_refresh_attempt_at {
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if next_at > now_unix {
                anyhow::bail!(
                    "refresh skipped — in backoff window after a prior auth failure \
                     ({} s remaining)",
                    next_at - now_unix
                );
            }
        }

        let client = AuthClient::new(&reg_url);
        match client.refresh_detailed(&row.refresh_token) {
            Ok(new_tokens) => {
                save_tokens(
                    &state_clone,
                    &reg_url,
                    &new_tokens.access_token,
                    &new_tokens.refresh_token,
                )
                .context("failed to save refreshed tokens")?;
                Ok(new_tokens.access_token)
            }
            Err(err) if err.is_user_revoked() => {
                scenery_core::auth::handle_user_revoked(&state_clone, &reg_url)
                    .context("failed to clear the revoked session")?;
                crate::managed_paths::tracked::reconcile(&state_clone);
                Err(anyhow::Error::new(scenery_core::auth::UserRevokedError))
            }
            Err(err) => {
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let (status_label, backoff) =
                    crate::classify_refresh_failure(&err, row.rejection_streak());
                let next_attempt_at = backoff.map(|secs| now_unix + secs as i64);
                if let Err(e) =
                    record_refresh_failure(&state_clone, &reg_url, status_label, next_attempt_at)
                {
                    warn!(error = %e, "SSE: failed to record refresh failure state");
                }
                Err(anyhow::Error::new(err).context("token refresh HTTP call failed"))
            }
        }
    })
    .await
    .context("token refresh task panicked")??;

    *live_token.write().await = new_access_token.clone();

    Ok(new_access_token)
}

// ── Unit tests ────────────────────────────────────────────────────────────────

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sse_client_tests.rs"]
mod tests;

/// The skill an `install` event asks to put back over its uploaded local edit
/// (`"replace_local_edit": true`), if it does.
pub(crate) fn install_replaces_local_edit(data: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Probe {
        skill_id: String,
        #[serde(default)]
        replace_local_edit: bool,
    }
    let p: Probe = serde_json::from_str(data).ok()?;
    p.replace_local_edit.then_some(p.skill_id)
}

/// The snapshot rows that carry `"restore_edit": true`, with their `desired_at`.
pub(crate) fn snapshot_restore_orders(data: &str) -> Vec<(String, Option<String>)> {
    #[derive(serde::Deserialize)]
    struct Row {
        skill_id: String,
        #[serde(default)]
        restore_edit: bool,
        #[serde(default)]
        desired_at: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Probe {
        #[serde(default)]
        installations: Vec<Row>,
    }
    let Ok(p) = serde_json::from_str::<Probe>(data) else {
        return Vec::new();
    };
    p.installations
        .into_iter()
        .filter(|r| r.restore_edit)
        .map(|r| (r.skill_id, r.desired_at))
        .collect()
}
