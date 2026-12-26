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
use scenery_core::platform::{IN_SESSION_0, RUNS_ELEVATED};
use scenery_daemon::process_probe::wait_for_exit;
use scenery_daemon::stop_request::{request_stop, request_stop_to_pid};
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
            .env("SCENERY_ALLOW_ELEVATED", "1")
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
    let designed = format!(
        "Scenery is already running for this user (pid {}). To restart it, run \
         `scenery daemon restart`.",
        first.id()
    );
    assert!(stderr.contains(&designed), "stderr: {stderr}");
    assert!(!stderr.contains("single-instance lock"), "stderr: {stderr}");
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
fn silent_squatter_is_said_not_to_answer() {
    let h = Harness::new();
    // Binds the name and never accepts: every connect finds it busy.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _squatter: IpcListener = rt
        .block_on(async { IpcListener::bind(&h.endpoint()) })
        .unwrap();
    let out = run_expecting_exit(&h, &mut h.command(&["daemon", "run", "--foreground"]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "daemon exited 0: {stderr}");
    assert!(stderr.contains("did not answer"), "stderr: {stderr}");
    assert!(!stderr.contains("already running"), "stderr: {stderr}");
}

/// A data folder whose permissions cannot be limited to this account: the
/// daemon stops with a clear message and creates nothing in it (no logs, no
/// `state.db`). The failure is the debug-only seam: as an elevated
/// Administrator (the test box) a real one cannot be set up.
#[test]
fn unrestrictable_data_folder_is_fatal_and_creates_nothing() {
    let h = Harness::new();
    let root = h.root().join("data");
    let mut cmd = h.command(&["daemon", "run", "--foreground"]);
    cmd.env("SCENERY_TEST_DATA_DIR", &root)
        .env(scenery_core::state::TEST_FAIL_RESTRICT_ENV, "1");
    let out = run_expecting_exit(&h, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("could not limit Scenery's data folder"),
        "stderr: {stderr}"
    );
    let left: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().collect();
    assert!(left.is_empty(), "created in the data folder: {left:?}");
}

/// A daemon signed in with a PAT against a mock backend whose snapshot wants
/// one skill and one MCP server stays signed in and syncs (device register,
/// snapshot, SSE) but does no client file work: nothing under the home
/// folders, no `managed-paths` request, no install-status PATCH, and the
/// WINDOWS_NOT_READY hold is in the log.
#[test]
fn signed_in_daemon_does_no_client_file_work() {
    use std::sync::{Arc, Mutex};

    let h = Harness::new();
    let fake_home = tempfile::tempdir().unwrap();
    // `dirs::home_dir` ignores USERPROFILE on Windows (observed on the build
    // box), so the daemon's home is the real profile, checked too (read
    // only). The fake USERPROFILE below only moves `dirs::data_local_dir`
    // (to `None`, as the folder has no AppData\Local); the data dir comes
    // from SCENERY_TEST_DATA_DIR.
    let real_home = dirs_home();
    let client_paths = |home: &Path| {
        [".claude", ".claude.json", ".agents", ".cursor", ".codex"].map(|p| {
            (
                p,
                home.join(p)
                    .symlink_metadata()
                    .ok()
                    .map(|m| m.modified().ok()),
            )
        })
    };
    let real_before = client_paths(&real_home);

    let snapshot = serde_json::json!({
        "installations": [{
            "installation_id": "550e8400-e29b-41d4-a716-446655440000",
            "skill_id": "win-test-skill",
            "version": "1.0.0",
            "state": "desired"
        }],
        "mcp_installations": [{
            "installation_id": "650e8400-e29b-41d4-a716-446655440000",
            "mcp_server_id": "750e8400-e29b-41d4-a716-446655440000",
            "mcp_server_name": "Win Test Server",
            "package_source": "npm:@example/win-test-mcp",
            "version_pin": null,
            "server_config": {"command": "npx", "args": ["-y", "@example/win-test-mcp"]},
            "auth_type": "none",
            "gateway_server_id": null,
            "state": "desired"
        }],
        "plugin_installations": [],
        "revocations": []
    })
    .to_string();

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut server = mockito::Server::new();
    // One catch-all per method (mockito matches the method exactly); each
    // records the request and answers by path.
    let mut mocks = Vec::new();
    for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
        let (record, body_snapshot) = (Arc::clone(&seen), snapshot.clone());
        mocks.push(
            server
                .mock(method, mockito::Matcher::Any)
                .with_status(200)
                .with_header("content-type", "text/event-stream")
                .with_body_from_request(move |req| {
                    let path = req.path().to_string();
                    record
                        .lock()
                        .unwrap()
                        .push(format!("{} {}", req.method(), path));
                    if path.starts_with("/api/devices/register") {
                        br#"{"device_id":"win-test-device"}"#.to_vec()
                    } else if path.starts_with("/api/sync/events") {
                        format!("event: snapshot\ndata: {body_snapshot}\n\n").into_bytes()
                    } else if path.starts_with("/api/sync/snapshot") {
                        body_snapshot.clone().into_bytes()
                    } else {
                        b"{}".to_vec()
                    }
                })
                .create(),
        );
    }

    let mut cmd = h.command(&["daemon", "run", "--foreground"]);
    cmd.env_remove("SCENERY_DISABLE_FILESYSTEM_RECONCILER")
        .env("SCENERY_REGISTRY_URL", server.url())
        .env("SCENERY_TOKEN", "scn_pat_windows_test")
        .env("USERPROFILE", fake_home.path())
        .env("HOME", fake_home.path())
        .env(scenery_core::home::TEST_HOME_ENV, fake_home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut d = DaemonGuard {
        h: &h,
        child: Some(cmd.spawn().unwrap()),
    };

    // Up to 20 s for the snapshot to reach the reconciler.
    let deadline = Instant::now() + Duration::from_secs(20);
    let held = "entry_point=\"reconciler";
    while !h.log().contains(held) {
        if let Some(status) = d.child().try_wait().unwrap() {
            panic!("daemon exited ({status}); log: {}", h.log());
        }
        assert!(
            Instant::now() < deadline,
            "the reconciler hold never showed; requests: {:?}\nlog: {}",
            seen.lock().unwrap(),
            h.log()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // A moment for anything the snapshot would have started.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());

    let log = h.log();
    let requests = seen.lock().unwrap().clone();
    // (a) nothing under the fake home, nothing changed under the real one.
    let made: Vec<_> = std::fs::read_dir(fake_home.path())
        .unwrap()
        .flatten()
        .collect();
    assert!(made.is_empty(), "written under the fake home: {made:?}");
    assert_eq!(
        client_paths(&real_home),
        real_before,
        "the real profile changed"
    );
    // (b) no managed-paths request, no status PATCH.
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with("POST /api/devices/register")),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|r| r.contains("/api/sync/")),
        "{requests:?}"
    );
    for r in &requests {
        assert!(!r.contains("managed-paths"), "{r}; all: {requests:?}");
        assert!(!r.starts_with("PATCH "), "{r}; all: {requests:?}");
        assert!(!r.contains("/discoveries"), "{r}; all: {requests:?}");
    }
    // (c) the hold is logged once per entry point, at warn.
    let not_ready = scenery_core::platform::WINDOWS_NOT_READY;
    for entry in [
        "start-up file work",
        "reconciler",
        "drift scanner",
        "discoveries scanner",
    ] {
        let lines: Vec<_> = log
            .lines()
            .filter(|l| l.contains(not_ready) && l.contains(&format!("entry_point=\"{entry}")))
            .collect();
        assert_eq!(lines.len(), 1, "{entry}: {lines:?}\nlog: {log}");
        assert!(lines[0].contains("WARN"), "{}", lines[0]);
    }
    // The tool the snapshot wants is not recorded as installed.
    let conn = rusqlite::Connection::open(h.root().join("state.db")).unwrap();
    let skills: i64 = conn
        .query_row("SELECT COUNT(*) FROM installed_skills", [], |r| r.get(0))
        .unwrap();
    let mcp: i64 = conn
        .query_row("SELECT COUNT(*) FROM mcp_installations", [], |r| r.get(0))
        .unwrap();
    assert_eq!((skills, mcp), (0, 0));
}

/// This account's profile folder (what the daemon's `dirs::home_dir`
/// resolves whatever its USERPROFILE says); this test process's USERPROFILE
/// is the real one.
fn dirs_home() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap())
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

/// Reads the shim's stdout lines on a thread, so a read can time out.
fn line_reader(stdout: std::process::ChildStdout) -> std::sync::mpsc::Receiver<String> {
    use std::io::BufRead;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The next stdout line that is a response (carries an `id`) within `timeout`.
fn next_response(
    rx: &std::sync::mpsc::Receiver<String>,
    timeout: Duration,
) -> Option<serde_json::Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        let line = rx.recv_timeout(left).ok()?;
        let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
        if v.get("id").is_some() {
            return Some(v);
        }
    }
}

fn spawn_shim(h: &Harness) -> Child {
    h.command(&["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// Ends a shim a test started, if it is still there.
struct ShimGuard(Child);

impl Drop for ShimGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"windows-test","version":"0"}}}"#;
const TOOLS_LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;

#[test]
fn shim_relays_initialize_and_tools_list() {
    use std::io::Write;
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let mut shim = ShimGuard(spawn_shim(&h));
    let rx = line_reader(shim.0.stdout.take().unwrap());
    let mut stdin = shim.0.stdin.take().unwrap();
    writeln!(stdin, "{INITIALIZE}").unwrap();
    writeln!(stdin, "{TOOLS_LIST}").unwrap();
    stdin.flush().unwrap();

    let deadline = Duration::from_secs(10);
    let first = next_response(&rx, deadline).expect("no initialize response within 10 s");
    let second = next_response(&rx, deadline).expect("no tools/list response within 10 s");
    assert_eq!(first["id"], 1, "{first}");
    assert_eq!(second["id"], 2, "{second}");
    assert!(first.get("error").is_none(), "{first}");
    assert!(second.get("error").is_none(), "{second}");
    assert!(second["result"]["tools"].is_array(), "{second}");

    drop(stdin);
    let code = wait_exit(&mut shim.0, Duration::from_secs(5))
        .expect("the shim did not exit within 5 s of stdin closing");
    assert_eq!(code, Some(0));
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

/// The shim's core contract: the daemon dies mid-session (no clean
/// shutdown), and the next request gets a JSON-RPC -32001 error within 3 s
/// that says how to get it back.
#[test]
fn shim_reports_the_daemon_gone_mid_session() {
    use std::io::Write;
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let mut shim = ShimGuard(spawn_shim(&h));
    let rx = line_reader(shim.0.stdout.take().unwrap());
    let mut stdin = shim.0.stdin.take().unwrap();
    writeln!(stdin, "{INITIALIZE}").unwrap();
    stdin.flush().unwrap();
    let init = next_response(&rx, Duration::from_secs(10)).expect("no initialize response");
    assert!(init.get("error").is_none(), "{init}");

    d.kill();
    let sent = Instant::now();
    writeln!(stdin, "{TOOLS_LIST}").unwrap();
    stdin.flush().unwrap();
    let resp = next_response(&rx, Duration::from_secs(3))
        .expect("no response within 3 s of the daemon being killed");
    assert!(sent.elapsed() <= Duration::from_secs(3));
    assert_eq!(resp["id"], 2, "{resp}");
    assert_eq!(resp["error"]["code"], -32001, "{resp}");
    let message = resp["error"]["message"].as_str().unwrap();
    assert!(message.contains("scenery daemon restart"), "{message}");
    drop(stdin);
    let _ = wait_exit(&mut shim.0, Duration::from_secs(5));
}

/// Two shims on one daemon are both served.
#[test]
fn two_shims_are_served_at_once() {
    use std::io::Write;
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let mut shims = [ShimGuard(spawn_shim(&h)), ShimGuard(spawn_shim(&h))];
    let mut io: Vec<_> = shims
        .iter_mut()
        .map(|s| {
            (
                s.0.stdin.take().unwrap(),
                line_reader(s.0.stdout.take().unwrap()),
            )
        })
        .collect();
    // Both are connected before either asks anything.
    for (stdin, _) in &mut io {
        writeln!(stdin, "{INITIALIZE}").unwrap();
        stdin.flush().unwrap();
    }
    for (stdin, _) in &mut io {
        writeln!(stdin, "{TOOLS_LIST}").unwrap();
        stdin.flush().unwrap();
    }
    for (n, (_, rx)) in io.iter().enumerate() {
        let first = next_response(rx, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("shim {n}: no initialize response"));
        let second = next_response(rx, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("shim {n}: no tools/list response"));
        assert_eq!(first["id"], 1, "shim {n}: {first}");
        assert!(first.get("error").is_none(), "shim {n}: {first}");
        assert_eq!(second["id"], 2, "shim {n}: {second}");
        assert!(second["result"]["tools"].is_array(), "shim {n}: {second}");
    }
    for (n, (stdin, _)) in io.into_iter().enumerate() {
        drop(stdin);
        let code = wait_exit(&mut shims[n].0, Duration::from_secs(5))
            .unwrap_or_else(|| panic!("shim {n} did not exit after stdin closed"));
        assert_eq!(code, Some(0), "shim {n}");
    }
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

#[test]
fn shim_without_daemon_says_how_to_start_it() {
    use std::io::Write;
    let h = Harness::new();
    let mut shim = ShimGuard(spawn_shim(&h));
    let rx = line_reader(shim.0.stdout.take().unwrap());
    let mut stdin = shim.0.stdin.take().unwrap();
    writeln!(stdin, "{INITIALIZE}").unwrap();
    stdin.flush().unwrap();
    let resp = next_response(&rx, Duration::from_secs(10)).expect("no response within 10 s");
    assert_eq!(resp["error"]["code"], -32001, "{resp}");
    let message = resp["error"]["message"].as_str().unwrap();
    assert!(message.contains("scenery daemon restart"), "{message}");
    assert!(!message.contains("launchctl"), "{message}");
    drop(stdin);
    let _ = wait_exit(&mut shim.0, Duration::from_secs(5));
}

#[test]
fn sync_now_reaches_the_daemon() {
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let out = h.command(&["sync", "now", "--json"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["started"], true, "{v}");
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

#[test]
fn sync_now_without_daemon_says_not_running() {
    let h = Harness::new();
    let out = h.command(&["sync", "now", "--json"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout: {stdout}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["started"], false, "{v}");
}

#[test]
fn status_reports_a_running_daemon_with_its_version() {
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let out = h.command(&["status", "--json"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout: {stdout}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["daemon_running"], true, "{v}");
    assert_eq!(v["daemon_version"], env!("CARGO_PKG_VERSION"), "{v}");

    let out = h.command(&["status"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("daemon running: yes"), "{text}");
    assert!(
        text.contains(&format!("daemon version: {}", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

#[test]
fn status_sees_the_running_daemon() {
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let out = h.command(&["status", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["daemon_running"], true, "{v}");
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

/// `doctor` finds the daemon on its pipe, asks it for the sign-in helper's
/// port, and calls this machine "this computer".
#[test]
fn doctor_sees_the_running_daemon() {
    let h = Harness::new();
    let d = DaemonGuard::start(&h);
    let out = h.command(&["doctor", "--json"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout: {stdout}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let check = |id: &str| {
        v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("no {id} check: {v}"))
            .clone()
    };
    let daemon = check("daemon_running");
    assert_eq!(daemon["status"], "ok", "{daemon}");
    assert_eq!(daemon["detail"], "running", "{daemon}");
    let helper = check("sign_in_helper");
    assert!(
        helper["detail"].as_str().unwrap().starts_with("running"),
        "{helper}"
    );
    let service = check("service_installed");
    assert_eq!(service["status"], "warn", "{service}");
    for c in v["checks"].as_array().unwrap() {
        assert!(!c["detail"].as_str().unwrap().contains("Mac"), "{c}");
    }
    let pipe = v["socket"].as_str().unwrap();
    assert!(pipe.starts_with(r"\\.\pipe\scenery-agent-"), "{pipe}");

    let text = h.command(&["doctor"]).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains(&format!("Pipe:            {pipe}\n")),
        "{text}"
    );
    assert!(!text.contains("Socket path"), "{text}");
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());
}

#[test]
fn doctor_without_daemon_says_not_running() {
    let h = Harness::new();
    let out = h.command(&["doctor", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let daemon = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "daemon_running")
        .unwrap()
        .clone();
    assert_eq!(daemon["status"], "fail", "{daemon}");
    assert_eq!(daemon["detail"], "not running", "{daemon}");
}

/// `doctor --json`'s `daemon_running` check, and how long the run took.
fn doctor_daemon_row(h: &Harness) -> (serde_json::Value, Duration) {
    let started = Instant::now();
    let mut child = h
        .command(&["doctor", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    if wait_exit(&mut child, Duration::from_secs(20)).is_none() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("doctor --json did not exit within 20 s");
    }
    let took = started.elapsed();
    let out = child.wait_with_output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "daemon_running")
        .unwrap()
        .clone();
    (row, took)
}

/// A pipe server of this account that is not Scenery's daemon answers on
/// the name: doctor never calls it running and says the name is held.
#[test]
fn doctor_does_not_call_a_squatter_the_daemon() {
    let h = Harness::new();
    let _squatter = accepting_squatter(&h);
    let (row, _) = doctor_daemon_row(&h);
    assert_eq!(row["status"], "fail", "{row}");
    assert_eq!(
        row["detail"], "not running; another program holds the name of its pipe",
        "{row}"
    );
}

/// A pipe that is bound and never accepts: doctor still finishes within 5 s
/// (no abandoned connect holds it up). Its one instance takes doctor's
/// connect even though it never accepts, and its server is this test, not
/// Scenery, so the name reads as held by another program.
#[test]
fn doctor_finishes_quickly_against_a_silent_squatter() {
    let h = Harness::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _squatter: IpcListener = rt
        .block_on(async { IpcListener::bind(&h.endpoint()) })
        .unwrap();
    let (row, took) = doctor_daemon_row(&h);
    assert_eq!(row["status"], "fail", "{row}");
    assert_eq!(
        row["detail"], "not running; another program holds the name of its pipe",
        "{row}"
    );
    assert!(took < Duration::from_secs(5), "doctor took {took:?}");
}

/// A pipe server of this account that is not Scenery's daemon (this test
/// process) on the harness's pipe name. It accepts and keeps every client,
/// so each connect reaches a fresh instance and learns this process's pid.
/// It serves until the returned runtime is dropped.
fn accepting_squatter(h: &Harness) -> tokio::runtime::Runtime {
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
    rt
}

/// `status` makes doctor's check: a same-user pipe server that is not the
/// daemon is not called running, in JSON or text.
#[test]
fn status_does_not_call_a_squatter_the_daemon() {
    let h = Harness::new();
    let _squatter = accepting_squatter(&h);
    let out = h.command(&["status", "--json"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout: {stdout}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["daemon_running"], false, "{v}");

    let out = h.command(&["status"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("daemon running: no"), "{text}");
}

#[test]
fn status_without_daemon_says_not_running() {
    let h = Harness::new();
    let out = h.command(&["status", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["daemon_running"], false, "{v}");
}

// ── `daemon restart` ─────────────────────────────────────────────────────────

/// A daemon `daemon restart` starts is not this test's child. On drop this
/// asks whatever serves the harness's own pipe (only this test's daemons can)
/// to stop and waits for it to exit, until the pipe is gone; it never ends a
/// process by pid or by name.
struct StopWhateverServes<'a>(&'a Harness);

impl Drop for StopWhateverServes<'_> {
    fn drop(&mut self) {
        for _ in 0..3 {
            match request_stop(&self.0.endpoint(), Duration::from_secs(2)) {
                Ok(ack) => {
                    if !wait_for_exit(ack.pid, EXIT_TIMEOUT) {
                        eprintln!("daemon pid {} did not exit after a stop request", ack.pid);
                    }
                }
                Err(_) => return,
            }
        }
    }
}

/// Runs `scenery <args>` and waits up to 30 s for it to exit (the tray's own
/// limit) and 2 s more for its output pipes to close: a daemon it started
/// must not hold them.
fn run_restart(h: &Harness, args: &[&str]) -> (Option<i32>, String, String) {
    use std::io::Read;
    let mut child = h
        .command(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let reader = |mut pipe: Box<dyn Read + Send>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
        rx
    };
    let out = reader(Box::new(child.stdout.take().unwrap()));
    let err = reader(Box::new(child.stderr.take().unwrap()));
    let Some(code) = wait_exit(&mut child, Duration::from_secs(30)) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!(
            "`scenery {args:?}` did not exit within 30 s; log: {}",
            h.log()
        );
    };
    let grace = Duration::from_secs(2);
    let stdout = out
        .recv_timeout(grace)
        .expect("stdout stayed open after the CLI exited: the daemon inherited it");
    let stderr = err
        .recv_timeout(grace)
        .expect("stderr stayed open after the CLI exited: the daemon inherited it");
    (code, stdout, stderr)
}

fn pipe_server(h: &Harness) -> Option<u32> {
    blocking::Stream::connect(&h.endpoint(), Duration::from_secs(1))
        .ok()
        .and_then(|s| s.server_pid())
}

#[test]
fn restart_replaces_the_daemon() {
    let h = Harness::new();
    let _cleanup = StopWhateverServes(&h);
    let mut a = DaemonGuard::start(&h);
    let a_pid = a.id();

    let (code, stdout, stderr) = run_restart(&h, &["daemon", "restart", "--json"]);
    assert_eq!(
        code,
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}\nlog: {}",
        h.log()
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["schema"], 1, "{v}");
    assert_eq!(v["command"], "restart", "{v}");
    assert_eq!(v["restarted"], true, "{v}");
    assert_eq!(v["running"], true, "{v}");
    assert_eq!(v["reason"], "restarted", "{v}");
    assert_eq!(v["install_kind"], serde_json::Value::Null, "{v}");
    // Over SSH the session's job refuses breakaway, so the daemon starts in
    // it and the message says it may stop with the window; elsewhere not.
    let message = v["message"].as_str().unwrap();
    assert!(
        message == "Scenery restarted."
            || message == "Scenery restarted. Scenery may stop when this window closes.",
        "{v}"
    );
    println!("restart message here: {message}");

    assert!(
        wait_exit(a.child(), EXIT_TIMEOUT).is_some(),
        "the old daemon did not exit within 10 s"
    );
    let b = pipe_server(&h).expect("nothing answers on the pipe after the restart");
    assert_ne!(b, a_pid, "the pipe is still served by the old daemon");

    request_stop_to_pid(&h.endpoint(), b, Duration::from_secs(2)).unwrap();
    assert!(
        wait_for_exit(b, EXIT_TIMEOUT),
        "the new daemon did not exit after a stop request"
    );
}

#[test]
fn restart_starts_a_daemon_when_none_is_running() {
    let h = Harness::new();
    let _cleanup = StopWhateverServes(&h);
    assert_eq!(pipe_server(&h), None);

    let (code, stdout, stderr) = run_restart(&h, &["daemon", "restart"]);
    assert_eq!(
        code,
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}\nlog: {}",
        h.log()
    );
    let b = pipe_server(&h).expect("nothing answers on the pipe after the restart");
    let line = format!("Scenery {} restarted (pid {b}).", env!("CARGO_PKG_VERSION"));
    assert!(stdout.contains(&line), "stdout: {stdout}");

    request_stop_to_pid(&h.endpoint(), b, Duration::from_secs(2)).unwrap();
    assert!(wait_for_exit(b, EXIT_TIMEOUT));
}

#[test]
fn restart_leaves_a_pipe_server_that_is_not_scenery_alone() {
    let h = Harness::new();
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

    let (code, stdout, stderr) = run_restart(&h, &["daemon", "restart", "--json"]);
    assert_eq!(code, Some(1), "stdout: {stdout}\nstderr: {stderr}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["reason"], "failed", "{v}");
    assert_eq!(v["restarted"], false, "{v}");
    let message = v["message"].as_str().unwrap();
    // Not Scenery: no pid is named and nobody is told to end anything.
    assert_eq!(
        message,
        "Another program is using Scenery's connection; Scenery was not restarted."
    );
    assert!(
        !message.contains("PID") && !message.contains("End "),
        "{message}"
    );
    // Nothing was started and the squatter (this process) still serves.
    assert_eq!(pipe_server(&h), Some(std::process::id()));
    assert!(!h.root().join("logs").exists(), "a daemon was started");
}

#[test]
fn refuses_elevated_without_opt_in() {
    if !scenery_core::platform::is_elevated() {
        println!("the test process is not elevated: the refusal cannot be observed from here");
        return;
    }
    let h = Harness::new();
    let mut cmd = h.command(&["daemon", "run", "--foreground"]);
    cmd.env_remove(scenery_core::platform::ALLOW_ELEVATED_ENV);
    let out = run_expecting_exit(&h, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains(RUNS_ELEVATED), "stderr: {stderr}");
    assert!(
        !h.root().join("logs").exists(),
        "the log folder was created"
    );

    // Restart refuses too, before anything is stopped or started.
    let _cleanup = StopWhateverServes(&h);
    let mut cmd = h.command(&["daemon", "restart", "--json"]);
    cmd.env_remove(scenery_core::platform::ALLOW_ELEVATED_ENV);
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "stdout: {stdout}");
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["message"], RUNS_ELEVATED, "{v}");
    assert_eq!(pipe_server(&h), None, "a daemon was started");
}

#[test]
fn restarted_daemon_does_not_hold_the_callers_folder() {
    let h = Harness::new();
    let _cleanup = StopWhateverServes(&h);
    let caller_dir = tempfile::tempdir().unwrap();
    let caller = caller_dir.path().to_path_buf();
    let mut cmd = h.command(&["daemon", "restart", "--json"]);
    cmd.current_dir(&caller);
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nlog: {}",
        h.log()
    );
    let b = pipe_server(&h).expect("nothing answers on the pipe after the restart");

    // The daemon is running; the folder the CLI ran from can go.
    std::fs::remove_dir(&caller).expect("the caller's folder is held by the daemon");
    std::mem::forget(caller_dir);

    request_stop_to_pid(&h.endpoint(), b, Duration::from_secs(2)).unwrap();
    assert!(wait_for_exit(b, EXIT_TIMEOUT));
}
