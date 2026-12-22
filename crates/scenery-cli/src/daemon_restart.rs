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

use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;

use crate::install::presence::{self, InstallKind};

#[cfg(target_os = "macos")]
pub(crate) const BREW_MESSAGE: &str =
    "Homebrew runs Scenery on this Mac. Restart it with: brew services restart scenery";
#[cfg(not(target_os = "macos"))]
// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const BREW_MESSAGE: &str =
    "Homebrew runs Scenery on this computer. Restart it with: brew services restart scenery";

/// What a restart does. The plan is pure so tests need no `launchctl`.
// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RestartPlan {
    /// Do nothing; the reason is `"brew"` or `"not_installed"`.
    Refuse(&'static str),
    /// The job is loaded: `kickstart -k` it.
    Kickstart,
    /// The job is not loaded: `bootstrap` this plist, then kick it.
    BootstrapThenKickstart(PathBuf),
}

// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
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

// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
fn kind_name(k: InstallKind) -> &'static str {
    match k {
        InstallKind::Pkg => "pkg",
        InstallKind::Brew => "brew",
        InstallKind::UserAgent => "user_agent",
    }
}

/// Everything the command needs from the machine, injected for tests.
// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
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
// Windows restarts with `decide_windows`: the agent-based plan is Unix only.
#[cfg_attr(windows, allow(dead_code))]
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

/// What stopping the running daemon did (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopOutcome {
    /// No daemon serves this user's pipe.
    NotRunning,
    /// It was asked to stop and has exited.
    Stopped,
    /// It could not be stopped. The text is fixed plain words (never an OS
    /// error) saying what the user can do; it is added to the message.
    StopFailed(String),
}

/// Everything a Windows restart needs from the machine, injected for tests.
/// With no supervisor, `start` runs even when nothing was running.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct WindowsRestartEnv<'a> {
    pub is_system: bool,
    /// Why a daemon may not run in this context (session 0 without the
    /// opt-in); checked before anything is stopped.
    pub session_refusal: Option<&'static str>,
    pub stop_running: &'a dyn Fn() -> StopOutcome,
    pub start: &'a dyn Fn() -> Result<()>,
    pub wait_running: &'a dyn Fn() -> bool,
    /// The daemon's log folder, named when it does not answer.
    pub log_dir: Option<String>,
}

/// The Windows twin of [`decide`]: `(exit code, report, detail)`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn decide_windows(env: &WindowsRestartEnv) -> (i32, RestartReport, Option<String>) {
    let report = |restarted, running, reason, message: String| RestartReport {
        schema: 1,
        command: "restart",
        restarted,
        running,
        reason,
        install_kind: None,
        message,
    };
    if env.is_system {
        return (
            2,
            report(
                false,
                false,
                "failed",
                "Run this as the user whose Scenery you want to restart, not as SYSTEM.".into(),
            ),
            None,
        );
    }
    if let Some(refusal) = env.session_refusal {
        return (2, report(false, false, "failed", refusal.into()), None);
    }
    if let StopOutcome::StopFailed(advice) = (env.stop_running)() {
        return (
            1,
            report(
                false,
                false,
                "failed",
                format!("Scenery could not be stopped, so it was not restarted. {advice}"),
            ),
            None,
        );
    }
    if let Err(e) = (env.start)() {
        return (
            1,
            report(
                false,
                false,
                "failed",
                "Scenery could not be started.".into(),
            ),
            Some(format!("{e:#}")),
        );
    }
    if (env.wait_running)() {
        return (
            0,
            report(true, true, "restarted", "Scenery restarted.".into()),
            None,
        );
    }
    // No supervisor brings it back on Windows, so this is a failure.
    let mut message = "Scenery was restarted but has not answered yet.".to_string();
    if let Some(dir) = &env.log_dir {
        message.push_str(&format!(" Its log is in {dir}."));
    }
    (1, report(true, false, "restarted", message), None)
}

/// Prints the result (JSON, or text) and returns the exit code.
#[cfg(windows)]
pub(crate) fn run(json: bool) -> Result<i32> {
    win::run(json)
}

/// Prints the result (JSON, or text) and returns the exit code.
#[cfg(not(windows))]
pub(crate) fn run(json: bool) -> Result<i32> {
    let home = dirs::home_dir();
    let socket = scenery_core::state::AppState::resolve_root_dir()
        .ok()
        .map(|r| scenery_core::state::socket_path_in(&r));
    let loaded = crate::install::agent_loaded;
    let act = crate::install::restart_agent;
    let wait = || match &socket {
        Some(s) => crate::install::wait_for_socket(s.as_str(), std::time::Duration::from_secs(10)),
        None => false,
    };
    let env = RestartEnv {
        euid: crate::inventory::real_euid(),
        home,
        system_plist: std::path::Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH).to_path_buf(),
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

#[cfg(windows)]
mod win {
    //! The real Windows environment for [`super::decide_windows`].

    use super::{decide_windows, StopOutcome, WindowsRestartEnv};
    use anyhow::{Context, Result};
    use scenery_daemon::process_probe::{
        wait_for_exit, PipeStopKiller, ProcessInspector, ProcessKiller, SystemProcessOps,
    };
    use scenery_daemon::stop_request::StopRequest;
    use scenery_ipc::{blocking, Endpoint};
    use std::cell::{Cell, RefCell};
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const ERROR_ACCESS_DENIED: i32 = 5;

    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
    const KILL_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
    const START_TIMEOUT: Duration = Duration::from_secs(10);

    pub(super) fn run(json: bool) -> Result<i32> {
        let root = scenery_core::state::AppState::resolve_root_dir().ok();
        let endpoint = root
            .as_deref()
            .and_then(|r| scenery_core::state::endpoint_in(r).ok());
        let log_dir = root.as_ref().map(|r| r.join("logs").to_string());
        let started: RefCell<Option<Child>> = RefCell::new(None);
        let answered_by = Cell::new(None::<u32>);

        let stop = || match &endpoint {
            Some(e) => stop_running(e),
            None => StopOutcome::StopFailed(advice(None)),
        };
        let start = || {
            let child = spawn_daemon()?;
            *started.borrow_mut() = Some(child);
            Ok(())
        };
        let wait = || {
            let Some(endpoint) = &endpoint else {
                return false;
            };
            let pid = wait_answering(endpoint, &started);
            answered_by.set(pid);
            pid.is_some()
        };
        let env = WindowsRestartEnv {
            is_system: scenery_core::platform::is_system_account(),
            session_refusal: scenery_core::platform::service_context_refusal(),
            stop_running: &stop,
            start: &start,
            wait_running: &wait,
            log_dir,
        };
        let (code, report, detail) = decide_windows(&env);
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else if code == 0 {
            match answered_by.get() {
                Some(pid) => println!(
                    "Scenery {} restarted (pid {pid}).",
                    env!("CARGO_PKG_VERSION")
                ),
                None => println!("Scenery daemon restarted."),
            }
        } else {
            eprintln!("{}", report.message);
            if let Some(d) = detail {
                eprintln!("{d}");
            }
        }
        Ok(code)
    }

    /// What to tell the user when the running daemon cannot be stopped.
    /// Nothing is ever ended by pid, by name or with `taskkill`.
    fn advice(pid: Option<u32>) -> String {
        match pid {
            Some(pid) => format!(
                "Scenery did not respond. End scenery.exe (PID {pid}) on the Details tab \
                 of Task Manager, then try again."
            ),
            None => "Scenery did not respond. End scenery.exe on the Details tab of Task \
                     Manager, then try again."
                .to_string(),
        }
    }

    /// Asks whoever serves this user's pipe to stop. Only a daemon that
    /// acked the stop and still runs after 10 s is ended, through the handle
    /// pinned while it was the verified server (`PipeStopKiller`).
    fn stop_running(endpoint: &Endpoint) -> StopOutcome {
        let pid = match StopRequest::connect(endpoint, CONNECT_TIMEOUT) {
            Ok(request) => request.server_pid(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return StopOutcome::NotRunning,
            Err(e) => {
                tracing::warn!(error = %e, "restart: the daemon pipe could not be reached");
                return StopOutcome::StopFailed(advice(None));
            }
        };
        let Some(pid) = pid else {
            return StopOutcome::StopFailed(advice(None));
        };
        let killer = PipeStopKiller::new(endpoint.clone());
        if let Err(e) = killer.terminate(pid) {
            tracing::warn!(pid, error = %e, "restart: the daemon did not take the stop request");
            return StopOutcome::StopFailed(advice(Some(pid)));
        }
        if wait_for_exit(pid, EXIT_TIMEOUT) {
            return StopOutcome::Stopped;
        }
        let ops = SystemProcessOps;
        if ops.same_uid_alive(pid) == Some(true) && ops.is_daemon_run(pid) {
            match killer.kill(pid) {
                Ok(()) if wait_for_exit(pid, KILL_EXIT_TIMEOUT) => return StopOutcome::Stopped,
                Ok(()) => {}
                Err(e) => tracing::warn!(pid, error = %e, "restart: could not end the daemon"),
            }
        }
        StopOutcome::StopFailed(advice(Some(pid)))
    }

    /// Starts `scenery.exe daemon run --foreground` (this same executable)
    /// as a hidden background process of this user that outlives this one:
    /// no console window, its own process group, out of the caller's job
    /// when the job allows it, no std handle of ours. Not waited for.
    fn spawn_daemon() -> Result<Child> {
        let exe = std::env::current_exe().context("could not find the Scenery executable")?;
        stop_inheriting_std_handles();
        let spawn = |flags: u32| {
            Command::new(&exe)
                .args(["daemon", "run", "--foreground"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        let base = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        match spawn(base | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(child) => Ok(child),
            // A job that does not allow breakaway: start it inside the job.
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                spawn(base).context("could not start the Scenery daemon")
            }
            Err(e) => Err(e).context("could not start the Scenery daemon"),
        }
    }

    /// Our std handles may be inheritable (a caller's pipes, inherited from
    /// the tray). The daemon must not hold them: the caller would wait for
    /// the end of its output until the daemon exits. This process starts no
    /// other child after this.
    fn stop_inheriting_std_handles() {
        use windows_sys::Win32::Foundation::{
            SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: GetStdHandle has no preconditions; the handle is
            // borrowed from the process parameters and not closed here.
            let handle = unsafe { GetStdHandle(which) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                continue;
            }
            // SAFETY: `handle` is a valid handle of this process; only its
            // inherit flag is cleared. A failure leaves it as it was.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }

    /// Up to 10 s for a daemon to answer on the pipe; the pid of the one
    /// that does. Stops early when the started daemon has exited.
    fn wait_answering(endpoint: &Endpoint, started: &RefCell<Option<Child>>) -> Option<u32> {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Ok(stream) = blocking::Stream::connect(endpoint, Duration::from_millis(500)) {
                if let Some(pid) = stream.server_pid() {
                    return Some(pid);
                }
            }
            let exited = started
                .borrow_mut()
                .as_mut()
                .is_some_and(|c| c.try_wait().ok().flatten().is_some());
            if exited || Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
#[path = "daemon_restart_tests.rs"]
mod daemon_restart_tests;
