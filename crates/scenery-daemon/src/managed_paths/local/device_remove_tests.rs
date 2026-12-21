//! Teams Remove of an MCP server installed through Scenery: the local
//! teardown, the queued `deactivated` PATCH, no reinstall from a stale
//! snapshot, the refusals, and the daemon's drain. Fake HOME, temp data dir.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::device_remove::{remove_governed_mcp, BLOCKED, NOT_INSTALLED, REMOVED};
use super::LocalOutcome;
use crate::managed_paths::{ManagedPathsPusher, ENV_MUTEX};
use crate::sync::reconciler::build_derived_mcp_events_blocking;
use crate::sync::sse_client::{McpInstallationRecord, SyncEvent};
use rusqlite::Connection;
use scenery_core::device_uninstall_outbox::{self as outbox, Kind};
use scenery_core::state::AppState;
use scenery_mcp::aggregator::BackendRegistry;
use std::path::PathBuf;
use uuid::Uuid;

const ID: &str = "mcp:shared:github";
const SERVER: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const INSTALL: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

struct Fx {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: AppState,
    prev_home: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

/// A signed-in runner with MCP server "GitHub" installed for this device:
/// its row, its `~/.claude.json` entry (next to the user's own `mine`) and
/// its line in `managed-mcp.json`.
fn installed() -> Fx {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    scenery_core::auth::save_tokens(&state, "http://127.0.0.1:9", "acc", "ref").unwrap();
    std::fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"mine":{"command":"node","args":["mine.js"]}}}"#,
    )
    .unwrap();
    state
        .upsert_mcp_install(&scenery_core::state::McpInstallRow {
            mcp_server_id: SERVER.to_string(),
            installation_id: INSTALL.to_string(),
            mcp_server_name: "GitHub".to_string(),
            package_source: "@x/gh".to_string(),
            version_pin: None,
            server_config: Some(r#"{"command":"npx","args":["-y","@x/gh"]}"#.to_string()),
            auth_type: "none".to_string(),
            gateway_server_id: None,
            gateway_url: None,
        })
        .unwrap();
    ManagedPathsPusher::new(&state)
        .push_mcp("github", Some(&INSTALL.to_string()), false)
        .unwrap();
    crate::sync::reconciler::write_managed_mcp_json(&state).unwrap();
    Fx {
        _tmp: tmp,
        home,
        state,
        prev_home,
        _lock: lock,
    }
}

fn claude_servers(fx: &Fx) -> Vec<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fx.home.join(".claude.json")).unwrap()).unwrap();
    let mut keys: Vec<String> = v["mcpServers"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn queued(fx: &Fx) -> Vec<(String, String, String)> {
    let conn = Connection::open(&fx.state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT kind, installation_id, ref_id FROM device_uninstall_outbox")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn snapshot(state: &str) -> Vec<McpInstallationRecord> {
    vec![McpInstallationRecord {
        installation_id: INSTALL,
        mcp_server_id: SERVER,
        mcp_server_name: "GitHub".to_string(),
        package_source: "@x/gh".to_string(),
        version_pin: None,
        server_config: None,
        auth_type: "none".to_string(),
        gateway_server_id: None,
        gateway_url: None,
        signed: None,
        state: state.to_string(),
        source: None,
        desired_at: None,
    }]
}

fn derive(fx: &Fx, state: &str) -> Vec<SyncEvent> {
    build_derived_mcp_events_blocking(snapshot(state), &fx.state, &BackendRegistry::new(), None)
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Offline Remove: out of the client config, the row and `managed-mcp.json`,
/// the PATCH queued (nothing listens on the registry port), and neither a
/// stale `installed` snapshot nor a later `deactivated` one does anything.
#[test]
fn remove_tears_the_server_down_and_queues_the_patch() {
    let fx = installed();
    assert_eq!(claude_servers(&fx), ["github", "mine"]);

    let r = remove_governed_mcp(&fx.state, &fx.home, ID);

    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_eq!(r.message, REMOVED);
    assert_eq!(claude_servers(&fx), ["mine"], "the user's own entry stays");
    assert!(fx.state.list_mcp_installs().unwrap().is_empty());
    let managed: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fx.state.root_dir.as_std_path().join("managed-mcp.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(managed["servers"], serde_json::json!([]));
    assert_eq!(
        queued(&fx),
        vec![("mcp".into(), INSTALL.to_string(), SERVER.to_string())]
    );
    assert!(derive(&fx, "installed").is_empty(), "not reinstalled");
    assert!(
        derive(&fx, "deactivated").is_empty(),
        "a later echo is a no-op"
    );
    // Control: it is the queued deactivation that holds it back.
    assert!(outbox::clear(&fx.state, Kind::Mcp, &SERVER.to_string(), "x").unwrap());
    assert!(matches!(
        derive(&fx, "installed").as_slice(),
        [SyncEvent::InstallMcp { .. }]
    ));
}

/// A teardown that stopped part-way (the row is still there): the next
/// snapshot finishes it through the daemon's deactivate handler.
#[test]
fn a_row_left_behind_is_torn_down_by_the_next_snapshot() {
    let fx = installed();
    outbox::record(
        &fx.state,
        &outbox::Entry::new(
            Kind::Mcp,
            &INSTALL.to_string(),
            &SERVER.to_string(),
            "github",
            "http://127.0.0.1:9",
        ),
    )
    .unwrap();
    assert!(matches!(
        derive(&fx, "installed").as_slice(),
        [SyncEvent::DeactivateMcp { .. }]
    ));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_revoked_server_is_refused_and_nothing_changes() {
    let fx = installed();
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO artifact_revocations (artifact_type, artifact_key, version) \
             VALUES ('mcp_server', ?1, '')",
            [SERVER.to_string()],
        )
        .unwrap();

    let r = remove_governed_mcp(&fx.state, &fx.home, ID);

    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(r.message, BLOCKED);
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert_eq!(fx.state.list_mcp_installs().unwrap().len(), 1);
    assert!(queued(&fx).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_server_scenery_did_not_install_is_refused() {
    let fx = installed();
    for id in ["mcp:shared:mine", "mcp:claude-code:github", "mcp:shared:"] {
        let r = remove_governed_mcp(&fx.state, &fx.home, id);
        assert_eq!(r.result, LocalOutcome::Refused, "{id}: {}", r.message);
        assert_eq!(r.message, NOT_INSTALLED);
    }
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert!(queued(&fx).is_empty());
}

/// The daemon's drain: the live backend is stopped (the hook gets the
/// aggregator key), the PATCH is sent, and the row is cleared once the
/// backend confirms; a failure keeps it for a later retry.
#[tokio::test]
async fn the_daemon_drain_stops_the_backend_and_sends_the_patch() {
    let fx = installed();
    let mut server = mockito::Server::new_async().await;
    scenery_core::auth::save_tokens(&fx.state, &server.url(), "acc", "ref").unwrap();
    outbox::record(
        &fx.state,
        &outbox::Entry::new(
            Kind::Mcp,
            &INSTALL.to_string(),
            &SERVER.to_string(),
            "github",
            &server.url(),
        ),
    )
    .unwrap();
    let stopped = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = std::sync::Arc::clone(&stopped);
    let hook: crate::managed_paths::own_uninstall::McpRemovedHook =
        std::sync::Arc::new(move |k: &str| seen.lock().unwrap().push(k.to_string()));
    let state = std::sync::Arc::new(fx.state.clone());

    // Finding 2: before a snapshot has been applied since the removal (the
    // CLI's sync kick starts the drain and the sync tick together) nothing is
    // sent: a reinstall made while offline would be undone.
    let early = server
        .mock("PATCH", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;
    assert_eq!(
        crate::managed_paths::own_uninstall::retry_device_due(&state, &hook).await,
        0
    );
    early.assert_async().await;
    early.remove_async().await;
    derive(&fx, "installed");

    let down = server
        .mock(
            "PATCH",
            format!("/api/mcp-installations/{INSTALL}").as_str(),
        )
        .with_status(503)
        .create_async()
        .await;
    let done = crate::managed_paths::own_uninstall::retry_device_due(&state, &hook).await;
    assert_eq!(done, 0);
    down.assert_async().await;
    down.remove_async().await;
    assert_eq!(queued(&fx).len(), 1, "kept for a retry");

    // Due again (the backoff is skipped here), and the backend is back.
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute("UPDATE device_uninstall_outbox SET next_try_at = 0", [])
        .unwrap();
    let up = server
        .mock(
            "PATCH",
            format!("/api/mcp-installations/{INSTALL}").as_str(),
        )
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "deactivated"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    let done = crate::managed_paths::own_uninstall::retry_device_due(&state, &hook).await;
    assert_eq!(done, 1);
    up.assert_async().await;
    assert_eq!(queued(&fx).len(), 1, "kept as a tombstone");
    assert!(outbox::due(&fx.state).is_empty(), "never sent again");
    // Finding 1: a snapshot fetched before the PATCH (still `installed`) and
    // applied after the confirmation does not reinstall it.
    fx.state.delete_mcp_install(&SERVER.to_string()).unwrap();
    assert!(
        !derive(&fx, "installed")
            .iter()
            .any(|e| matches!(e, SyncEvent::InstallMcp { .. })),
        "the confirmed removal still holds a stale snapshot"
    );
    assert_eq!(*stopped.lock().unwrap(), ["github", "github"]);
}
