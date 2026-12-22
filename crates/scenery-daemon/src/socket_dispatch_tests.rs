//! Tests for socket_dispatch — use `dispatch()` directly to avoid needing a
//! real Unix socket in unit tests.

#![allow(clippy::unwrap_used)]

use scenery_mcp::{
    aggregator::{BackendEntry, BackendRegistry, BackendTransport, ToolDefinition, ToolVisibility},
    backend::RealBackend,
    protocol::{JsonRpcRequest, METHOD_NOT_FOUND},
};
use std::sync::Arc;
use tokio::sync::{broadcast, Notify};

use crate::oauth_state::OAuthState;

use super::{dispatch, send_alert_frame, DaemonContext};

/// Build a `SyncController` for tests. The controller's sync subsystem is never
/// exercised by dispatch tests (no `auth/reload`), so a bare `AppState` pointing
/// at the temp dir suffices — no DB is created or read.
fn make_sync_controller(registry: Arc<BackendRegistry>) -> Arc<crate::SyncController> {
    use camino::Utf8PathBuf;
    use scenery_core::state::AppState;

    let tmp = std::env::temp_dir();
    let state = AppState {
        root_dir: Utf8PathBuf::from_path_buf(tmp.clone()).unwrap(),
        db_path: Utf8PathBuf::from_path_buf(tmp.join("vh-dispatch-test.db")).unwrap(),
        block_third_party_inference: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let (tx, _rx) = broadcast::channel(16);
    Arc::new(crate::SyncController::new(
        "https://example.invalid".to_string(),
        Arc::new(state),
        tx,
        registry,
        None,
    ))
}

/// Bootstrap a fresh, isolated `AppState` (real SQLite schema, no rows) for a
/// single test's `DaemonContext`. Uses a unique temp directory that is kept
/// (not cleaned up) for the lifetime of the process — matching this file's
/// existing pattern of not tearing down test temp dirs — so the DB survives
/// past the end of this function without needing to thread a `TempDir` guard
/// through `DaemonContext` (which only derives `Clone`, not a guard holder).
fn make_test_state() -> scenery_core::state::AppState {
    use camino::Utf8PathBuf;
    use scenery_core::state::AppState;

    let root = Utf8PathBuf::from_path_buf(tempfile::tempdir().unwrap().keep())
        .expect("temp dir path must be UTF-8");
    AppState::bootstrap_in(root).expect("failed to bootstrap test AppState")
}

fn make_ctx() -> DaemonContext {
    let registry = Arc::new(BackendRegistry::new());
    registry.register_backend(BackendEntry {
        server_id: "echo".to_string(),
        name: "echo".to_string(),
        transport: BackendTransport::Stub,
        tools: vec![ToolDefinition {
            name: "echo".to_string(),
            description: Some("Echoes input back".to_string()),
            input_schema: None,
        }],
        tool_visibility: ToolVisibility::All,
        priority: 50,
        consecutive_errors: 0,
        unhealthy: false,
    });
    let (list_changed_tx, _) = broadcast::channel(16);
    DaemonContext {
        backend: Arc::new(RealBackend::new(Arc::clone(&registry))),
        oauth_state: Arc::new(OAuthState::new()),
        listener_port: Some(39127),
        list_changed_tx,
        discoveries_kick: Arc::new(Notify::new()),
        tick_kicks: Arc::new(crate::socket_dispatch::TickKicks::default()),
        sync_controller: make_sync_controller(registry),
        pending_alert: Arc::new(std::sync::Mutex::new(None)),
        state: make_test_state(),
        registry_url: "https://example.invalid".to_string(),
        stop: Arc::new(Notify::new()),
    }
}

fn make_request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(serde_json::json!(1)),
        method: method.to_string(),
        params,
    }
}

#[tokio::test]
async fn dispatch_initialize_returns_protocol_version() {
    let ctx = make_ctx();
    let resp = dispatch(&ctx, make_request("initialize", serde_json::json!({}))).await;
    assert!(
        resp.error.is_none(),
        "initialize should not error: {:?}",
        resp.error
    );
    let result = resp.result.unwrap();
    assert_eq!(result["protocolVersion"], "2024-11-05");
    assert_eq!(result["serverInfo"]["name"], "scenery");
    assert!(result["capabilities"]["tools"].is_object());
}

#[tokio::test]
async fn dispatch_list_tools_returns_namespaced_stub_tool() {
    let ctx = make_ctx();
    let resp = dispatch(&ctx, make_request("tools/list", serde_json::json!({}))).await;
    assert!(
        resp.error.is_none(),
        "tools/list should not error: {:?}",
        resp.error
    );
    let tools = resp.result.unwrap()["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(
        names.contains(&"echo__echo"),
        "expected echo__echo, got {names:?}"
    );
}

#[tokio::test]
async fn dispatch_call_stub_tool_returns_content() {
    let ctx = make_ctx();
    let resp = dispatch(
        &ctx,
        make_request(
            "tools/call",
            serde_json::json!({"name": "echo__echo", "arguments": {"input": "hello"}}),
        ),
    )
    .await;
    assert!(
        resp.error.is_none(),
        "call should not error: {:?}",
        resp.error
    );
    let content = resp.result.unwrap()["content"].as_array().unwrap().clone();
    assert!(!content.is_empty(), "content should not be empty");
}

#[tokio::test]
async fn dispatch_call_unknown_tool_returns_error_content() {
    let ctx = make_ctx();
    let resp = dispatch(
        &ctx,
        make_request(
            "tools/call",
            serde_json::json!({"name": "echo__nonexistent", "arguments": {}}),
        ),
    )
    .await;
    // RealBackend returns a ToolCallResult with is_error=true, not a JsonRpcError.
    assert!(resp.error.is_none(), "should not be a JSON-RPC error");
    let result = resp.result.unwrap();
    assert_eq!(result["isError"], true, "should be a tool-level error");
}

#[tokio::test]
async fn dispatch_unknown_method_returns_method_not_found() {
    let ctx = make_ctx();
    let resp = dispatch(
        &ctx,
        make_request("nonexistent/method", serde_json::json!({})),
    )
    .await;
    assert!(resp.error.is_some());
    assert_eq!(resp.error.unwrap().code, METHOD_NOT_FOUND);
}

#[tokio::test]
async fn dispatch_invalid_tool_call_params_returns_invalid_params() {
    let ctx = make_ctx();
    // tools/call requires a "name" field
    let resp = dispatch(
        &ctx,
        make_request("tools/call", serde_json::json!({"bad": "params"})),
    )
    .await;
    assert!(resp.error.is_some());
    use scenery_mcp::protocol::INVALID_PARAMS;
    assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
}

#[tokio::test]
async fn dispatch_auth_get_oauth_listener_port_returns_port() {
    let ctx = make_ctx(); // listener_port = Some(39127)
    let resp = dispatch(
        &ctx,
        make_request("auth/get_oauth_listener_port", serde_json::json!({})),
    )
    .await;
    assert!(resp.error.is_none(), "should not error: {:?}", resp.error);
    assert_eq!(resp.result.unwrap()["port"], 39127);
}

#[tokio::test]
async fn adoption_alert_frame_is_a_wellformed_mcp_notification() {
    let mut buf: Vec<u8> = Vec::new();
    send_alert_frame(&mut buf, "Scenery adopted 3 tool(s)").await;
    let s = String::from_utf8_lossy(&buf);
    // Framing may add a length prefix/newline, but the JSON body is UTF-8.
    assert!(
        s.contains("\"method\":\"notifications/message\""),
        "got: {s}"
    );
    assert!(s.contains("Scenery adopted 3 tool(s)"), "got: {s}");
    assert!(s.contains("\"logger\":\"scenery\""), "got: {s}");
    assert!(s.contains("\"level\":\"info\""), "got: {s}");
}

#[tokio::test]
async fn dispatch_auth_get_oauth_listener_port_when_none() {
    let registry = Arc::new(BackendRegistry::new());
    let (list_changed_tx, _) = broadcast::channel(16);
    let ctx = DaemonContext {
        backend: Arc::new(RealBackend::new(Arc::clone(&registry))),
        oauth_state: Arc::new(OAuthState::new()),
        listener_port: None,
        list_changed_tx,
        discoveries_kick: Arc::new(Notify::new()),
        tick_kicks: Arc::new(crate::socket_dispatch::TickKicks::default()),
        sync_controller: make_sync_controller(registry),
        pending_alert: Arc::new(std::sync::Mutex::new(None)),
        state: make_test_state(),
        registry_url: "https://example.invalid".to_string(),
        stop: Arc::new(Notify::new()),
    };
    let resp = dispatch(
        &ctx,
        make_request("auth/get_oauth_listener_port", serde_json::json!({})),
    )
    .await;
    use scenery_mcp::protocol::INTERNAL_ERROR;
    assert_eq!(resp.error.unwrap().code, INTERNAL_ERROR);
}

#[tokio::test]
async fn dispatch_initialize_fires_kick() {
    let ctx = make_ctx();
    // Arm a notified() future before calling dispatch so that if notify_one()
    // fires during dispatch we capture it.
    let kick = Arc::clone(&ctx.discoveries_kick);
    let notified = kick.notified();
    tokio::pin!(notified);

    let resp = dispatch(&ctx, make_request("initialize", serde_json::json!({}))).await;
    assert!(
        resp.error.is_none(),
        "initialize should succeed: {:?}",
        resp.error
    );

    // The kick should be completable without any further await — notify_one()
    // was already called synchronously inside dispatch.
    tokio::time::timeout(std::time::Duration::from_millis(100), &mut notified)
        .await
        .expect("discoveries_kick was not notified within 100 ms after initialize");
}

/// A second daemon's version probe (the takeover / competing-manager
/// handshake) is answered but must not kick a discoveries scan: a launchd
/// KeepAlive loop probes every ~10 s, and each kick was a full tree scan.
#[tokio::test]
async fn version_probe_initialize_does_not_kick() {
    let ctx = make_ctx();
    let kick = Arc::clone(&ctx.discoveries_kick);
    let notified = kick.notified();
    tokio::pin!(notified);

    let mut req = make_request("initialize", serde_json::json!({}));
    req.id = Some(serde_json::json!(crate::peer_handshake::PROBE_REQUEST_ID));
    let resp = dispatch(&ctx, req).await;
    assert!(resp.error.is_none(), "probe initialize should succeed");
    assert!(
        resp.result.unwrap()["serverInfo"]["version"].is_string(),
        "the probe still needs the version"
    );

    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut notified)
            .await
            .is_err(),
        "a version probe must not kick a discoveries scan"
    );
}

/// `sync/kick` starts exactly one discoveries tick and one registry sync tick
/// (each loop here is a counting stand-in waiting on its own kick) and answers
/// before either has finished.
#[tokio::test]
async fn kick_runs_one_tick() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let ctx = make_ctx();
    let discoveries_ticks = Arc::new(AtomicUsize::new(0));
    let sync_ticks = Arc::new(AtomicUsize::new(0));
    let kicks = ctx.tick_kicks.clone();
    let ticks = discoveries_ticks.clone();
    tokio::spawn(async move {
        loop {
            kicks.discoveries.notified().await;
            ticks.fetch_add(1, Ordering::SeqCst);
        }
    });
    let kicks = ctx.tick_kicks.clone();
    let ticks = sync_ticks.clone();
    tokio::spawn(async move {
        loop {
            kicks.sync.notified().await;
            ticks.fetch_add(1, Ordering::SeqCst);
        }
    });
    let drift_ticks = Arc::new(AtomicUsize::new(0));
    let kicks = ctx.tick_kicks.clone();
    let ticks = drift_ticks.clone();
    tokio::spawn(async move {
        loop {
            kicks.drift.notified().await;
            ticks.fetch_add(1, Ordering::SeqCst);
        }
    });
    let resp = dispatch(&ctx, make_request("sync/kick", serde_json::json!({}))).await;
    assert!(resp.error.is_none(), "{:?}", resp.error);
    let result = resp.result.unwrap();
    assert_eq!(result["started"], true);
    assert!(result["message"].as_str().is_some_and(|m| !m.is_empty()));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(discoveries_ticks.load(Ordering::SeqCst), 1);
    assert_eq!(sync_ticks.load(Ordering::SeqCst), 1);
    // The edit scan too: a local edit uploads on Sync now, not five minutes later.
    assert_eq!(drift_ticks.load(Ordering::SeqCst), 1);
}

/// A forced tick that follows another within the floor waits for the floor to
/// pass (it is coalesced, not dropped), and kicks that pile up meanwhile make
/// one tick, not several.
#[tokio::test]
async fn forced_ticks_keep_a_floor_and_coalesce() {
    use crate::socket_dispatch::ForcedGate;
    let floor = std::time::Duration::from_millis(300);
    let mut gate = ForcedGate::new(floor);
    let kick = Notify::new();

    kick.notify_one();
    kick.notified().await;
    let t0 = std::time::Instant::now();
    gate.settle(&kick).await;
    assert!(
        t0.elapsed() < floor / 2,
        "the first forced tick is not delayed"
    );

    // Three kicks inside the floor.
    kick.notify_one();
    kick.notified().await;
    let t1 = std::time::Instant::now();
    gate.settle(&kick).await;
    assert!(t1.elapsed() >= floor / 2, "the second waits out the floor");
    kick.notify_one();
    kick.notify_one();
    // Kicks that arrived while waiting are drained by `settle`.
    let mut gate2 = ForcedGate::new(floor);
    gate2.settle(&kick).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), kick.notified())
            .await
            .is_err(),
        "pending kicks were coalesced into the tick that runs"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_stop_acks_with_pid_then_notifies() {
    use scenery_mcp::backend::{read_framed, write_framed};

    let dir = tempfile::tempdir().unwrap();
    let endpoint = crate::stop_request::test_endpoint(dir.path());
    let mut listener = scenery_ipc::IpcListener::bind(&endpoint).unwrap();
    let ctx = make_ctx();
    let stop = Arc::clone(&ctx.stop);
    let server = tokio::spawn(async move {
        let stream = listener.accept().await.unwrap();
        super::serve_connection(stream, ctx).await;
    });

    let client = scenery_ipc::IpcStream::connect(&endpoint).await.unwrap();
    let (mut reader, mut writer) = client.into_split();
    let body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0", "id": 7, "method": "daemon/stop", "params": {}
    }))
    .unwrap();
    write_framed(&mut writer, &body).await.unwrap();

    let frame = read_framed(&mut reader).await.unwrap().unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(reply["id"], 7);
    assert_eq!(
        reply["result"],
        serde_json::json!({"stopping": true, "pid": std::process::id()})
    );
    tokio::time::timeout(std::time::Duration::from_secs(1), stop.notified())
        .await
        .expect("daemon/stop must notify ctx.stop");
    drop(writer);
    drop(reader);
    server.abort();
}

#[tokio::test]
async fn dispatch_does_not_know_daemon_stop() {
    let ctx = make_ctx();
    let resp = dispatch(&ctx, make_request("daemon/stop", serde_json::json!({}))).await;
    assert_eq!(resp.error.unwrap().code, METHOD_NOT_FOUND);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), ctx.stop.notified())
            .await
            .is_err(),
        "dispatch must never notify ctx.stop"
    );
}
