#![allow(clippy::unwrap_used)]

use super::*;
use scenery_core::state::AppState;
use std::fs;

struct Fx {
    _t: tempfile::TempDir,
    /// Short path so a socket fits in `sun_path`.
    env: StatusEnv,
}

fn fx() -> Fx {
    let t = tempfile::Builder::new()
        .prefix("st")
        .tempdir_in("/tmp")
        .unwrap();
    let home = t.path().join("h");
    fs::create_dir_all(&home).unwrap();
    let root = Utf8PathBuf::from_path_buf(home.join("data")).unwrap();
    let env = StatusEnv {
        euid: 501,
        home,
        socket: root.join("agent.sock").into_std_path_buf(),
        root,
        system_plist: t.path().join("no-system-plist"),
        managed_prefs_plist: t.path().join("no-managed-prefs.plist"),
        xdg_config_home: None,
    };
    Fx { _t: t, env }
}

fn db(f: &Fx) -> Connection {
    let s = AppState::bootstrap_in(f.env.root.clone()).unwrap();
    Connection::open(s.db_path.as_std_path()).unwrap()
}

fn marker(c: &Connection, path: &str, kind: &str, origin: Option<&str>) {
    c.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin) \
         VALUES (?1, ?2, 's', 'x', 'now', ?3)",
        rusqlite::params![path, kind, origin],
    )
    .unwrap();
}

fn item(c: &Connection, id: &str, kind: &str, state: &str) {
    c.execute(
        "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, changed_at) \
         VALUES (?1, ?2, 's', ?3, NULL, '[]', 'now')",
        rusqlite::params![id, kind, state],
    )
    .unwrap();
}

fn agent_dir(f: &Fx) -> PathBuf {
    #[cfg(target_os = "macos")]
    let d = f.env.home.join("Library/LaunchAgents");
    #[cfg(not(target_os = "macos"))]
    let d = f.env.home.join(".config/systemd/user");
    fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(target_os = "macos")]
const USER_AGENT: &str = "com.scenery.agent.plist";
#[cfg(not(target_os = "macos"))]
const USER_AGENT: &str = "scenery.service";
#[cfg(target_os = "macos")]
const BREW_AGENT: &str = "sh.brew.scenery.plist";
#[cfg(not(target_os = "macos"))]
const BREW_AGENT: &str = "sh.brew.scenery.service";

#[test]
fn status_with_nothing_creates_nothing() {
    let f = fx();
    let r = collect(&f.env);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["presence"], "none");
    for k in [
        "user",
        "org",
        "registry",
        "install_kind",
        "last_sync",
        "backup_location",
    ] {
        assert!(v[k].is_null(), "{k}: {v}");
    }
    assert_eq!(v["signed_in"], false);
    assert_eq!(v["daemon_running"], false);
    assert_eq!(v["mdm_managed"], false);
    assert!(!f.env.root.as_std_path().exists(), "data dir was created");
}

#[test]
fn status_counts_free_mode_items() {
    let f = fx();
    let c = db(&f);
    marker(&c, "/a", "skill", Some("local_managed"));
    marker(&c, "/b", "skill", Some("auto_managed"));
    marker(&c, "/c", "skill", Some("catalog"));
    marker(&c, "/p", "plugin", None);
    item(&c, "skill:shared:d", "skill", "disabled");
    item(&c, "skill:shared:r", "skill", "removed");
    item(&c, "plugin:claude-code:x@m", "plugin", "off");
    drop(c);
    let r = collect(&f.env);
    assert_eq!(r.presence, "free_mode");
    assert_eq!(
        r.managed,
        Managed {
            skills: 3,
            plugins: 2,
            mcp: 0
        }
    );
}

#[test]
fn status_signed_in_shows_identity() {
    let f = fx();
    let state = AppState::bootstrap_in(f.env.root.clone()).unwrap();
    let c = db(&f);
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r.example', '', '')",
        [],
    )
    .unwrap();
    drop(c);
    let user = scenery_core::auth::UserInfo {
        id: "u".into(),
        email: "a@b.c".into(),
        display_name: "A".into(),
        org_id: None,
        org_name: Some("Acme".into()),
    };
    scenery_core::auth::remember_identity(&state, "https://r.example", &user).unwrap();
    let r = collect(&f.env);
    assert!(r.signed_in);
    assert_eq!(r.presence, "full_runner");
    assert_eq!(r.registry.as_deref(), Some("https://r.example"));
    assert_eq!(r.user.as_deref(), Some("a@b.c"));
    assert_eq!(r.org.as_deref(), Some("Acme"));
    // An identity cached for another registry is never shown.
    scenery_core::auth::remember_identity(&state, "https://other.example", &user).unwrap();
    let r = collect(&f.env);
    assert!(r.signed_in && r.user.is_none() && r.org.is_none());
}

#[test]
fn status_install_kind_precedence() {
    let f = fx();
    assert_eq!(collect(&f.env).install_kind, None);
    let dir = agent_dir(&f);
    fs::write(dir.join(USER_AGENT), "x").unwrap();
    assert_eq!(collect(&f.env).install_kind, Some("user_agent"));
    fs::write(dir.join(BREW_AGENT), "x").unwrap();
    assert_eq!(collect(&f.env).install_kind, Some("brew"));
    fs::write(&f.env.system_plist, "x").unwrap();
    assert_eq!(collect(&f.env).install_kind, Some("pkg"));
}

#[test]
fn status_agent_without_state_db_is_full_runner() {
    let f = fx();
    fs::write(agent_dir(&f).join(USER_AGENT), "x").unwrap();
    let r = collect(&f.env);
    assert_eq!(r.presence, "full_runner");
    assert!(!f.env.root.as_std_path().exists());
}

#[test]
fn status_mdm_from_prefs_file() {
    let f = fx();
    assert!(!collect(&f.env).mdm_managed);
    fs::write(&f.env.managed_prefs_plist, "x").unwrap();
    assert!(collect(&f.env).mdm_managed);
}

#[cfg(unix)]
#[test]
fn status_daemon_running_detects_socket() {
    let f = fx();
    fs::create_dir_all(f.env.root.as_std_path()).unwrap();
    assert!(!collect(&f.env).daemon_running);
    let listener = std::os::unix::net::UnixListener::bind(&f.env.socket).unwrap();
    assert!(collect(&f.env).daemon_running);
    drop(listener);
    // A stale socket file with no listener is not a running daemon.
    assert!(f.env.socket.exists());
    assert!(!collect(&f.env).daemon_running);
}

#[test]
fn status_last_sync_is_rfc3339() {
    let f = fx();
    let c = db(&f);
    assert!(collect(&f.env).last_sync.is_none());
    c.execute(
        "INSERT INTO meta (key, value) VALUES ('last_sync_at', '1767225600')",
        [],
    )
    .unwrap();
    drop(c);
    let ls = collect(&f.env).last_sync.unwrap();
    assert_eq!(ls, "2026-01-01T00:00:00+00:00");
    assert!(scenery_core::timefmt::parse_rfc3339(&ls).is_some());
}

#[test]
fn status_backup_location_is_masked() {
    let f = fx();
    let _ = db(&f);
    assert!(collect(&f.env).backup_location.is_none());
    fs::create_dir_all(f.env.root.join("restore-backups")).unwrap();
    assert_eq!(
        collect(&f.env).backup_location.as_deref(),
        Some("~/data/restore-backups")
    );
}

#[test]
fn status_refuses_root() {
    let mut f = fx();
    f.env.euid = 0;
    let mut out = Vec::new();
    let code = run_to(&StatusArgs { json: true }, &f.env, &mut out).unwrap();
    assert_eq!(code, 2);
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["error"], "run_as_root");
    assert_eq!(v["command"], "status");
    assert!(!f.env.root.as_std_path().exists());
}

#[test]
fn status_json_keys_are_exactly_the_contract() {
    let f = fx();
    let mut out = Vec::new();
    assert_eq!(
        run_to(&StatusArgs { json: true }, &f.env, &mut out).unwrap(),
        0
    );
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut want = vec![
        "schema",
        "command",
        "presence",
        "signed_in",
        "user",
        "org",
        "registry",
        "daemon_running",
        "install_kind",
        "mdm_managed",
        "managed",
        "last_sync",
        "backup_location",
    ];
    want.sort_unstable();
    assert_eq!(keys, want);
    let mut mk: Vec<&str> = v["managed"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    mk.sort_unstable();
    assert_eq!(mk, ["mcp", "plugins", "skills"]);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "status");
}

#[test]
fn status_text_has_one_line_per_field() {
    let f = fx();
    let mut out = Vec::new();
    run_to(&StatusArgs { json: false }, &f.env, &mut out).unwrap();
    let t = String::from_utf8(out).unwrap();
    assert!(t.starts_with("presence: none\n"), "{t}");
    assert_eq!(t.lines().count(), 13, "{t}");
}

#[test]
fn status_state_db_is_not_modified() {
    let f = fx();
    let c = db(&f);
    marker(&c, "/a", "skill", Some("local_managed"));
    drop(c);
    let before: Vec<_> = fs::read_dir(f.env.root.as_std_path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let bytes = fs::read(f.env.root.join("state.db")).unwrap();
    let _ = collect(&f.env);
    let after: Vec<_> = fs::read_dir(f.env.root.as_std_path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before.len(), after.len());
    assert_eq!(fs::read(f.env.root.join("state.db")).unwrap(), bytes);
}
