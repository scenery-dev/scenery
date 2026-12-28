//! A daemon that has never been paired uploads nothing and writes no file.
//! Every test runs in a temporary HOME and data dir; nothing touches the real
//! home, and every HTTP call would hit a local mock that expects none.
#![allow(clippy::unwrap_used)]
// Windows: some helpers here serve only tests that stay Unix-only.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

use super::local::{self, LocalOutcome, SkillSource};
use super::marker::ORIGIN_AUTO_MANAGED;
use super::*;
use rusqlite::Connection;
use scenery_core::restore_journal::RestoreJournal;
use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;

pub(super) struct Env {
    _tmp: TempDir,
    pub(super) home: PathBuf,
    pub(super) state: AppState,
    home_override: Option<scenery_core::home::HomeOverride>,
    prev_killswitch: Option<std::ffi::OsString>,
    prev_extra_roots: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    pub(super) fn new() -> Self {
        Self::build(false)
    }

    /// As [`Env::new`], with the data folder under the home as on macOS
    /// (`<home>/Library/Application Support/Scenery`).
    pub(super) fn new_data_under_home() -> Self {
        Self::build(true)
    }

    fn build(data_under_home: bool) -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let mut home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        if data_under_home {
            // /var is a symlink to /private/var on macOS; a real home is not.
            home = scenery_core::path_key::canonical(&home).unwrap();
        }
        let prev_killswitch = std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let prev_extra_roots = std::env::var_os("SCENERY_EXTRA_SKILL_ROOTS");
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
        let data = if data_under_home {
            home.join("Library/Application Support/Scenery")
        } else {
            tmp.path().join("data")
        };
        let root = camino::Utf8PathBuf::from_path_buf(data).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            home_override,
            prev_killswitch,
            prev_extra_roots,
            _lock: lock,
        }
    }

    pub(super) fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }

    pub(super) fn sign_in(&self, url: &str) {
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
        drop(self.home_override.take());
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
pub(super) fn free_mode_skill(env: &Env, slug: &str) {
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

#[cfg(unix)]
/// Every entry under `root`: kind, mode, bytes or link target.
pub(super) fn tree(root: &Path) -> BTreeMap<String, String> {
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
pub(super) async fn no_calls(server: &mut mockito::Server) -> Vec<mockito::Mock> {
    let mut mocks = Vec::new();
    for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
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

#[cfg(unix)]
#[tokio::test]
async fn unpaired_daemon_touches_nothing() {
    let env = Env::new();
    free_mode_skill(&env, "alpha");
    plugin_and_mcp(&env);
    let mut server = mockito::Server::new_async().await;
    let mocks = no_calls(&mut server).await;
    let url = server.url();
    assert!(never_paired(&env.state));
    // Cursor installed, without the Scenery entry: a wire pass that writes
    // would add it.
    fs::create_dir_all(env.home.join(".cursor")).unwrap();
    fs::write(env.home.join(".cursor/mcp.json"), "{}").unwrap();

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
    // The wire loop of a brew/curl install: the baseline pass, then a
    // regular pass.
    for _ in 0..2 {
        let wired = crate::wire_tick(
            &env.home,
            &env.home,
            scenery_mcp::wire::WirePolicy::FirstTimeOnly,
            &env.state,
            None,
        );
        assert!(wired.is_empty(), "wired {wired:?}");
    }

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

#[cfg(unix)]
/// The start-up heals that edit client configs or delete folders under
/// `~/.claude/skills` by name do nothing on a never-paired daemon: a stale
/// `scenery` entry in `~/.claude.json` is not rewritten and a user's skill
/// folder that shares a name with an old Scenery command-skill is kept.
#[tokio::test]
async fn unpaired_daemon_keeps_client_configs_and_named_skill_folders() {
    let env = Env::new();
    free_mode_skill(&env, "alpha");
    fs::create_dir_all(env.home.join(".claude")).unwrap();
    fs::write(
        env.home.join(".claude.json"),
        r#"{"mcpServers":{"scenery":{"command":"/opt/gone/Cellar/scenery/1.0.0/bin/scenery","args":["mcp","serve"]}}}"#,
    )
    .unwrap();
    let user_skill = env.home.join(".claude/skills/skill-create");
    fs::create_dir_all(&user_skill).unwrap();
    fs::write(
        user_skill.join("SKILL.md"),
        "---\nname: skill-create\ndescription: mine\n---\nmy own\n",
    )
    .unwrap();
    let mut server = mockito::Server::new_async().await;
    let mocks = no_calls(&mut server).await;
    assert!(never_paired(&env.state));

    let home_before = tree(&env.home);
    startup_file_work(&env.state, &server.url(), no_alert()).await;
    assert_eq!(tree(&env.home), home_before, "HOME changed");
    for m in mocks {
        m.assert_async().await;
    }
}

// Windows: the done flag stays unset while migrate_existing is held (Clients plan).
#[cfg(unix)]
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

// ── The AI-client wire loop ───────────────────────────────────────────────────

fn cursor(env: &Env) -> PathBuf {
    let dir = env.home.join(".cursor");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("mcp.json"), "{}").unwrap();
    dir.join("mcp.json")
}

fn has_scenery(path: &Path) -> bool {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    v.get("mcpServers").and_then(|m| m.get("scenery")).is_some()
}

fn wire(env: &Env, policy: scenery_mcp::wire::WirePolicy) -> Vec<String> {
    crate::wire_tick(&env.home, &env.home, policy, &env.state, None)
}

#[cfg(unix)]
#[test]
fn wire_never_paired_brew_writes_no_client_config() {
    use scenery_mcp::wire::WirePolicy;
    let env = Env::new();
    let config = cursor(&env);
    let before = tree(&env.home);
    // Baseline pass, then two regular passes.
    for _ in 0..3 {
        assert!(wire(&env, WirePolicy::FirstTimeOnly).is_empty());
    }
    assert_eq!(tree(&env.home), before);

    // A client installed while unpaired is left alone until the daemon is
    // paired, then wired exactly as a paired daemon wires it.
    let _ = config;
    fs::create_dir_all(env.home.join(".gemini")).unwrap();
    let later = env.home.join(".gemini/settings.json");
    fs::write(&later, "{}").unwrap();
    assert!(wire(&env, WirePolicy::FirstTimeOnly).is_empty());
    assert_eq!(fs::read_to_string(&later).unwrap(), "{}");
    env.sign_in("http://127.0.0.1:9");
    assert!(!wire(&env, WirePolicy::FirstTimeOnly).is_empty());
    assert!(has_scenery(&later));
}

#[test]
fn wire_never_paired_pkg_wires_as_today() {
    use scenery_mcp::wire::WirePolicy;
    let env = Env::new();
    let config = cursor(&env);
    assert!(never_paired(&env.state));
    assert_eq!(wire(&env, WirePolicy::Enforce), ["Cursor"]);
    assert!(has_scenery(&config));
}

#[test]
fn wire_paired_brew_wires_as_today() {
    use scenery_mcp::wire::WirePolicy;
    let env = Env::new();
    env.sign_in("http://127.0.0.1:9");
    // The baseline pass records the client that is already there ...
    let _ = cursor(&env);
    assert!(wire(&env, WirePolicy::FirstTimeOnly).is_empty());
    // ... and a client installed later is wired on the next pass.
    fs::create_dir_all(env.home.join(".gemini")).unwrap();
    let later = env.home.join(".gemini/settings.json");
    fs::write(&later, "{}").unwrap();
    let wired = wire(&env, WirePolicy::FirstTimeOnly);
    assert!(!wired.is_empty(), "nothing wired after the baseline");
    assert!(has_scenery(&later));
}

// ── Crash reports ─────────────────────────────────────────────────────────────

// Windows: sends a path-carrying upload, held until path masking (Task 12).
#[cfg(unix)]
#[test]
fn never_paired_daemon_keeps_crash_reports_queued() {
    let env = Env::new();
    let root = env.state.root_dir.clone();
    scenery_core::crash::mark_run_started(&root, "2.8.3").unwrap();
    scenery_core::crash::mark_run_started(&root, "2.8.4").unwrap();
    assert_eq!(scenery_core::crash::list_pending(&root).len(), 1);

    let mut server = mockito::Server::new();
    let none: Vec<mockito::Mock> = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
        .into_iter()
        .map(|m| {
            server
                .mock(m, mockito::Matcher::Any)
                .with_status(500)
                .expect(0)
                .create()
        })
        .collect();
    let registry = scenery_core::registry::RegistryClient::new(server.url());
    let flag = env.state.block_third_party_handle();
    crate::crash_upload::upload_queued_crash_reports(&registry, &env.state.db_path, &root, &flag);
    for m in none {
        m.assert();
    }
    assert_eq!(scenery_core::crash::list_pending(&root).len(), 1);

    // After the first sign-in they go out as today.
    let mut server = mockito::Server::new();
    let upload = server
        .mock("POST", "/api/sync/crash-reports")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body("{}")
        .expect(1)
        .create();
    env.sign_in(&server.url());
    let registry = scenery_core::registry::RegistryClient::new(server.url());
    crate::crash_upload::upload_queued_crash_reports(&registry, &env.state.db_path, &root, &flag);
    upload.assert();
    assert!(scenery_core::crash::list_pending(&root).is_empty());
}
