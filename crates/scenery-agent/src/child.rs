//! Starts one child process with a timeout and collects its output. Used
//! only by [`crate::runner`]; blocks, so never call it on the UI thread.
//!
//! On Windows a [`Scope::Tree`] call starts suspended, is put in a job
//! object of its own and only then resumed, so everything it starts is in
//! the job too: a timeout ends the whole tree (`TerminateJobObject`), and
//! if the tray itself dies the job's kill-on-close ends it. When the child
//! exits by itself the job lets go first, so whatever it started on
//! purpose (a detached daemon) keeps running.
//!
//! A [`Scope::ChildOnly`] call (sign-in and pairing, which open the
//! user's browser) gets no job at all: a browser it starts is the user's,
//! with the tabs they open, and neither a timeout nor the tray dying may
//! end it. A timeout there ends the direct child only.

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
/// The most kept of each stream. More is read and dropped, so a child (or
/// a grandchild holding the pipe) that writes without end cannot grow the
/// tray's memory. Runner reports are a few KiB.
pub(crate) const OUTPUT_CAP: usize = 1024 * 1024;
pub(crate) const PAIR_CODE_ENV: &str = "SCN_PAIR_CODE";
/// `CREATE_NO_WINDOW`: the console child gets no console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What a timeout (or the tray dying) ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The child and everything it started (Windows; elsewhere the child).
    Tree,
    /// The child only: what it started is the user's (a browser).
    ChildOnly,
}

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
/// `timed_out` is set. A timeout ends the whole tree ([`Scope::Tree`]).
/// Not for the UI thread.
pub fn run(
    exe: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> io::Result<RunOutput> {
    run_scoped(exe, args, env, timeout, Scope::Tree)
}

/// [`run`] with a choice of what a timeout or the tray dying ends.
pub fn run_scoped(
    exe: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
    scope: Scope,
) -> io::Result<RunOutput> {
    let mut child = command(exe, args, env).spawn()?;
    let tree = match Tree::adopt(&child, scope) {
        Ok(tree) => tree,
        Err(e) => {
            kill_and_reap(&mut child);
            return Err(e);
        }
    };
    let stdout = Collector::start(child.stdout.take());
    let stderr = Collector::start(child.stderr.take());
    let (code, timed_out) = wait_or_kill(&mut child, timeout, &tree)?;
    if !timed_out {
        tree.release();
    }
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
    // Suspended until `Tree::adopt` has put it in its job.
    cmd.creation_flags(CREATE_NO_WINDOW | windows_tree::CREATE_SUSPENDED);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

/// Waits for the child; at the deadline kills and reaps it. Returns the
/// exit code (`None` on timeout) and whether it timed out.
fn wait_or_kill(
    child: &mut Child,
    timeout: Duration,
    tree: &Tree,
) -> io::Result<(Option<i32>, bool)> {
    let deadline = Instant::now().checked_add(timeout);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok((status.code(), false)),
            Ok(None) => {}
            Err(e) => {
                tree.kill();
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
            tree.kill();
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
        let mut guard = match buf.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let room = OUTPUT_CAP.saturating_sub(guard.len());
        guard.extend_from_slice(&chunk[..n.min(room)]);
    }
}

#[cfg(windows)]
use windows_tree::Tree;

/// Off Windows there is no job: a timeout kills the child only.
#[cfg(not(windows))]
struct Tree;

#[cfg(not(windows))]
impl Tree {
    fn adopt(_child: &Child, _scope: Scope) -> io::Result<Tree> {
        Ok(Tree)
    }
    fn kill(&self) {}
    fn release(self) {}
}

#[cfg(windows)]
mod windows_tree {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    pub(super) use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

    /// The job holding one runner call and everything it started. `None`
    /// when no job could be made or joined: the call still runs, and a
    /// timeout then ends the child only.
    pub(super) struct Tree {
        job: Option<OwnedHandle>,
    }

    impl Tree {
        /// For [`Scope::Tree`], puts the suspended `child` in a new
        /// kill-on-close job; for [`Scope::ChildOnly`], in none. Then
        /// resumes it. Fails only when the child cannot be resumed.
        pub(super) fn adopt(child: &Child, scope: super::Scope) -> io::Result<Tree> {
            let job = match scope {
                super::Scope::Tree => join_new_job(child),
                super::Scope::ChildOnly => None,
            };
            let tree = Tree { job };
            resume_threads(child.id())?;
            Ok(tree)
        }

        /// Ends every process in the job.
        pub(super) fn kill(&self) {
            if let Some(job) = &self.job {
                // SAFETY: the job handle is open. Failure means the job is
                // already empty.
                let _ = unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }

        /// Drops kill-on-close, then closes the job: what the child started
        /// keeps running.
        pub(super) fn release(self) {
            if let Some(job) = &self.job {
                // On failure the drop ends what is left, as on a timeout.
                let _ = set_limits(job, JOB_OBJECT_LIMIT_BREAKAWAY_OK);
            }
        }
    }

    fn join_new_job(child: &Child) -> Option<OwnedHandle> {
        // SAFETY: no security attributes, no name.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return None;
        }
        // SAFETY: a handle CreateJobObjectW just returned to us.
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        set_limits(
            &job,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        )
        .ok()?;
        // SAFETY: both handles are open; the child's lives in `child`.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return None;
        }
        Some(job)
    }

    fn set_limits(job: &OwnedHandle, flags: u32) -> io::Result<()> {
        // SAFETY: plain data; all-zero is a valid value.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `info` is valid for the size passed.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Resumes every thread of process `pid` (a process created suspended
    /// has one).
    fn resume_threads(pid: u32) -> io::Result<()> {
        // SAFETY: no preconditions.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle CreateToolhelp32Snapshot just returned to us.
        let snap = unsafe { OwnedHandle::from_raw_handle(snap) };
        // SAFETY: plain data; dwSize is set before use.
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        // SAFETY: the snapshot is open and `entry` is sized.
        let mut more = unsafe { Thread32First(snap.as_raw_handle(), &mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: no preconditions; a null handle is checked.
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    // SAFETY: `thread` is open; closed right after.
                    unsafe {
                        if ResumeThread(thread) != u32::MAX {
                            resumed += 1;
                        }
                        CloseHandle(thread);
                    }
                }
            }
            // SAFETY: as for Thread32First.
            more = unsafe { Thread32Next(snap.as_raw_handle(), &mut entry) } != 0;
        }
        if resumed == 0 {
            return Err(io::Error::other("could not resume the runner"));
        }
        Ok(())
    }
}
