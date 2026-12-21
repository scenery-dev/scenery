#![allow(clippy::unwrap_used)]

use super::*;
use std::path::PathBuf;

fn check(id: &str, status: &str, detail: &str) -> Check {
    Check {
        id: id.to_string(),
        status: status.to_string(),
        detail: detail.to_string(),
    }
}

fn fixture() -> Doctor {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/macos/Fixtures/runner/doctor-signed-in.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn check_text_lists_failures_first() {
    let d = Doctor {
        runner_version: "2.9.1".to_string(),
        registry: Some("https://dev.scenery.dev".to_string()),
        checks: vec![
            check("a", "warn", "warn one"),
            check("b", "ok", "fine"),
            check("c", "fail", "fail one"),
            check("d", "warn", "warn two"),
            check("e", "fail", "fail two"),
        ],
    };
    assert_eq!(
        check_dialog_text(&d),
        "fail one\nfail two\nwarn one\nwarn two"
    );

    let all_ok = Doctor {
        checks: vec![check("b", "ok", "fine")],
        ..d.clone()
    };
    assert_eq!(check_dialog_text(&all_ok), crate::copy::CHECK_ALL_OK);
    let none = Doctor {
        checks: vec![],
        ..d
    };
    assert_eq!(check_dialog_text(&none), "Everything looks fine.");

    let text = check_dialog_text(&fixture());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 9);
    assert_eq!(lines[0], "not running");
    assert_eq!(lines[3], "could not connect");
    assert!(!text.contains("allowed"));
}

#[test]
fn support_text_has_version_server_and_every_check() {
    let d = fixture();
    let text = support_text(&d);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Scenery 0.0.0-fixture");
    assert_eq!(lines[1], "Server: http://127.0.0.1:9");
    assert_eq!(lines[2], "[fail] daemon_running: not running");
    for c in &d.checks {
        let line = format!("[{}] {}: {}", c.status, c.id, c.detail);
        assert!(lines.contains(&line.as_str()), "missing {line}");
    }

    let unset = Doctor {
        registry: None,
        ..d
    };
    assert_eq!(support_text(&unset).lines().nth(1), Some("Server: not set"));
}

#[test]
fn support_text_is_only_version_server_and_checks() {
    let d = fixture();
    let text = support_text(&d);
    assert_eq!(text.lines().count(), 2 + d.checks.len());
    assert!(!text.contains("ada@example.com"));
    assert!(!text.contains("token"));
    assert!(!text.contains("state.db"));
    assert!(!text.contains("agent.sock"));

    let empty = Doctor {
        runner_version: "2.9.1".to_string(),
        registry: None,
        checks: vec![],
    };
    assert_eq!(support_text(&empty), "Scenery 2.9.1\nServer: not set");
}
