//! First-run behaviour for an MCP server the user added by hand: the startup
//! sequence (`migrate_existing`, then the first discovery pass) must report it
//! to the backend and must never mark it as Scenery's own or touch the config.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::*;
use mockito::{Matcher, Server};
use std::{fs, path::Path};

struct Home {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    prev: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Home {
    fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        Self {
            _tmp: tmp,
            home,
            state,
            prev,
            _lock: lock,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn mcp_marker_count(state: &AppState) -> i64 {
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'mcp'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn write_config(home: &Path) -> (PathBuf, Vec<u8>) {
    let path = home.join(".claude.json");
    let body = serde_json::json!({
        "mcpServers": {
            "scenery": {"command": "scenery", "args": ["mcp", "serve"]},
            "team-notes": {"command": "npx", "args": ["-y", "team-notes-mcp"]}
        }
    });
    fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    let bytes = fs::read(&path).unwrap();
    (path, bytes)
}

#[tokio::test]
async fn a_hand_added_mcp_server_is_reported_on_first_run_and_never_hidden() {
    let env = Home::new();
    let (config, before) = write_config(&env.home);
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    let mut server = Server::new_async().await;
    scenery_core::auth::save_tokens(&env.state, &server.url(), "tok", "refresh").unwrap();

    let migrate = server
        .mock("POST", "/portal/managed-paths/migrate")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"results":[]}"#)
        .expect(0)
        .create();
    let disc = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .match_body(Matcher::AllOf(vec![
            Matcher::Regex(r#""kind":\s*"mcp""#.to_string()),
            Matcher::Regex("team-notes".to_string()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [{"id": "d1", "kind": "mcp", "slug": "Claude Code:team-notes"}],
                "directives": [],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .expect(2)
        .create();

    // Startup sequence: migrate, then the first discovery pass.
    let reconciler = ManagedPathsReconciler::new(Arc::clone(&env.state), server.url()).unwrap();
    reconciler.migrate_existing().await.unwrap();
    discoveries::run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();

    migrate.assert();
    assert_eq!(mcp_marker_count(&env.state), 0, "no kind=mcp marker row");
    assert_eq!(fs::read(&config).unwrap(), before, "config untouched");

    // A restart: fresh state handle on the same dir, same sequence. The entry
    // is reported again (the backend dedupes by kind and source path, so this
    // is idempotent there) and is never hidden: `disc` expects two POSTs.
    let again = Arc::new(AppState::bootstrap_in(env.state.root_dir.clone()).unwrap());
    let reconciler = ManagedPathsReconciler::new(Arc::clone(&again), server.url()).unwrap();
    reconciler.migrate_existing().await.unwrap();
    discoveries::run_once(Arc::clone(&again), server.url())
        .await
        .unwrap();
    migrate.assert();
    disc.assert();
    assert_eq!(mcp_marker_count(&again), 0);
    assert_eq!(fs::read(&config).unwrap(), before);
    let clients = scenery_mcp::setup::detect_ai_clients();
    let items = mcp_discovery::collect_mcp_discoveries(&clients, &again, &server.url());
    assert!(items.iter().any(|i| i.slug.ends_with("team-notes")));
}

#[tokio::test]
async fn a_stale_mcp_marker_does_not_hide_an_entry_scenery_never_installed() {
    let env = Home::new();
    let (config, before) = write_config(&env.home);
    {
        let conn = rusqlite::Connection::open(&env.state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers (path, kind, slug, installation_id, \
             source_sha256, migrated_at) VALUES (?1, 'mcp', 'team-notes', NULL, 'aa', 't')",
            [format!("{}:team-notes", config.display())],
        )
        .unwrap();
    }
    let clients = scenery_mcp::setup::detect_ai_clients();
    let items =
        mcp_discovery::collect_mcp_discoveries(&clients, &env.state, "https://app.scenery.dev");
    assert!(items.iter().any(|i| i.slug.ends_with("team-notes")));
    assert_eq!(fs::read(&config).unwrap(), before);
}
