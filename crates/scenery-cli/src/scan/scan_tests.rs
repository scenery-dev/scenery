#![allow(clippy::unwrap_used)]

use super::*;
use scenery_daemon::managed_paths::discoveries::DiscoveryItem;
use std::fs;

use crate::HOME_ENV_LOCK as ENV_MUTEX;

pub(crate) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(crate) home: PathBuf,
    pub(crate) tmpdir: PathBuf,
    home_override: Option<scenery_core::home::HomeOverride>,
    prev_xdg: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev_xdg = std::env::var_os("XDG_DATA_HOME");
        let tmpdir = tmp.path().join("tmpdir");
        fs::create_dir_all(&tmpdir).unwrap();
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        std::env::remove_var("XDG_DATA_HOME");
        for name in ["notes", "deploy"] {
            let dir = home.join(".agents/skills").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: d\n---\nbody\n"),
            )
            .unwrap();
        }
        let cursor = home.join(".cursor");
        fs::create_dir_all(&cursor).unwrap();
        fs::write(
            cursor.join("mcp.json"),
            r#"{"mcpServers":{"gh":{"command":"npx","args":["-y","@x/gh"]}}}"#,
        )
        .unwrap();
        let plugin = home.join(".claude/plugins/p1");
        fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        fs::write(
            plugin.join(".claude-plugin/plugin.json"),
            r#"{"name":"p1","version":"1.0.0","description":"d"}"#,
        )
        .unwrap();
        Self {
            _tmp: tmp,
            home,
            tmpdir,
            home_override,
            prev_xdg,
            _lock: lock,
        }
    }

    pub(crate) fn env(&self, euid: u32) -> ScanEnv {
        ScanEnv {
            euid,
            home: self.home.clone(),
            now: OffsetDateTime::now_utc(),
            token: None,
            save_dir: self.tmpdir.clone(),
            backoff: vec![Duration::from_millis(1), Duration::from_millis(1)],
            rate_wait_divisor: 1000,
            // Tests never open a real browser.
            open_browser: |_| false,
            login_timeout: Duration::from_secs(10),
            watch_signals: false,
            system_plist: self.tmpdir.join("no-system-plist"),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.home_override.take());
        match &self.prev_xdg {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
    }
}

/// Drive the async scan from a sync test that holds the env lock.
pub(crate) fn block<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

pub(crate) fn args(dry_run: bool, json: bool) -> ScanArgs {
    ScanArgs {
        once: true,
        login: false,
        token_file: None,
        registry_url: "https://app.scenery.dev".to_string(),
        dry_run,
        json,
        quiet: false,
        out: None,
        from_file: None,
    }
}

pub(crate) fn item(kind: &str, slug: &str) -> DiscoveryItem {
    DiscoveryItem {
        kind: kind.to_string(),
        slug: slug.to_string(),
        source_path: "~/x".to_string(),
        canonical_hash: "h".to_string(),
        detail: None,
        local: None,
    }
}

#[test]
fn scan_refuses_root() {
    let fx = Fixture::new();
    let mut out = Vec::new();
    let code = block(run_to(args(true, false), &fx.env(0), &mut out)).unwrap();
    assert_eq!(code, 2);
    assert!(out.is_empty());
    assert!(!scenery_core::state::AppState::resolve_root_dir()
        .unwrap()
        .exists());
}

#[test]
fn scan_skips_when_runner_present() {
    let fx = Fixture::new();
    let root = scenery_core::state::AppState::resolve_root_dir().unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("state.db"), b"").unwrap();
    let mut server = mockito::Server::new();
    let session = server.mock("GET", mockito::Matcher::Any).expect(0).create();
    let reports = server
        .mock("POST", mockito::Matcher::Any)
        .expect(0)
        .create();
    let mut a = args(false, false);
    a.registry_url = server.url();
    let mut env = fx.env(501);
    env.token = Some("scn_scan_abcdef".to_string());
    let mut out = Vec::new();
    let code = block(run_to(a, &env, &mut out)).unwrap();
    assert_eq!(code, 0);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("Scenery data from an earlier install"));
    session.assert();
    reports.assert();
}

#[test]
fn dry_run_prints_summary() {
    let fx = Fixture::new();
    let mut out = Vec::new();
    let code = block(run_to(args(true, false), &fx.env(501), &mut out)).unwrap();
    assert_eq!(code, 0);
    let text = String::from_utf8(out).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "Found 1 MCP servers, 2 skills, 1 plugins."
    );
    let rows = text
        .lines()
        .filter(|l| ["mcp", "skill", "plugin"].iter().any(|k| l.starts_with(k)))
        .count();
    assert_eq!(rows, 4);
}

#[test]
fn summary_truncates_at_50() {
    let items: Vec<DiscoveryItem> = (0..60)
        .map(|i| item("skill", &format!("s{i:02}")))
        .collect();
    let text = summary::render(&items, false);
    let rows = text.lines().filter(|l| l.starts_with("skill")).count();
    assert_eq!(rows, 50);
    assert!(text.contains("… and 10 more"));
    assert_eq!(summary::render(&items, true).lines().count(), 1);
}

#[test]
fn json_matches_wire_shape() {
    let fx = Fixture::new();
    let mut out = Vec::new();
    let code = block(run_to(args(true, true), &fx.env(501), &mut out)).unwrap();
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["format"], "scenery-scan-report/1");
    let id = v["device"]["scan_identity"].as_str().unwrap();
    assert_eq!(id.len(), 64);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(v["device"]["platform"], std::env::consts::OS);
    assert_eq!(v["device"]["arch"], std::env::consts::ARCH);
    // dry run never carries MCP args
    let mcp = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "mcp")
        .unwrap();
    assert!(mcp["detail"].get("args").is_none());
}

#[test]
fn save_is_private() {
    let fx = Fixture::new();
    let rep = report::build(vec![item("skill", "a")], fx.env(501).now).unwrap();
    let path = fx.home.join("r.json");
    report::save(&rep, Some(&path)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert!(report::save(&rep, Some(&path)).is_err());
}

/// A report that had items left out says how many (and the CLI warns); a
/// whole report has no such key.
#[test]
fn a_cut_report_says_how_many_items_were_left_out() {
    let fx = Fixture::new();
    let mut rep = report::build(vec![item("skill", "a")], fx.env(501).now).unwrap();
    let whole = serde_json::to_value(&rep).unwrap();
    assert!(whole.get("items_left_out").is_none());
    assert!(report::left_out_line(&rep).is_none());
    rep.items_left_out = 3;
    let cut = serde_json::to_value(&rep).unwrap();
    assert_eq!(cut["items_left_out"], 3);
    let line = report::left_out_line(&rep).unwrap();
    assert!(line.contains("3 items were left out"), "{line}");
}

/// A free-mode `state.db` (only `local_items` rows, no session, no agent):
/// the scan runs and lists the skills.
#[test]
fn scan_runs_in_free_mode() {
    let fx = Fixture::new();
    let state = scenery_core::state::AppState::bootstrap().unwrap();
    let conn = rusqlite::Connection::open(state.db_path.as_std_path()).unwrap();
    scenery_core::local_state::upsert(
        &conn,
        &scenery_core::local_state::LocalItem {
            id: "skill:shared:notes".into(),
            kind: "skill".into(),
            slug: "notes".into(),
            state: "managed".into(),
            canonical_path: Some(
                fx.home
                    .join(".agents/skills/notes")
                    .to_string_lossy()
                    .to_string(),
            ),
            original_paths: vec![fx
                .home
                .join(".agents/skills/notes")
                .to_string_lossy()
                .to_string()],
            prev_value: None,
            changed_at: "2026-12-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    drop(conn);
    let mut out = Vec::new();
    let code = block(run_to(args(true, false), &fx.env(501), &mut out)).unwrap();
    assert_eq!(code, 0);
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("already installed"), "{text}");
    assert!(text.contains("2 skills"), "{text}");
}

/// A signed-in `state.db` (an `auth_tokens` row) is a full runner: no scan.
#[test]
fn scan_skips_with_full_runner() {
    let fx = Fixture::new();
    let state = scenery_core::state::AppState::bootstrap().unwrap();
    let conn = rusqlite::Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r', 'x', 'y')",
        [],
    )
    .unwrap();
    drop(conn);
    let mut out = Vec::new();
    let code = block(run_to(args(true, false), &fx.env(501), &mut out)).unwrap();
    assert_eq!(code, 0);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("Scenery data from an earlier install") && text.contains("scenery uninstall"),
        "a saved sign-in with no agent: {text}"
    );
}

/// An agent file (here the pkg's system plist) is an installed runner.
#[test]
fn scan_skips_with_an_agent_and_says_it_is_installed() {
    let fx = Fixture::new();
    let env = fx.env(501);
    fs::write(&env.system_plist, "x").unwrap();
    let mut out = Vec::new();
    let code = block(run_to(args(true, false), &env, &mut out)).unwrap();
    assert_eq!(code, 0);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("already installed"));
}

#[test]
fn a_saved_report_has_the_computer_name_masked_in_every_mcp_field_but_the_name() {
    let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
        scenery_core::mask_context::MaskContext {
            homes: vec![],
            user_names: vec![],
            host_names: vec!["PC-ALICE".to_string()],
        },
    );
    let detail = serde_json::json!({
        "client_name": "Cursor",
        "server_key": "pc-alice",
        "transport": "stdio",
        "command_basename": "docker",
        "package_identifier": "pc-alice:5000/mcp/img",
        "url": "http://PC-ALICE:3000",
        "env_keys": ["PC-ALICE"],
        "header_keys": [],
        "arg_count": 2,
        "command": "docker",
        "args": ["run", "pc-alice:5000/mcp/img"],
        "source_kind": "public_package",
        "package": {"ecosystem": "docker", "name": "pc-alice:5000/mcp/img", "version": null}
    });
    let stale = "0".repeat(64);
    let mut report = serde_json::json!({"items": [
        {"kind": "mcp", "slug": "Cursor:pc-alice",
         "source_path": "D:/PC-ALICE/cursor/mcp.json#pc-alice",
         "canonical_hash": stale, "detail": detail},
        {"kind": "mcp", "slug": "Cursor:plain", "source_path": "~/.cursor/mcp.json#plain",
         "canonical_hash": stale,
         "detail": {"server_key": "plain", "command_basename": "npx", "args": ["-y", "pkg"]}}
    ]});
    super::from_file::redact_items(&mut report);
    let item = &report["items"][0];
    // The server's name is its identity: uploaded as written.
    assert_eq!(item["slug"], "Cursor:pc-alice");
    assert_eq!(item["detail"]["server_key"], "pc-alice");
    assert_eq!(item["source_path"], "D:/<host>/cursor/mcp.json#pc-alice");
    // Nothing else holds the computer name.
    let mut rest = item.clone();
    rest["slug"] = "".into();
    rest["source_path"] = "".into();
    rest["detail"]["server_key"] = "".into();
    let text = rest.to_string().to_lowercase();
    assert!(!text.contains("pc-alice"), "{text}");
    // The hash is the hash of the masked detail, the one the daemon sends
    // for the same server.
    let masked: scenery_daemon::managed_paths::McpDiscoveryDetail =
        serde_json::from_value(item["detail"].clone()).unwrap();
    let want = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
        serde_json::to_vec(&masked).unwrap(),
    ));
    assert_eq!(item["canonical_hash"], want.as_str());
    assert_ne!(item["canonical_hash"], stale.as_str());
    // A detail the masking did not change keeps its saved hash.
    assert_eq!(report["items"][1]["canonical_hash"], stale.as_str());
}
