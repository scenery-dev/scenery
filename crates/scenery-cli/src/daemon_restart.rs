//! `scenery daemon restart [--json]`: restart the background agent in place,
//! and say what happened in one JSON object for the Mac app and the Windows
//! tray.
//!
//! ```json
//! {"schema": 1, "command": "restart", "restarted": true, "running": true,
//!  "reason": "restarted|brew|not_installed|failed",
//!  "install_kind": "pkg|brew|user_agent|null", "message": "..."}
//! ```
//!
//! Consumers act on the exit code and show `message`; `reason` is detail.
//! `message` uses fixed plain words, never the raw text of an OS error.
//!
//! macOS and Linux restart the installed agent: exit 0 restarted, 1 failed,
//! 2 refused (Homebrew runs it, nothing is installed, or run as root). When
//! the restart worked but the daemon has not answered within 10 seconds, it
//! is still `restarted` with `running: false` and exit 0 (the service
//! manager keeps trying).
//!
//! Windows has no agent yet: restart asks the daemon serving this user's
//! pipe to stop (only a verified `scenery.exe` of this user; nothing else is
//! ever stopped or named by pid), then starts a hidden `daemon run` itself,
//! also when none was running, and waits for it to answer. Exit 0 when the
//! new daemon answers; 1 when the old one could not be stopped (nothing is
//! started), the new one could not be started, stopped again or did not
//! answer within 10 seconds (`restarted: true, running: false`); 2 refused
//! (SYSTEM, session 0 or an administrator window without the opt-in).
//! `install_kind` is always null there.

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

/// Restart refused when run as SYSTEM (Windows).
pub(crate) const RESTART_AS_SYSTEM: &str =
    "Run this as the user whose Scenery you want to restart, not as SYSTEM.";
/// The pipe is served by a program that is not this user's Scenery.
pub(crate) const STOP_OTHER_PROGRAM: &str =
    "Another program is using Scenery's connection; Scenery was not restarted.";
/// The pipe belongs to another account.
pub(crate) const STOP_OTHER_ACCOUNT: &str =
    "Another account on this computer is using Scenery's connection; Scenery was not restarted.";
/// The data folder (and so the pipe name) could not be found.
pub(crate) const STOP_NO_DATA_FOLDER: &str = "Scenery's data folder could not be found.";
/// The pipe is busy and nothing answered; its server cannot be named.
pub(crate) const STOP_BUSY: &str = "Scenery's connection is busy and did not answer; Scenery was not restarted. Try again in a moment.";
/// The pipe could not be opened for another reason.
pub(crate) const STOP_UNREACHABLE: &str =
    "Scenery's connection could not be opened; Scenery was not restarted.";
/// Added to the success message when the daemon could not leave the
/// caller's job, so it may end when the caller does.
pub(crate) const IN_CALLER_JOB: &str = "Scenery may stop when this window closes.";

/// The message for a verified `scenery.exe` of this user (`pid`) that did
/// not take the stop request or did not exit after it.
pub(crate) fn not_responding_message(pid: u32) -> String {
    format!(
        "Scenery could not be stopped, so it was not restarted. Scenery did not respond. \
         End scenery.exe (PID {pid}) on the Details tab of Task Manager, then try again."
    )
}

/// What stopping the running daemon did (Windows). Only a process verified
/// as this user's `scenery.exe` is ever named by pid.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopOutcome {
    /// No daemon serves this user's pipe.
    NotRunning,
    /// It was asked to stop and has exited (or was already gone).
    Stopped,
    /// The pipe is served by a program that is not this user's Scenery.
    OtherProgram,
    /// The pipe belongs to another account.
    OtherAccount,
    /// The data folder could not be found.
    NoDataFolder,
    /// The pipe is busy and nothing answered.
    Busy,
    /// The pipe could not be opened for another reason.
    Unreachable,
    /// This user's verified `scenery.exe` did not ack or did not exit.
    NotResponding(u32),
}

/// How the started daemon came up (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartOutcome {
    /// Started outside the caller's job.
    Detached,
    /// The caller's job refused breakaway: started inside it.
    InCallerJob,
}

/// What the wait for the new daemon saw (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    /// The started daemon (or, if it lost the race, another verified
    /// Scenery of this user) answers on the pipe.
    Answering,
    /// Nothing answered within 10 seconds.
    NotAnswering,
    /// The started daemon exited and no Scenery answers.
    Exited,
}

/// Everything a Windows restart needs from the machine, injected for tests.
/// With no supervisor, `start` runs even when nothing was running.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct WindowsRestartEnv<'a> {
    pub is_system: bool,
    /// Why a daemon may not run in this context (session 0 or an elevated
    /// token without the opt-in); checked before anything is stopped.
    pub context_refusal: Option<&'static str>,
    pub stop_running: &'a dyn Fn() -> StopOutcome,
    pub start: &'a dyn Fn() -> Result<StartOutcome>,
    pub wait_running: &'a dyn Fn() -> WaitOutcome,
    /// The daemon's log folder, named when it does not come up.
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
    let failed = |message: String| (1, report(false, false, "failed", message), None);
    if env.is_system {
        return (
            2,
            report(false, false, "failed", RESTART_AS_SYSTEM.into()),
            None,
        );
    }
    if let Some(refusal) = env.context_refusal {
        return (2, report(false, false, "failed", refusal.into()), None);
    }
    match (env.stop_running)() {
        StopOutcome::NotRunning | StopOutcome::Stopped => {}
        StopOutcome::OtherProgram => return failed(STOP_OTHER_PROGRAM.into()),
        StopOutcome::OtherAccount => return failed(STOP_OTHER_ACCOUNT.into()),
        StopOutcome::NoDataFolder => return failed(STOP_NO_DATA_FOLDER.into()),
        StopOutcome::Busy => return failed(STOP_BUSY.into()),
        StopOutcome::Unreachable => return failed(STOP_UNREACHABLE.into()),
        StopOutcome::NotResponding(pid) => return failed(not_responding_message(pid)),
    }
    let started = match (env.start)() {
        Ok(s) => s,
        Err(e) => {
            return (
                1,
                report(
                    false,
                    false,
                    "failed",
                    "Scenery could not be started.".into(),
                ),
                Some(format!("{e:#}")),
            )
        }
    };
    let log_sentence = || match &env.log_dir {
        Some(dir) => format!(" Its log is in {dir}."),
        None => String::new(),
    };
    match (env.wait_running)() {
        WaitOutcome::Answering => {
            let mut message = "Scenery restarted.".to_string();
            if started == StartOutcome::InCallerJob {
                message.push(' ');
                message.push_str(IN_CALLER_JOB);
            }
            (0, report(true, true, "restarted", message), None)
        }
        // No supervisor brings it back on Windows, so both are failures.
        WaitOutcome::NotAnswering => (
            1,
            report(
                true,
                false,
                "restarted",
                format!(
                    "Scenery was restarted but has not answered yet.{}",
                    log_sentence()
                ),
            ),
            None,
        ),
        WaitOutcome::Exited => (
            1,
            report(
                true,
                false,
                "restarted",
                format!("Scenery started but stopped again.{}", log_sentence()),
            ),
            None,
        ),
    }
}

/// Prints the result (JSON, or text) and returns the exit code.
#[cfg(windows)]
pub(crate) fn run(json: bool) -> Result<i32> {
    win::run(json)
}

/// Prints the result (JSON, or text) and returns the exit code.
#[cfg(not(windows))]
pub(crate) fn run(json: bool) -> Result<i32> {
    let home = scenery_core::home::home_dir();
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

    use super::{decide_windows, StartOutcome, StopOutcome, WaitOutcome, WindowsRestartEnv};
    use anyhow::{Context, Result};
    use scenery_daemon::process_probe::{
        wait_for_exit, PipeStopKiller, ProcessInspector, ProcessKiller, SystemProcessOps,
    };
    use scenery_daemon::stop_request::StopRequest;
    use scenery_ipc::{blocking, Endpoint};
    use std::cell::{Cell, RefCell};
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const ERROR_ACCESS_DENIED: i32 = 5;

    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
    const KILL_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
    const RACE_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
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
            None => StopOutcome::NoDataFolder,
        };
        let start = || {
            let (child, outcome) = spawn_daemon(root.as_ref().map(|r| r.as_std_path().into()))?;
            *started.borrow_mut() = Some(child);
            Ok(outcome)
        };
        let wait = || {
            let Some(endpoint) = &endpoint else {
                return WaitOutcome::NotAnswering;
            };
            let (outcome, pid) = wait_answering(endpoint, &started);
            answered_by.set(pid);
            outcome
        };
        let env = WindowsRestartEnv {
            is_system: scenery_core::platform::is_system_account(),
            context_refusal: scenery_core::platform::service_context_refusal(),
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
            if report.message.ends_with(super::IN_CALLER_JOB) {
                println!("{}", super::IN_CALLER_JOB);
            }
        } else {
            eprintln!("{}", report.message);
            if let Some(d) = detail {
                eprintln!("{d}");
            }
        }
        Ok(code)
    }

    /// Asks whoever serves this user's pipe to stop, after checking it is
    /// this user's `scenery.exe`. Only a daemon that acked the stop and
    /// still runs after 10 s is ended, through the handle pinned while it was
    /// the verified server (`PipeStopKiller`). Nothing else is ever ended,
    /// and nothing not verified as Scenery is named by pid.
    fn stop_running(endpoint: &Endpoint) -> StopOutcome {
        let pid = match StopRequest::connect(endpoint, CONNECT_TIMEOUT) {
            Ok(request) => request.server_pid(),
            Err(e) => return classify_connect_error(&e),
        };
        let Some(pid) = pid else {
            return StopOutcome::Unreachable;
        };
        let ops = SystemProcessOps;
        match ops.same_uid_alive(pid) {
            // Gone already (a restart racing this one stopped it).
            None => return StopOutcome::Stopped,
            Some(false) => return StopOutcome::OtherAccount,
            Some(true) => {}
        }
        if !ops.is_daemon_run(pid) {
            return StopOutcome::OtherProgram;
        }
        let killer = PipeStopKiller::new(endpoint.clone());
        if let Err(e) = killer.terminate(pid) {
            tracing::warn!(pid, error = %e, "restart: the daemon did not take the stop request");
            // A daemon that never acks is never force-closed. But one that a
            // racing restart already stopped is not a failure.
            if e.kind() != io::ErrorKind::TimedOut && wait_for_exit(pid, RACE_EXIT_TIMEOUT) {
                return StopOutcome::Stopped;
            }
            return StopOutcome::NotResponding(pid);
        }
        if wait_for_exit(pid, EXIT_TIMEOUT) {
            return StopOutcome::Stopped;
        }
        if ops.same_uid_alive(pid) == Some(true) && ops.is_daemon_run(pid) {
            match killer.kill(pid) {
                Ok(()) if wait_for_exit(pid, KILL_EXIT_TIMEOUT) => return StopOutcome::Stopped,
                Ok(()) => {}
                Err(e) => tracing::warn!(pid, error = %e, "restart: could not end the daemon"),
            }
        }
        StopOutcome::NotResponding(pid)
    }

    /// The pipe could not be opened: why, in the outcome's terms.
    fn classify_connect_error(e: &io::Error) -> StopOutcome {
        match e.kind() {
            io::ErrorKind::NotFound => StopOutcome::NotRunning,
            // The owner check: the pipe belongs to another account.
            io::ErrorKind::PermissionDenied => StopOutcome::OtherAccount,
            io::ErrorKind::TimedOut => StopOutcome::Busy,
            _ => {
                tracing::warn!(error = %e, "restart: the daemon pipe could not be opened");
                StopOutcome::Unreachable
            }
        }
    }

    /// Starts `scenery.exe daemon run --foreground` (this same executable)
    /// as a hidden background process of this user that outlives this one:
    /// no console window, its own process group, out of the caller's job
    /// when the job allows it, no std handle of ours, working from the data
    /// folder (or the executable's folder) so it pins no folder of the
    /// caller's. Not waited for.
    fn spawn_daemon(data_root: Option<PathBuf>) -> Result<(Child, StartOutcome)> {
        let exe = std::env::current_exe().context("could not find the Scenery executable")?;
        let cwd = data_root
            .filter(|r| r.is_dir())
            .or_else(|| exe.parent().map(PathBuf::from));
        stop_inheriting_std_handles();
        let spawn = |flags: u32| {
            let mut cmd = Command::new(&exe);
            cmd.args(["daemon", "run", "--foreground"])
                // A pair code is for one sign-in call only. `SCENERY_TOKEN`
                // stays: the daemon reads it by design (PAT sign-in at start).
                .env_remove(crate::pair::PAIR_CODE_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags);
            if let Some(dir) = &cwd {
                cmd.current_dir(dir);
            }
            cmd.spawn()
        };
        let base = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        match spawn(base | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(child) => Ok((child, StartOutcome::Detached)),
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                tracing::warn!(
                    "restart: the caller's job does not allow breakaway; the daemon starts \
                     inside it and may stop when the caller exits"
                );
                let child = spawn(base).context("could not start the Scenery daemon")?;
                Ok((child, StartOutcome::InCallerJob))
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
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
                tracing::warn!(
                    error = %io::Error::last_os_error(),
                    "restart: could not stop a std handle from being inherited"
                );
            }
        }
    }

    /// Up to 10 s for the started daemon to answer on the pipe, proven by
    /// pid: its own pid, or, once it has exited (it lost the start to
    /// another starter), a verified `scenery.exe` of this user. Returns the
    /// outcome and the pid that answered.
    fn wait_answering(
        endpoint: &Endpoint,
        started: &RefCell<Option<Child>>,
    ) -> (WaitOutcome, Option<u32>) {
        let child_pid = started.borrow().as_ref().map(Child::id);
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            let exited = started
                .borrow_mut()
                .as_mut()
                .is_some_and(|c| c.try_wait().ok().flatten().is_some());
            let server = blocking::Stream::connect(endpoint, Duration::from_millis(500))
                .ok()
                .and_then(|s| s.server_pid());
            if let Some(pid) = server {
                if Some(pid) == child_pid {
                    return (WaitOutcome::Answering, Some(pid));
                }
                let ops = SystemProcessOps;
                if exited && ops.same_uid_alive(pid) == Some(true) && ops.is_daemon_run(pid) {
                    return (WaitOutcome::Answering, Some(pid));
                }
            }
            if exited {
                // Gave the pipe one look after the exit above; nothing ours.
                return (WaitOutcome::Exited, None);
            }
            if Instant::now() >= deadline {
                return (WaitOutcome::NotAnswering, None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
#[path = "daemon_restart_tests.rs"]
mod daemon_restart_tests;
