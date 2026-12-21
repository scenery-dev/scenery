//! Starts one child process with a timeout and collects its output. Used
//! only by [`crate::runner`]; blocks, so never call it on the UI thread.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How often a running child is checked for exit.
const POLL: Duration = Duration::from_millis(10);
/// How long to keep reading output after the child is gone. Output stops
/// at once unless a process the child started (a daemon that did not
/// detach) still holds the pipes; then `run` returns what it has.
const DRAIN_GRACE: Duration = Duration::from_millis(500);
pub(crate) const PAIR_CODE_ENV: &str = "SCN_PAIR_CODE";
/// `CREATE_NO_WINDOW`: the console child gets no console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What one runner call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit code; `None` when the call timed out or a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// The timeout passed and the child was killed.
    pub timed_out: bool,
}

/// Runs `exe` with `args` and `env` added to this process's environment,
/// stdin closed and, on Windows, no console window. Blocks until the child
/// exits or `timeout` passes; then the child is killed and reaped and
/// `timed_out` is set. Not for the UI thread.
pub fn run(
    exe: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> io::Result<RunOutput> {
    let mut child = command(exe, args, env).spawn()?;
    let stdout = Collector::start(child.stdout.take());
    let stderr = Collector::start(child.stderr.take());
    let (code, timed_out) = wait_or_kill(&mut child, timeout)?;
    let drain_until = Instant::now() + DRAIN_GRACE;
    Ok(RunOutput {
        code,
        stdout: stdout.finish(drain_until),
        stderr: stderr.finish(drain_until),
        timed_out,
    })
}

fn command(exe: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A pair code reaches only the call it was given to.
        .env_remove(PAIR_CODE_ENV);
    for (key, value) in env {
        cmd.env(key, value);
    }
    hide_console(&mut cmd);
    cmd
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

/// Waits for the child; at the deadline kills and reaps it. Returns the
/// exit code (`None` on timeout) and whether it timed out.
fn wait_or_kill(child: &mut Child, timeout: Duration) -> io::Result<(Option<i32>, bool)> {
    let deadline = Instant::now().checked_add(timeout);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok((status.code(), false)),
            Ok(None) => {}
            Err(e) => {
                kill_and_reap(child);
                return Err(e);
            }
        }
        let now = Instant::now();
        let left = match deadline {
            Some(deadline) => deadline.saturating_duration_since(now),
            None => POLL,
        };
        if left.is_zero() {
            kill_and_reap(child);
            return Ok((None, true));
        }
        thread::sleep(POLL.min(left));
    }
}

fn kill_and_reap(child: &mut Child) {
    // Both fail only when the child already exited and was reaped, which
    // is the outcome wanted.
    let _ = child.kill();
    let _ = child.wait();
}

/// Reads one pipe on its own thread, so a child that fills one pipe while
/// the other is unread never blocks.
struct Collector {
    buf: Arc<Mutex<Vec<u8>>>,
    done: Receiver<()>,
}

impl Collector {
    fn start<R: Read + Send + 'static>(pipe: Option<R>) -> Collector {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let (tx, done) = mpsc::channel();
        let shared = Arc::clone(&buf);
        thread::spawn(move || {
            if let Some(pipe) = pipe {
                read_all(pipe, &shared);
            }
            let _ = tx.send(());
        });
        Collector { buf, done }
    }

    /// The output read so far, after waiting until `until` at most for the
    /// pipe to close.
    fn finish(self, until: Instant) -> String {
        let _ = self
            .done
            .recv_timeout(until.saturating_duration_since(Instant::now()));
        let bytes = match self.buf.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn read_all<R: Read>(mut pipe: R, buf: &Mutex<Vec<u8>>) {
    let mut chunk = [0u8; 8192];
    loop {
        let n = match pipe.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        match buf.lock() {
            Ok(mut guard) => guard.extend_from_slice(&chunk[..n]),
            Err(poisoned) => poisoned.into_inner().extend_from_slice(&chunk[..n]),
        }
    }
}
