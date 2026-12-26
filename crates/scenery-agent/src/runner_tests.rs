#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn message_is_the_last_error_line_without_its_prefix() {
    let stderr =
        "scenery: error: first\nnoise\nscenery: error: second one  \nscenery: caused by: x\n";
    assert_eq!(failure_message(stderr).as_deref(), Some("second one"));
}

#[test]
fn message_handles_windows_line_ends() {
    let stderr = "scenery: error: could not reach the server\r\n";
    assert_eq!(
        failure_message(stderr).as_deref(),
        Some("could not reach the server")
    );
}

#[test]
fn no_error_line_is_no_message() {
    assert_eq!(failure_message(""), None);
    assert_eq!(
        failure_message("warning: x\n  scenery: error: indented\n"),
        None
    );
    assert_eq!(failure_message("scenery: error:   \n"), None);
}

#[test]
fn action_result_ok_only_for_exit_zero() {
    let out = |code, timed_out| RunOutput {
        code,
        stdout: String::new(),
        stderr: "scenery: error: boom\n".to_string(),
        timed_out,
    };
    let ok = ActionResult::from_output(&out(Some(0), false), Report::Json);
    assert!(ok.ok);
    assert_eq!(ok.message, None);
    let failed = ActionResult::from_output(&out(Some(1), false), Report::Stderr);
    assert!(!failed.ok);
    assert_eq!(failed.message.as_deref(), Some("boom"));
    let late = ActionResult::from_output(&out(None, true), Report::Json);
    assert!(!late.ok);
    assert!(late.timed_out);
    assert!(!failed.timed_out);
    assert!(!ok.timed_out);
}

/// `auth login` waits up to 5 minutes for the browser; the tray must not
/// end it first.
#[test]
fn sign_in_and_pair_outlast_the_runners_own_wait() {
    let runner_wait = Duration::from_secs(300);
    assert!(SIGN_IN_TIMEOUT > runner_wait);
    assert!(PAIR_TIMEOUT > runner_wait);
    assert_eq!(SIGN_IN_TIMEOUT, Duration::from_secs(310));
    assert_eq!(PAIR_TIMEOUT, Duration::from_secs(310));
}

#[test]
fn registry_args_are_added_only_when_known() {
    assert_eq!(
        with_registry(&["auth", "login"], None),
        vec!["auth", "login"]
    );
    assert_eq!(
        with_registry(&["auth", "login"], Some("https://r")),
        vec!["auth", "login", "--registry-url", "https://r"]
    );
}

#[test]
fn runner_exe_name_matches_the_platform() {
    let name = RUNNER_EXE_NAME;
    if cfg!(windows) {
        assert_eq!(name, "scenery.exe");
    } else {
        assert_eq!(name, "scenery");
    }
}

#[test]
fn beside_current_exe_errors_when_missing() {
    // The test binary's folder holds no `scenery` executable.
    let dir = std::env::current_exe().unwrap();
    let dir = dir.parent().unwrap();
    if !dir.join(RUNNER_EXE_NAME).exists() {
        let err = Runner::beside_current_exe().expect_err("an error");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}

#[test]
fn json_report_message_comes_first_for_json_actions() {
    let out = RunOutput {
        code: Some(2),
        stdout: "{\"command\": \"restart\", \"message\": \"  Not installed.  \"}".to_string(),
        stderr: "scenery: error: other\n".to_string(),
        timed_out: false,
    };
    let json = ActionResult::from_output(&out, Report::Json);
    assert_eq!(json.message.as_deref(), Some("Not installed."));
    let stderr = ActionResult::from_output(&out, Report::Stderr);
    assert_eq!(stderr.message.as_deref(), Some("other"));
}

#[test]
fn json_message_needs_an_object_with_a_non_empty_string() {
    assert_eq!(json_message(""), None);
    assert_eq!(json_message("not json"), None);
    assert_eq!(json_message("[\"message\"]"), None);
    assert_eq!(json_message("{\"message\": 3}"), None);
    assert_eq!(json_message("{\"message\": \"  \"}"), None);
    assert_eq!(json_message("{\"other\": \"x\"}"), None);
    assert_eq!(
        json_message("{\"message\": \"Done.\"}").as_deref(),
        Some("Done.")
    );
}

#[test]
fn with_env_ignores_the_pair_code() {
    let runner = Runner::at(PathBuf::from("scenery"))
        .with_env(PAIR_CODE_ENV, "SECRET")
        .with_env("scn_pair_code", "SECRET")
        .with_env("Scn_Pair_Code", "SECRET")
        .with_env("FAKE_SCENERY_DIR", "d");
    assert_eq!(
        runner.env,
        vec![("FAKE_SCENERY_DIR".to_string(), "d".to_string())]
    );
}

#[test]
fn only_sign_in_and_pair_spare_what_they_start() {
    let reg = Some("https://r.example");
    assert_eq!(
        scope_for(&with_registry(&["auth", "login"], None)),
        Scope::ChildOnly
    );
    assert_eq!(
        scope_for(&with_registry(&["auth", "login"], reg)),
        Scope::ChildOnly
    );
    assert_eq!(
        scope_for(&with_registry(&["auth", "pair"], reg)),
        Scope::ChildOnly
    );
    for args in [
        vec!["status", "--json"],
        vec!["doctor", "--json"],
        vec!["daemon", "restart", "--json"],
        with_registry(&["auth", "logout", "--json"], reg),
    ] {
        assert_eq!(scope_for(&args), Scope::Tree, "{args:?}");
    }
}
