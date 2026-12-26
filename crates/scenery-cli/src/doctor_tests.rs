use super::*;

const IDS: [&str; 19] = [
    "daemon_running",
    "service_installed",
    "signed_in",
    "device_active",
    "server_reachable",
    "scan_service",
    "live_updates",
    "last_sync",
    "tools_in_sync",
    "kill_switch_check",
    "skills_held",
    "auto_manage",
    "upload_queue",
    "sign_in_helper",
    "version_match",
    "claude_code_port",
    "claude_code_config",
    "state_db",
    "restore_backups",
];

fn check(id: &'static str, status: CheckStatus, detail: &str) -> Check {
    Check {
        id,
        status,
        detail: detail.to_string(),
        hint: None,
    }
}

fn report(checks: Vec<Check>) -> DoctorReport {
    DoctorReport {
        schema: 1,
        command: "doctor",
        runner_version: "2.8.3".into(),
        registry: "https://dev.scenery.dev".into(),
        state_dir: "~/Library/Application Support/Scenery".into(),
        state_db: "~/Library/Application Support/Scenery/state.db".into(),
        socket: "~/Library/Application Support/Scenery/agent.sock".into(),
        checks,
    }
}

#[test]
fn version_check_warns_on_difference() {
    let c = version_check("2.8.3", Some("2.9.0"));
    assert_eq!(c.id, "version_match");
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(c.detail, "running 2.9.0");
    assert_eq!(
        version_check("2.8.3", Some("2.8.3")).status,
        CheckStatus::Ok
    );
    let none = version_check("2.8.3", None);
    assert_eq!(none.status, CheckStatus::Warn);
    assert_eq!(none.detail, "running version not known");
    for running in [None, Some("1.0.0"), Some("2.8.3")] {
        assert_ne!(version_check("2.8.3", running).status, CheckStatus::Fail);
    }
}

#[test]
fn every_id_has_a_text_label() {
    let mut seen = std::collections::HashSet::new();
    for id in IDS {
        assert!(!text_label(id).is_empty(), "{id}");
        assert!(text_label(id).ends_with(':'), "{id}");
        assert!(seen.insert(id), "duplicate id {id}");
    }
    assert_eq!(text_label("daemon_running"), "Daemon status:");
    assert_eq!(text_label("service_installed"), "Daemon install:");
    assert_eq!(text_label("sign_in_helper"), "OAuth listener:");
}

#[test]
fn text_is_rendered_from_the_report() {
    let r = report(vec![
        check("daemon_running", CheckStatus::Ok, "running"),
        check("last_sync", CheckStatus::Warn, "never"),
        check("state_db", CheckStatus::Fail, "missing"),
    ]);
    let text = render_text(&r);
    let line = |label: &str| {
        text.lines()
            .find(|l| l.starts_with(label))
            .unwrap_or_else(|| panic!("no {label} line in:\n{text}"))
            .to_string()
    };
    assert_eq!(line("Daemon status:"), "Daemon status:   running");
    assert_eq!(line("Last sync:"), "Last sync:       never  (warning)");
    assert_eq!(line("state.db:"), "state.db:        missing  (problem)");
    let header: Vec<&str> = text.lines().take(5).collect();
    assert_eq!(
        header,
        [
            "Scenery runner version: 2.8.3",
            "State directory: ~/Library/Application Support/Scenery",
            "State database:  ~/Library/Application Support/Scenery/state.db",
            &format!("{ENDPOINT_LABEL} ~/Library/Application Support/Scenery/agent.sock"),
            "Registry URL: https://dev.scenery.dev",
        ],
        "{text}"
    );
}

/// The macOS and Linux text is exactly what it was before Windows support:
/// both said "this Mac", and the header line is the old `Socket path:` one.
#[cfg(not(windows))]
#[test]
fn unix_wording_is_unchanged() {
    assert_eq!(THIS_MACHINE, "this Mac");
    let text = render_text(&report(vec![]));
    assert!(
        text.contains(
            "\nSocket path:     ~/Library/Application Support/Scenery/agent.sock\nRegistry URL: "
        ),
        "{text}"
    );
}

#[test]
fn long_labels_always_keep_a_space_before_the_detail() {
    let r = report(vec![
        check("claude_code_port", CheckStatus::Ok, "port 39140 is free"),
        check("claude_code_config", CheckStatus::Ok, "private"),
    ]);
    let text = render_text(&r);
    assert!(
        text.contains("Claude Code callback port: port 39140 is free\n"),
        "{text}"
    );
    assert!(text.contains("Claude Code config: private\n"), "{text}");
}

#[test]
fn json_shape() {
    let r = report(vec![
        check("daemon_running", CheckStatus::Ok, "running"),
        check("last_sync", CheckStatus::Warn, "never"),
        check("state_db", CheckStatus::Fail, "missing"),
    ]);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "doctor");
    assert_eq!(v["runner_version"], "2.8.3");
    assert_eq!(v["registry"], "https://dev.scenery.dev");
    let s: Vec<&str> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["status"].as_str().unwrap())
        .collect();
    assert_eq!(s, ["ok", "warn", "fail"]);
    assert_eq!(v["checks"][0]["id"], "daemon_running");
    assert_eq!(v["checks"][0]["detail"], "running");
}

#[test]
fn network_failures_use_fixed_words() {
    assert_eq!(http_status_word(503), "HTTP 503");
    assert_eq!(http_status_word(404), "HTTP 404");
}

#[test]
fn lsof_output_parsing() {
    let stdout = "COMMAND   PID  USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\n\
                  Claude    1234 adam   42u  IPv4 0x...      0t0  TCP 127.0.0.1:39150 (LISTEN)\n";
    assert_eq!(
        parse_lsof_output_command_name(stdout),
        Some("Claude".into())
    );
    let header = "COMMAND   PID  USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\n";
    assert_eq!(parse_lsof_output_command_name(header), None);
    assert_eq!(parse_lsof_output_command_name(""), None);
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn utf8(p: std::path::PathBuf) -> camino::Utf8PathBuf {
    camino::Utf8PathBuf::from_path_buf(p).unwrap()
}

fn get<'a>(r: &'a DoctorReport, id: &str) -> &'a Check {
    r.checks
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no check {id}"))
}

fn sql(state: &scenery_core::state::AppState, stmt: &str) {
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .execute_batch(stmt)
        .unwrap();
}

const DEAD: &str = "http://127.0.0.1:9";

/// Every path under `dir` with its size, sorted.
fn listing(dir: &std::path::Path) -> Vec<(String, u64)> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, u64)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let m = std::fs::symlink_metadata(e.path()).unwrap();
            let rel = e.path().strip_prefix(base).unwrap().display().to_string();
            out.push((rel, m.len()));
            if m.is_dir() {
                walk(base, &e.path(), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn auto_manage_and_held_skills_and_backups() {
    use scenery_core::state::{AppState, AutoManagePolicy};
    use scenery_daemon::managed_paths::auto_manage::{record_attempt, AttemptStatus};

    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let home = tmp.path().join("home");

    let db = Db::open(&root).unwrap();
    let a = auto_manage_check(&db);
    assert_eq!(a.id, "auto_manage");
    assert_eq!(a.status, CheckStatus::Warn);
    assert!(a.detail.contains("waiting for the server"), "{}", a.detail);
    assert_eq!(held_skills_check(&db, None).detail, "none");
    let b = restore_backups_check(&root, &home);
    assert_eq!((b.status, b.detail.as_str()), (CheckStatus::Ok, "none"));
    // The read transaction ends before the daemon-side writes below.
    drop(db);

    state
        .cache_auto_manage_policy(&AutoManagePolicy {
            auto_manage_skills: true,
            auto_submit_mcp: true,
        })
        .unwrap();
    for (slug, status, reason) in [
        ("leaky", AttemptStatus::Held, Some("secrets_detected")),
        ("bad", AttemptStatus::Blocked, Some("scan_rejected")),
        ("fine", AttemptStatus::Managed, None),
    ] {
        record_attempt(
            &state,
            slug,
            &format!("/h/.agents/skills/{slug}"),
            "h",
            status,
            reason,
        );
    }
    let backups = root.join("restore-backups/t1/adopted/x");
    std::fs::create_dir_all(backups.as_std_path()).unwrap();
    std::fs::write(backups.join("SKILL.md").as_std_path(), vec![b'x'; 2048]).unwrap();

    let db = Db::open(&root).unwrap();
    let a = auto_manage_check(&db);
    assert_eq!(a.status, CheckStatus::Ok);
    assert!(a.detail.starts_with("on;"), "{}", a.detail);
    let h = held_skills_check(&db, None);
    assert_eq!(h.status, CheckStatus::Warn);
    for want in [
        "held back, not uploaded and not changed: leaky",
        "secrets_detected",
        "blocked by your organization, not changed: bad",
        "scan_rejected",
    ] {
        assert!(h.detail.contains(want), "{want}: {}", h.detail);
    }
    assert!(!h.detail.contains("fine"), "{}", h.detail);
    let b = restore_backups_check(&root, &home);
    assert_eq!(b.status, CheckStatus::Ok);
    assert!(b.detail.contains("MB in "), "{}", b.detail);
    assert_eq!(
        b.hint.as_deref(),
        Some("originals of converted skills; not pruned automatically")
    );
}

#[test]
fn held_skills_lists_handed_over_skills_whose_folder_is_gone() {
    use scenery_core::local_state::{self, LocalItem, STATE_SYNCED};
    use scenery_core::state::AppState;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".agents/skills/here")).unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    for slug in ["gone", "here"] {
        local_state::upsert(
            &conn,
            &LocalItem {
                id: format!("skill:shared:{slug}"),
                kind: "skill".into(),
                slug: slug.into(),
                state: STATE_SYNCED.into(),
                canonical_path: Some(
                    home.join(".agents/skills")
                        .join(slug)
                        .to_string_lossy()
                        .to_string(),
                ),
                original_paths: vec![],
                prev_value: None,
                changed_at: "2026-12-01T00:00:00Z".into(),
            },
        )
        .unwrap();
    }
    drop(conn);
    let db = Db::open(&root).unwrap();
    let h = held_skills_check(&db, Some(&home));
    assert_eq!(h.status, CheckStatus::Warn);
    assert!(
        h.detail
            .contains(&format!("deleted on {THIS_MACHINE}: gone")),
        "{}",
        h.detail
    );
    assert!(
        !h.detail
            .contains(&format!("deleted on {THIS_MACHINE}: here")),
        "{}",
        h.detail
    );
}

#[test]
fn no_detail_carries_the_home_path() {
    use scenery_core::state::AppState;
    use scenery_daemon::managed_paths::auto_manage::{record_attempt, AttemptStatus};

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let held = home.join(".claude/skills/leaky");
    record_attempt(
        &state,
        "leaky",
        &held.display().to_string(),
        "h",
        AttemptStatus::Held,
        Some(&format!("secret in {}/x", home.display())),
    );
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    let json = serde_json::to_string(&r).unwrap();
    // The home as it reads inside JSON (Windows: its `\` escaped).
    let home_text = home.display().to_string();
    let home_in_json = serde_json::to_string(&home_text).unwrap();
    let home_in_json = home_in_json.trim_matches('"');
    assert!(
        !json.contains(&home_text) && !json.contains(home_in_json),
        "home path leaked: {json}"
    );
    // `~` plus the rest of the path as this platform writes it (Windows
    // joins with `\`).
    let masked = |p: &std::path::Path| p.display().to_string().replacen(&home_text, "~", 1);
    let h = get(&r, "skills_held");
    // The attempt row keeps the path in its stored form (Windows: all `\`).
    let held_stored = scenery_core::path_key::normalize(&held);
    assert!(h.detail.contains(&masked(&held_stored)), "{}", h.detail);
    assert!(h.detail.contains("secret in ~/x"), "{}", h.detail);
    assert_eq!(r.state_dir, masked(&home.join("data")));
    assert_eq!(r.state_db, masked(&home.join("data").join("state.db")));
}

#[test]
fn doctor_writes_nothing_when_there_is_no_scenery_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join("Library/Application Support")).unwrap();
    let root = utf8(home.join("Library/Application Support/Scenery"));
    let before = listing(&home);
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    assert_eq!(listing(&home), before, "doctor wrote something");
    assert!(!root.exists());

    // What fails because there is no data folder, and what still runs.
    for id in [
        "signed_in",
        "device_active",
        "live_updates",
        "last_sync",
        "tools_in_sync",
        "kill_switch_check",
        "skills_held",
        "auto_manage",
        "upload_queue",
        "restore_backups",
    ] {
        let c = get(&r, id);
        assert_eq!(c.status, CheckStatus::Fail, "{id}");
        assert_eq!(c.detail, "could not open Scenery's data folder", "{id}");
    }
    let db = get(&r, "state_db");
    assert_eq!(
        (db.status, db.detail.as_str()),
        (CheckStatus::Fail, "missing")
    );
    let daemon = get(&r, "daemon_running");
    assert_eq!(daemon.status, CheckStatus::Fail);
    assert!(
        daemon.detail.starts_with("not running"),
        "{}",
        daemon.detail
    );
    // Windows: nothing starts Scenery at sign-in yet, a warning there.
    assert_eq!(
        get(&r, "service_installed").status,
        if cfg!(windows) {
            CheckStatus::Warn
        } else {
            CheckStatus::Fail
        }
    );
    // Windows answers a refused connection to 127.0.0.1 only after about two
    // seconds of retries, past the probe's one-second limit, so it reads as
    // "timed out" there; both are the fixed words.
    let server = get(&r, "server_reachable").detail.as_str();
    assert!(
        server == "could not connect" || (cfg!(windows) && server == "timed out"),
        "{server}"
    );
    assert_eq!(get(&r, "scan_service").status, CheckStatus::Warn);
    assert_eq!(get(&r, "sign_in_helper").status, CheckStatus::Warn);
    assert_eq!(get(&r, "version_match").status, CheckStatus::Warn);
}

#[test]
fn live_updates_fails_when_not_registered_and_warns_when_degraded() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let live = |root: &camino::Utf8Path| query_sync_status(&Db::open(root).unwrap());

    let c = live(&root);
    assert_eq!(c.status, CheckStatus::Fail, "{}", c.detail);
    assert!(c.detail.contains("not registered"), "{}", c.detail);

    sql(
        &state,
        "INSERT INTO sync_state (key, value) VALUES ('device_id', 'dev-1');
         INSERT INTO sync_state (key, value) VALUES ('last_event_id', 'ev-9');",
    );
    let c = live(&root);
    assert_eq!(c.status, CheckStatus::Ok);
    assert!(
        !c.detail.contains("ev-9") && !c.detail.contains("dev-1"),
        "{}",
        c.detail
    );

    let key = scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY;
    sql(
        &state,
        &format!("INSERT INTO sync_state (key, value) VALUES ('{key}', '2026-12-08T00:00:00Z');"),
    );
    let c = live(&root);
    assert_eq!(c.status, CheckStatus::Warn);
    assert!(
        c.detail.contains("since 2026-12-08T00:00:00Z"),
        "{}",
        c.detail
    );
    for jargon in ["401", "token", "event id"] {
        assert!(!c.detail.contains(jargon), "{jargon}: {}", c.detail);
    }
}

#[test]
fn state_db_detail_names_why_it_could_not_be_read() {
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    std::fs::create_dir_all(root.as_std_path()).unwrap();
    std::fs::write(
        root.join("state.db").as_std_path(),
        b"not a database at all",
    )
    .unwrap();
    let r = block_on(collect_in(DEAD, Some(tmp.path()), Some(&root)));
    let c = get(&r, "state_db");
    assert_eq!(c.status, CheckStatus::Fail);
    assert_eq!(c.detail, "could not be read");
    assert!(c.hint.as_deref().is_some_and(|h| !h.is_empty()), "{c:?}");
}

#[test]
fn a_failed_read_is_not_the_same_as_an_absent_row() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let _state = AppState::bootstrap_in(root.clone()).unwrap();
    let db = Db::open(&root).unwrap();

    // No row, or a table an older database lacks: absent.
    assert!(matches!(
        db.read(|_| Err::<i64, _>(rusqlite::Error::QueryReturnedNoRows)),
        Ok(None)
    ));
    assert!(matches!(
        db.read(
            |c| c.query_row("SELECT COUNT(*) FROM no_such_table", [], |r| r
                .get::<_, i64>(0))
        ),
        Ok(None)
    ));
    // A database that is locked (or any other failure): a failed read.
    let busy =
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None);
    assert!(db.read(|_| Err::<i64, _>(busy)).is_err());
    // A real value.
    assert!(matches!(db.read(|_| Ok(7_i64)), Ok(Some(7))));
}

fn signed_in_detail_with(registry: &str, access: scenery_core::auth::KeychainAccess) -> Check {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    sql(
        &state,
        &format!(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('{registry}', '', '');"
        ),
    );
    TEST_SIGN_IN_ACCESS
        .lock()
        .unwrap()
        .push((registry.to_string(), access));
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    get(&r, "signed_in").clone()
}

#[test]
fn an_unreadable_sign_in_warns_in_plain_words() {
    let c = signed_in_detail_with(
        "https://unreadable.example",
        scenery_core::auth::KeychainAccess::Refused,
    );
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(
        c.detail,
        format!("sign-in can't be read on {THIS_MACHINE}; sign in again")
    );
    assert!(c.hint.is_none());
}

#[test]
fn a_locked_keychain_warns_without_asking_to_sign_in_again() {
    let c = signed_in_detail_with(
        "https://locked.example",
        scenery_core::auth::KeychainAccess::Locked,
    );
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(
        c.detail,
        if cfg!(windows) {
            "Windows Credential Manager could not be read; sync resumes when it can be"
        } else {
            "the Mac's keychain is locked; sync resumes when it is unlocked"
        }
    );
    assert!(c.hint.is_none());
}

/// The `auth_tokens` row is there but the keychain has no item and there is
/// no secrets file: the doctor says the sign-in is missing.
#[test]
fn a_missing_sign_in_warns() {
    let c = signed_in_detail_with(
        "https://missing.example",
        scenery_core::auth::KeychainAccess::Missing,
    );
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(
        c.detail,
        format!("the sign-in is missing on {THIS_MACHINE}; sign in again")
    );
    assert!(c.hint.is_none());
}

/// IT revoked this device: `signed_in` fails and says to pair again, ahead
/// of an ended session.
#[test]
fn a_revoked_device_asks_to_pair_again() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    sql(
        &state,
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token, refresh_failures, last_refresh_status) \
         VALUES ('https://r.example', '', '', 2, 'auth_failed');
         INSERT INTO sync_state (key, value) VALUES ('device_revoked_at', '2026-12-14T10:00:00Z');",
    );
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    let c = get(&r, "signed_in");
    assert_eq!(c.status, CheckStatus::Fail);
    assert_eq!(
        c.detail,
        format!("your organization signed {THIS_MACHINE} out; pair it again")
    );
    assert!(c.hint.as_deref().unwrap().contains("scenery auth pair"));
}

#[test]
fn a_locked_database_warns_and_never_says_signed_out() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    sql(
        &state,
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://x.example', '', '');
         INSERT INTO sync_state (key, value) VALUES ('device_id', 'd');",
    );
    // A second connection holds the database exclusively, as a daemon
    // does while it commits.
    let locker = rusqlite::Connection::open(&state.db_path).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let r = block_on(collect_with(
        DEAD,
        Some(&home),
        Some(&root),
        std::time::Duration::from_millis(50),
    ));
    for id in [
        "signed_in",
        "device_active",
        "live_updates",
        "last_sync",
        "tools_in_sync",
        "kill_switch_check",
        "skills_held",
        "auto_manage",
        "upload_queue",
        "state_db",
    ] {
        let c = get(&r, id);
        assert_eq!(c.status, CheckStatus::Warn, "{id}: {}", c.detail);
        assert_eq!(c.detail, "could not read Scenery's data", "{id}");
    }
    locker.execute_batch("ROLLBACK").unwrap();
    drop(locker);
    // Unlocked again: the real answers.
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    assert_eq!(get(&r, "signed_in").status, CheckStatus::Ok);
    assert_eq!(get(&r, "live_updates").status, CheckStatus::Ok);
}

#[cfg(unix)]
#[test]
fn the_daemon_probe_says_the_same_whatever_the_path_length() {
    use std::os::unix::net::UnixListener;
    let tmp = tempfile::tempdir().unwrap();
    let short = tmp.path().join("a.sock");
    let long = tmp.path().join("x".repeat(150)).join("agent.sock");
    let endpoint = |p: &std::path::Path| scenery_ipc::Endpoint::from_override(p.to_str().unwrap());
    for p in [&short, &long] {
        let word = block_on(probe_daemon_socket(&endpoint(p).unwrap()));
        assert_eq!(word, "not running", "{}", p.display());
    }
    // A stale socket file nobody listens on.
    drop(UnixListener::bind(&short).unwrap());
    assert_eq!(
        block_on(probe_daemon_socket(&endpoint(&short).unwrap())),
        "not running"
    );
}

/// Windows: no pipe of that name is "not running", and a pipe this account
/// cannot open is never called the daemon. Nothing probes the name with a
/// metadata call first.
#[cfg(windows)]
#[test]
fn the_daemon_probe_reads_the_pipe() {
    let tmp = tempfile::tempdir().unwrap();
    let endpoint = scenery_core::state::endpoint_in(&utf8(tmp.path().join("data"))).unwrap();
    assert_eq!(block_on(probe_daemon_socket(&endpoint)), "not running");
    assert_eq!(
        block_on(probe_oauth_listener_port(&endpoint)),
        "not running"
    );
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        connect_failure_words(&denied),
        "not running; another account holds the name of its pipe"
    );
    let busy = std::io::Error::from(std::io::ErrorKind::TimedOut);
    assert_eq!(connect_failure_words(&busy), "not answering");
    let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
    assert_eq!(connect_failure_words(&gone), "not running");
}

#[cfg(windows)]
#[test]
fn service_installed_says_not_set_to_start_on_windows() {
    let c = service_installed_check(Path::new("C:\\nowhere"));
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(
        c.detail,
        "Scenery is not set to start when you sign in to this computer"
    );
    assert!(c.hint.is_none());
}

#[test]
fn the_database_is_released_before_the_slow_probes() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let outcome = std::cell::RefCell::new(None);
    let hook = || {
        // What a daemon commit needs while doctor probes the network.
        let other = rusqlite::Connection::open(&state.db_path).unwrap();
        other
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let got = other.execute_batch("BEGIN EXCLUSIVE");
        let _ = other.execute_batch("ROLLBACK");
        *outcome.borrow_mut() = Some(got.map_err(|e| e.to_string()));
    };
    let r = block_on(collect_hooked(
        DEAD,
        Some(&home),
        Some(&root),
        std::time::Duration::from_millis(50),
        &hook,
    ));
    assert_eq!(
        *outcome.borrow(),
        Some(Ok(())),
        "doctor still held state.db when the probes started"
    );
    // The checks read before the release are all there.
    assert_eq!(get(&r, "signed_in").status, CheckStatus::Fail);
    assert_eq!(get(&r, "state_db").status, CheckStatus::Ok);
}

#[test]
fn a_missing_table_is_told_from_a_failed_read_by_its_error() {
    let tmp = tempfile::tempdir().unwrap();
    let c = rusqlite::Connection::open(tmp.path().join("x.db")).unwrap();
    let e = c
        .query_row("SELECT 1 FROM nope", [], |r| r.get::<_, i64>(0))
        .unwrap_err();
    assert!(is_missing_schema(&e), "{e}");
    let e = c
        .query_row("SELECT nope FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .unwrap_err();
    assert!(is_missing_schema(&e), "{e}");
    let busy =
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None);
    assert!(!is_missing_schema(&busy));
}

// ── Plain words in the JSON detail, commands in the text hint ───────────────

/// Why `detail` reads like terminal output, if it does: a backtick, a
/// `scenery <subcommand>`, a `(s)` plural, a parentheses note or a shouted
/// word (HTTP and UTC are names, not shouting).
fn terminal_words(detail: &str) -> Option<String> {
    if detail.contains('`') {
        return Some("backtick".into());
    }
    if detail.contains("(s)") {
        return Some("(s)".into());
    }
    if detail.contains('(') || detail.contains(')') {
        return Some("parentheses".into());
    }
    // The command is lowercase `scenery`; "Scenery" with a capital is the
    // product's name in a sentence.
    for (i, _) in detail.match_indices("scenery ") {
        let next = detail[i + "scenery ".len()..].chars().next();
        if next.is_some_and(|c| c.is_ascii_lowercase()) {
            return Some("scenery <subcommand>".into());
        }
    }
    for word in detail.split(|c: char| !c.is_ascii_alphabetic()) {
        if word.len() >= 3
            && word.chars().all(|c| c.is_ascii_uppercase())
            && !["HTTP", "UTC"].contains(&word)
        {
            return Some(format!("shouted word {word}"));
        }
    }
    None
}

fn assert_plain(checks: &[Check]) {
    for c in checks {
        if let Some(why) = terminal_words(&c.detail) {
            panic!(
                "{} detail reads like a terminal ({why}): {}",
                c.id, c.detail
            );
        }
        let json = serde_json::to_value(c).unwrap();
        assert!(json.get("hint").is_none(), "hint is never in JSON: {json}");
    }
}

#[test]
fn the_plain_words_rule_catches_terminal_text() {
    for bad in [
        "run `scenery auth login`",
        "run scenery sync status",
        "2 skill(s) converted",
        "missing (not found)",
        "HELD back",
    ] {
        assert!(terminal_words(bad).is_some(), "{bad}");
    }
    for good in [
        "HTTP 503",
        "2026-12-02 14:02:00 UTC",
        "could not open Scenery's data folder",
        "Scenery is not set to start when you sign in to this computer",
    ] {
        assert!(terminal_words(good).is_none(), "{good}");
    }
}

#[test]
fn no_json_detail_reads_like_a_terminal() {
    use scenery_core::local_state::{self, LocalItem, STATE_SYNCED};
    use scenery_core::state::{AppState, AutoManagePolicy};
    use scenery_daemon::managed_paths::auto_manage::{record_attempt, AttemptStatus};

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = utf8(home.join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    // Every problem at once: revoked, not registered, a bad timestamp, an
    // errored tool, held, blocked, retried, deleted and update-blocked
    // skills, a turned-off tracked skill, a policy that is off, a full
    // upload queue and backups.
    state
        .cache_auto_manage_policy(&AutoManagePolicy {
            auto_manage_skills: false,
            auto_submit_mcp: false,
        })
        .unwrap();
    for (slug, status) in [
        ("leaky", AttemptStatus::Held),
        ("bad", AttemptStatus::Blocked),
        ("flaky", AttemptStatus::Failed),
    ] {
        record_attempt(
            &state,
            slug,
            &format!("/h/.agents/skills/{slug}"),
            "h",
            status,
            Some("a secret was found"),
        );
    }
    let user_revoked = scenery_core::auth::USER_REVOKED_KEY;
    let full_key = scenery_daemon::sync::REVOKE_SWEEP_MODE_KEY;
    sql(
        &state,
        &format!(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://x.example', '', '');
             INSERT INTO sync_state (key, value) VALUES ('{user_revoked}', '2026-12-01T00:00:00Z');
             INSERT INTO sync_state (key, value) VALUES ('device_revoked_at', '2026-12-01T00:00:00Z');
             INSERT INTO sync_state (key, value) VALUES ('update_blocked:edited', '1');
             INSERT INTO sync_state (key, value) VALUES ('{full_key}', '{{\"causes\":[\"the drive keeps no change time\"],\"roots\":1}}');
             INSERT INTO meta (key, value) VALUES ('last_sync_at', 'yesterday');
             INSERT INTO installed_skills (skill_id, active_version, install_root, current_status, installed_at, source)
               VALUES ('acme', '1.0.0', '/unused', 'error', 'now', 'registry');
             INSERT INTO tracked_skills (path, slug, reason, neutralized, neutralized_reason)
               VALUES ('/h/.claude/skills/old', 'old', 'foreign', 1, 'turned off by your organization');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1001)
               INSERT INTO audit_events (event_type, payload, created_at) SELECT 'x', '{{}}', 0 FROM n;"
        ),
    );
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    local_state::upsert(
        &conn,
        &LocalItem {
            id: "skill:shared:gone".into(),
            kind: "skill".into(),
            slug: "gone".into(),
            state: STATE_SYNCED.into(),
            canonical_path: Some(home.join(".agents/skills/gone").display().to_string()),
            original_paths: vec![],
            prev_value: None,
            changed_at: "2026-12-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    drop(conn);
    let backups = root.join("restore-backups/t1");
    std::fs::create_dir_all(backups.as_std_path()).unwrap();
    std::fs::write(backups.join("x").as_std_path(), b"x").unwrap();

    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    assert_plain(&r.checks);
    let warned: Vec<&str> = r
        .checks
        .iter()
        .filter(|c| c.status != CheckStatus::Ok)
        .map(|c| c.id)
        .collect();
    for id in [
        "signed_in",
        "device_active",
        "live_updates",
        "last_sync",
        "tools_in_sync",
        "skills_held",
        "upload_queue",
    ] {
        assert!(warned.contains(&id), "{id} not exercised: {warned:?}");
    }
    assert_eq!(
        get(&r, "kill_switch_check").detail,
        "checks every blocked tool in full each time, which is slower: the drive keeps no change time in 1 folder"
    );
    assert!(
        !warned.contains(&"kill_switch_check"),
        "a note, not a warning"
    );
    let held = get(&r, "skills_held");
    for want in [
        "held back, not uploaded and not changed: leaky".to_string(),
        "blocked by your organization, not changed: bad".to_string(),
        "will retry: flaky".to_string(),
        format!("deleted on {THIS_MACHINE}: gone"),
        "update blocked: edited".to_string(),
    ] {
        assert!(held.detail.contains(&want), "{want}: {}", held.detail);
    }
    assert!(get(&r, "auto_manage").detail.contains("turned off: old"));
    assert_eq!(get(&r, "last_sync").detail, "not known");

    // Registered but degraded, a sync more than a day old.
    sql(
        &state,
        &format!(
            "INSERT INTO sync_state (key, value) VALUES ('device_id', 'd');
             INSERT INTO sync_state (key, value) VALUES ('{}', '2026-12-08T00:00:00Z');
             UPDATE meta SET value = '1000' WHERE key = 'last_sync_at';",
            scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY
        ),
    );
    let r = block_on(collect_in(DEAD, Some(&home), Some(&root)));
    assert_plain(&r.checks);
    assert_eq!(get(&r, "live_updates").status, CheckStatus::Warn);
    assert_eq!(get(&r, "last_sync").status, CheckStatus::Warn);

    // A state.db that is not a database, and no data folder at all.
    let bad = utf8(tmp.path().join("bad"));
    std::fs::create_dir_all(bad.as_std_path()).unwrap();
    std::fs::write(bad.join("state.db").as_std_path(), b"not a database").unwrap();
    assert_plain(&block_on(collect_in(DEAD, Some(&home), Some(&bad))).checks);
    let none = utf8(tmp.path().join("none"));
    assert_plain(&block_on(collect_in(DEAD, Some(&home), Some(&none))).checks);

    // The checks whose inputs a test cannot arrange on this Mac.
    let mut pure = vec![
        version_check("2.8.3", Some("2.9.0")),
        version_check("2.8.3", None),
        claude_code_config_check("~/.claude.json", true),
        claude_code_config_check("~/.claude.json", false),
    ];
    for status in [
        PortStatus::Free,
        PortStatus::HeldByClaude("claude".into()),
        PortStatus::HeldByOther("nginx".into()),
        PortStatus::HolderUnknown,
    ] {
        pure.push(claude_code_port_check(39140, &status));
    }
    // Windows: agent files and presence differ on Windows (Package plan).
    #[cfg(not(windows))]
    for kind in [
        crate::install::presence::InstallKind::Pkg,
        crate::install::presence::InstallKind::Brew,
        crate::install::presence::InstallKind::UserAgent,
    ] {
        pure.push(check(
            "service_installed",
            CheckStatus::Ok,
            &service_installed_detail(kind, Some("~/x.plist")),
        ));
    }
    assert_plain(&pure);
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn service_installed_says_who_installed_it() {
    use crate::install::presence::InstallKind;
    assert_eq!(
        service_installed_detail(InstallKind::UserAgent, Some("~/a.plist")),
        "installed for this user: ~/a.plist"
    );
    assert_eq!(
        service_installed_detail(InstallKind::Pkg, Some("/Library/b.plist")),
        "installed by your IT department: /Library/b.plist"
    );
    assert_eq!(
        service_installed_detail(InstallKind::Brew, None),
        "installed with Homebrew"
    );
}

#[test]
fn commands_move_to_the_hint_and_the_text_keeps_them() {
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let _state = scenery_core::state::AppState::bootstrap_in(root.clone()).unwrap();
    let live = query_sync_status(&Db::open(&root).unwrap());
    assert_eq!(
        live.detail,
        format!("{THIS_MACHINE} is not registered for live updates")
    );
    assert_eq!(live.hint.as_deref(), Some("run `scenery auth login`"));

    let config = claude_code_config_check("~/.claude.json", true);
    assert_eq!(
        config.detail,
        format!(
            "Claude Code's settings file ~/.claude.json can be read by other users on {THIS_MACHINE}"
        )
    );
    assert!(config
        .hint
        .as_deref()
        .unwrap()
        .contains("`scenery mcp setup --rotate-local-key`"));

    let text = render_text(&report(vec![live]));
    assert!(
        text.contains(&format!(
            "SSE sync:        {THIS_MACHINE} is not registered for live updates; \
             run `scenery auth login`  (problem)\n"
        )),
        "{text}"
    );
}

#[test]
fn auto_manage_counts_in_words() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let detail = |root: &camino::Utf8Path| auto_manage_check(&Db::open(root).unwrap()).detail;
    assert_eq!(
        detail(&root),
        "waiting for the server; 0 converted, 0 tracked in place"
    );
    sql(
        &state,
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin)
           VALUES ('/x/a', 'skill', 'a', 'x', 'now', 'auto_managed');",
    );
    assert_eq!(
        detail(&root),
        "waiting for the server; 1 converted, 0 tracked in place"
    );
}

/// One rule for "a tool with errors", shared with the Mac app: an
/// installation that is not turned off and whose status is `error`.
#[test]
fn tools_in_sync_counts_errors_like_the_app() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    sql(
        &state,
        "INSERT INTO installed_skills (skill_id, active_version, install_root, current_status, installed_at, source, deactivated)
           VALUES ('on', '1', '/u', 'error', 'now', 'registry', 0);
         INSERT INTO installed_skills (skill_id, active_version, install_root, current_status, installed_at, source, deactivated)
           VALUES ('off', '1', '/u', 'error', 'now', 'registry', 1);",
    );
    let c = query_reconcile_status(&Db::open(&root).unwrap());
    assert_eq!(c.status, CheckStatus::Warn);
    assert_eq!(c.detail, "1 installed, 1 turned off, 1 error");
    assert_eq!(c.hint.as_deref(), Some("run `scenery sync status`"));
}

/// `icacls` ships with every Windows; it adds a Users read entry the way an
/// admin (or a tool) loosening the file would.
#[cfg(windows)]
#[test]
fn claude_json_open_to_users_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join(".claude.json");
    std::fs::write(&f, "{}").unwrap();
    scenery_core::owner_only::restrict(&f, scenery_core::owner_only::Protect::File).unwrap();
    assert_eq!(config_file_is_group_or_world_readable(&f), Some(false));

    let status = std::process::Command::new("icacls")
        .arg(&f)
        .args(["/grant", "*S-1-5-32-545:(R)"])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(config_file_is_group_or_world_readable(&f), Some(true));
}

#[test]
fn the_kill_switch_row_is_a_note_in_each_of_its_three_states() {
    use scenery_core::state::AppState;
    let tmp = tempfile::tempdir().unwrap();
    let root = utf8(tmp.path().join("data"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let row = || kill_switch_check(&Db::open(&root).unwrap());
    // Never walked (never synced, or the Windows gate holds the sweep).
    let c = row();
    assert_eq!(
        (c.status, c.detail.as_str()),
        (CheckStatus::Ok, "not checked yet")
    );
    let key = scenery_daemon::sync::REVOKE_SWEEP_MODE_KEY;
    state
        .set_sync_state(key, r#"{"causes":[],"roots":0}"#)
        .unwrap();
    let c = row();
    assert_eq!(
        (c.status, c.detail.as_str()),
        (CheckStatus::Ok, "redoes work only when something changed")
    );
    state
        .set_sync_state(
            key,
            r#"{"causes":["a link points outside the checked folders","the drive keeps no change time"],"roots":2}"#,
        )
        .unwrap();
    let c = row();
    assert_eq!(c.status, CheckStatus::Ok, "slower, never a problem");
    assert_eq!(
        c.detail,
        "checks every blocked tool in full each time, which is slower: a link points outside the \
         checked folders; the drive keeps no change time in 2 folders"
    );
    state.set_sync_state(key, "not json").unwrap();
    let c = row();
    assert_eq!(c.status, CheckStatus::Ok);
    assert_eq!(
        c.detail,
        "checks every blocked tool in full each time, which is slower, reason not known"
    );
}
