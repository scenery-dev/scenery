//! The Windows shell of the tray icon: one hidden window that owns the
//! icon, the menu, the dialogs and the notifications, fed by the pure
//! [`Controller`](crate::Controller). It only draws and feeds the
//! controller; every runner call runs on the worker thread.
//!
//! Nothing here wakes on a timer: the message loop waits on window
//! messages and the per-user change event only.

mod dialogs;
mod tray;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use crate::model::DaemonSeen;
use crate::runner::{ActionResult, Runner, RUNNER_EXE_NAME};

/// What the supervisor knows about the daemon and how it restarts it.
/// Called from the worker thread (`restart`) and the UI thread (`seen`).
pub trait DaemonControl: Send + Sync {
    fn seen(&self) -> DaemonSeen;
    fn restart(&self) -> ActionResult;
}

/// The stand-in until the supervisor exists: it does not run the daemon
/// itself (`NotSupervised`, so the tray trusts `status`) and restarts it
/// with `scenery daemon restart`.
pub struct RunnerRestart {
    runner: Runner,
}

impl RunnerRestart {
    pub fn new(runner: Runner) -> RunnerRestart {
        RunnerRestart { runner }
    }
}

impl DaemonControl for RunnerRestart {
    fn seen(&self) -> DaemonSeen {
        DaemonSeen::NotSupervised
    }

    fn restart(&self) -> ActionResult {
        self.runner.restart()
    }
}

/// The runner the tray uses: `scenery.exe` beside `scenery-agent.exe`.
/// Debug builds take `SCENERY_AGENT_RUNNER=<path>` instead when it is set
/// (the fake runner for hand checks); release builds never read it.
/// A runner that is not there is not an error here: every call then fails
/// and the tray says it could not read the status.
pub fn runner_path() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SCENERY_AGENT_RUNNER") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    match std::env::current_exe() {
        Ok(me) => match me.parent() {
            Some(dir) => dir.join(RUNNER_EXE_NAME),
            None => PathBuf::from(RUNNER_EXE_NAME),
        },
        Err(_) => PathBuf::from(RUNNER_EXE_NAME),
    }
}

/// Runs the tray until the window is closed (log off). Returns the process
/// exit code: 0, also when another `scenery-agent.exe` of this user is
/// already running (this one exits at once); 1 when the window could not
/// be made.
pub fn run(daemon: Box<dyn DaemonControl>) -> i32 {
    let Some(_instance) = tray::SingleInstance::claim() else {
        return 0;
    };
    let daemon: Arc<dyn DaemonControl> = Arc::from(daemon);
    tray::run(Runner::at(runner_path()), daemon)
}
