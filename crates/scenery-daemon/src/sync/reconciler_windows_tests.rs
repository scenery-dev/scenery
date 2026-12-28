//! Windows: the reconciler installs, removes and revokes skills (junction
//! links, status reports), while MCP and plugin events stay held for the
//! Clients plan: nothing written, nothing reported, nothing recorded as done.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;
use scenery_core::reparse::{classify, Entry, LinkKind};

/// A `.cskill` (tar.gz) holding `files` under the usual `bundle/` folder.
fn cskill(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (name, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        builder.append_data(&mut h, name, *body).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

const SKILL_MD: &[u8] = b"---\nname: demo\ndescription: d\nmetadata:\n  scenery:\n    version: 1.0.0\n    publisher: acme\n---\nbody";

struct Fx {
    home: std::path::PathBuf,
    state: Arc<AppState>,
    server: mockito::ServerGuard,
    pusher: Arc<ManagedPathsPusher>,
    _home: scenery_core::home::HomeOverride,
    _tmp: tempfile::TempDir,
}

impl Fx {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let home_guard = scenery_core::home::HomeOverride::set(&home);
        let state = Arc::new(
            AppState::bootstrap_in(
                camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
            )
            .unwrap(),
        );
        let pusher = Arc::new(ManagedPathsPusher::new(&state));
        Fx {
            home,
            state,
            server: mockito::Server::new_async().await,
            pusher,
            _home: home_guard,
            _tmp: tmp,
        }
    }

    /// Metadata and download of `demo@1.0.0`, carrying `bytes`.
    async fn artifact(&mut self, bytes: Vec<u8>) -> Vec<mockito::Mock> {
        use sha2::{Digest, Sha256};
        let sha = hex::encode(Sha256::digest(&bytes));
        let url = self.server.url();
        let meta = format!(
            r#"{{"skill_id":"demo","version":"1.0.0","download_url":"{url}/artifacts/demo.cskill","sha256":"{sha}","size_bytes":{}}}"#,
            bytes.len()
        );
        vec![
            self.server
                .mock("GET", "/skills/demo/versions/1.0.0")
                .with_status(200)
                .with_body(meta)
                .create_async()
                .await,
            self.server
                .mock("GET", "/artifacts/demo.cskill")
                .with_status(200)
                .with_body(bytes)
                .create_async()
                .await,
        ]
    }

    async fn dispatch(&self, event: SyncEvent) {
        let registry_url = self.server.url();
        let event = crate::test_support::prepare_event(event, &self.state, &registry_url);
        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        let locks: SkillLockMap = Arc::new(std::sync::Mutex::new(Default::default()));
        let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
        let mut tasks: tokio::task::JoinSet<bool> = tokio::task::JoinSet::new();
        let (tx, _rx) = broadcast::channel(16);
        dispatch_event(
            event,
            &self.state,
            &registry_url,
            &sem,
            &locks,
            &stats,
            &mut tasks,
            &Arc::new(BackendRegistry::new()),
            tx,
            Some(Arc::clone(&self.pusher)),
        )
        .await;
        while tasks.join_next().await.is_some() {}
    }

    fn count(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(&self.state.db_path)
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }
}

/// Clears `SCENERY_INSECURE_UNSIGNED` however the test ends.
struct Unsigned;
impl Unsigned {
    fn on() -> Self {
        std::env::set_var(scenery_core::trust::INSECURE_UNSIGNED_ENV, "1");
        Unsigned
    }
}
impl Drop for Unsigned {
    fn drop(&mut self) {
        std::env::remove_var(scenery_core::trust::INSECURE_UNSIGNED_ENV);
    }
}

// The home is process-wide (HomeOverride), so the lock that serialises it is
// held for the whole test; one thread.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn windows_runs_skill_events_and_holds_mcp_events() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _unsigned = Unsigned::on();
    let mut fx = Fx::new().await;
    let _artifact = fx.artifact(cskill(&[("bundle/SKILL.md", SKILL_MD)])).await;

    // ── Install(demo) ────────────────────────────────────────────────────────
    let skill_inst = Uuid::new_v4();
    let skill_path = format!("/api/installations/{skill_inst}");
    let installed = fx
        .server
        .mock("PATCH", skill_path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "installed"}),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    let _installing = fx
        .server
        .mock("PATCH", skill_path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "installing"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    fx.dispatch(SyncEvent::Install {
        installation_id: skill_inst,
        skill_id: "demo".into(),
        version: "1.0.0".into(),
        source: None,
    })
    .await;
    let canonical = fx.home.join(".agents").join("skills").join("demo");
    let link = fx.home.join(".claude").join("skills").join("demo");
    assert!(canonical.join("SKILL.md").is_file());
    assert_eq!(classify(&link).unwrap(), Entry::Link(LinkKind::Junction));
    assert!(scenery_core::links::points_at(&link, &canonical));
    installed.assert_async().await;

    // ── InstallMcp(x): held ──────────────────────────────────────────────────
    let mcp_inst = Uuid::new_v4();
    let mcp_patch = fx
        .server
        .mock(
            "PATCH",
            mockito::Matcher::Regex(format!("^/api/mcp-installations/{mcp_inst}")),
        )
        .expect(0)
        .create_async()
        .await;
    fx.dispatch(SyncEvent::InstallMcp {
        installation_id: mcp_inst,
        mcp_server_id: Uuid::new_v4(),
        mcp_server_name: "x".into(),
        package_source: "npm:@acme/x-mcp".into(),
        version_pin: None,
        server_config: Some(serde_json::json!({"command": "npx", "args": ["-y", "@acme/x-mcp"]})),
        auth_type: "none".into(),
        gateway_server_id: None,
        gateway_url: None,
        signed: None,
        source: None,
    })
    .await;
    assert!(!fx.home.join(".claude.json").exists());
    mcp_patch.assert_async().await;
    assert_eq!(fx.count("SELECT COUNT(*) FROM mcp_installations"), 0);
    assert_eq!(
        fx.count("SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'mcp'"),
        0
    );

    // ── Revoke(demo) ─────────────────────────────────────────────────────────
    assert_eq!(
        fx.count(
            "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' AND slug = 'demo'"
        ),
        1,
        "the push proved the folder is Scenery's (marker row)"
    );
    assert!(canonical
        .join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME)
        .is_file());
    fx.dispatch(SyncEvent::Revoke {
        artifact_type: "skill".into(),
        artifact_key: "demo".into(),
        version: None,
    })
    .await;
    assert_eq!(classify(&link).unwrap(), Entry::Missing);
    assert_eq!(classify(&canonical).unwrap(), Entry::Missing);
    assert_eq!(
        fx.count("SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'demo'"),
        0
    );
    assert_eq!(
        fx.count("SELECT COUNT(*) FROM artifact_revocations WHERE artifact_key = 'demo'"),
        1
    );
}

/// A skill with a file Windows cannot hold (`docs/aux.md`) is refused before
/// anything is written, and IT is told which file, with no local path.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn a_skill_with_a_reserved_name_is_reported_failed_with_its_path() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _unsigned = Unsigned::on();
    let mut fx = Fx::new().await;
    let _artifact = fx
        .artifact(cskill(&[
            ("bundle/SKILL.md", SKILL_MD),
            ("bundle/docs/aux.md", b"reserved"),
        ]))
        .await;
    let expected = scenery_core::name_collision::WindowsNameRefused {
        path: "bundle/docs/aux.md".into(),
    }
    .to_string();
    assert!(expected.contains("docs/aux.md") && !expected.contains("Users"));
    let inst = Uuid::new_v4();
    let path = format!("/api/installations/{inst}");
    let refused = fx
        .server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::Json(
            serde_json::json!({"state": "error", "error_message": expected}),
        ))
        .with_status(200)
        .with_body("{}")
        .expect_at_least(1)
        .create_async()
        .await;
    let _installing = fx
        .server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "installing"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    let installed = fx
        .server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "installed"}),
        ))
        .expect(0)
        .create_async()
        .await;

    fx.dispatch(SyncEvent::Install {
        installation_id: inst,
        skill_id: "demo".into(),
        version: "1.0.0".into(),
        source: None,
    })
    .await;

    refused.assert_async().await;
    installed.assert_async().await;
    // Nothing written: no client folder, no version in Scenery's store.
    assert_eq!(
        classify(&fx.home.join(".agents").join("skills").join("demo")).unwrap(),
        Entry::Missing
    );
    assert_eq!(
        classify(&fx.home.join(".claude").join("skills").join("demo")).unwrap(),
        Entry::Missing
    );
    assert!(!fx
        .state
        .root_dir
        .join("skills")
        .join("demo")
        .join("versions")
        .join("1.0.0")
        .exists());
    assert_eq!(
        fx.count("SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'demo'"),
        0
    );
}
