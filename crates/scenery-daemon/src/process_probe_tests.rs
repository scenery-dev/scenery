//! Tests for `process_probe`.
//!
//! Per the hard safety rule governing this whole feature: these tests only
//! ever signal a process they spawned themselves (a `sleep` child), never
//! an ambient process on the host. That also means the real platform argv
//! parser gets exercised end-to-end against a real process — and the
//! positional matcher (`daemon_takeover::cmdline_is_daemon_run`) must keep
//! rejecting it, proving the production matcher cannot be fooled by an
//! unrelated process that happens to run under the same uid.

use super::*;
#[cfg(windows)]
use std::process::Stdio;
use std::process::{Child, Command};
use std::time::Duration;

/// Windows: our own `ping.exe` child (stock on every Windows), with null
/// stdio. Wrapped in [`ChildGuard`] so it is ended even when an assertion
/// fails.
#[cfg(windows)]
fn spawn_dummy_child() -> ChildGuard {
    let child = Command::new("ping.exe")
        .args(["-n", "60", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn dummy `ping.exe` child for test");
    ChildGuard(child)
}

/// Kills and reaps the child it holds when dropped, so a failing assertion
/// never leaves a test's own child running.
#[cfg(windows)]
struct ChildGuard(Child);

#[cfg(windows)]
impl ChildGuard {
    fn id(&self) -> u32 {
        self.0.id()
    }

    /// End the child now and wait for it.
    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.end();
    }
}

/// A daemon endpoint of this test's own; keep the temp dir alive with it.
#[cfg(windows)]
fn unique_endpoint() -> (tempfile::TempDir, scenery_ipc::Endpoint) {
    let dir = tempfile::tempdir().expect("temp dir");
    let endpoint = crate::stop_request::test_endpoint(dir.path());
    (dir, endpoint)
}

/// Spawn our own short-lived `sleep` child so tests can exercise the real
/// inspector/killer against a real pid without ever touching a process we
/// didn't start. Always reaped (`wait()`) before the test ends so it never
/// leaks a zombie.
#[cfg(unix)]
fn spawn_dummy_child() -> Child {
    Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("failed to spawn dummy `sleep` child for test")
}

/// What the platform actually reported when `argv` came back `None`, so a
/// failure on a CI box we can't reproduce on explains itself.
#[cfg(unix)]
fn argv_diagnostics(pid: u32, child: &mut Child) -> String {
    let exited = format!("try_wait={:?}", child.try_wait());
    #[cfg(target_os = "linux")]
    {
        let cmdline = match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(b) => format!("cmdline read ok, {} bytes", b.len()),
            Err(e) => format!("cmdline read err: {e}"),
        };
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap_or_else(|e| format!("stat read err: {e}"));
        format!("{exited}; {cmdline}; stat={}", stat.trim())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        exited
    }
}

#[cfg(unix)]
#[test]
fn same_uid_alive_true_for_our_own_child() {
    let mut child = spawn_dummy_child();
    let pid = child.id();

    assert_eq!(SystemProcessOps.same_uid_alive(pid), Some(true));

    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn same_uid_alive_true_for_our_own_child() {
    let child = spawn_dummy_child();
    assert_eq!(SystemProcessOps.same_uid_alive(child.id()), Some(true));
}

#[cfg(unix)]
#[test]
fn same_uid_alive_none_after_process_exits_and_is_reaped() {
    let mut child = spawn_dummy_child();
    let pid = child.id();

    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait(); // reap — otherwise it's a zombie and still "alive" to kill(pid, 0)

    assert_eq!(
        SystemProcessOps.same_uid_alive(pid),
        None,
        "a reaped, exited pid must not read back as alive"
    );
}

#[cfg(windows)]
#[test]
fn same_uid_alive_none_after_process_exits_and_is_reaped() {
    let mut child = spawn_dummy_child();
    let pid = child.id();
    child.end();

    assert_eq!(
        SystemProcessOps.same_uid_alive(pid),
        None,
        "an exited pid must not read back as alive"
    );
}

#[cfg(unix)]
#[test]
fn real_argv_of_dummy_child_is_rejected_by_the_production_matcher() {
    let mut child = spawn_dummy_child();
    let pid = child.id();

    // `spawn` (posix_spawn / CLONE_VFORK) resumes us as soon as the kernel
    // swaps in the child's new mm — before exec has finished, so on a slow
    // box /proc/<pid>/cmdline can still read back empty. Poll (bounded) for
    // exec to complete rather than reading once.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut argv = SystemProcessOps.argv(pid);
    while argv.is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
        argv = SystemProcessOps.argv(pid);
    }
    assert!(
        argv.is_some(),
        "expected to read back argv for our own child; {}",
        argv_diagnostics(pid, &mut child)
    );
    let argv = argv.unwrap();
    assert!(
        !crate::daemon_takeover::cmdline_is_daemon_run(&argv),
        "a `sleep` child must never match the daemon-run matcher: {argv:?}"
    );

    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait();
}

/// Windows reads no command line: the daemon is recognised by being the
/// pipe server, running as this user and running `scenery.exe`.
#[cfg(windows)]
#[test]
fn real_argv_of_dummy_child_is_rejected_by_the_production_matcher() {
    let child = spawn_dummy_child();
    assert_eq!(SystemProcessOps.argv(child.id()), None);
    assert!(!SystemProcessOps.is_daemon_run(child.id()));
}

#[cfg(unix)]
#[test]
fn all_pids_includes_our_own_child() {
    let mut child = spawn_dummy_child();
    let pid = child.id();

    let pids = SystemProcessOps.all_pids();
    assert!(
        pids.contains(&pid),
        "all_pids() should have found our freshly spawned child {pid}"
    );

    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait();
}

/// Windows never scans for a lock holder (only the pipe server is a
/// candidate), so the list is empty by design.
#[cfg(windows)]
#[test]
fn all_pids_includes_our_own_child() {
    let _child = spawn_dummy_child();
    assert!(SystemProcessOps.all_pids().is_empty());
}

#[test]
fn exe_replaced_or_deleted_is_false_for_our_own_still_running_binary() {
    // Only the other process's own exe being deleted counts as stale; our
    // own live binary never does.
    let our_pid = std::process::id();
    assert_ne!(
        SystemProcessOps.exe_replaced_or_deleted(our_pid),
        Some(true),
        "a process must never appear stale relative to its own running binary"
    );
}

#[cfg(unix)]
#[test]
fn exe_replaced_or_deleted_does_not_panic_on_an_unrelated_process() {
    // Contract check only: calling this on a pid outside its intended
    // domain (not a verified `scenery daemon run`) must still return
    // cleanly, never panic — callers are protected from acting on it by
    // `verify_pid`'s prior argv gate, not by this function refusing to run.
    let mut child = spawn_dummy_child();
    let pid = child.id();
    let _ = SystemProcessOps.exe_replaced_or_deleted(pid);
    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait();
}

/// Windows cannot yet tell a renamed-aside image from a normal one, so this
/// is always undetermined.
#[cfg(windows)]
#[test]
fn exe_replaced_or_deleted_does_not_panic_on_an_unrelated_process() {
    let child = spawn_dummy_child();
    assert_eq!(SystemProcessOps.exe_replaced_or_deleted(child.id()), None);
}

#[cfg(unix)]
#[test]
fn kill_on_already_reaped_pid_returns_an_error_not_a_panic() {
    let mut child = spawn_dummy_child();
    let pid = child.id();
    SystemProcessOps.terminate(pid).expect("terminate");
    let _ = child.wait();

    // The pid is gone; signaling it again must be a clean `Err`, never a
    // panic — library code in this crate must not panic (see crate-level
    // policy).
    assert!(SystemProcessOps.kill(pid).is_err());
}

#[cfg(windows)]
#[test]
fn kill_on_already_reaped_pid_returns_an_error_not_a_panic() {
    let mut child = spawn_dummy_child();
    let pid = child.id();
    child.end();
    let (_dir, endpoint) = unique_endpoint();
    assert!(PipeStopKiller::new(endpoint).kill(pid).is_err());
}

#[cfg(windows)]
#[test]
fn is_daemon_run_false_for_a_non_scenery_image() {
    let child = spawn_dummy_child();
    assert!(!SystemProcessOps.is_daemon_run(child.id()));
}

#[cfg(windows)]
#[test]
fn identity_is_stable_and_none_after_exit() {
    let mut child = spawn_dummy_child();
    let pid = child.id();
    let first = SystemProcessOps.identity(pid);
    assert!(first.is_some(), "identity of our own live child");
    assert_eq!(first, SystemProcessOps.identity(pid));
    child.end();
    assert_eq!(SystemProcessOps.identity(pid), None);
}

#[cfg(windows)]
#[test]
fn windows_kill_refuses_a_process_that_is_not_scenery() {
    let child = spawn_dummy_child();
    let (_dir, endpoint) = unique_endpoint();
    let k = PipeStopKiller::new(endpoint);
    assert_eq!(
        k.kill(child.id()).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(SystemProcessOps.same_uid_alive(child.id()), Some(true));
}

/// Our own `ping.exe` copied into `dir` as `scenery.exe`, so its image name
/// passes the `scenery.exe` check while it is plainly not the pipe server.
#[cfg(windows)]
fn spawn_fake_scenery(dir: &std::path::Path) -> ChildGuard {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let ping = std::path::Path::new(&system)
        .join("System32")
        .join("PING.EXE");
    let fake = dir.join("scenery.exe");
    std::fs::copy(&ping, &fake).expect("copy ping.exe into the temp dir as scenery.exe");
    let child = Command::new(&fake)
        .args(["-n", "60", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the fake scenery.exe");
    ChildGuard(child)
}

/// Serve `endpoint` from this test process: every connection that sends a
/// frame sets the returned flag and is acked with this process's pid (the
/// real pipe server pid). Keep the runtime alive for the test.
#[cfg(windows)]
fn serve_acking(
    endpoint: &scenery_ipc::Endpoint,
) -> (
    tokio::runtime::Runtime,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let mut listener = rt
        .block_on(async { scenery_ipc::IpcListener::bind(endpoint) })
        .expect("bind test endpoint");
    let seen = std::sync::Arc::new(AtomicBool::new(false));
    let flag = seen.clone();
    rt.spawn(async move {
        loop {
            let Ok(stream) = listener.accept().await else {
                return;
            };
            let flag = flag.clone();
            tokio::spawn(async move {
                let (mut reader, mut writer) = stream.into_split();
                let mut len = [0u8; 4];
                if reader.read_exact(&mut len).await.is_err() {
                    return;
                }
                flag.store(true, Ordering::SeqCst);
                let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
                if reader.read_exact(&mut buf).await.is_err() {
                    return;
                }
                let body = serde_json::to_vec(&serde_json::json!({
                    "jsonrpc": "2.0", "id": 1,
                    "result": {"stopping": true, "pid": std::process::id()}
                }))
                .unwrap_or_default();
                let _ = writer.write_all(&(body.len() as u32).to_be_bytes()).await;
                let _ = writer.write_all(&body).await;
                let _ = writer.flush().await;
                let mut rest = [0u8; 1];
                let _ = reader.read(&mut rest).await;
            });
        }
    });
    (rt, seen)
}

/// The pipe is served by this test process; asking to stop `ping.exe` must
/// be refused before anything is sent, and `ping.exe` must be left running.
#[cfg(windows)]
#[test]
fn pipe_stop_killer_refuses_when_the_pipe_server_is_another_pid() {
    let child = spawn_dummy_child();
    let (_dir, endpoint) = unique_endpoint();
    let (_rt, stop_seen) = serve_acking(&endpoint);

    let k = PipeStopKiller::new(endpoint);
    let err = k.terminate(child.id()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !stop_seen.load(std::sync::atomic::Ordering::SeqCst),
        "a stop was sent to a pipe server that is not the target pid"
    );
    assert_eq!(SystemProcessOps.same_uid_alive(child.id()), Some(true));
}

/// The target is the pipe server, but its image is not `scenery.exe`: the
/// stop is not sent and no handle is kept, so a kill is refused too.
#[cfg(windows)]
#[test]
fn pipe_stop_killer_sends_nothing_to_a_server_that_is_not_scenery() {
    let (_dir, endpoint) = unique_endpoint();
    let (_rt, stop_seen) = serve_acking(&endpoint);
    let us = std::process::id();

    let k = PipeStopKiller::new(endpoint);
    let err = k.terminate(us).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!stop_seen.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        k.kill(us).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

/// The review's reused-pid case: a same-user `scenery.exe` that is not the
/// pipe server. The whole takeover sequence must end without killing it.
#[cfg(windows)]
#[test]
fn takeover_never_kills_a_scenery_exe_that_is_not_the_pipe_server() {
    use crate::daemon_takeover_signal::{execute_takeover, SystemTakeoverIo, TakeoverResult};

    let dir = tempfile::tempdir().expect("temp dir");
    let child = spawn_fake_scenery(dir.path());
    let pid = child.id();
    assert!(
        SystemProcessOps.is_daemon_run(pid),
        "the fake must pass the image check, so the pipe-server gate is what refuses"
    );
    let (_edir, endpoint) = unique_endpoint();
    let (_rt, stop_seen) = serve_acking(&endpoint);

    let killer = PipeStopKiller::new(endpoint);
    let identity = SystemProcessOps
        .identity(pid)
        .expect("identity of the fake");
    let mut io = SystemTakeoverIo::new(pid, identity, &SystemProcessOps, &killer);
    let result = execute_takeover(
        &mut io,
        Duration::from_millis(300),
        Duration::from_millis(300),
        Duration::from_millis(50),
    );

    assert_ne!(result, TakeoverResult::AcquiredAfterKill);
    assert_ne!(result, TakeoverResult::AcquiredAfterTerm);
    assert_eq!(SystemProcessOps.same_uid_alive(pid), Some(true));
    assert!(!stop_seen.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn wait_for_exit_sees_a_child_exit() {
    let mut child = spawn_dummy_child();
    let pid = child.id();

    // Asserted after the child is ended, so a failure never leaves it running.
    let exited_while_live = wait_for_exit(pid, Duration::from_millis(200));

    #[cfg(unix)]
    {
        let _ = child.kill();
        let _ = child.wait(); // reap, or the zombie still answers kill(pid, 0)
    }
    #[cfg(windows)]
    let _ = child.0.kill();

    let exited_after_kill = wait_for_exit(pid, Duration::from_secs(2));
    assert!(!exited_while_live, "a live child has not exited");
    assert!(exited_after_kill, "the child was killed");
}

#[cfg(target_os = "macos")]
mod macos_argv_parsing {
    use super::super::platform::parse_kern_procargs2;

    /// Build a synthetic `KERN_PROCARGS2` buffer: `argc`, an exec path,
    /// NUL padding, then `argc` NUL-terminated argv strings.
    fn build_buffer(exec_path: &str, args: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(args.len() as i32).to_ne_bytes());
        buf.extend_from_slice(exec_path.as_bytes());
        buf.push(0);
        // A couple of extra NUL padding bytes, as the kernel actually emits.
        buf.extend_from_slice(&[0, 0, 0]);
        for arg in args {
            buf.extend_from_slice(arg.as_bytes());
            buf.push(0);
        }
        buf
    }

    #[test]
    fn parses_argv_matching_daemon_run() {
        let buf = build_buffer("/opt/homebrew/bin/scenery", &["scenery", "daemon", "run"]);
        let argv = parse_kern_procargs2(&buf).expect("should parse");
        assert_eq!(argv, b"scenery\0daemon\0run");
    }

    #[test]
    fn parses_argv_with_trailing_flag() {
        let buf = build_buffer(
            "/opt/homebrew/bin/scenery",
            &["scenery", "daemon", "run", "--foreground"],
        );
        let argv = parse_kern_procargs2(&buf).expect("should parse");
        assert_eq!(argv, b"scenery\0daemon\0run\0--foreground");
        assert!(crate::daemon_takeover::cmdline_is_daemon_run(&argv));
    }

    #[test]
    fn parses_unrelated_process_argv() {
        let buf = build_buffer("/bin/sleep", &["sleep", "30"]);
        let argv = parse_kern_procargs2(&buf).expect("should parse");
        assert_eq!(argv, b"sleep\x0030".to_vec());
        assert!(!crate::daemon_takeover::cmdline_is_daemon_run(&argv));
    }

    #[test]
    fn truncated_buffer_does_not_panic() {
        let mut buf = build_buffer("/bin/sleep", &["sleep", "30"]);
        buf.truncate(buf.len() - 1); // cut off mid-last-arg
        let _ = parse_kern_procargs2(&buf); // must not panic
    }

    #[test]
    fn empty_buffer_returns_none() {
        assert_eq!(parse_kern_procargs2(&[]), None);
    }

    #[test]
    fn negative_argc_returns_none() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(-1i32).to_ne_bytes());
        assert_eq!(parse_kern_procargs2(&buf), None);
    }
}
