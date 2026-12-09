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
