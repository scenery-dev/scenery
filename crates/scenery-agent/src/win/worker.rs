//! The one thread that runs runner calls. The UI thread sends it jobs and
//! it posts every result back, one result for every job, so the controller
//! is never left busy: a call that times out or fails to start still
//! answers (as a failure). A call that panics answers too in debug builds
//! and tests only: release builds abort on panic (`panic = "abort"`), which
//! ends the tray.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use crate::model::{Action, Status};
use crate::runner::{ActionResult, Runner};
use crate::support::Doctor;

use super::DaemonControl;

/// What the worker is asked to do. No `Debug`: `Pair` holds the code.
pub(crate) enum Job {
    Status,
    Doctor,
    SignIn {
        registry: Option<String>,
    },
    SignOut {
        registry: Option<String>,
    },
    Restart,
    Pair {
        registry: Option<String>,
        code: String,
    },
}

/// One answer per job.
pub(crate) enum Done {
    Status(Option<Status>),
    Doctor(Option<Doctor>),
    Action {
        action: Action,
        result: ActionResult,
    },
}

/// The UI thread's end: send jobs, take results.
pub(crate) struct Worker {
    jobs: Sender<Job>,
    done: Receiver<Done>,
}

impl Worker {
    /// Starts the thread. `wake` is called after each result is queued; it
    /// posts a message to the tray window.
    pub(crate) fn start(
        runner: Runner,
        daemon: Arc<dyn DaemonControl>,
        wake: Box<dyn Fn() + Send>,
    ) -> std::io::Result<Worker> {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel::<Done>();
        thread::Builder::new()
            .name("scenery-agent-worker".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                for job in job_rx {
                    let result = answer(&runner, daemon.as_ref(), job);
                    if done_tx.send(result).is_err() {
                        return;
                    }
                    wake();
                }
            })?;
        Ok(Worker { jobs, done })
    }

    /// Queues a job. When the thread is gone the job's failure answer is
    /// returned instead, for the caller to feed back at once.
    pub(crate) fn send(&self, job: Job) -> Option<Done> {
        match self.jobs.send(job) {
            Ok(()) => None,
            Err(mpsc::SendError(job)) => Some(failed(&job)),
        }
    }

    /// The next result, if one is waiting.
    pub(crate) fn try_take(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }
}

/// `catch_unwind` only helps where panics unwind (debug builds, tests); a
/// release build has aborted before it returns.
fn answer(runner: &Runner, daemon: &dyn DaemonControl, job: Job) -> Done {
    let fallback = failed(&job);
    match catch_unwind(AssertUnwindSafe(|| run_job(runner, daemon, job))) {
        Ok(done) => done,
        Err(_) => fallback,
    }
}

fn run_job(runner: &Runner, daemon: &dyn DaemonControl, job: Job) -> Done {
    match job {
        Job::Status => Done::Status(runner.status()),
        Job::Doctor => Done::Doctor(runner.doctor()),
        Job::SignIn { registry } => Done::Action {
            action: Action::SignIn,
            result: runner.sign_in(registry.as_deref()),
        },
        Job::SignOut { registry } => Done::Action {
            action: Action::SignOut,
            result: runner.sign_out(registry.as_deref()),
        },
        Job::Restart => Done::Action {
            action: Action::Restart,
            result: daemon.restart(),
        },
        Job::Pair { registry, code } => Done::Action {
            action: Action::PairAgain,
            result: runner.pair(registry.as_deref(), &code),
        },
    }
}

/// The answer a job gets when it could not run at all.
pub(crate) fn failed(job: &Job) -> Done {
    let action = match job {
        Job::Status => return Done::Status(None),
        Job::Doctor => return Done::Doctor(None),
        Job::SignIn { .. } => Action::SignIn,
        Job::SignOut { .. } => Action::SignOut,
        Job::Restart => Action::Restart,
        Job::Pair { .. } => Action::PairAgain,
    };
    Done::Action {
        action,
        result: ActionResult::not_started(),
    }
}
