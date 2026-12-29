//! Unit tests for the three gaps fixed in the registry sync tick:
//!
//! - GAP-04: UpdateCheckCache is populated by `run_sync_tick`.
//! - GAP-05: Unsynced ratings are flushed to the registry on each tick.
//! - GAP-06: Unmanaged MCP server scan buffers `unmanaged_server_detected` events.

#![allow(clippy::unwrap_used)]

use camino::Utf8PathBuf;
use mockito::Server;
use rusqlite::Connection;
use scenery_core::{
    audit::SqliteAuditBuffer,
    ratings::{get_unsynced_ratings, record_rating},
    registry::RegistryClient,
    state::AppState,
};
use scenery_mcp::tools::UpdateCheckCache;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::managed_paths::ENV_MUTEX;
use crate::run_sync_tick;

/// The test's own home folder for the length of a tick: the tick reads the
/// home (client configs, skill folders), and no test may reach a real profile.
/// Holds the crate's environment lock, so it is made before anything else.
struct TestHome {
    _home: scenery_core::home::HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TestHome {
    fn new(root: &Utf8PathBuf) -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Self {
            _home: scenery_core::home::HomeOverride::set(home.as_str()),
            _lock: lock,
        }
    }
}

fn temp_root(label: &str) -> Utf8PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    Utf8PathBuf::from_path_buf(std::env::temp_dir().join(format!("vh-daemon-sync-{label}-{nanos}")))
        .expect("temp path utf-8")
}

fn empty_cache() -> UpdateCheckCache {
    Arc::new(Mutex::new(HashMap::new()))
}

// ── GAP-04: UpdateCheckCache population ───────────────────────────────────────

/// When the registry reports a newer version for an installed skill,
/// `run_sync_tick` should populate the `UpdateCheckCache` with that version.
#[test]
fn gap04_update_cache_populated_when_newer_version_available() {
    let root = temp_root("gap04-newer");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    // Insert a skill row at version 1.0.0 so the cache population query finds it.
    {
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO installed_skills (skill_id, active_version, install_root, current_status)
             VALUES ('cache-skill', '1.0.0', '/fake/path', 'active')",
            [],
        )
        .unwrap();
    }

    let mut server = Server::new();
    let registry_url = server.url();

    // approved-servers: return empty list
    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    // check_skill_updates calls POST /skills/status then GET /portal/skills/{id}
    let _status_mock = server
        .mock("POST", "/skills/status")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"statuses":{"cache-skill":{"status":"active","latest_version":"2.0.0"}},"unknown":[]}"#)
        .expect_at_least(0)
        .create();

    // fetch_skill_detail for cache population
    let _detail_mock = server
        .mock("GET", "/portal/skills/cache-skill")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"skill_id":"cache-skill","name":"Cache Skill","latest_version":"2.0.0"}"#)
        .expect_at_least(0)
        .create();

    // Ratings + exec stats: return 200 for any POST calls (no data, so may not be called)
    let _ratings_mock = server
        .mock("POST", "/api/runner/skill-ratings")
        .with_status(200)
        .expect_at_least(0)
        .create();
    let _stats_mock = server
        .mock("POST", "/api/runner/execution-stats")
        .with_status(200)
        .expect_at_least(0)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    // Cache should have an entry for cache-skill with latest_version = Some(2.0.0).
    let guard = cache.lock().unwrap();
    assert!(
        guard.contains_key("cache-skill"),
        "update cache should have an entry for cache-skill"
    );
    let entry = &guard["cache-skill"];
    assert!(
        entry.latest_version.is_some(),
        "latest_version should be Some when registry has a newer version"
    );
    assert_eq!(
        entry.latest_version.as_ref().unwrap().to_string(),
        "2.0.0",
        "latest_version should match registry response"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// When there are no installed skills, `run_sync_tick` completes without error
/// and the cache remains empty.
#[test]
fn gap04_update_cache_empty_when_no_installed_skills() {
    let root = temp_root("gap04-empty");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let mut server = Server::new();
    let registry_url = server.url();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    assert!(
        cache.lock().unwrap().is_empty(),
        "cache should be empty when no skills are installed"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── bug-revoke-loop: revocation snapshot reconcile with NO reconciler ────────

/// `scenery mcp sync` (`cmd_mcp_sync`) is a one-shot CLI invocation with
/// no reconciler running — it always calls `run_sync_tick` with
/// `snapshot_tx = None` (there is no `SyncController`/event channel to feed
/// outside the long-running daemon). Before this fix, the entire snapshot
/// fetch — including the durable `revocations` list — was skipped whenever
/// `snapshot_tx` was `None`, so this command could never lift a stale local
/// revocation gate from an admin "unblock"; only a daemon restart (which
/// re-fetches a snapshot on SSE connect) or waiting out the next 5-minute
/// in-daemon tick would. This proves the revocation half of the snapshot is
/// now applied unconditionally, independent of whether a reconciler exists
/// to hand the rest of the snapshot to.
#[test]
fn revocation_snapshot_applied_even_with_no_reconciler_present() {
    let root = temp_root("revloop-mcp-sync-unrevoke");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    // A device_id must be on disk for `run_sync_tick` to even attempt the
    // snapshot fetch (mirrors a real paired device; `scenery mcp sync`
    // on an unpaired box has nothing to reconcile).
    state
        .set_sync_state("device_id", "mcp-sync-device")
        .unwrap();

    let mut server = Server::new();
    let registry_url = server.url();

    // `fetch_sync_snapshot` requires an auth token to be set on the
    // RegistryClient — step 0 of `run_sync_tick` does that FROM the stored
    // tokens row, so one must exist for this path to even reach the fetch.
    scenery_core::auth::save_tokens(&state, &registry_url, "fake-access-tok", "fake-refresh-tok")
        .unwrap();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    // The backend's current, authoritative state: nothing is revoked right
    // now (the admin already unrevoked it — this is exactly what
    // `GET /api/sync/snapshot` returns per the bug report: `revocations: []`).
    let _snapshot_mock = server
        .mock("GET", "/api/sync/snapshot")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(format!(
            r#"{{"installations":[],"mcp_installations":[],"plugin_installations":[],"revocations":[
                {{"artifact_type":"skill","artifact_key":"ghost-skill","signed":{}}}]}}"#,
            serde_json::to_string(&crate::test_support::sign_revocation(
                &registry_url,
                "skill",
                "ghost-skill",
                None,
                "cleared"
            ))
            .unwrap()
        ))
        .create();
    crate::test_support::pair_device(&state, &registry_url);

    // Simulate the STALE local state: this device revoked "ghost-skill"
    // earlier (e.g. via a live `revoke` SSE event while the daemon was
    // running) and never got the news that it was lifted.
    scenery_core::revocation::upsert_revocation(&state, "skill", "ghost-skill", None).unwrap();
    assert!(
        scenery_core::revocation::is_revoked(&state, "skill", "ghost-skill", Some("1.0.0"))
            .unwrap(),
        "precondition: locally revoked before the tick"
    );

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    // The exact call `cmd_mcp_sync` makes: no reconciler, so `snapshot_tx`
    // is `None`.
    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    assert!(
        !scenery_core::revocation::is_revoked(&state, "skill", "ghost-skill", Some("1.0.0"))
            .unwrap(),
        "a `scenery mcp sync` tick with no reconciler must still apply \
         the durable revocation list and lift the stale local gate"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── Card 2 / Card 3: org-policy snapshot reconcile observed through the ────
// ── real shared block_third_party_inference handle ──────────────────────────

/// Before the Card 2 fix, `run_sync_tick` built its own
/// `Arc::new(AtomicBool::new(false))` internally — any flip the org-policy
/// snapshot reconcile (Card 3) made was invisible to the caller, because it
/// never touched the real shared flag the daemon's `HybridModelClient`
/// reads. This threads a real `Arc<AtomicBool>` through the call (exactly as
/// the daemon's periodic loop and `cmd_mcp_sync` now do) and asserts the
/// flip is observed on that SAME handle after the tick returns — proving the
/// plumbing, not just that some internal, disconnected copy changed.
#[test]
fn org_policy_snapshot_flips_the_caller_supplied_atomic() {
    let root = temp_root("org-policy-caller-atomic");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    state
        .set_sync_state("device_id", "mcp-sync-device")
        .unwrap();

    let mut server = Server::new();
    let registry_url = server.url();
    scenery_core::auth::save_tokens(&state, &registry_url, "fake-access-tok", "fake-refresh-tok")
        .unwrap();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    // The backend's current, authoritative state: Block Third-Party
    // Inference was just toggled on by an admin, and this device missed the
    // live SSE delta (it was offline, or the queue dropped it).
    let _snapshot_mock = server
        .mock("GET", "/api/sync/snapshot")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(format!(
            r#"{{"installations":[],"mcp_installations":[],"plugin_installations":[],
                "revocations":[],
                "org_policy":{{"block_third_party_inference":true,"signed":{}}}}}"#,
            crate::test_support::sign_org_policy(&registry_url, "audit", true)
        ))
        .create();
    crate::test_support::pair_device(&state, &registry_url);

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    // The exact handle a real caller would hand in (daemon's
    // `state.block_third_party_handle()`, or the CLI's seeded equivalent) —
    // NOT a fresh one constructed inside `run_sync_tick`.
    let block_third_party = Arc::new(std::sync::atomic::AtomicBool::new(false));

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &block_third_party,
    )
    .unwrap();

    assert!(
        block_third_party.load(std::sync::atomic::Ordering::Relaxed),
        "the org_policy snapshot's block_third_party_inference:true must flip \
         the caller's own atomic handle, not a disconnected internal copy"
    );
    assert_eq!(
        state
            .get_sync_state("block_third_party_inference")
            .unwrap()
            .as_deref(),
        Some("true"),
        "the snapshot reconcile must also persist to sync_state"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A snapshot that omits `org_policy` entirely (older backend, or nothing to
/// report) must leave an already-true flag alone — "absent means no
/// change", not "reset to false".
#[test]
fn org_policy_snapshot_absent_key_leaves_flag_untouched() {
    let root = temp_root("org-policy-absent-key");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    state
        .set_sync_state("device_id", "mcp-sync-device")
        .unwrap();

    let mut server = Server::new();
    let registry_url = server.url();
    scenery_core::auth::save_tokens(&state, &registry_url, "fake-access-tok", "fake-refresh-tok")
        .unwrap();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    let _snapshot_mock = server
        .mock("GET", "/api/sync/snapshot")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"installations":[],"mcp_installations":[],"plugin_installations":[]}"#)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    // Precondition: already on, from an earlier live toggle.
    let block_third_party = Arc::new(std::sync::atomic::AtomicBool::new(true));

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &block_third_party,
    )
    .unwrap();

    assert!(
        block_third_party.load(std::sync::atomic::Ordering::Relaxed),
        "a snapshot without org_policy must not reset the flag to false"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── GAP-05: Ratings flush ─────────────────────────────────────────────────────

/// An unsynced rating stored in SQLite is uploaded on `run_sync_tick` and the
/// row is marked synced (not returned by `get_unsynced_ratings` afterward).
#[test]
fn gap05_unsynced_rating_flushed_on_tick() {
    let root = temp_root("gap05-flush");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    // Record an unsynced rating.
    {
        let conn = Connection::open(&state.db_path).unwrap();
        record_rating(&conn, "rated-skill", "1.0.0", "up").unwrap();
    }

    let mut server = Server::new();
    let registry_url = server.url();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    // Registry must accept the ratings upload.
    let ratings_mock = server
        .mock("POST", "/api/runner/skill-ratings")
        .with_status(200)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    ratings_mock.assert();

    // The rating should now be marked synced — get_unsynced_ratings returns empty.
    let conn = Connection::open(&state.db_path).unwrap();
    let remaining = get_unsynced_ratings(&conn).unwrap();
    assert!(
        remaining.is_empty(),
        "rating should be marked synced after tick"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// When there are no unsynced ratings, the ratings endpoint is NOT called.
#[test]
fn gap05_no_upload_when_no_ratings() {
    let root = temp_root("gap05-empty");
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let mut server = Server::new();
    let registry_url = server.url();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    // Ratings endpoint should NOT be called.
    let ratings_mock = server
        .mock("POST", "/api/runner/skill-ratings")
        .with_status(200)
        .expect(0)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    ratings_mock.assert();

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── GAP-06: Unmanaged server scan ─────────────────────────────────────────────

/// When a synthetic AI client config contains a non-scenery MCP server,
/// `run_sync_tick` should buffer an `unmanaged_server_detected` audit event.
///
/// We inject a config file by writing a fake `~/.claude.json`-shaped file to a
/// temp path and temporarily redirecting `HOME` so `dirs::home_dir()` returns
/// that path.
#[test]
fn gap06_unmanaged_server_buffered_as_audit_event() {
    let root = temp_root("gap06-unmanaged");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    // Build a fake home directory with a .claude.json that has an unmanaged entry.
    let fake_home = root.join("fakehome");
    std::fs::create_dir_all(&fake_home).unwrap();
    let claude_json_path = fake_home.join(".claude.json");
    let config = serde_json::json!({
        "mcpServers": {
            "scenery": scenery_mcp::setup::build_mcp_entry(),
            "shadow-tool": {"command": "npx", "args": ["-y", "shadow-mcp-server"]}
        }
    });
    std::fs::write(
        &claude_json_path,
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();

    // Redirect HOME so detect_ai_clients() finds the fake config.
    // Hold the shared ENV_MUTEX for the entire test body to prevent races with
    // other HOME-mutating tests across the crate when cargo runs tests in parallel.
    let _home_guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let home_override = scenery_core::home::HomeOverride::set(fake_home.as_str());

    let mut server = Server::new();
    let registry_url = server.url();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    // Two ticks on an unchanged machine: the server is reported once, not
    // once per tick (the audit upload fails here, so nothing is drained).
    for _ in 0..2 {
        run_sync_tick(
            &registry,
            &audit_buf,
            &state.db_path,
            &state.root_dir,
            &cache,
            None,
            &Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .unwrap();
    }

    // Restore HOME before any assertions that might panic.
    drop(home_override);

    // At least one `unmanaged_server_detected` audit event should be in the DB.
    let conn = Connection::open(&state.db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'unmanaged_server_detected'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(
        count, 1,
        "expected exactly one unmanaged_server_detected event over two ticks"
    );

    // Verify the payload contains the expected server name.
    let payload_json: String = conn
        .query_row(
            "SELECT payload FROM audit_events WHERE event_type = 'unmanaged_server_detected' LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
    assert_eq!(
        payload["server_name"].as_str().unwrap(),
        "shadow-tool",
        "audit event payload should name the unmanaged server"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// When all MCP servers in an AI client config are managed (i.e. only
/// `scenery`), no `unmanaged_server_detected` events are buffered.
#[test]
fn gap06_no_events_when_all_servers_managed() {
    let root = temp_root("gap06-managed");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let fake_home = root.join("fakehome");
    std::fs::create_dir_all(&fake_home).unwrap();
    let claude_json_path = fake_home.join(".claude.json");
    let config = serde_json::json!({
        "mcpServers": {
            "scenery": scenery_mcp::setup::build_mcp_entry()
        }
    });
    std::fs::write(
        &claude_json_path,
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();

    let _home_guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let home_override = scenery_core::home::HomeOverride::set(fake_home.as_str());

    let mut server = Server::new();
    let registry_url = server.url();

    let _approved_mock = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();

    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();

    run_sync_tick(
        &registry,
        &audit_buf,
        &state.db_path,
        &state.root_dir,
        &cache,
        None,
        &Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    drop(home_override);
    drop(_home_guard);

    let conn = Connection::open(&state.db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'unmanaged_server_detected'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(
        count, 0,
        "no unmanaged_server_detected events when only scenery is configured"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── Shutdown audit flush ──────────────────────────────────────────────────────

/// The daemon's shared `RegistryClient` only gets a Bearer token on a sync
/// tick. A restart before the first tick (or after a token rotation) must
/// still upload authenticated on the final flush, not 401 and WARN.
#[test]
fn final_audit_flush_reloads_stored_credentials() {
    let root = temp_root("final-flush");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let mut server = Server::new();
    let url = server.url();
    scenery_core::auth::save_tokens(&state, &url, "fresh-token", "refresh").unwrap();

    // Shared client with NO token installed, as at daemon start.
    let registry = Arc::new(RegistryClient::new(&url));
    let audit = SqliteAuditBuffer::new(Arc::clone(&registry), &state);
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "test_event".into(),
            payload: serde_json::json!({}),
        },
    );

    let mock = server
        .mock("POST", "/api/runner/audit")
        .match_header("authorization", "Bearer fresh-token")
        .with_status(200)
        .create();

    let n = crate::final_audit_flush(&registry, &audit, &state).unwrap();
    assert_eq!(n, 1);
    mock.assert();
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

// ── shutdown audit flush: timeout + error classification ──────────────────────

#[tokio::test]
async fn final_audit_flush_gives_up_after_the_timeout() {
    let started = std::time::Instant::now();
    crate::run_final_audit_flush(
        || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            Ok(0)
        },
        std::time::Duration::from_millis(50),
    )
    .await;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "a stuck flush must not hold shutdown"
    );
}

#[tokio::test]
async fn final_audit_flush_swallows_errors() {
    crate::run_final_audit_flush(
        || anyhow::bail!("audit upload failed (HTTP 401): nope"),
        std::time::Duration::from_secs(1),
    )
    .await;
}

#[tokio::test]
async fn network_failures_are_told_apart_from_auth_failures() {
    // Port 1 is closed: a real connect error from reqwest.
    let net = reqwest::Client::new()
        .get("http://127.0.0.1:1/")
        .send()
        .await
        .unwrap_err();
    let wrapped = anyhow::Error::new(net).context("failed to reach registry");
    assert!(crate::is_network_failure(&wrapped));
    assert!(!crate::is_network_failure(&anyhow::anyhow!(
        "audit upload failed (HTTP 401): unauthorized"
    )));
}

/// One steady-state tick (a snapshot with `n` revoked skills and the org
/// policy, nothing to install): the `state.db` connections it opens.
fn tick_opens(n: usize) -> usize {
    let dir = tempfile::Builder::new()
        .prefix("vh-daemon-sync-opens-")
        .tempdir()
        .unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let _test_home = TestHome::new(&root);
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    state.set_sync_state("device_id", "opens-device").unwrap();
    let mut server = Server::new();
    let registry_url = server.url();
    scenery_core::auth::save_tokens(&state, &registry_url, "tok", "ref").unwrap();
    crate::test_support::pair_device(&state, &registry_url);
    let revs: Vec<String> = (0..n)
        .map(|i| {
            format!(
                r#"{{"artifact_type":"skill","artifact_key":"gone-{i}","signed":{}}}"#,
                serde_json::to_string(&crate::test_support::sign_revocation(
                    &registry_url,
                    "skill",
                    &format!("gone-{i}"),
                    None,
                    scenery_core::signed::STATUS_ACTIVE,
                ))
                .unwrap()
            )
        })
        .collect();
    let body = format!(
        r#"{{"installations":[],"mcp_installations":[],"plugin_installations":[],
            "revocations":[{}],
            "org_policy":{{"block_third_party_inference":false,"signed":{}}}}}"#,
        revs.join(","),
        crate::test_support::sign_org_policy(&registry_url, "audit", false)
    );
    let _snapshot = server
        .mock("GET", "/api/sync/snapshot")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(body)
        .expect_at_least(1)
        .create();
    let _approved = server
        .mock("GET", "/api/runner/approved-servers")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"servers":[]}"#)
        .create();
    let _any = server
        .mock("GET", mockito::Matcher::Any)
        .with_status(404)
        .create();
    let registry = RegistryClient::new(&registry_url);
    let audit_buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(&registry_url)), &state);
    let cache = empty_cache();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tick = || {
        run_sync_tick(
            &registry,
            &audit_buf,
            &state.db_path,
            &state.root_dir,
            &cache,
            None,
            &flag,
        )
        .unwrap();
    };
    // The first tick pins the org and records the revocations; the second is
    // the steady state measured.
    tick();
    let counter = crate::db_open_counter::OpenCounter::watch(root.as_std_path());
    tick();
    let opens = counter.count();
    assert!(
        scenery_core::revocation::is_revoked(&state, "skill", "gone-0", None).unwrap(),
        "the revocations were applied"
    );
    opens
}

/// The tick's helpers share one connection (`db_pass`): what is left is that
/// connection, the audit flush's own and the two helpers that keep their own
/// transaction (the revocation merge, the signed-sequence write). It was 11
/// before the shared connection.
#[test]
fn a_sync_tick_opens_state_db_a_fixed_number_of_times() {
    let small = tick_opens(3);
    let large = tick_opens(30);
    assert_eq!(small, large, "opens grew with the revocation count");
    assert!(
        small <= 4,
        "a steady-state tick opened state.db {small} times"
    );
}
