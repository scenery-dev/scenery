//! `scenery daemon run --foreground` on Windows, real binary, each test in
//! its own temp data dir (`SCENERY_TEST_DATA_DIR`, debug builds only), so
//! each daemon serves its own pipe and never touches the real profile.
//!
//! Every daemon a test starts is stopped even when an assertion fails:
//! `DaemonGuard` sends a stop request on drop and ends its own child if it
//! is still there.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use scenery_core::crash::{self, CrashKind};
use scenery_core::platform::IN_SESSION_0;
use scenery_daemon::stop_request::request_stop;
use scenery_ipc::{blocking, Endpoint, IpcListener};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const START_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

struct Harness {
    root: TempDir,
}

impl Harness {
    fn new() -> Harness {
        Harness {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn root(&self) -> &Path {
        self.root.path()
    }

    fn utf8_root(&self) -> Utf8PathBuf {
        Utf8PathBuf::from_path_buf(self.root().to_path_buf()).unwrap()
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint::in_data_dir(self.root()).unwrap()
    }

    /// The binary with this harness's data dir and a quiet, offline setup.
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_scenery"));
        cmd.args(args)
            .env("SCENERY_TEST_DATA_DIR", self.root())
            .env("SCENERY_ALLOW_SESSION_0", "1")
            .env("SCENERY_DISABLE_KEYCHAIN", "1")
            .env("SCENERY_NO_NOTIFY", "1")
            .env("SCENERY_DISABLE_FILESYSTEM_RECONCILER", "1")
            .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
            .stdin(Stdio::null());
        cmd
    }

    fn spawn_daemon(&self) -> Child {
        self.command(&["daemon", "run", "--foreground"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Starts a daemon and waits up to 10 s for its pipe to answer.
    fn start_daemon(&self) -> Child {
        let mut child = self.spawn_daemon();
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Ok(s) = blocking::Stream::connect(&self.endpoint(), Duration::from_millis(500)) {
                if s.server_pid() == Some(child.id()) {
                    return child;
                }
            }
            if let Some(status) = child.try_wait().unwrap() {
                let out = child.wait_with_output().unwrap();
                panic!(
                    "daemon exited ({status}) before answering; stderr: {}\nlog: {}",
                    String::from_utf8_lossy(&out.stderr),
                    self.log()
                );
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("daemon did not answer within 10 s; log: {}", self.log());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// A stop request, then up to 10 s for the exit; the child is killed
    /// only if it is still there after that. Returns its exit code.
    fn stop(&self, child: &mut Child) -> Option<i32> {
        let _ = request_stop(&self.endpoint(), Duration::from_secs(2));
        match wait_exit(child, EXIT_TIMEOUT) {
            Some(code) => code,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("daemon did not exit within 10 s of a stop request");
            }
        }
    }

    /// Everything in the daemon's log folder, for failure messages.
    fn log(&self) -> String {
        let mut out = String::new();
        if let Ok(entries) = std::fs::read_dir(self.root().join("logs")) {
            for e in entries.flatten() {
                out.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
            }
        }
        out
    }
}

/// `Some(code)` once the child exited within `timeout`, else `None`.
fn wait_exit(child: &mut Child, timeout: Duration) -> Option<Option<i32>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status.code());
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stops its daemon on drop, so a failed assertion leaves nothing running.
struct DaemonGuard<'a> {
    h: &'a Harness,
    child: Option<Child>,
}

impl<'a> DaemonGuard<'a> {
    fn start(h: &'a Harness) -> DaemonGuard<'a> {
        DaemonGuard {
            h,
            child: Some(h.start_daemon()),
        }
    }

    fn child(&mut self) -> &mut Child {
        self.child.as_mut().unwrap()
    }

    fn id(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    /// Stops it now; returns the exit code.
    fn stop(mut self) -> Option<i32> {
        let mut child = self.child.take().unwrap();
        self.h.stop(&mut child)
    }

    /// Ends it with TerminateProcess (no clean shutdown).
    fn kill(mut self) {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

impl Drop for DaemonGuard<'_> {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = request_stop(&self.h.endpoint(), Duration::from_secs(2));
            if wait_exit(&mut child, EXIT_TIMEOUT).is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Runs `daemon run --foreground` that is expected to exit on its own within
/// 10 s; kills it (and fails) otherwise.
fn run_expecting_exit(h: &Harness, cmd: &mut Command) -> Output {
    let mut child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if wait_exit(&mut child, EXIT_TIMEOUT).is_none() {
        let _ = child.kill();
        let out = child.wait_with_output().unwrap();
        panic!(
            "daemon kept running; stderr: {}\nlog: {}",
            String::from_utf8_lossy(&out.stderr),
            h.log()
        );
    }
    child.wait_with_output().unwrap()
}

fn run_marker(h: &Harness) -> std::path::PathBuf {
    // `mark_run_started` writes `RUN_MARKER` directly in the data dir.
    h.root().join(crash::RUN_MARKER)
}

#[test]
fn daemon_answers_on_its_pipe() {
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let s = blocking::Stream::connect(&h.endpoint(), Duration::from_secs(1)).unwrap();
    assert_eq!(s.server_pid(), Some(d.id()));
    drop(s);
    assert!(
        h.log().contains("listening on named pipe"),
        "log: {}",
        h.log()
    );
    assert_eq!(d.stop(), Some(0));
}

#[test]
fn second_daemon_says_already_running() {
    let h = Harness::new();
    let first = DaemonGuard::start(&h);
    let out = run_expecting_exit(&h, &mut h.command(&["daemon", "run", "--foreground"]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "second daemon exited 0: {stderr}");
    assert!(stderr.contains("already running"), "stderr: {stderr}");
    let s = blocking::Stream::connect(&h.endpoint(), Duration::from_secs(1)).unwrap();
    assert_eq!(
        s.server_pid(),
        Some(first.id()),
        "the first daemon stopped answering"
    );
    drop(s);
    assert_eq!(first.stop(), Some(0));
}

#[test]
fn squatter_pipe_is_not_called_a_daemon() {
    let h = Harness::new();
    // A squatter that serves the name like any pipe server: it accepts and
    // keeps every client, so each connect (the daemon's takeover probe, then
    // its bind probe) reaches a fresh instance and learns the squatter's pid.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let mut squatter: IpcListener = rt
        .block_on(async { IpcListener::bind(&h.endpoint()) })
        .unwrap();
    rt.spawn(async move {
        let mut held = Vec::new();
        while let Ok(stream) = squatter.accept().await {
            held.push(stream);
        }
    });
    let out = run_expecting_exit(&h, &mut h.command(&["daemon", "run", "--foreground"]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "daemon exited 0: {stderr}");
    assert!(stderr.contains("Another program"), "stderr: {stderr}");
    assert!(!stderr.contains("already running"), "stderr: {stderr}");
    assert!(
        stderr.contains(&format!("(pid {})", std::process::id())),
        "stderr does not name the squatter's pid: {stderr}"
    );
}

#[test]
fn stop_request_ends_the_daemon_cleanly() {
    let h = Harness::new();
    let mut d = DaemonGuard::start(&h);
    assert!(run_marker(&h).exists(), "no run marker while running");
    let ack = request_stop(&h.endpoint(), Duration::from_secs(2)).unwrap();
    assert_eq!(ack.pid, d.id());
    let code = wait_exit(d.child(), EXIT_TIMEOUT).expect("daemon did not exit within 10 s");
    assert_eq!(code, Some(0), "log: {}", h.log());
    assert!(
        !run_marker(&h).exists(),
        "run marker left after a clean stop"
    );
    assert!(h.log().contains("shut down cleanly"), "log: {}", h.log());
}

#[test]
fn stop_request_is_not_an_unclean_shutdown() {
    let h = Harness::new();
    assert_eq!(DaemonGuard::start(&h).stop(), Some(0));
    assert_eq!(DaemonGuard::start(&h).stop(), Some(0));
    let pending = crash::list_pending(&h.utf8_root());
    assert!(pending.is_empty(), "crash records: {pending:?}");
}

#[test]
fn killed_daemon_is_reported_unclean() {
    let h = Harness::new();
    DaemonGuard::start(&h).kill();
    assert!(
        run_marker(&h).exists(),
        "a killed daemon left no run marker"
    );
    let second = DaemonGuard::start(&h);
    let pending = crash::list_pending(&h.utf8_root());
    assert_eq!(pending.len(), 1, "crash records: {pending:?}");
    assert_eq!(pending[0].kind, CrashKind::UncleanShutdown);
    assert_eq!(second.stop(), Some(0));
}

#[test]
fn refuses_session_0_without_opt_in() {
    // The test process shares the child's session; the same rule the binary
    // runs tells whether this is session 0 (the opt-in must be unset here).
    if std::env::var_os(scenery_core::platform::ALLOW_SESSION_0_ENV).is_some() {
        println!("SCENERY_ALLOW_SESSION_0 is set for the test process: cannot tell the session");
        return;
    }
    if scenery_core::platform::service_context_refusal() != Some(IN_SESSION_0) {
        println!("not in session 0: the refusal cannot be observed from here");
        return;
    }
    let h = Harness::new();
    let mut cmd = h.command(&["daemon", "run", "--foreground"]);
    cmd.env_remove("SCENERY_ALLOW_SESSION_0");
    let out = run_expecting_exit(&h, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains(IN_SESSION_0), "stderr: {stderr}");
    assert!(
        !h.root().join("logs").exists(),
        "the log folder was created"
    );
}
