//! Step 7 of the registry sync tick, `scan_unmanaged_servers`: what one run
//! stores for a client config holding one hand-added MCP server.
#![allow(clippy::unwrap_used)]

use crate::managed_paths::ENV_MUTEX;
use crate::unmanaged_audit::REPORTED_KEY;
use scenery_core::state::AppState;

/// A fake home whose `.claude.json` holds Scenery's entry and one server the
/// user added by hand, a bootstrapped state outside it, and one scan run.
/// Returns the `unmanaged_server_detected` rows and the reported set.
fn run_once_with_a_hand_added_server() -> (i64, Option<String>) {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::tempdir().unwrap();
    let home = td.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let config = serde_json::json!({
        "mcpServers": {
            "scenery": scenery_mcp::setup::build_mcp_entry(),
            "shadow-tool": {"command": "npx", "args": ["-y", "shadow-mcp-server"]}
        }
    });
    std::fs::write(home.join(".claude.json"), config.to_string()).unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();

    let home_override = scenery_core::home::HomeOverride::set(&home);
    super::scan_unmanaged_servers(&state);
    drop(home_override);

    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'unmanaged_server_detected'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let reported = state.get_sync_state(REPORTED_KEY).unwrap();
    (rows, reported)
}

#[cfg(windows)]
#[test]
fn windows_holds_the_scan_and_stores_nothing() {
    let (rows, reported) = run_once_with_a_hand_added_server();
    assert_eq!(rows, 0, "no unmanaged_server_detected row while held");
    assert_eq!(reported, None, "nothing recorded as reported while held");
}

#[cfg(not(windows))]
#[test]
fn the_scan_buffers_one_row_and_records_it_as_reported() {
    let (rows, reported) = run_once_with_a_hand_added_server();
    assert_eq!(rows, 1);
    assert!(reported.unwrap().contains("shadow-tool"));
}
