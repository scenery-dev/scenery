//! A daemon that has never been paired uploads nothing and writes no file.
//! Every test runs in a temporary HOME and data dir; nothing touches the real
//! home, and every HTTP call would hit a local mock that expects none.
#![allow(clippy::unwrap_used)]

use super::local::{self, LocalOutcome, SkillSource};
use super::marker::ORIGIN_AUTO_MANAGED;
use super::*;
use rusqlite::Connection;
use scenery_core::restore_journal::RestoreJournal;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;

struct Env {
    _tmp: TempDir,
    home: PathBuf,
    state: AppState,
    prev_home: Option<std::ffi::OsString>,
    prev_killswitch: Option<std::ffi::OsString>,
    prev_extra_roots: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev_home = std::env::var_os("HOME");
        let prev_killswitch = std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let prev_extra_roots = std::env::var_os("SCENERY_EXTRA_SKILL_ROOTS");
        std::env::set_var("HOME", &home);
        std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            prev_home,
            prev_killswitch,
            prev_extra_roots,
            _lock: lock,
        }
    }

    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }

    fn sign_in(&self, url: &str) {
        scenery_core::auth::save_tokens(&self.state, url, "tok", "ref").unwrap();
        self.state.set_sync_state("device_id", "dev-1").unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        fn put(key: &str, v: &Option<std::ffi::OsString>) {
            match v {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        put("HOME", &self.prev_home);
        put(
            "SCENERY_DISABLE_FILESYSTEM_RECONCILER",
            &self.prev_killswitch,
        );
        put("SCENERY_EXTRA_SKILL_ROOTS", &self.prev_extra_roots);
    }
}

fn no_alert() -> PendingAlert {
    Arc::new(std::sync::Mutex::new(None))
}

/// A skill managed by free mode (`scenery local manage`).
fn free_mode_skill(env: &Env, slug: &str) {
    let dir = env.home.join(".claude/skills").join(slug);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {slug}\ndescription: test\n---\nbody\n"),
    )
    .unwrap();
    let r = local::manage_skill(
        &env.state,
        &env.home,
        slug,
        &[SkillSource {
            id: format!("skill:claude:{slug}"),
            path: dir,
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
}

/// A real marketplace plugin, turned off by free mode, and a `~/.claude.json`
/// MCP entry: everything `migrate_existing` and discoveries would pick up.
fn plugin_and_mcp(env: &Env) {
    let claude = env.home.join(".claude");
    let plugin = claude.join("plugins/marketplaces/acme/plugins/demo");
    fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"demo plugin"}"#,
    )
    .unwrap();
    fs::write(plugin.join("README.md"), "demo").unwrap();
    fs::write(
        claude.join("plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {"demo@acme": [{
            "scope": "user", "installPath": plugin.to_string_lossy()
        }]}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        claude.join("settings.json"),
        r#"{"enabledPlugins":{"demo@acme":true}}"#,
    )
    .unwrap();
    let r = local::set_plugin_enabled(&env.state, &env.home, "plugin:claude-code:demo@acme", false);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);
    fs::write(
        env.home.join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","@modelcontextprotocol/server-filesystem","/tmp"]}}}"#,
    )
    .unwrap();
}

/// Every entry under `root`: kind, mode, bytes or link target.
fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            let mode = m.permissions().mode() & 0o7777;
            if m.file_type().is_symlink() {
                out.insert(rel, format!("link {:?}", fs::read_link(&p).unwrap()));
            } else if m.is_dir() {
                out.insert(rel, format!("dir {mode:o}"));
                walk(base, &p, out);
            } else {
                out.insert(rel, format!("file {mode:o} {:?}", fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Every row of the tables free mode and the paid paths write, plus the
/// restore journal.
fn rows(env: &Env) -> BTreeMap<String, Vec<String>> {
    let conn = env.conn();
    let mut out = BTreeMap::new();
    for table in [
        "local_items",
        "managed_path_markers",
        "auto_manage_attempts",
        "audit_events",
    ] {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let n = stmt.column_count();
        let mut all: Vec<String> = stmt
            .query_map([], |r| {
                let mut cols = Vec::with_capacity(n);
                for i in 0..n {
                    cols.push(format!("{:?}", r.get::<_, rusqlite::types::Value>(i)?));
                }
                Ok(cols.join("|"))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        all.sort();
        out.insert(table.to_string(), all);
    }
    let journal = RestoreJournal::for_state(&env.state);
    let journal_bytes = fs::read(journal.journal_path().as_std_path()).unwrap_or_default();
    out.insert(
        "journal".to_string(),
        vec![String::from_utf8_lossy(&journal_bytes).into_owned()],
    );
    out
}

/// One mock per method on every path, each expecting no call.
async fn no_calls(server: &mut mockito::Server) -> Vec<mockito::Mock> {
    let mut mocks = Vec::new();
    for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
        mocks.push(
            server
                .mock(method, mockito::Matcher::Any)
                .with_status(500)
                .expect(0)
                .create_async()
                .await,
        );
    }
    mocks
}

// ── never_paired ──────────────────────────────────────────────────────────────

#[test]
fn never_paired_with_only_free_mode_rows() {
    let env = Env::new();
    free_mode_skill(&env, "alpha");
    plugin_and_mcp(&env);
    let markers: i64 = env
        .conn()
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(markers > 0, "the free-mode skill must have a marker row");
    assert!(never_paired(&env.state));
}

#[test]
fn never_paired_false_with_token_row() {
    let env = Env::new();
    scenery_core::auth::save_tokens(&env.state, "http://127.0.0.1:9", "tok", "ref").unwrap();
    assert!(!never_paired(&env.state));
}

#[test]
fn never_paired_false_with_device_id() {
    let env = Env::new();
    env.state.set_sync_state("device_uuid", "uuid-1").unwrap();
    assert!(!never_paired(&env.state));
}

#[test]
fn never_paired_false_with_installed_skill() {
    let env = Env::new();
    env.conn()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, install_root)
             VALUES ('acme/tool', '1.0.0', '/nowhere')",
            [],
        )
        .unwrap();
    assert!(!never_paired(&env.state));
}

#[test]
fn never_paired_false_with_auto_managed_marker() {
    let env = Env::new();
    free_mode_skill(&env, "alpha");
    env.conn()
        .execute(
            "INSERT INTO managed_path_markers
                 (path, kind, slug, source_sha256, migrated_at, origin)
             VALUES ('/nowhere/beta', 'skill', 'beta', 'x', '2026-12-01', ?1)",
            [ORIGIN_AUTO_MANAGED],
        )
        .unwrap();
    assert!(!never_paired(&env.state));
}

#[test]
fn never_paired_false_with_legacy_marker_without_origin() {
    let env = Env::new();
    env.conn()
        .execute(
            "INSERT INTO managed_path_markers
                 (path, kind, slug, source_sha256, migrated_at)
             VALUES ('/nowhere/plugin', 'plugin', 'p', 'x', '2026-12-01')",
            [],
        )
        .unwrap();
    assert!(!never_paired(&env.state));
}

// ── The never-paired daemon's footprint ───────────────────────────────────────

#[tokio::test]
async fn unpaired_daemon_touches_nothing() {
    let env = Env::new();
    free_mode_skill(&env, "alpha");
    plugin_and_mcp(&env);
    let mut server = mockito::Server::new_async().await;
    let mocks = no_calls(&mut server).await;
    let url = server.url();
    assert!(never_paired(&env.state));

    let home_before = tree(&env.home);
    let rows_before = rows(&env);

    let alert = no_alert();
    let state = Arc::new(env.state.clone());
    startup_file_work(&env.state, &url, Arc::clone(&alert)).await;
    let uploaded = discoveries::run_once(Arc::clone(&state), url.clone())
        .await
        .unwrap();
    let stats = DriftScanner::new(Arc::clone(&state), url.clone())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();

    assert_eq!(uploaded, 0);
    assert_eq!(stats.scanned, 0);
    assert_eq!(tree(&env.home), home_before, "HOME changed");
    assert_eq!(rows(&env), rows_before, "state rows or journal changed");
    assert!(!env.home.join(".claude/.scenery-backup").exists());
    assert!(!env
        .home
        .join(".agents/skills/authoring-with-scenery")
        .exists());
    assert!(alert.lock().unwrap().is_none());
    for m in mocks {
        m.assert_async().await;
    }
}

#[tokio::test]
async fn signed_in_setup_runs_once() {
    let env = Env::new();
    let mut server = mockito::Server::new_async().await;
    let mocks = no_calls(&mut server).await;
    let url = server.url();
    env.sign_in(&url);
    reset_signed_in_setup();

    let state = Arc::new(env.state.clone());
    assert!(signed_in_setup(Arc::clone(&state), url.clone(), no_alert()).await);
    assert!(env
        .home
        .join(".agents/skills/authoring-with-scenery/SKILL.md")
        .is_file());
    assert!(!signed_in_setup(Arc::clone(&state), url.clone(), no_alert()).await);
    // An empty HOME: nothing to migrate, so nothing was uploaded.
    for m in mocks {
        m.assert_async().await;
    }
}
