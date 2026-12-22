#![allow(clippy::unwrap_used)]

use super::*;
use std::cell::RefCell;

#[test]
fn restart_plan_refuses_brew() {
    let p = restart_plan(Some(InstallKind::Brew), true, None);
    assert_eq!(p, RestartPlan::Refuse("brew"));
}

#[test]
fn restart_plan_refuses_nothing_installed() {
    assert_eq!(
        restart_plan(None, true, Some("/x".into())),
        RestartPlan::Refuse("not_installed")
    );
}

#[test]
fn restart_plan_kickstarts_when_loaded() {
    let p = restart_plan(Some(InstallKind::UserAgent), true, None);
    assert_eq!(p, RestartPlan::Kickstart);
    assert_eq!(
        plan_argv(&p, 501),
        vec![vec!["kickstart", "-k", "gui/501/dev.scenery.agent"]]
    );
}

#[test]
fn restart_plan_bootstraps_when_not_loaded() {
    for (kind, plist) in [
        (
            InstallKind::UserAgent,
            "/h/Library/LaunchAgents/dev.scenery.agent.plist",
        ),
        (InstallKind::Pkg, scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
    ] {
        let p = restart_plan(Some(kind), false, Some(PathBuf::from(plist)));
        assert_eq!(p, RestartPlan::BootstrapThenKickstart(PathBuf::from(plist)));
        assert_eq!(
            plan_argv(&p, 501),
            vec![
                vec!["bootstrap", "gui/501", plist],
                vec!["kickstart", "-k", "gui/501/dev.scenery.agent"],
            ]
        );
    }
}

struct Fx {
    _t: tempfile::TempDir,
    home: PathBuf,
    sys: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let sys = t.path().join("no-system-plist");
    Fx { _t: t, home, sys }
}

fn run_with(
    f: &Fx,
    euid: u32,
    loaded: bool,
    act_ok: bool,
    running: bool,
) -> (i32, serde_json::Value, Vec<RestartPlan>) {
    let calls = RefCell::new(Vec::new());
    let l = move || loaded;
    let act = |p: &RestartPlan| {
        calls.borrow_mut().push(p.clone());
        if act_ok {
            Ok(())
        } else {
            Err(anyhow::anyhow!("launchctl said /private/secret path"))
        }
    };
    let w = move || running;
    let env = RestartEnv {
        euid,
        home: Some(f.home.clone()),
        system_plist: f.sys.clone(),
        xdg_config_home: None,
        loaded: &l,
        act: &act,
        wait_running: &w,
    };
    let (code, report, _) = decide(&env);
    let v = serde_json::to_value(&report).unwrap();
    (code, v, calls.into_inner())
}

#[cfg(target_os = "macos")]
fn user_plist(f: &Fx) {
    let p = f.home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("dev.scenery.agent.plist"), "<plist/>").unwrap();
}

#[test]
fn nothing_installed_refuses_without_acting() {
    let f = fx();
    let (code, v, calls) = run_with(&f, 501, true, true, true);
    assert_eq!(code, 2);
    assert_eq!(v["reason"], "not_installed");
    assert_eq!(v["restarted"], false);
    assert_eq!(v["install_kind"], serde_json::Value::Null);
    assert!(calls.is_empty());
}

#[test]
fn root_is_refused() {
    let (code, v, calls) = run_with(&fx(), 0, true, true, true);
    assert_eq!(code, 2);
    assert_eq!(v["reason"], "failed");
    assert!(calls.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn brew_refuses_with_the_exact_message() {
    let f = fx();
    let p = f.home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("sh.brew.scenery.plist"), "<plist/>").unwrap();
    let (code, v, calls) = run_with(&f, 501, true, true, true);
    assert_eq!(code, 2);
    assert_eq!(v["reason"], "brew");
    assert_eq!(v["install_kind"], "brew");
    assert_eq!(v["message"], BREW_MESSAGE);
    assert!(calls.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn restarts_and_reports_running() {
    let f = fx();
    user_plist(&f);
    let (code, v, calls) = run_with(&f, 501, true, true, true);
    assert_eq!(code, 0);
    assert_eq!(v["restarted"], true);
    assert_eq!(v["running"], true);
    assert_eq!(v["reason"], "restarted");
    assert_eq!(v["install_kind"], "user_agent");
    assert_eq!(calls, vec![RestartPlan::Kickstart]);
    // Not answering yet: still restarted.
    let (code, v, _) = run_with(&f, 501, true, true, false);
    assert_eq!(
        (code, v["restarted"].clone(), v["running"].clone()),
        (0, true.into(), false.into())
    );
}

#[cfg(target_os = "macos")]
#[test]
fn stopped_agent_is_bootstrapped() {
    let f = fx();
    user_plist(&f);
    let (code, _, calls) = run_with(&f, 501, false, true, true);
    assert_eq!(code, 0);
    assert!(matches!(calls[0], RestartPlan::BootstrapThenKickstart(_)));
}

#[cfg(target_os = "macos")]
#[test]
fn a_failed_restart_says_fixed_words() {
    let f = fx();
    user_plist(&f);
    let (code, v, _) = run_with(&f, 501, true, false, true);
    assert_eq!(code, 1);
    assert_eq!(v["reason"], "failed");
    assert_eq!(v["message"], "Scenery could not be restarted.");
    assert!(!v.to_string().contains("secret"));
}

#[cfg(target_os = "macos")]
#[test]
fn macos_restart_with_runs_the_argv_in_order() {
    let calls = RefCell::new(Vec::<String>::new());
    let fake = |a: &[&str]| {
        calls.borrow_mut().push(a.join(" "));
        Ok(())
    };
    let plan = RestartPlan::BootstrapThenKickstart("/p.plist".into());
    crate::install::macos_restart_with_for_tests(&plan, &fake).unwrap();
    let c = calls.into_inner();
    assert_eq!(c.len(), 2);
    assert!(c[0].starts_with("bootstrap gui/") && c[0].ends_with(" /p.plist"));
    assert!(c[1].starts_with("kickstart -k gui/") && c[1].ends_with("/dev.scenery.agent"));
}

// ── Windows restart (pure; compiled and run on every platform) ──────────────

struct WinRun {
    code: i32,
    v: serde_json::Value,
    detail: Option<String>,
    stops: u32,
    starts: u32,
}

fn run_windows_with(
    is_system: bool,
    context_refusal: Option<&'static str>,
    stop: StopOutcome,
    start: Result<StartOutcome, &'static str>,
    wait: WaitOutcome,
) -> WinRun {
    let stops = std::cell::Cell::new(0);
    let starts = std::cell::Cell::new(0);
    let stop_running = || {
        stops.set(stops.get() + 1);
        stop.clone()
    };
    let start_fn = || {
        starts.set(starts.get() + 1);
        start.map_err(|e| anyhow::anyhow!(e))
    };
    let wait_fn = move || wait;
    let env = WindowsRestartEnv {
        is_system,
        context_refusal,
        stop_running: &stop_running,
        start: &start_fn,
        wait_running: &wait_fn,
        log_dir: Some(r"C:\Users\u\AppData\Local\Scenery\logs".to_string()),
    };
    let (code, report, detail) = decide_windows(&env);
    WinRun {
        code,
        v: serde_json::to_value(&report).unwrap(),
        detail,
        stops: stops.get(),
        starts: starts.get(),
    }
}

fn ok_start() -> Result<StartOutcome, &'static str> {
    Ok(StartOutcome::Detached)
}

#[test]
fn windows_restart_starts_when_nothing_was_running() {
    for stop in [StopOutcome::NotRunning, StopOutcome::Stopped] {
        let r = run_windows_with(false, None, stop, ok_start(), WaitOutcome::Answering);
        assert_eq!(r.code, 0);
        assert_eq!(r.v["restarted"], true);
        assert_eq!(r.v["running"], true);
        assert_eq!(r.v["reason"], "restarted");
        assert_eq!(r.v["install_kind"], serde_json::Value::Null);
        assert_eq!(r.v["message"], "Scenery restarted.");
        assert_eq!(r.v["schema"], 1);
        assert_eq!(r.v["command"], "restart");
        assert_eq!((r.stops, r.starts), (1, 1));
    }
}

/// Every failed stop: exit 1, `failed`, nothing started, the fixed words
/// of that case, and a pid only for a verified Scenery.
#[test]
fn windows_restart_does_not_start_when_stop_failed() {
    let cases = [
        (StopOutcome::OtherProgram, STOP_OTHER_PROGRAM.to_string()),
        (StopOutcome::OtherAccount, STOP_OTHER_ACCOUNT.to_string()),
        (StopOutcome::NoDataFolder, STOP_NO_DATA_FOLDER.to_string()),
        (StopOutcome::Busy, STOP_BUSY.to_string()),
        (StopOutcome::Unreachable, STOP_UNREACHABLE.to_string()),
        (StopOutcome::NotResponding(42), not_responding_message(42)),
    ];
    for (stop, expected) in cases {
        let r = run_windows_with(
            false,
            None,
            stop.clone(),
            ok_start(),
            WaitOutcome::Answering,
        );
        assert_eq!(r.code, 1, "{stop:?}");
        assert_eq!(r.v["reason"], "failed", "{stop:?}");
        assert_eq!(r.v["restarted"], false, "{stop:?}");
        assert_eq!(r.v["running"], false, "{stop:?}");
        assert_eq!(r.v["message"], expected.as_str(), "{stop:?}");
        assert_eq!(
            (r.stops, r.starts),
            (1, 0),
            "{stop:?}: start must never be called"
        );
        let message = r.v["message"].as_str().unwrap();
        let verified = matches!(stop, StopOutcome::NotResponding(_));
        assert_eq!(message.contains("PID"), verified, "{message}");
        assert_eq!(message.contains("Task Manager"), verified, "{message}");
    }
    // The wording of the verified case, pinned.
    assert_eq!(
        not_responding_message(42),
        "Scenery could not be stopped, so it was not restarted. Scenery did not respond. \
         End scenery.exe (PID 42) on the Details tab of Task Manager, then try again."
    );
    assert_eq!(
        STOP_OTHER_PROGRAM,
        "Another program is using Scenery's connection; Scenery was not restarted."
    );
    assert_eq!(
        STOP_OTHER_ACCOUNT,
        "Another account on this computer is using Scenery's connection; Scenery was not restarted."
    );
    assert_eq!(
        STOP_NO_DATA_FOLDER,
        "Scenery's data folder could not be found."
    );
}

#[test]
fn windows_restart_refuses_system() {
    let r = run_windows_with(
        true,
        None,
        StopOutcome::Stopped,
        ok_start(),
        WaitOutcome::Answering,
    );
    assert_eq!(r.code, 2);
    assert_eq!(r.v["reason"], "failed");
    assert_eq!(
        r.v["message"],
        "Run this as the user whose Scenery you want to restart, not as SYSTEM."
    );
    assert_eq!((r.stops, r.starts), (0, 0), "stop must never be called");
}

#[test]
fn windows_restart_refuses_session_0_and_elevated_before_stopping() {
    for refusal in [
        scenery_core::platform::IN_SESSION_0,
        scenery_core::platform::RUNS_ELEVATED,
    ] {
        let r = run_windows_with(
            false,
            Some(refusal),
            StopOutcome::Stopped,
            ok_start(),
            WaitOutcome::Answering,
        );
        assert_eq!(r.code, 2);
        assert_eq!(r.v["reason"], "failed");
        assert_eq!(r.v["message"], refusal);
        assert_eq!((r.stops, r.starts), (0, 0));
    }
}

#[test]
fn windows_restart_reports_not_answering() {
    let r = run_windows_with(
        false,
        None,
        StopOutcome::Stopped,
        ok_start(),
        WaitOutcome::NotAnswering,
    );
    // Windows has no supervisor to bring it back: a daemon that does not
    // answer is a failure the user has to see.
    assert_eq!(r.code, 1);
    assert_eq!(r.v["restarted"], true);
    assert_eq!(r.v["running"], false);
    assert_eq!(r.v["reason"], "restarted");
    assert_eq!(
        r.v["message"],
        r"Scenery was restarted but has not answered yet. Its log is in C:\Users\u\AppData\Local\Scenery\logs."
    );
    assert_eq!((r.stops, r.starts), (1, 1));
}

#[test]
fn windows_restart_reports_a_daemon_that_stopped_again() {
    let r = run_windows_with(
        false,
        None,
        StopOutcome::NotRunning,
        ok_start(),
        WaitOutcome::Exited,
    );
    assert_eq!(r.code, 1);
    assert_eq!(r.v["running"], false);
    assert_eq!(
        r.v["message"],
        r"Scenery started but stopped again. Its log is in C:\Users\u\AppData\Local\Scenery\logs."
    );
}

#[test]
fn windows_restart_says_when_it_may_stop_with_the_window() {
    let r = run_windows_with(
        false,
        None,
        StopOutcome::Stopped,
        Ok(StartOutcome::InCallerJob),
        WaitOutcome::Answering,
    );
    assert_eq!(r.code, 0);
    assert_eq!(
        r.v["message"],
        "Scenery restarted. Scenery may stop when this window closes."
    );
}

#[test]
fn windows_restart_start_failure_says_fixed_words() {
    let r = run_windows_with(
        false,
        None,
        StopOutcome::NotRunning,
        Err("CreateProcess said C:\\secret path"),
        WaitOutcome::Answering,
    );
    assert_eq!(r.code, 1);
    assert_eq!(r.v["reason"], "failed");
    assert_eq!(r.v["restarted"], false);
    assert_eq!(r.v["message"], "Scenery could not be started.");
    assert!(!r.v.to_string().contains("secret"));
    assert!(r.detail.unwrap().contains("CreateProcess"));
}
