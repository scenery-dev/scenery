use super::*;

const IDS: [&str; 18] = [
    "daemon_running",
    "service_installed",
    "signed_in",
    "device_active",
    "server_reachable",
    "scan_service",
    "live_updates",
    "last_sync",
    "tools_in_sync",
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
    }
}

fn report(checks: Vec<Check>) -> DoctorReport {
    DoctorReport {
        schema: 1,
        command: "doctor",
        runner_version: "2.8.3".into(),
        registry: "https://dev.scenery.dev".into(),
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
    assert!(text.contains("Scenery runner version: 2.8.3"), "{text}");
    assert!(
        text.contains("Registry URL: https://dev.scenery.dev"),
        "{text}"
    );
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

#[test]
fn held_skills_and_auto_manage_and_backups() {
    use scenery_core::state::{AppState, AutoManagePolicy};
    use scenery_daemon::managed_paths::auto_manage::{record_attempt, AttemptStatus};

    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    let home = tmp.path().join("home");

    let a = auto_manage_check(&state);
    assert_eq!(a.id, "auto_manage");
    assert_eq!(a.status, CheckStatus::Warn);
    assert!(a.detail.contains("waiting for the server"), "{}", a.detail);
    assert_eq!(held_skills_check(&state, None).status, CheckStatus::Ok);
    assert_eq!(held_skills_check(&state, None).detail, "none");
    let b = restore_backups_check(&state, &home);
    assert_eq!((b.status, b.detail.as_str()), (CheckStatus::Ok, "none"));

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
    let backups = state.root_dir.join("restore-backups/t1/adopted/x");
    std::fs::create_dir_all(backups.as_std_path()).unwrap();
    std::fs::write(backups.join("SKILL.md").as_std_path(), vec![b'x'; 2048]).unwrap();

    let a = auto_manage_check(&state);
    assert_eq!(a.status, CheckStatus::Ok);
    assert!(a.detail.starts_with("on;"), "{}", a.detail);
    let h = held_skills_check(&state, None);
    assert_eq!(h.status, CheckStatus::Warn);
    assert!(
        h.detail.contains("HELD (not uploaded, not changed): leaky"),
        "{}",
        h.detail
    );
    assert!(h.detail.contains("secrets_detected"), "{}", h.detail);
    assert!(
        h.detail
            .contains("BLOCKED by the backend (not changed): bad"),
        "{}",
        h.detail
    );
    assert!(h.detail.contains("scan_rejected"), "{}", h.detail);
    assert!(!h.detail.contains("fine"), "{}", h.detail);
    let b = restore_backups_check(&state, &home);
    assert_eq!(b.status, CheckStatus::Ok);
    assert!(b.detail.contains("MB in "), "{}", b.detail);
}

#[test]
fn held_skills_lists_handed_over_skills_whose_folder_is_gone() {
    use scenery_core::local_state::{self, LocalItem, STATE_SYNCED};
    use scenery_core::state::AppState;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".agents/skills/here")).unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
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
    let h = held_skills_check(&state, Some(&home));
    assert_eq!(h.status, CheckStatus::Warn);
    assert!(
        h.detail.contains("deleted on this Mac: gone"),
        "{}",
        h.detail
    );
    assert!(
        !h.detail.contains("deleted on this Mac: here"),
        "{}",
        h.detail
    );
}
