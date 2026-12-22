#![allow(clippy::unwrap_used)]

use super::*;
use scenery_core::state::AppState;
use std::fs;

struct Fx {
    _t: tempfile::TempDir,
    /// Short path so a socket fits in `sun_path`.
    env: StatusEnv,
}

/// The fixture's own endpoint: a socket in the temp data dir on Unix (never
/// the real `$XDG_RUNTIME_DIR` one), the temp data dir's own pipe on Windows.
fn test_endpoint(root: &camino::Utf8Path) -> scenery_ipc::Endpoint {
    #[cfg(unix)]
    {
        scenery_ipc::Endpoint::from_override(root.join("agent.sock").as_str()).unwrap()
    }
    #[cfg(windows)]
    {
        scenery_core::state::endpoint_in(root).unwrap()
    }
}

fn fx() -> Fx {
    // Unix: `/tmp`, so the socket path fits in `sun_path`. Windows has no
    // `/tmp` and no such limit (the pipe name does not grow with the path).
    #[cfg(unix)]
    let tmp_base = std::path::PathBuf::from("/tmp");
    #[cfg(windows)]
    let tmp_base = std::env::temp_dir();
    let t = tempfile::Builder::new()
        .prefix("st")
        .tempdir_in(tmp_base)
        .unwrap();
    let home = t.path().join("h");
    fs::create_dir_all(&home).unwrap();
    let root = Utf8PathBuf::from_path_buf(home.join("data")).unwrap();
    let env = StatusEnv {
        euid: 501,
        home,
        endpoint: Some(test_endpoint(&root)),
        root,
        system_plist: t.path().join("no-system-plist"),
        managed_prefs_plist: t.path().join("no-managed-prefs.plist"),
        xdg_config_home: None,
        policy_registry: None,
    };
    Fx { _t: t, env }
}

fn db(f: &Fx) -> Connection {
    let s = AppState::bootstrap_in(f.env.root.clone()).unwrap();
    Connection::open(s.db_path.as_std_path()).unwrap()
}

/// A marker row; its slug is the last `/` or `#` segment of the path.
fn marker(c: &Connection, path: &str, kind: &str, origin: Option<&str>) {
    let slug = path.rsplit(['/', '#']).next().unwrap();
    c.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin) \
         VALUES (?1, ?2, ?3, 'x', 'now', ?4)",
        rusqlite::params![path, kind, slug, origin],
    )
    .unwrap();
}

/// A `local_items` row; its slug is the last `:` segment of the id.
fn item(c: &Connection, id: &str, kind: &str, state: &str) {
    let slug = id.rsplit(':').next().unwrap();
    c.execute(
        "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, changed_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, '[]', 'now')",
        rusqlite::params![id, kind, slug, state],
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
const USER_AGENT: &str = "dev.scenery.agent.plist";
#[cfg(not(target_os = "macos"))]
const USER_AGENT: &str = "scenery.service";
#[cfg(target_os = "macos")]
const BREW_AGENT: &str = "sh.brew.scenery.plist";
// Windows: only the install-kind test uses it (Package plan).
#[cfg(all(unix, not(target_os = "macos")))]
const BREW_AGENT: &str = "sh.brew.scenery.service";

#[test]
fn status_with_nothing_creates_nothing() {
    let f = fx();
    let r = collect(&f.env);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["presence"], "none");
    for k in [
        "user",
        "user_name",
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
    marker(&c, "/builtin", "skill", Some("builtin"));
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

/// Skills installed as members of a linked-repo plugin show as part of that
/// plugin, so they are not counted as skills; a standalone linked-repo skill is.
#[test]
fn plugin_member_skills_are_not_counted_as_skills() {
    let f = fx();
    let c = db(&f);
    for n in ["a", "b", "c", "d"] {
        marker(&c, &format!("/h/skills/{n}"), "skill", Some("auto_managed"));
    }
    let with_prev = |id: &str, prev: &str| {
        let slug = id.rsplit(':').next().unwrap();
        c.execute(
            "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at) \
             VALUES (?1, 'skill', ?2, 'managed', NULL, '[]', ?3, 'now')",
            rusqlite::params![id, slug, prev],
        )
        .unwrap();
    };
    with_prev("skill:shared:b", r#"{"market":{"repo":"o/r"}}"#);
    with_prev(
        "skill:shared:c",
        r#"{"market":{"part_of":"plugin:shared:p@scn-o-r"}}"#,
    );
    with_prev(
        "skill:shared:d",
        r#"{"market":{"part_of":"plugin:shared:p@scn-o-r"}}"#,
    );
    drop(c);
    let r = collect(&f.env);
    assert_eq!(r.managed.skills, 2, "{:?}", r.managed);
}

/// A plugin installed from a linked repo is one managed plugin, whatever its
/// state; the records beside it (marketplace, ledgers) are not plugins.
#[test]
fn market_plugin_counts_as_managed_plugin() {
    let f = fx();
    let c = db(&f);
    item(&c, "plugin:shared:a@scn-o-r", "market_plugin", "managed");
    item(&c, "plugin:shared:b@scn-o-r", "market_plugin", "disabled");
    item(&c, "marketplace:scn-o-r", "market_marketplace", "managed");
    item(&c, "ledger:claude-code", "market_ledger", "managed");
    item(&c, "ledger:shared-dirs", "market_dirs", "managed");
    drop(c);
    let r = collect(&f.env);
    assert_eq!(r.managed.plugins, 2, "{:?}", r.managed);
}

/// Catalog-installed skills and MCP servers count too, each item once: a
/// catalog skill (marker + installed row), a handed-over own skill (marker +
/// private installed row under its local name), a catalog skill not yet
/// projected, an MCP server taken over and one brokered, plus one that is
/// both.
#[test]
fn status_counts_catalog_items_once() {
    let f = fx();
    let c = db(&f);
    marker(&c, "/h/.agents/skills/report", "skill", None);
    marker(&c, "/h/.agents/skills/notes", "skill", Some("auto_managed"));
    marker(&c, "/h/.agents/skills/builtin", "skill", Some("builtin"));
    for (id, status) in [
        ("report", "active"),
        ("acme~my-notes", "active"),
        ("lint", "active"),
        ("gone", "deactivated"),
    ] {
        c.execute(
            "INSERT INTO installed_skills (skill_id, active_version, install_root, current_status) \
             VALUES (?1, '1.0.0', '/x', ?2)",
            rusqlite::params![id, status],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO skill_local_names (registry_id, local_slug) VALUES ('acme~my-notes', 'notes')",
        [],
    )
    .unwrap();
    marker(&c, "/h/.claude.json#fs", "mcp", None);
    marker(&c, "/h/.claude.json#github", "mcp", None);
    // The pusher's entry for a catalog server is keyed by its aggregator key.
    marker(&c, "/h/.claude.json#code-search", "mcp", None);
    for (id, name) in [("1", "GitHub"), ("2", "slack"), ("3", "Code Search")] {
        c.execute(
            "INSERT INTO mcp_installations (mcp_server_id, installation_id, mcp_server_name, \
             package_source, auth_type) VALUES (?1, ?1, ?2, 'npm', 'none')",
            rusqlite::params![id, name],
        )
        .unwrap();
    }
    drop(c);
    let r = collect(&f.env);
    assert_eq!(
        r.managed,
        Managed {
            skills: 3,
            plugins: 0,
            mcp: 4
        },
        "report, notes, lint; fs, github, slack, code-search (once)"
    );
}

#[test]
fn status_reports_the_daemon_version() {
    let f = fx();
    let state = AppState::bootstrap_in(f.env.root.clone()).unwrap();
    assert!(collect(&f.env).daemon_version.is_none());
    state.record_daemon_version("9.9.9").unwrap();
    assert_eq!(collect(&f.env).daemon_version.as_deref(), Some("9.9.9"));
}

/// A `state.db` that cannot be read is never reported as a confident
/// "signed out with nothing managed": `signed_in` follows presence and the
/// text output says the state could not be read.
#[test]
fn status_unreadable_state_is_not_signed_out() {
    let f = fx();
    fs::create_dir_all(f.env.root.as_std_path()).unwrap();
    fs::write(f.env.root.join("state.db"), b"not a sqlite database at all").unwrap();
    let r = collect(&f.env);
    assert_eq!(r.presence, "full_runner");
    assert!(r.signed_in);
    assert!(r.state_unreadable);
    let mut out = Vec::new();
    run_to(&StatusArgs { json: false }, &f.env, &mut out).unwrap();
    let t = String::from_utf8(out).unwrap();
    assert!(t.contains("could not be read"), "{t}");
    let mut out = Vec::new();
    run_to(&StatusArgs { json: true }, &f.env, &mut out).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["signed_in"], true);
    assert!(v.get("state_unreadable").is_none());
}

/// While a daemon holds its write lock, status waits briefly and then
/// reports the state as unreadable; it never reads past the lock.
#[test]
fn status_honors_a_writing_daemon_lock() {
    let f = fx();
    let c = db(&f);
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r.example', '', '')",
        [],
    )
    .unwrap();
    assert!(collect(&f.env).signed_in);
    c.execute_batch("BEGIN EXCLUSIVE; DELETE FROM auth_tokens;")
        .unwrap();
    let r = collect(&f.env);
    assert!(r.state_unreadable, "the lock was not honored");
    assert!(r.signed_in, "a locked read must not say signed out");
    c.execute_batch("ROLLBACK").unwrap();
    let r = collect(&f.env);
    assert!(r.signed_in && !r.state_unreadable);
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
    assert_eq!(r.user_name.as_deref(), Some("A"));
    assert_eq!(r.org.as_deref(), Some("Acme"));
    // An identity cached for another registry is never shown.
    scenery_core::auth::remember_identity(&state, "https://other.example", &user).unwrap();
    let r = collect(&f.env);
    assert!(r.signed_in && r.user.is_none() && r.user_name.is_none() && r.org.is_none());
}

#[test]
fn status_identity_cached_before_the_name_was_kept_has_no_name() {
    let f = fx();
    let state = AppState::bootstrap_in(f.env.root.clone()).unwrap();
    let c = db(&f);
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r.example', '', '')",
        [],
    )
    .unwrap();
    drop(c);
    state
        .set_sync_state(
            scenery_core::auth::ACCOUNT_IDENTITY_KEY,
            r#"{"registry_url":"https://r.example","email":"a@b.c","org_name":"Acme"}"#,
        )
        .unwrap();
    let r = collect(&f.env);
    assert_eq!(r.user.as_deref(), Some("a@b.c"));
    assert_eq!(r.user_name, None);
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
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

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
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
    let listener =
        std::os::unix::net::UnixListener::bind(f.env.endpoint.as_ref().unwrap().as_path()).unwrap();
    assert!(collect(&f.env).daemon_running);
    drop(listener);
    // A stale socket file with no listener is not a running daemon.
    assert!(f.env.endpoint.as_ref().unwrap().as_path().exists());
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
    // `~` plus the rest as this platform joins it (Windows: `~\data\...`).
    let want = std::path::Path::new("~")
        .join("data")
        .join("restore-backups")
        .display()
        .to_string();
    assert_eq!(
        collect(&f.env).backup_location.as_deref(),
        Some(want.as_str())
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
        "sign_in",
        "signed_in",
        "user",
        "user_name",
        "org",
        "registry",
        "daemon_running",
        "install_kind",
        "mdm_managed",
        "managed",
        "last_sync",
        "backup_location",
        "daemon_version",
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
    assert_eq!(t.lines().count(), 15, "{t}");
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

fn sign_in_fx(registry: &str, access: scenery_core::auth::KeychainAccess) -> serde_json::Value {
    let f = fx();
    let c = db(&f);
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
        [registry],
    )
    .unwrap();
    drop(c);
    crate::doctor::TEST_SIGN_IN_ACCESS
        .lock()
        .unwrap()
        .push((registry.to_string(), access));
    serde_json::to_value(collect(&f.env)).unwrap()
}

#[test]
fn status_reports_unreadable_sign_in() {
    let v = sign_in_fx(
        "https://st-unreadable.example",
        scenery_core::auth::KeychainAccess::Refused,
    );
    assert_eq!(v["sign_in"], "unreadable");
    assert_eq!(v["signed_in"], false);
}

#[test]
fn status_reports_locked_sign_in() {
    let v = sign_in_fx(
        "https://st-locked.example",
        scenery_core::auth::KeychainAccess::Locked,
    );
    assert_eq!(v["sign_in"], "locked");
    assert_eq!(v["signed_in"], true);
}

#[test]
fn status_reports_missing_sign_in() {
    let v = sign_in_fx(
        "https://st-missing.example",
        scenery_core::auth::KeychainAccess::Missing,
    );
    assert_eq!(v["sign_in"], "missing");
    assert_eq!(v["signed_in"], false);
}

#[test]
fn status_reports_ok_and_none_sign_in() {
    let v = sign_in_fx(
        "https://st-ok.example",
        scenery_core::auth::KeychainAccess::Readable,
    );
    assert_eq!(v["sign_in"], "ok");
    assert_eq!(v["signed_in"], true);
    let f = fx();
    assert_eq!(
        serde_json::to_value(collect(&f.env)).unwrap()["sign_in"],
        "none"
    );
}

/// A row whose registry could not be read is not probed and reads `ok`.
#[test]
fn a_row_with_no_readable_registry_reads_ok_without_a_probe() {
    use scenery_core::auth::KeychainAccess;
    let never = |_: &str| -> KeychainAccess { panic!("probed") };
    assert_eq!(
        classify_sign_in(true, None, false, false, never),
        SignIn::Ok
    );
    assert_eq!(
        classify_sign_in(false, None, false, false, never),
        SignIn::None
    );
    assert_eq!(
        classify_sign_in(true, Some("r"), false, false, |_| KeychainAccess::Refused),
        SignIn::Unreadable
    );
    assert_eq!(SignIn::Locked.as_str(), "locked");
    // An ended session: `none` becomes `ended`; with a row it wins over the probe.
    assert_eq!(
        classify_sign_in(false, None, true, false, never),
        SignIn::Ended
    );
    assert_eq!(
        classify_sign_in(true, Some("r"), true, false, never),
        SignIn::Ended
    );
    assert_eq!(classify_sign_in(true, None, true, false, never), SignIn::Ok);
    assert_eq!(SignIn::Ended.as_str(), "ended");
    assert!(!SignIn::Ended.signed_in());
    // A revoked device wins over everything, the probe included.
    for (row, reg, ended) in [
        (true, Some("r"), false),
        (true, Some("r"), true),
        (false, None, true),
        (false, None, false),
        (true, None, false),
    ] {
        assert_eq!(
            classify_sign_in(row, reg, ended, true, never),
            SignIn::Revoked
        );
    }
    assert_eq!(SignIn::Revoked.as_str(), "revoked");
    assert!(!SignIn::Revoked.signed_in());
}

/// IT revoked this device (the row stays): `revoked`, not signed in, with
/// the row's server. A user revoke (row gone, session ended, device marked
/// revoked) is `revoked` too, with the ended session's server. A new
/// pairing (marker cleared) reads `ok` again.
#[test]
fn a_revoked_device_reads_revoked_with_its_server() {
    let f = fx();
    fs::write(agent_dir(&f).join(USER_AGENT), "x").unwrap();
    let c = db(&f);
    c.execute_batch(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r.example', '', '');
         INSERT INTO sync_state (key, value) VALUES ('device_revoked_at', '2026-12-14T10:00:00Z');",
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["sign_in"], "revoked");
    assert_eq!(v["signed_in"], false);
    assert_eq!(v["presence"], "full_runner");
    assert_eq!(v["registry"], "https://r.example");
    assert_eq!(v["user"], serde_json::Value::Null);

    c.execute_batch(
        "DELETE FROM auth_tokens;
         INSERT INTO sync_state (key, value) VALUES ('session_ended_registry', 'https://dev.scenery.dev');",
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["sign_in"], "revoked", "wins over ended");
    assert_eq!(v["registry"], "https://dev.scenery.dev");

    c.execute_batch(
        "DELETE FROM sync_state WHERE key IN ('device_revoked_at', 'session_ended_registry');
         INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r.example', '', '');",
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(collect(&f.env)).unwrap()["sign_in"],
        "ok"
    );
}

/// The server ended the session (the row is gone, the marker names its
/// server): `sign_in` is `ended`, not signed in, and `registry` is still the
/// server to sign in to again. A deliberate sign-out (no marker) stays `none`.
#[test]
fn a_session_the_server_ended_reads_ended_with_its_server() {
    let f = fx();
    // Unix: the agent file makes this a full runner. Windows has no agent
    // file yet (the installer adds start at sign-in), and a sign-in row
    // cannot stand in: with a row, `sign_in` reads the row, not the marker
    // this test is about. So there presence is `free_mode`.
    #[cfg(unix)]
    fs::write(agent_dir(&f).join(USER_AGENT), "x").unwrap();
    let c = db(&f);
    c.execute_batch(
        "INSERT INTO sync_state (key, value) VALUES ('registry_url', 'https://daemon-default.example');
         INSERT INTO sync_state (key, value) VALUES ('session_ended_registry', 'https://dev.scenery.dev');",
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["sign_in"], "ended");
    assert_eq!(v["signed_in"], false);
    assert_eq!(
        v["presence"],
        if cfg!(unix) {
            "full_runner"
        } else {
            "free_mode"
        }
    );
    assert_eq!(v["registry"], "https://dev.scenery.dev");

    c.execute(
        "DELETE FROM sync_state WHERE key = 'session_ended_registry'",
        [],
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["sign_in"], "none");
    assert_eq!(v["registry"], "https://daemon-default.example");
}

/// A row whose refresh token the server rejected twice: `ended`, while the
/// row (and its server) stay.
#[test]
fn a_rejected_refresh_token_reads_ended() {
    let f = fx();
    let c = db(&f);
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token, refresh_failures, last_refresh_status) \
         VALUES ('https://r.example', '', '', 2, 'auth_failed')",
        [],
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["sign_in"], "ended");
    assert_eq!(v["signed_in"], false);
    assert_eq!(v["presence"], "full_runner");
    assert_eq!(v["registry"], "https://r.example");
    c.execute("UPDATE auth_tokens SET refresh_failures = 1", [])
        .unwrap();
    assert_eq!(
        serde_json::to_value(collect(&f.env)).unwrap()["sign_in"],
        "ok"
    );
}

/// With no server in `state.db` (or no `state.db`), `registry` is the
/// IT-set server; one the database names still wins.
#[test]
fn registry_falls_back_to_policy() {
    // Its own temp dir (not `fx`'s `/tmp`) so it also runs on Windows.
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("h");
    fs::create_dir_all(&home).unwrap();
    let root = Utf8PathBuf::from_path_buf(home.join("data")).unwrap();
    let f = Fx {
        env: StatusEnv {
            euid: 501,
            home,
            endpoint: Some(test_endpoint(&root)),
            root,
            system_plist: t.path().join("no-system-plist"),
            managed_prefs_plist: t.path().join("no-managed-prefs.plist"),
            xdg_config_home: None,
            policy_registry: Some("https://it.example".into()),
        },
        _t: t,
    };
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["registry"], "https://it.example");

    let c = db(&f);
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["registry"], "https://it.example");

    c.execute(
        "INSERT INTO sync_state (key, value) VALUES ('registry_url', 'https://daemon-default.example')",
        [],
    )
    .unwrap();
    let v = serde_json::to_value(collect(&f.env)).unwrap();
    assert_eq!(v["registry"], "https://daemon-default.example");
}
