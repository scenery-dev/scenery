//! The tray's only way to reach the runner: it starts the installed
//! `scenery` executable with a timeout and reads what it prints.
//!
//! Every function here blocks until the child exits or its timeout passes,
//! so none of them may be called on the UI thread; the supervisor calls
//! them from its worker thread. Nothing here runs while the tray is idle:
//! the short wait loop exists only while a child is running.
//!
//! The pair code is a secret. It goes only into the child's environment as
//! `SCN_PAIR_CODE`, never into the argument list, an error, a `RunOutput`
//! or any `Debug` output, and this module logs nothing.

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crate::child::PAIR_CODE_ENV;
pub use crate::child::{run, run_scoped, RunOutput, Scope};
use crate::model::Status;
use crate::support::Doctor;

/// The runner's file name next to `scenery-agent`.
#[cfg(windows)]
pub const RUNNER_EXE_NAME: &str = "scenery.exe";
#[cfg(not(windows))]
pub const RUNNER_EXE_NAME: &str = "scenery";

const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const DOCTOR_TIMEOUT: Duration = Duration::from_secs(60);
/// Just over the 5 minutes `auth login` itself waits for the browser, so
/// the runner, not the tray, decides when a sign-in failed.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(310);
/// Pairing opens no browser; it gets the same timeout as sign-in.
const PAIR_TIMEOUT: Duration = Duration::from_secs(310);
const SIGN_OUT_TIMEOUT: Duration = Duration::from_secs(30);
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

const ERROR_PREFIX: &str = "scenery: error:";

/// The outcome of an action the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionResult {
    /// The runner exited with code 0 in time.
    pub ok: bool,
    /// On failure: for a `--json` action (`sign_out`, `restart`) the
    /// `message` of the JSON report on stdout; else, and for `sign_in` and
    /// `pair`, the runner's last `scenery: error:` stderr line without that
    /// prefix; `None` when there is neither. Always `None` on success.
    pub message: Option<String>,
    /// The tray ended the call at its timeout.
    pub timed_out: bool,
}

impl ActionResult {
    fn from_output(out: &RunOutput, report: Report) -> ActionResult {
        let timed_out = out.timed_out;
        let ok = !timed_out && out.code == Some(0);
        if ok {
            return ActionResult {
                ok,
                message: None,
                timed_out,
            };
        }
        let from_json = match report {
            Report::Json => json_message(&out.stdout),
            Report::Stderr => None,
        };
        let message = match from_json {
            Some(message) => Some(message),
            None => failure_message(&out.stderr),
        };
        ActionResult {
            ok,
            message,
            timed_out,
        }
    }

    /// The failure of a call that could not run at all.
    pub fn not_started() -> ActionResult {
        ActionResult {
            ok: false,
            message: None,
            timed_out: false,
        }
    }
}

/// Where an action's failure words come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Report {
    /// Only the stderr `scenery: error:` line (`auth login`, `auth pair`).
    Stderr,
    /// A `--json` command: its stdout report's `message` first, then the
    /// stderr line (an error that escaped before the report was printed).
    Json,
}

/// The non-empty string `message` of a JSON object on stdout.
fn json_message(stdout: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(stdout).ok()?;
    let message = value.as_object()?.get("message")?.as_str()?.trim();
    if message.is_empty() {
        None
    } else {
        Some(message.to_string())
    }
}

/// The last stderr line that starts with `scenery: error:`, prefix removed.
fn failure_message(stderr: &str) -> Option<String> {
    let mut found: Option<&str> = None;
    for line in stderr.lines() {
        if let Some(rest) = line.strip_prefix(ERROR_PREFIX) {
            let rest = rest.trim();
            if !rest.is_empty() {
                found = Some(rest);
            }
        }
    }
    found.map(str::to_string)
}

/// What a timeout (or the tray dying) may end for a call. `auth login` and
/// `auth pair` open the user's browser, which may become their child: it is
/// the user's, so those calls end the direct child only and run in no job.
/// Every other call ends its whole tree.
pub(crate) fn scope_for(args: &[&str]) -> Scope {
    match args {
        ["auth", "login", ..] | ["auth", "pair", ..] => Scope::ChildOnly,
        _ => Scope::Tree,
    }
}

/// `base` plus `--registry-url <R>` when the registry is known.
fn with_registry<'a>(base: &[&'a str], registry: Option<&'a str>) -> Vec<&'a str> {
    let mut args = base.to_vec();
    if let Some(registry) = registry {
        args.push("--registry-url");
        args.push(registry);
    }
    args
}

/// The installed runner. Every method blocks for up to its timeout; call
/// them from a worker thread, never the UI thread.
pub struct Runner {
    exe: PathBuf,
    env: Vec<(String, String)>,
}

impl fmt::Debug for Runner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runner").field("exe", &self.exe).finish()
    }
}

impl Runner {
    /// The runner next to the current executable (`scenery.exe` beside
    /// `scenery-agent.exe`); `NotFound` when it is not there.
    pub fn beside_current_exe() -> io::Result<Runner> {
        let me = std::env::current_exe()?;
        let exe = match me.parent() {
            Some(dir) => dir.join(RUNNER_EXE_NAME),
            None => return Err(io::Error::from(io::ErrorKind::NotFound)),
        };
        if !exe.is_file() {
            let msg = format!("{} not found", exe.display());
            return Err(io::Error::new(io::ErrorKind::NotFound, msg));
        }
        Ok(Runner::at(exe))
    }

    pub fn at(exe: PathBuf) -> Runner {
        Runner {
            exe,
            env: Vec::new(),
        }
    }

    /// Adds a variable to every call's environment (used to point the fake
    /// runner at its folder). Not for secrets: `SCN_PAIR_CODE` is ignored
    /// here, in any letter case (Windows variable names ignore case), so a
    /// pair code only ever reaches the `pair` call it is for.
    pub fn with_env(mut self, key: &str, value: &str) -> Runner {
        if !key.eq_ignore_ascii_case(PAIR_CODE_ENV) {
            self.env.push((key.to_string(), value.to_string()));
        }
        self
    }

    /// `scenery status --json`, 5 s. `None` when it could not run, timed
    /// out or printed something that is not a status.
    pub fn status(&self) -> Option<Status> {
        self.json(&["status", "--json"], STATUS_TIMEOUT)
    }

    /// `scenery doctor --json`, 60 s. `None` as for `status`.
    pub fn doctor(&self) -> Option<Doctor> {
        self.json(&["doctor", "--json"], DOCTOR_TIMEOUT)
    }

    /// `scenery auth login [--registry-url R]`, 310 s.
    pub fn sign_in(&self, registry: Option<&str>) -> ActionResult {
        let args = with_registry(&["auth", "login"], registry);
        self.action(&args, &[], SIGN_IN_TIMEOUT, Report::Stderr)
    }

    /// `scenery auth pair [--registry-url R]` with the code in
    /// `SCN_PAIR_CODE`, 310 s.
    pub fn pair(&self, registry: Option<&str>, code: &str) -> ActionResult {
        let args = with_registry(&["auth", "pair"], registry);
        self.action(
            &args,
            &[(PAIR_CODE_ENV, code)],
            PAIR_TIMEOUT,
            Report::Stderr,
        )
    }

    /// `scenery auth logout --json [--registry-url R]`, 30 s.
    pub fn sign_out(&self, registry: Option<&str>) -> ActionResult {
        let args = with_registry(&["auth", "logout", "--json"], registry);
        self.action(&args, &[], SIGN_OUT_TIMEOUT, Report::Json)
    }

    /// `scenery daemon restart --json`, 30 s.
    pub fn restart(&self) -> ActionResult {
        self.action(
            &["daemon", "restart", "--json"],
            &[],
            RESTART_TIMEOUT,
            Report::Json,
        )
    }

    fn call(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        timeout: Duration,
    ) -> io::Result<RunOutput> {
        let mut all: Vec<(&str, &str)> = Vec::with_capacity(self.env.len() + env.len());
        for (key, value) in &self.env {
            all.push((key.as_str(), value.as_str()));
        }
        all.extend_from_slice(env);
        run_scoped(&self.exe, args, &all, timeout, scope_for(args))
    }

    /// The exit code is not checked: only output that parses counts.
    fn json<T: DeserializeOwned>(&self, args: &[&str], timeout: Duration) -> Option<T> {
        let out = self.call(args, &[], timeout).ok()?;
        if out.timed_out {
            return None;
        }
        serde_json::from_str(&out.stdout).ok()
    }

    fn action(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        timeout: Duration,
        report: Report,
    ) -> ActionResult {
        match self.call(args, env, timeout) {
            Ok(out) => ActionResult::from_output(&out, report),
            Err(_) => ActionResult::not_started(),
        }
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
