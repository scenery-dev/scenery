//! The Windows shell of the tray icon: one hidden window that owns the
//! icon, the menu, the dialogs and the notifications, fed by the pure
//! [`Controller`](crate::Controller). It only draws and feeds the
//! controller; every runner call runs on the worker thread.
//!
//! Nothing here wakes on a timer: the message loop waits on window
//! messages and the per-user change event, with a timeout only for the
//! short waits that follow a click.

mod dialogs;
mod tray;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use crate::model::DaemonSeen;
use crate::runner::{ActionResult, Runner, RUNNER_EXE_NAME};

/// Wakes the tray: callable from any thread, any number of times; it only
/// posts a message to the tray's window.
pub type Waker = Box<dyn Fn() + Send + Sync>;

/// What the supervisor knows about the daemon and how it restarts it.
/// Called from the worker thread (`restart`) and the UI thread (`seen`,
/// `set_waker`).
///
/// The tray reads `seen()` at start, after every runner result, on every
/// change event and whenever the waker is called. The waker is what makes a
/// daemon that starts or exits show at once, with no timer: the supervisor
/// calls it every time the daemon starts or exits (or `seen()` changes for
/// another reason); the tray then reads `seen()` on its UI thread and reads
/// the status again.
pub trait DaemonControl: Send + Sync {
    fn seen(&self) -> DaemonSeen;
    fn restart(&self) -> ActionResult;
    /// Called once by the tray, before its first `seen()`.
    fn set_waker(&self, wake: Waker);
}

/// The stand-in until the supervisor exists: it does not run the daemon
/// itself (`NotSupervised`, so the tray trusts `status`) and restarts it
/// with `scenery daemon restart`. With nothing to watch it never calls the
/// waker; a daemon that died is seen when the menu opens (the menu waits
/// for a fresh status) or at the next status read.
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

    fn set_waker(&self, wake: Waker) {
        // `seen()` never changes: nothing to wake the tray for.
        drop(wake);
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
