//! `scenery daemon restart [--json]`: restart the background agent in place,
//! and say what happened in one JSON object for the Mac app.
//!
//! ```json
//! {"schema": 1, "command": "restart", "restarted": true, "running": true,
//!  "reason": "restarted|brew|not_installed|failed",
//!  "install_kind": "pkg|brew|user_agent|null", "message": "..."}
//! ```
//!
//! Exit 0 restarted, 1 failed, 2 refused (Homebrew runs it, nothing is
//! installed, or run as root). `message` uses fixed plain words, never the
//! raw text of an OS error. When the restart worked but the daemon has not
//! answered within 10 seconds, it is still `restarted` with `running: false`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::install::presence::{self, InstallKind};

#[cfg(target_os = "macos")]
pub(crate) const BREW_MESSAGE: &str =
    "Homebrew runs Scenery on this Mac. Restart it with: brew services restart scenery";
#[cfg(not(target_os = "macos"))]
pub(crate) const BREW_MESSAGE: &str =
    "Homebrew runs Scenery on this computer. Restart it with: brew services restart scenery";

/// What a restart does. The plan is pure so tests need no `launchctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RestartPlan {
    /// Do nothing; the reason is `"brew"` or `"not_installed"`.
    Refuse(&'static str),
    /// The job is loaded: `kickstart -k` it.
    Kickstart,
    /// The job is not loaded: `bootstrap` this plist, then kick it.
    BootstrapThenKickstart(PathBuf),
}

pub(crate) fn restart_plan(
    kind: Option<InstallKind>,
    loaded: bool,
    plist: Option<PathBuf>,
) -> RestartPlan {
    match kind {
        Some(InstallKind::Brew) => RestartPlan::Refuse("brew"),
        None => RestartPlan::Refuse("not_installed"),
        Some(_) if loaded => RestartPlan::Kickstart,
        Some(_) => match plist {
            Some(p) => RestartPlan::BootstrapThenKickstart(p),
            None => RestartPlan::Refuse("not_installed"),
        },
    }
}

/// The `launchctl` argument lists a plan runs, in order (macOS).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn plan_argv(plan: &RestartPlan, uid: u32) -> Vec<Vec<String>> {
    let target = format!("gui/{uid}/{}", scenery_core::pkg_mode::SYSTEM_AGENT_LABEL);
    let kick = vec!["kickstart".to_string(), "-k".to_string(), target];
    match plan {
        RestartPlan::Refuse(_) => Vec::new(),
        RestartPlan::Kickstart => vec![kick],
        RestartPlan::BootstrapThenKickstart(plist) => vec![
            vec![
                "bootstrap".to_string(),
                format!("gui/{uid}"),
                plist.display().to_string(),
            ],
            kick,
        ],
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RestartReport {
    pub schema: u32,
    pub command: &'static str,
    pub restarted: bool,
    pub running: bool,
    pub reason: &'static str,
    pub install_kind: Option<&'static str>,
    pub message: String,
}

fn kind_name(k: InstallKind) -> &'static str {
    match k {
        InstallKind::Pkg => "pkg",
        InstallKind::Brew => "brew",
        InstallKind::UserAgent => "user_agent",
    }
}

/// Everything the command needs from the machine, injected for tests.
pub(crate) struct RestartEnv<'a> {
    pub euid: u32,
    pub home: Option<PathBuf>,
    pub system_plist: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
    pub loaded: &'a dyn Fn() -> bool,
    /// Runs the plan (never called for a refusal).
    pub act: &'a dyn Fn(&RestartPlan) -> Result<()>,
    /// Waits for the daemon's socket to answer.
    pub wait_running: &'a dyn Fn() -> bool,
}

/// Returns `(exit code, report, detail)`; `detail` is the raw cause of a
/// failure, for the text output only.
pub(crate) fn decide(env: &RestartEnv) -> (i32, RestartReport, Option<String>) {
    let report =
        |restarted, running, reason, kind: Option<InstallKind>, message: &str| RestartReport {
            schema: 1,
            command: "restart",
            restarted,
            running,
            reason,
            install_kind: kind.map(kind_name),
            message: message.to_string(),
        };
    if env.euid == 0 {
        return (
            2,
            report(
                false,
                false,
                "failed",
                None,
                "Run this as the user whose Scenery you want to restart, not as root.",
            ),
            None,
        );
    }
    let Some(home) = env.home.as_deref() else {
        return (
            1,
            report(
                false,
                false,
                "failed",
                None,
                "Could not find your home folder, so nothing was restarted.",
            ),
            None,
        );
    };
    let kind = presence::install_kind(home, &env.system_plist, env.xdg_config_home.as_deref());
    // Only ask launchd when there is something to restart.
    let loaded = matches!(kind, Some(InstallKind::Pkg | InstallKind::UserAgent)) && (env.loaded)();
    let plist = kind.and_then(|k| {
        presence::install_agent_path(k, home, &env.system_plist, env.xdg_config_home.as_deref())
    });
    match restart_plan(kind, loaded, plist) {
        RestartPlan::Refuse("brew") => (2, report(false, false, "brew", kind, BREW_MESSAGE), None),
        RestartPlan::Refuse(_) => (
            2,
            report(
                false,
                false,
                "not_installed",
                kind,
                "Scenery's background agent is not installed. Run `scenery daemon install` first.",
            ),
            None,
        ),
        plan => match (env.act)(&plan) {
            Ok(()) => {
                let running = (env.wait_running)();
                let message = if running {
                    "Scenery restarted."
                } else {
                    "Scenery was restarted but has not answered yet."
                };
                (0, report(true, running, "restarted", kind, message), None)
            }
            Err(e) => (
                1,
                report(
                    false,
                    false,
                    "failed",
                    kind,
                    "Scenery could not be restarted.",
                ),
                Some(format!("{e:#}")),
            ),
        },
    }
}

/// Prints the result (JSON, or text) and returns the exit code.
pub(crate) fn run(json: bool) -> Result<i32> {
    let home = dirs::home_dir();
    let socket = scenery_core::state::AppState::resolve_root_dir()
        .ok()
        .map(|r| scenery_core::state::socket_path_in(&r));
    let loaded = crate::install::agent_loaded;
    let act = crate::install::restart_agent;
    let wait = || match &socket {
        Some(s) => crate::install::wait_for_socket(s.as_str(), Duration::from_secs(10)),
        None => false,
    };
    let env = RestartEnv {
        euid: crate::inventory::real_euid(),
        home,
        system_plist: Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH).to_path_buf(),
        xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        loaded: &loaded,
        act: &act,
        wait_running: &wait,
    };
    let (code, report, detail) = decide(&env);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if code == 0 {
        println!("Scenery daemon restarted.");
    } else {
        eprintln!("{}", report.message);
        if let Some(d) = detail {
            eprintln!("{d}");
        }
    }
    Ok(code)
}

#[cfg(test)]
#[path = "daemon_restart_tests.rs"]
mod daemon_restart_tests;
