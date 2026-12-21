//! Integration tests for `SyncControllerHook` (R1): confirms that a
//! `BackendRegistry`'s `notify_tokens_saved` — the hook
//! `tools::handle_login_with_oauth`'s background task fires after the
//! `scenery_login` MCP tool saves fresh tokens — actually reaches
//! `SyncController::ensure_started` end to end, the same way `auth/reload`
//! already does for the CLI's `scenery auth login` path. Modeled on
//! `auth_dispatch_tests.rs`'s `reload_returns_inactive_without_token_and_is_idempotent`
//! and `get_portal_session_returns_full_session_on_success`.
//!
//! Also covers `ensure_started`'s credential-aware restart behavior directly
//! (the "needs re-auth" portal-badge bug): a daemon whose SSE loop is already
//! running must pick up a *newly saved* access token from a fresh `auth
//! pair`/`auth login`/`auth token` without a `daemon restart`, while a
//! second call with *unchanged* credentials must stay a cheap no-op (the
//! `hook_registers_device_exactly_once_even_when_fired_twice` test above
//! already covers that half end to end via the hook).
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use scenery_core::state::AppState;
use scenery_mcp::aggregator::BackendRegistry;
use tokio::sync::broadcast;

use crate::{SyncController, SyncControllerHook};

/// Force the SQLite fallback so these tests don't pollute the real macOS
/// keychain. Mirrors the identical helper in `auth_dispatch_tests.rs`.
struct KeychainOff {
    _g: std::sync::MutexGuard<'static, ()>,
}
static KEYCHAIN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
impl KeychainOff {
    fn enable() -> Self {
        let _g = KEYCHAIN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        KeychainOff { _g }
    }
}
impl Drop for KeychainOff {
    fn drop(&mut self) {
        // Re-assert rather than remove: `refresh_loop_tests`' `#[ctor]`
        // (`disable_real_keychain_for_tests`) sets this once for the whole
        // process; nothing in this binary should ever turn it back off.
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    }
}

fn bootstrap_state() -> (Arc<AppState>, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    (Arc::new(state), tmp)
}

/// End to end: a `scenery_login` MCP-tool login (simulated by saving
/// tokens directly, as the background task in `tools.rs` does) plus a
/// `notify_tokens_saved` call registers the device — without any CLI
/// `auth login`/`auth pair` call or daemon restart — and a second call is a
/// no-op that does not hit the registration endpoint again.
#[tokio::test]
async fn hook_registers_device_exactly_once_even_when_fired_twice() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let mock = server
        .mock("POST", "/api/devices/register")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-abc123"}"#)
        .expect(1) // registration must happen at most once, even if the hook fires twice
        .create_async()
        .await;

    // `ensure_started` now waits for a genuine SSE connection (not just a
    // successfully-spawned task) before reporting active — see
    // `ensure_started_reconnects_sse_when_saved_token_changes` below — so
    // this needs a reachable `/api/sync/events` mock too, or the assertion
    // below would time out waiting for a connection that can never happen.
    let sse_mock = server
        .mock("GET", "/api/sync/events")
        .match_header("authorization", "Bearer acc-tok")
        .match_header("x-device-id", "dev-abc123")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect_at_least(1)
        .create_async()
        .await;

    scenery_core::auth::save_tokens(&state, &registry_url, "acc-tok", "ref-tok")
        .expect("save_tokens");

    let (list_changed_tx, _rx) = broadcast::channel(16);
    let registry = Arc::new(BackendRegistry::new());
    let sync_controller = Arc::new(SyncController::new(
        registry_url.clone(),
        Arc::clone(&state),
        list_changed_tx,
        Arc::clone(&registry),
        None,
    ));
    registry.set_tokens_saved_hook(Arc::new(SyncControllerHook(Arc::clone(&sync_controller))));

    // Simulates the scenery_login MCP-tool background task's call after
    // `auth::save_tokens` succeeds (tools.rs's `handle_login_with_oauth`).
    registry.notify_tokens_saved().await;
    // A second login attempt (or any other caller) firing the same hook again
    // must not re-register the device — mirrors `auth/reload`'s idempotency.
    registry.notify_tokens_saved().await;

    assert!(
        sync_controller.ensure_started().await,
        "sync should be active after the hook registered the device"
    );

    let device_id = state
        .get_sync_state("device_id")
        .expect("get_sync_state should not error")
        .expect("device_id should be persisted after registration");
    assert_eq!(device_id, "dev-abc123");

    mock.assert_async().await;
    sse_mock.assert_async().await;
}

/// No auth token saved yet (e.g. a race where the hook fires before the
/// background task's `save_tokens` call lands) — must not panic and must
/// leave sync inactive, matching `auth/reload`'s existing behavior for the
/// same case.
#[tokio::test]
async fn hook_is_a_safe_noop_without_a_saved_token() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();
    let registry_url = "https://example.invalid".to_string();

    let (list_changed_tx, _rx) = broadcast::channel(16);
    let registry = Arc::new(BackendRegistry::new());
    let sync_controller = Arc::new(SyncController::new(
        registry_url,
        Arc::clone(&state),
        list_changed_tx,
        Arc::clone(&registry),
        None,
    ));
    registry.set_tokens_saved_hook(Arc::new(SyncControllerHook(Arc::clone(&sync_controller))));

    registry.notify_tokens_saved().await;

    assert!(
        !sync_controller.ensure_started().await,
        "sync must stay inactive when no token was ever saved"
    );
}

/// The actual bug fix under test: sync starts successfully with `tok-1`
/// (device `dev-1`), then the user re-authenticates — e.g. `scenery auth
/// pair` after the daemon's SSE connection went stale — saving a *different*
/// access token (`tok-2`) while the SSE task from the first start is still
/// running. Before the fix, `ensure_started`'s `guard.is_some()` check made
/// the second call an unconditional no-op: the daemon kept looping on
/// `tok-1` forever (only a full `daemon restart` picked up `tok-2`). After
/// the fix, `ensure_started` detects the changed on-disk fingerprint, tears
/// down the stale SSE-client + reconciler tasks, and reconnects with
/// `tok-2` — asserted here by mocking `GET /api/sync/events` separately per
/// bearer token and confirming *both* are actually hit.
#[tokio::test]
async fn ensure_started_reconnects_sse_when_saved_token_changes() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    // `register_device` posts on every call as of 1.0.90 (it no longer
    // short-circuits on a cached `sync_state["device_id"]`), so the
    // credential-change restart below re-registers: two `ensure_started`
    // calls, two registrations. That re-registration is the point — it is
    // what refreshes the backend's `agent_version`/`hostname` for this
    // device, and the endpoint is idempotent on `device_uuid`.
    let register_mock = server
        .mock("POST", "/api/devices/register")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-1"}"#)
        .expect(2)
        .create_async()
        .await;

    let sse_tok1 = server
        .mock("GET", "/api/sync/events")
        .match_header("authorization", "Bearer tok-1")
        .match_header("x-device-id", "dev-1")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect_at_least(1)
        .create_async()
        .await;

    let sse_tok2 = server
        .mock("GET", "/api/sync/events")
        .match_header("authorization", "Bearer tok-2")
        .match_header("x-device-id", "dev-1")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect_at_least(1)
        .create_async()
        .await;

    scenery_core::auth::save_tokens(&state, &registry_url, "tok-1", "ref-1")
        .expect("save_tokens tok-1");

    let (list_changed_tx, _rx) = broadcast::channel(16);
    let registry = Arc::new(BackendRegistry::new());
    let sync_controller = Arc::new(SyncController::new(
        registry_url.clone(),
        Arc::clone(&state),
        list_changed_tx,
        Arc::clone(&registry),
        None,
    ));

    assert!(
        sync_controller.ensure_started().await,
        "sync should start with tok-1"
    );
    // Let the spawned SSE task actually dial in with tok-1 before asserting.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    sse_tok1.assert_async().await;

    // Simulate `scenery auth pair` (or `auth login`/`auth token`) saving a
    // fresh access token while the daemon's SSE loop from above is still
    // running — the exact "needs re-auth" reproduction.
    scenery_core::auth::save_tokens(&state, &registry_url, "tok-2", "ref-2")
        .expect("save_tokens tok-2");

    assert!(
        sync_controller.ensure_started().await,
        "sync should still report active after reload with new credentials"
    );
    // Let the freshly-spawned replacement SSE task dial in with tok-2.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    sse_tok2.assert_async().await;

    register_mock.assert_async().await;
}

/// Round-2 regression: the SSE client's own internal 401-triggered token
/// refresh (`sse_client::try_refresh_token`) silently rotates the on-disk
/// access token via `save_tokens` — bypassing the `notify_tokens_saved` hook
/// entirely, since it's not a user-initiated auth action. Before this fix,
/// `RunningSync`'s credential fingerprint captured the token ONCE at spawn
/// time, so the next legitimate `ensure_started()` call (a genuinely
/// unrelated `auth pair`/`auth login`, or the `scenery_login` hook firing
/// again) compared the now-refreshed on-disk token against the STALE
/// spawn-time token, saw a spurious mismatch, and tore down + restarted a
/// perfectly healthy SSE connection for no reason.
///
/// This drives the real internal refresh path end to end: the SSE mock
/// returns 401 once, the mocked `/portal/auth/refresh` endpoint (matching
/// `AuthClient::refresh`'s shape — see `refresh_loop_tests.rs`) rotates
/// `tok-1` -> `tok-1-refreshed` with `device_id` unchanged, and the SSE
/// client reconnects and stays up. A subsequent `ensure_started()` call must
/// then be a true no-op: same task still running (proven by comparing the
/// spawned SSE task's `tokio::task::Id` before and after — a much stronger
/// assertion than "the mock got hit again", since a spurious restart reuses
/// the very same already-refreshed on-disk token and so would be invisible
/// to a plain request-count check).
#[tokio::test]
async fn ensure_started_is_noop_after_sse_clients_own_internal_refresh() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let register_mock = server
        .mock("POST", "/api/devices/register")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-1"}"#)
        .expect(1)
        .create_async()
        .await;

    // First connection attempt: the SSE client dials in with the original
    // token and is told it's unauthorized (simulating the access token
    // having expired server-side moments after sync started).
    let sse_401 = server
        .mock("GET", "/api/sync/events")
        .match_header("authorization", "Bearer tok-1")
        .match_header("x-device-id", "dev-1")
        .with_status(401)
        .expect(1)
        .create_async()
        .await;

    // `sse_client::try_refresh_token` calls `AuthClient::refresh`, which
    // POSTs to `/portal/auth/refresh` with `{"refresh_token": "..."}` (see
    // `AuthClient::refresh_detailed` in scenery-core/src/auth.rs and its
    // mock shape in `refresh_loop_tests.rs`).
    let refresh_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"access_token":"tok-1-refreshed","refresh_token":"ref-1-refreshed","token_type":"bearer"}"#,
        )
        .expect(1)
        .create_async()
        .await;

    // After the internal refresh, the SSE client immediately reconnects with
    // the new token and this time succeeds (empty body -> clean EOF -> the
    // client's normal reconnect loop keeps re-dialing this same mock, which
    // is fine — we don't rely on request counts to prove no restart below).
    let sse_ok = server
        .mock("GET", "/api/sync/events")
        .match_header("authorization", "Bearer tok-1-refreshed")
        .match_header("x-device-id", "dev-1")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect_at_least(1)
        .create_async()
        .await;

    scenery_core::auth::save_tokens(&state, &registry_url, "tok-1", "ref-1")
        .expect("save_tokens tok-1");

    let (list_changed_tx, _rx) = broadcast::channel(16);
    let registry = Arc::new(BackendRegistry::new());
    let sync_controller = Arc::new(SyncController::new(
        registry_url.clone(),
        Arc::clone(&state),
        list_changed_tx,
        Arc::clone(&registry),
        None,
    ));

    assert!(
        sync_controller.ensure_started().await,
        "sync should start with tok-1"
    );

    // Give the SSE task time to: dial with tok-1, get 401, refresh via
    // /portal/auth/refresh, and reconnect with tok-1-refreshed.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sse_401.assert_async().await;
    refresh_mock.assert_async().await;
    sse_ok.assert_async().await;

    // The on-disk token has genuinely rotated — confirms the internal
    // refresh actually happened, not just that the mocks were configured.
    let on_disk = scenery_core::auth::load_all_tokens(&state)
        .expect("load_all_tokens")
        .into_iter()
        .find(|r| r.registry_url == registry_url)
        .expect("token row should exist")
        .access_token;
    assert_eq!(
        on_disk, "tok-1-refreshed",
        "internal refresh should have rotated the on-disk token"
    );

    // Capture the identity of the currently-running SSE task before the
    // second `ensure_started()` call.
    let task_id_before = {
        let guard = sync_controller.handle.lock().await;
        guard
            .as_ref()
            .expect("sync subsystem should still be running")
            .sse_abort
            .id()
    };

    // The actual assertion: a later `ensure_started()` call (device_id
    // unchanged) must be a true no-op — it must NOT abort/restart the SSE
    // task that already picked up the refreshed token on its own.
    assert!(
        sync_controller.ensure_started().await,
        "sync should still report active"
    );

    let task_id_after = {
        let guard = sync_controller.handle.lock().await;
        guard
            .as_ref()
            .expect("sync subsystem should still be running")
            .sse_abort
            .id()
    };

    assert_eq!(
        task_id_before, task_id_after,
        "ensure_started must not abort/restart the SSE task after the \
         client's own internal refresh — same on-disk token, same device_id, \
         should be a no-op (this is what fails against the pre-fix \
         spawn-time-frozen fingerprint)"
    );

    // No second device registration, and neither endpoint the running
    // connection wasn't already using should have been touched.
    register_mock.assert_async().await;
}

/// Regression test for fix-round-1 of the same bug this file is about:
/// `run_daemon`'s RUN2 boot section used to `.await` `ensure_started()`
/// directly, sequentially *before* `UnixListener::bind` further down in
/// `lib.rs`. Before `ensure_started` waited on a real connection it returned
/// in sub-millisecond time (spawn-and-return), so awaiting it inline at boot
/// was harmless. After making it wait (bounded, up to
/// `SSE_CONNECT_CONFIRM_TIMEOUT`) for a genuine SSE connection, awaiting it
/// inline at boot would delay the socket bind itself by up to that timeout
/// whenever a token exists and the connect is slow or hangs — a registry
/// hiccup, wifi/VPN reconnect. That is exactly the window in which the
/// shim's socket-connect probe (2 s timeout, `scenery-mcp/src/backend.rs`)
/// fails and latches every AI client's shim into `DaemonRequired` for the
/// rest of its session (`scenery-shim/src/lib.rs`, no retry) — a worse
/// failure mode than the false "could not start syncing" message this whole
/// fix targets. `run_daemon` now fires `ensure_started()` via `tokio::spawn`
/// instead of awaiting it inline.
///
/// `run_daemon` itself can't be exercised directly in a unit test (it always
/// bootstraps `AppState` in the real platform data directory and only
/// returns on SIGTERM), so this proves the invariant its fix relies on
/// directly: spawning `ensure_started()` (exactly as `run_daemon` does) must
/// not delay whatever the boot sequence does immediately afterward —
/// modeled here by an actual `UnixListener::bind` + `accept`, the real next
/// step `run_daemon` takes. The "registry" is a raw TCP listener that
/// accepts the connection and then never responds, so the SSE client's
/// `req.send().await` (deliberately given no response timeout — see
/// `sse_client.rs`'s doc comment) hangs indefinitely. If `run_daemon`'s boot
/// call ever regresses back to `ensure_started().await` directly, the
/// equivalent of that hang would show up here as this test timing out
/// instead of finishing in well under a second.
#[cfg(unix)]
#[tokio::test]
async fn boot_time_sync_start_does_not_block_socket_accept() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    // A "registry" that accepts the TCP connection and then never responds —
    // simulates a hung/slow connection, not a fast rejection. Accepted
    // sockets are held in `held` for the life of the loop so the connection
    // genuinely stays open (never closed/reset) rather than getting an
    // immediate EOF.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind hanging registry listener");
    let port = listener.local_addr().expect("local_addr").port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let registry_url = format!("http://127.0.0.1:{port}");

    // Pre-seed a token AND a cached device_id so `register_device` takes its
    // early-return path (no network call) — isolating this test to the SSE
    // connect specifically, which is where the real bug's hang would land.
    scenery_core::auth::save_tokens(&state, &registry_url, "tok-1", "ref-1").expect("save_tokens");
    state
        .set_sync_state("device_id", "dev-1")
        .expect("set device_id");

    let (list_changed_tx, _rx) = broadcast::channel(16);
    let sync_controller = Arc::new(SyncController::new(
        registry_url,
        Arc::clone(&state),
        list_changed_tx,
        Arc::new(BackendRegistry::new()),
        None,
    ));

    // The timed block below mirrors `run_daemon`'s actual boot sequence:
    // start the sync subsystem (RUN2), then immediately bind the daemon's
    // Unix socket and accept a connection (the real next step `run_daemon`
    // takes). The whole sequence — not just the bind+accept in isolation —
    // is wrapped in one bounded timeout: if the sync-start step regressed to
    // `ensure_started().await` directly (blocking), the bind+accept below
    // would never even begin running until the background sync attempt
    // finished (up to `SSE_CONNECT_CONFIRM_TIMEOUT`, 8s), which is what
    // would trip the 1s timeout here. Timing only the bind+accept step in
    // isolation would miss that regression entirely, since binding a Unix
    // socket is fast on its own — the bug is in how long it takes to *reach*
    // that step.
    let socket_dir = tempfile::tempdir().expect("tempdir");
    let socket_path = socket_dir.path().join("agent.sock");
    // Holds the spawned sync task's handle so it can be aborted once the
    // timed block below finishes — assigned *inside* that block (not
    // returned as its tail expression, which clippy's `async_yields_async`
    // flags as likely-accidental since a `JoinHandle` is itself awaitable).
    let mut sync_task: Option<tokio::task::JoinHandle<()>> = None;
    let boot_then_accept = async {
        // Mirrors `run_daemon`'s RUN2 section exactly: fire-and-forget,
        // never awaited inline before the boot sequence continues.
        let boot_sync_controller = Arc::clone(&sync_controller);
        sync_task = Some(tokio::spawn(async move {
            boot_sync_controller.ensure_started().await;
        }));

        let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind unix socket");
        let client = tokio::net::UnixStream::connect(&socket_path)
            .await
            .expect("connect to daemon socket");
        let (server_side, _) = listener.accept().await.expect("accept shim connection");
        drop(client);
        drop(server_side);
    };

    tokio::time::timeout(std::time::Duration::from_secs(1), boot_then_accept)
        .await
        .expect(
            "the boot sequence (start sync, then bind+accept the daemon socket) must \
             complete promptly even with a slow/hanging SSE connect attempt in flight \
             — if this times out, `ensure_started()` is being awaited inline again \
             somewhere before the socket bind instead of fired-and-forgotten",
        );
    let sync_task = sync_task.expect("sync task should have been spawned");

    // Clean up the still-hanging background sync attempt rather than leaving
    // it to be dropped implicitly at test end.
    sync_task.abort();
}

/// Reproduces the testhost reconnect-storm trace: `auth pair` writes a new
/// `device_id` to `sync_state` while an already-running SSE client task is
/// mid-backoff after a failed attempt with the OLD id. Unlike the access
/// token (`live_token`, refreshed in place by the SSE client's own internal
/// 401 handling), `device_id` used to be captured once into `SyncConfig` at
/// spawn time and never re-read — so every reconnect attempt inside that
/// *same* task kept sending the stale `X-Device-ID`, the backend 404s
/// ("Device not found or not owned by this user") every time, and the
/// exponential backoff (1s -> 60s) never resets because it never sees a
/// clean connect.
///
/// This drives `sse_client::run` directly (not through `SyncController`) so
/// it isolates the task's *own* reconnect loop from `ensure_started`'s
/// separate (and already-correct) teardown-and-respawn path: the fix must
/// hold even if nothing ever calls `ensure_started` again after the
/// `device_id` changes underneath a connection that is still alive.
#[tokio::test]
async fn sse_client_reconnects_with_fresh_device_id_after_sync_state_change() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();
    state
        .set_sync_state("device_id", "dev-old")
        .expect("seed dev-old");

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    // First attempt: still carries the stale id from spawn time. The
    // backend's per-user device check 404s it — exactly the trace's symptom.
    let stale_attempt = server
        .mock("GET", "/api/sync/events")
        .match_header("x-device-id", "dev-old")
        .with_status(404)
        .expect(1)
        .create_async()
        .await;

    // Second attempt (after the 1s backoff): must carry the NEW id written
    // to `sync_state` while the task was sleeping, not the one it was
    // spawned with.
    let fresh_attempt = server
        .mock("GET", "/api/sync/events")
        .match_header("x-device-id", "dev-new")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect_at_least(1)
        .create_async()
        .await;

    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, mut connected_rx) = tokio::sync::watch::channel(false);
    let live_token = Arc::new(tokio::sync::RwLock::new("tok".to_string()));
    let config = crate::sync::SyncConfig {
        registry_url: registry_url.clone(),
        token: "tok".to_string(),
        device_id: "dev-old".to_string(),
        last_event_id: None,
        pusher: None,
        live_token,
    };

    let task = tokio::spawn(crate::sync::sse_client::run(
        config,
        Arc::clone(&state),
        event_tx,
        connected_tx,
    ));

    // Let the first (stale-id) attempt land and fail.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    stale_attempt.assert_async().await;

    // Simulate `auth pair` writing the new device_id while this task is
    // mid-backoff (1s sleep) after the failed first attempt.
    state
        .set_sync_state("device_id", "dev-new")
        .expect("write dev-new mid-backoff");

    // Wait past the 1s backoff so the retry fires, then confirm it used the
    // fresh id and actually connected.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        connected_rx
            .wait_for(|&connected| connected)
            .await
            .expect("connected_tx sender should not be dropped")
    })
    .await
    .expect("SSE client should connect with the fresh device_id within 3s");

    fresh_attempt.assert_async().await;

    task.abort();
}

/// The 1.0.90 fix: a device that already has a cached `device_id` must STILL
/// post to `/api/devices/register` on daemon start. Before this, the function
/// returned the cached id without a network call, so the backend's
/// `agent_version` for that device froze at whatever version first paired it
/// — a box six releases newer still advertised its original version in the
/// portal's fleet view, while liveness kept updating from the SSE connect so
/// nothing looked broken.
#[tokio::test]
async fn register_device_reregisters_when_device_id_is_already_cached() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    // Simulate a device that registered on an earlier run.
    state.set_sync_state("device_uuid", "uuid-cached").unwrap();
    state.set_sync_state("device_id", "dev-cached").unwrap();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let mock = server
        .mock("POST", "/api/devices/register")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "device_uuid": "uuid-cached" }),
        ))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-cached"}"#)
        .expect(1)
        .create_async()
        .await;

    let id = crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect("register_device");

    assert_eq!(id, "dev-cached");
    mock.assert_async().await;
}

/// Direct regression test for the portal-facing symptom the 1.0.90 fix
/// targets: the `agent_version` field posted on a re-registration (cached
/// `device_id` present) must be the binary's CURRENT version
/// (`CARGO_PKG_VERSION`), not something frozen at first pairing. Pairs with
/// `register_device_reregisters_when_device_id_is_already_cached` above,
/// which proves the call happens at all; this proves what it actually
/// reports.
#[tokio::test]
async fn register_device_reports_current_agent_version_even_with_cached_id() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    state.set_sync_state("device_uuid", "uuid-cached").unwrap();
    state.set_sync_state("device_id", "dev-cached").unwrap();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let mock = server
        .mock("POST", "/api/devices/register")
        .match_body(mockito::Matcher::PartialJson(serde_json::json!({
            "device_uuid": "uuid-cached",
            "agent_version": env!("CARGO_PKG_VERSION"),
        })))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-cached"}"#)
        .expect(1)
        .create_async()
        .await;

    crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect("register_device");

    mock.assert_async().await;
}

/// A registry that is down must not stop an already-registered daemon from
/// booting: the cached `device_id` is the fallback, so the daemon keeps its
/// identity and carries on rather than failing startup.
#[tokio::test]
async fn register_device_falls_back_to_cached_id_when_the_call_fails() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    state.set_sync_state("device_uuid", "uuid-cached").unwrap();
    state.set_sync_state("device_id", "dev-cached").unwrap();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let mock = server
        .mock("POST", "/api/devices/register")
        .with_status(503)
        .expect(1)
        .create_async()
        .await;

    let id = crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect("must fall back to the cached device_id rather than erroring");

    assert_eq!(id, "dev-cached");
    mock.assert_async().await;
}

/// With no cached id there is nothing to fall back to, so a failed
/// registration must surface as an error rather than inventing an identity.
#[tokio::test]
async fn register_device_errors_when_the_call_fails_and_nothing_is_cached() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let _mock = server
        .mock("POST", "/api/devices/register")
        .with_status(503)
        .expect(1)
        .create_async()
        .await;

    let err = crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect_err("no cached device_id means the failure must propagate");

    assert!(
        format!("{err:#}").contains("device registration failed"),
        "unexpected error: {err:#}"
    );
}

/// Sign out, then sign in again on the same Mac: the daemon's registration
/// must send the SAME `device_uuid` (the backend matches on user + uuid), so
/// the portal keeps one device row instead of listing a second one.
#[tokio::test]
async fn sign_out_then_sign_in_registers_with_the_same_device_uuid() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();
    state.set_sync_state("device_uuid", "uuid-stable").unwrap();
    state.set_sync_state("device_id", "dev-1").unwrap();

    state.clear_device_session().unwrap(); // what Sign out runs

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();
    let mock = server
        .mock("POST", "/api/devices/register")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "device_uuid": "uuid-stable" }),
        ))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"device_id":"dev-1"}"#)
        .expect(1)
        .create_async()
        .await;

    crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect("register_device");
    mock.assert_async().await;
    assert_eq!(
        state.get_sync_state("device_uuid").unwrap().as_deref(),
        Some("uuid-stable")
    );
}

// ── device revocation (device-revocation-v2) ────────────────────────────────

/// A 403 `{"code": "device_revoked"}` from `POST /devices/register` must
/// NOT fall back to the cached `device_id` the way a 503 does above — that
/// identity is dead and will never be accepted again. It must also clear
/// the local device_uuid/device_id and stamp `device_revoked_at`, so the
/// daemon's own next unattended register attempt (see the test below) has
/// nothing to resend and refuses outright, rather than quietly minting and
/// registering a fresh identity on its own.
#[tokio::test]
async fn register_device_on_revoked_403_clears_identity_and_does_not_fall_back() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    state.set_sync_state("device_uuid", "uuid-revoked").unwrap();
    state.set_sync_state("device_id", "dev-revoked").unwrap();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let mock = server
        .mock("POST", "/api/devices/register")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"device_revoked","detail":"Device has been revoked"}}"#)
        .expect(1)
        .create_async()
        .await;

    let err = crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect_err("a device-revoked 403 must propagate, never fall back to the dead cached id");
    assert!(
        format!("{err:#}").contains("revoked"),
        "unexpected error: {err:#}"
    );
    mock.assert_async().await;

    assert_eq!(
        state.get_sync_state("device_uuid").unwrap(),
        None,
        "device_uuid must be cleared"
    );
    assert_eq!(
        state.get_sync_state("device_id").unwrap(),
        None,
        "device_id must be cleared"
    );
    assert!(
        state.get_sync_state("device_revoked_at").unwrap().is_some(),
        "device_revoked_at must be stamped"
    );
}

/// Once `device_revoked_at` is set, `register_device` must refuse to even
/// attempt a network call — no generating a fresh `device_uuid` and
/// silently registering it with the still-valid user bearer token. That
/// would resurrect the device through an unattended daemon restart rather
/// than the deliberate `scenery auth pair` the revocation model
/// requires.
#[tokio::test]
async fn register_device_refuses_to_auto_register_once_marked_revoked() {
    let _guard = KeychainOff::enable();
    let (state, _tmp) = bootstrap_state();

    state.mark_device_revoked().unwrap();

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    // expect(0): no network call of any kind.
    let mock = server
        .mock("POST", "/api/devices/register")
        .expect(0)
        .create_async()
        .await;

    let err = crate::register_device(&registry_url, "tok", Arc::clone(&state))
        .await
        .expect_err("a revoked device must refuse to auto-register");
    assert!(
        format!("{err:#}").contains("auth pair"),
        "unexpected error: {err:#}"
    );
    mock.assert_async().await;
}
