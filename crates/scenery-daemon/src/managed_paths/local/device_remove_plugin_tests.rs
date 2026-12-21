//! Teams Remove of a catalog plugin: the plugin and its MCP server leave this
//! Mac, the deactivations are queued, a stale snapshot brings back neither
//! (also after a restart), the refusals, the inventory item, and the daemon's
//! drain. Fake HOME, temp data dir, no network.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::device_remove::{BLOCKED, NOT_INSTALLED, REMOVED};
use super::device_remove_plugin::{
    governed_plugin_slug, part_of_plugin, remove_governed_plugin, SERVERS_UNKNOWN,
};
use super::{remove_governed_mcp, LocalOutcome};
use crate::managed_paths::{ManagedPathsPusher, ENV_MUTEX};
use crate::sync::reconciler::{
    build_derived_mcp_events_blocking, plugin_snapshot_diff_blocking_for_test,
};
use crate::sync::sse_client::{
    McpInstallationRecord, PluginInstallationRecord, PluginSkillRef, SyncEvent,
};
use rusqlite::Connection;
use scenery_core::device_uninstall_outbox::{self as outbox, Kind};
use scenery_core::governed_plugins;
use scenery_core::state::AppState;
use scenery_mcp::aggregator::BackendRegistry;
use std::path::PathBuf;
use uuid::Uuid;

const ID: &str = "plugin:shared:toolkit@scenery";
const PLUGIN_INSTALL: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
const SERVER: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const MCP_INSTALL: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

struct Fx {
    tmp: tempfile::TempDir,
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

/// A signed-in runner with catalog plugin `toolkit` (one bundled registry
/// skill) and its MCP server "GitHub" (source `plugin:toolkit`) installed for
/// this device, next to the user's own `mine` MCP entry.
fn installed() -> Fx {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    scenery_core::auth::save_tokens(&state, "http://127.0.0.1:9", "acc", "ref").unwrap();
    std::fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"mine":{"command":"node","args":["mine.js"]}}}"#,
    )
    .unwrap();
    crate::managed_paths::install_plugin_bundle(&crate::managed_paths::PluginBundle {
        slug: "toolkit".to_string(),
        name: "Toolkit".to_string(),
        description: String::new(),
        version: "1.0.0".to_string(),
        author: "Scenery".to_string(),
        skills: vec![crate::managed_paths::BundledSkill {
            skill_id: "pdf".to_string(),
            version: "1.0.0".to_string(),
            skill_md: b"---\nname: pdf\ndescription: PDFs.\n---\nPDF.\n".to_vec(),
            files: vec![],
            executables: vec![],
        }],
        files: vec![],
        executables: vec![],
    })
    .unwrap();
    governed_plugins::record(&state, "toolkit", &PLUGIN_INSTALL.to_string(), "1.0.0").unwrap();
    state
        .upsert_mcp_install(&scenery_core::state::McpInstallRow {
            mcp_server_id: SERVER.to_string(),
            installation_id: MCP_INSTALL.to_string(),
            mcp_server_name: "GitHub".to_string(),
            package_source: "@x/gh".to_string(),
            version_pin: None,
            server_config: Some(r#"{"command":"npx","args":["-y","@x/gh"]}"#.to_string()),
            auth_type: "none".to_string(),
            gateway_server_id: None,
            gateway_url: None,
        })
        .unwrap();
    governed_plugins::set_mcp_source(&state, &SERVER.to_string(), "plugin:toolkit").unwrap();
    ManagedPathsPusher::new(&state)
        .push_mcp("github", Some(&MCP_INSTALL.to_string()), false)
        .unwrap();
    crate::sync::reconciler::write_managed_mcp_json(&state).unwrap();
    Fx {
        tmp,
        home,
        state,
        prev_home,
        _lock: lock,
    }
}

fn plugin_here() -> bool {
    crate::managed_paths::list_governed_plugins()
        .unwrap()
        .contains_key("toolkit")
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

fn queued(state: &AppState) -> Vec<(String, String, String)> {
    let conn = Connection::open(&state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT kind, installation_id, ref_id FROM device_uninstall_outbox ORDER BY kind")
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn plugin_record(state: &str) -> Vec<PluginInstallationRecord> {
    vec![PluginInstallationRecord {
        installation_id: PLUGIN_INSTALL,
        plugin_slug: "toolkit".to_string(),
        plugin_name: "Toolkit".to_string(),
        description: String::new(),
        version: "1.0.0".to_string(),
        author: "Scenery".to_string(),
        skills: vec![PluginSkillRef {
            skill_id: "pdf".to_string(),
            version: "1.0.0".to_string(),
        }],
        state: state.to_string(),
        desired_at: None,
    }]
}

fn mcp_record(state: &str) -> Vec<McpInstallationRecord> {
    vec![McpInstallationRecord {
        installation_id: MCP_INSTALL,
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
        source: Some("plugin:toolkit".to_string()),
        desired_at: None,
    }]
}

/// What a snapshot would make the reconciler do for the plugin and its server.
fn derive(state: &AppState, s: &str) -> (Vec<SyncEvent>, Vec<SyncEvent>) {
    let plugin = plugin_snapshot_diff_blocking_for_test(state, plugin_record(s)).events;
    let mcp =
        build_derived_mcp_events_blocking(mcp_record(s), state, &BackendRegistry::new(), None);
    (plugin, mcp)
}

#[test]
fn ids_name_only_scenery_plugins() {
    assert_eq!(governed_plugin_slug(ID), Some("toolkit"));
    assert_eq!(
        governed_plugin_slug("plugin:claude-code:toolkit@scenery"),
        Some("toolkit")
    );
    for id in [
        "plugin:shared:toolkit@scn-acme-repo",
        "plugin:claude-code:toolkit@acme",
        "plugin:shared:@scenery",
        "plugin:shared:../x@scenery",
        "skill:shared:toolkit",
    ] {
        assert_eq!(governed_plugin_slug(id), None, "{id}");
    }
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Offline Remove: the plugin and its MCP server leave every client, both
/// deactivations are queued, and neither a stale `installed` snapshot nor a
/// later `deactivated` one does anything, also after a restart.
#[test]
fn remove_takes_the_plugin_and_its_server_out_and_queues_both() {
    let fx = installed();
    assert!(plugin_here());
    assert_eq!(claude_servers(&fx), ["github", "mine"]);

    let r = remove_governed_plugin(&fx.state, &fx.home, ID);

    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_eq!(r.message, REMOVED);
    assert!(!plugin_here(), "out of Claude Code");
    assert_eq!(claude_servers(&fx), ["mine"], "the user's own entry stays");
    assert!(fx.state.list_mcp_installs().unwrap().is_empty());
    let conn = Connection::open(&fx.state.db_path).unwrap();
    assert_eq!(governed_plugins::get(&conn, "toolkit"), None);
    assert_eq!(
        queued(&fx.state),
        vec![
            ("mcp".into(), MCP_INSTALL.to_string(), SERVER.to_string()),
            (
                "plugin".into(),
                PLUGIN_INSTALL.to_string(),
                "toolkit".to_string()
            ),
        ]
    );
    let (plugin, mcp) = derive(&fx.state, "installed");
    assert!(plugin.is_empty(), "plugin not reinstalled: {plugin:?}");
    assert!(mcp.is_empty(), "server not reinstalled: {mcp:?}");
    let (plugin, mcp) = derive(&fx.state, "deactivated");
    assert!(
        plugin.is_empty() && mcp.is_empty(),
        "a later echo is a no-op"
    );

    // A restart: the same data folder, a fresh state.
    let again = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(fx.tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    let (plugin, mcp) = derive(&again, "installed");
    assert!(plugin.is_empty() && mcp.is_empty(), "still held back");

    // Control: it is the queued removal that holds the plugin back.
    assert!(outbox::clear(&again, Kind::Plugin, "toolkit", "x").unwrap());
    let (plugin, _) = derive(&again, "installed");
    assert!(matches!(
        plugin.as_slice(),
        [SyncEvent::InstallPlugin { plugin_slug, .. }] if plugin_slug == "toolkit"
    ));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Finding 2: a portal reinstall made while this device was offline (the
/// snapshot's rows were re-desired after the removal) installs again, and
/// neither removal is sent.
#[test]
fn a_reinstall_made_while_offline_installs_and_drops_both_removals() {
    let fx = installed();
    let gen = "2026-12-01T10:00:00+00:00";
    let mut p = plugin_record("installed");
    p[0].desired_at = Some(gen.into());
    let mut m = mcp_record("installed");
    m[0].desired_at = Some(gen.into());
    // The snapshot before the removal carried the installed generation.
    plugin_snapshot_diff_blocking_for_test(&fx.state, p.clone());
    build_derived_mcp_events_blocking(m.clone(), &fx.state, &BackendRegistry::new(), None);
    let r = remove_governed_plugin(&fx.state, &fx.home, ID);
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_eq!(queued(&fx.state).len(), 2);

    let later = "2026-12-01T11:00:00+00:00";
    p[0].desired_at = Some(later.into());
    p[0].state = "desired".into();
    m[0].desired_at = Some(later.into());
    m[0].state = "desired".into();
    let plugin = plugin_snapshot_diff_blocking_for_test(&fx.state, p).events;
    let mcp = build_derived_mcp_events_blocking(m, &fx.state, &BackendRegistry::new(), None);
    assert!(matches!(
        plugin.as_slice(),
        [SyncEvent::InstallPlugin { plugin_slug, .. }] if plugin_slug == "toolkit"
    ));
    assert!(matches!(mcp.as_slice(), [SyncEvent::InstallMcp { .. }]));
    assert!(queued(&fx.state).is_empty(), "no PATCH left to send");
    assert!(outbox::due(&fx.state).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Finding 5: an older backend never said which MCP servers belong to the
/// plugin; Remove refuses rather than leave them running.
#[test]
fn a_plugin_whose_servers_are_unknown_is_refused() {
    let fx = installed();
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute("DELETE FROM mcp_install_sources", [])
        .unwrap();
    let r = remove_governed_plugin(&fx.state, &fx.home, ID);
    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(r.message, SERVERS_UNKNOWN);
    assert!(plugin_here());
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert!(queued(&fx.state).is_empty());
}

/// Finding 7: when queueing fails part-way, only the rows written by this
/// Remove are taken back; an older pending removal of the same plugin stays.
#[test]
fn a_failed_queue_keeps_an_older_removal_of_the_same_plugin() {
    let fx = installed();
    let older = "55555555-5555-4555-8555-555555555555";
    outbox::record(
        &fx.state,
        &outbox::Entry::new(
            Kind::Plugin,
            older,
            "toolkit",
            "toolkit",
            "http://127.0.0.1:9",
        ),
    )
    .unwrap();
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER no_mcp BEFORE INSERT ON device_uninstall_outbox \
             WHEN NEW.kind = 'mcp' BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    let r = remove_governed_plugin(&fx.state, &fx.home, ID);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(plugin_here(), "nothing changed");
    assert_eq!(
        queued(&fx.state),
        vec![("plugin".into(), older.to_string(), "toolkit".to_string())]
    );
}

/// A teardown that stopped part-way (the plugin is still here): the next
/// snapshot finishes it through the daemon's `deactivate_plugin` handler.
#[test]
fn a_plugin_left_behind_is_torn_down_by_the_next_snapshot() {
    let fx = installed();
    outbox::record(
        &fx.state,
        &outbox::Entry::new(
            Kind::Plugin,
            &PLUGIN_INSTALL.to_string(),
            "toolkit",
            "toolkit",
            "http://127.0.0.1:9",
        ),
    )
    .unwrap();
    let (plugin, _) = derive(&fx.state, "installed");
    assert!(matches!(
        plugin.as_slice(),
        [SyncEvent::DeactivatePlugin { plugin_slug, .. }] if plugin_slug == "toolkit"
    ));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_revoked_plugin_is_refused_and_nothing_changes() {
    let fx = installed();
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO artifact_revocations (artifact_type, artifact_key, version) \
             VALUES ('plugin', 'toolkit', '')",
            [],
        )
        .unwrap();

    let r = remove_governed_plugin(&fx.state, &fx.home, ID);

    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(r.message, BLOCKED);
    assert!(plugin_here());
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert!(queued(&fx.state).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_plugin_scenery_did_not_install_is_refused() {
    let fx = installed();
    for id in ["plugin:shared:other@scenery", "plugin:claude-code:x@acme"] {
        let r = remove_governed_plugin(&fx.state, &fx.home, id);
        assert_eq!(r.result, LocalOutcome::Refused, "{id}: {}", r.message);
        assert_eq!(r.message, NOT_INSTALLED);
    }
    // Recorded, but no longer on this Mac.
    crate::managed_paths::uninstall_plugin_bundle("toolkit").unwrap();
    let r = remove_governed_plugin(&fx.state, &fx.home, ID);
    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert!(queued(&fx.state).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The plugin's MCP server is never removed on its own.
#[test]
fn the_plugin_s_server_alone_is_refused() {
    let fx = installed();
    let r = remove_governed_mcp(&fx.state, &fx.home, "mcp:shared:github");
    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(r.message, part_of_plugin("toolkit"));
    assert_eq!(claude_servers(&fx), ["github", "mine"]);
    assert!(queued(&fx.state).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Teams inventory: one plugin item with its parts; the server's own item and
/// Claude Code's listing are folded into it. Blocked once IT revokes it.
#[test]
fn the_inventory_lists_one_plugin_item_with_its_parts() {
    let fx = installed();
    let db = fx.state.db_path.as_std_path().to_path_buf();
    let inv = crate::managed_paths::inventory::collect_with_sync(
        &fx.home,
        Some(&db),
        time::OffsetDateTime::UNIX_EPOCH,
        true,
    )
    .unwrap();
    let v = serde_json::to_value(&inv).unwrap();
    let items = v["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert!(!ids.contains(&"mcp:shared:github"), "{ids:?}");
    assert!(
        !ids.contains(&"plugin:claude-code:toolkit@scenery"),
        "{ids:?}"
    );
    let p = items.iter().find(|i| i["id"] == ID).unwrap();
    assert_eq!(p["kind"], "plugin");
    assert_eq!(p["client"], "shared");
    assert_eq!(p["protected"], false);
    assert_eq!(p["paid_only"], false);
    assert_eq!(p["state"], "managed");
    assert_eq!(p["sync"]["state"], "synced");
    assert_eq!(p["sync"]["own"], false);
    assert_eq!(p["parts"]["skills"], serde_json::json!(["pdf"]));
    assert_eq!(p["parts"]["mcp_servers"], serde_json::json!(["GitHub"]));

    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO artifact_revocations (artifact_type, artifact_key, version) \
             VALUES ('plugin', 'toolkit', '')",
            [],
        )
        .unwrap();
    let inv = crate::managed_paths::inventory::collect_with_sync(
        &fx.home,
        Some(&db),
        time::OffsetDateTime::UNIX_EPOCH,
        true,
    )
    .unwrap();
    let v = serde_json::to_value(&inv).unwrap();
    let p = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == ID)
        .unwrap()
        .clone();
    assert_eq!(p["sync"]["state"], "blocked");
    assert_eq!(p["sync"]["reason"], "revoked");

    // Free mode is unchanged: Claude Code's own listing, no plugin item.
    let free = crate::managed_paths::inventory::collect(
        &fx.home,
        Some(&db),
        time::OffsetDateTime::UNIX_EPOCH,
    )
    .unwrap();
    let ids: Vec<String> = free.items.iter().map(|i| i.id.clone()).collect();
    assert!(ids.contains(&"plugin:claude-code:toolkit@scenery".to_string()));
    assert!(!ids.contains(&ID.to_string()));
}

/// The snapshot backfills the installation id of a plugin installed before
/// the runner kept it, and the MCP sources.
#[test]
fn the_snapshot_backfills_the_installation_id() {
    let fx = installed();
    governed_plugins::forget(&fx.state, "toolkit").unwrap();
    let _ = plugin_snapshot_diff_blocking_for_test(&fx.state, plugin_record("installed"));
    let conn = Connection::open(&fx.state.db_path).unwrap();
    assert_eq!(
        governed_plugins::get(&conn, "toolkit").map(|p| p.installation_id),
        Some(PLUGIN_INSTALL.to_string())
    );
    crate::sync::plugin_bookkeeping::record_mcp_sources(&fx.state, &{
        let mut r = mcp_record("installed");
        r[0].source = Some("user".to_string());
        r
    });
    assert_eq!(
        governed_plugins::mcp_parent(&conn, &SERVER.to_string()),
        None
    );
}

/// The daemon's drain sends the plugin's `deactivated` state PATCH and keeps
/// the row for a retry while the backend is down.
#[tokio::test]
async fn the_daemon_drain_sends_the_plugin_patch() {
    let fx = installed();
    let mut server = mockito::Server::new_async().await;
    scenery_core::auth::save_tokens(&fx.state, &server.url(), "acc", "ref").unwrap();
    outbox::record(
        &fx.state,
        &outbox::Entry::new(
            Kind::Plugin,
            &PLUGIN_INSTALL.to_string(),
            "toolkit",
            "toolkit",
            &server.url(),
        ),
    )
    .unwrap();
    // A snapshot applied since the removal verifies the row for the drain.
    plugin_snapshot_diff_blocking_for_test(&fx.state, plugin_record("installed"));
    let hook: crate::managed_paths::own_uninstall::McpRemovedHook = std::sync::Arc::new(|_| {});
    let state = std::sync::Arc::new(fx.state.clone());
    let path = format!("/api/plugin-installations/{PLUGIN_INSTALL}/state");

    let down = server
        .mock("PATCH", path.as_str())
        .with_status(503)
        .create_async()
        .await;
    assert_eq!(
        crate::managed_paths::own_uninstall::retry_device_due(&state, &hook).await,
        0
    );
    down.assert_async().await;
    down.remove_async().await;
    assert_eq!(queued(&fx.state).len(), 1, "kept for a retry");

    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute("UPDATE device_uninstall_outbox SET next_try_at = 0", [])
        .unwrap();
    let up = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::Json(
            serde_json::json!({"state": "deactivated"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    assert_eq!(
        crate::managed_paths::own_uninstall::retry_device_due(&state, &hook).await,
        1
    );
    up.assert_async().await;
    assert_eq!(queued(&fx.state).len(), 1, "kept as a tombstone");
    assert!(outbox::due(&fx.state).is_empty(), "never sent again");
}
