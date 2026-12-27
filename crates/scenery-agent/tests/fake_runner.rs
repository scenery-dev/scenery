//! The runner client against `examples/fake-scenery.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use scenery_agent::runner::{run, Runner};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../apps/macos/Fixtures/runner"
);

fn fake_exe() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    let deps = me.parent().unwrap();
    let name = if cfg!(windows) {
        "fake-scenery.exe"
    } else {
        "fake-scenery"
    };
    let exe = deps.parent().unwrap().join("examples").join(name);
    assert!(exe.exists(), "fake runner not built at {}", exe.display());
    exe
}

/// A fresh directory for one test; removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "scenery-agent-fake-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }
}

impl Drop for TempDir {
    // scenery-agent does not depend on scenery-core; this removes the test's own temp folder.
    #[allow(clippy::disallowed_methods)]
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A runner whose children get this test's `FAKE_SCENERY_DIR`. It is passed
/// per runner, not set on this process, so parallel tests do not share it.
fn runner_in(dir: &TempDir) -> Runner {
    Runner::at(fake_exe()).with_env("FAKE_SCENERY_DIR", dir.path().to_string_lossy().as_ref())
}

fn args_lines(log: &str) -> Vec<&str> {
    log.lines().filter(|l| l.starts_with("args")).collect()
}

#[test]
fn status_parses_the_fixture() {
    let dir = TempDir::new();
    std::fs::copy(
        Path::new(FIXTURES).join("status-user-agent-signed-in.json"),
        dir.path().join("status.json"),
    )
    .unwrap();
    let status = runner_in(&dir).status().expect("status parsed");
    assert!(status.signed_in);
    assert_eq!(status.presence, "full_runner");
    assert_eq!(args_lines(&dir.calls()), vec!["args\tstatus\t--json"]);
}

#[test]
fn doctor_parses_the_fixture() {
    let dir = TempDir::new();
    std::fs::copy(
        Path::new(FIXTURES).join("doctor-signed-in.json"),
        dir.path().join("doctor.json"),
    )
    .unwrap();
    let doctor = runner_in(&dir).doctor().expect("doctor parsed");
    assert!(!doctor.checks.is_empty());
    assert_eq!(args_lines(&dir.calls()), vec!["args\tdoctor\t--json"]);
}

#[test]
fn status_bad_json_is_none() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("status.json"), "{\"presence\": ").unwrap();
    assert!(runner_in(&dir).status().is_none());
}

#[test]
fn status_missing_runner_is_none() {
    let runner = Runner::at(std::env::temp_dir().join("no-such-scenery-runner"));
    assert!(runner.status().is_none());
    assert!(!runner.restart().ok);
}

#[cfg(unix)]
fn is_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_alive(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains("fake-scenery")
}

#[test]
fn run_times_out_and_kills_child() {
    let dir = TempDir::new();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let start = Instant::now();
    let out = run(
        &fake_exe(),
        &["pid"],
        &[
            ("FAKE_SCENERY_DIR", &dir_s),
            ("FAKE_SCENERY_SLEEP_MS", "5000"),
        ],
        Duration::from_millis(300),
    )
    .unwrap();
    let took = start.elapsed();
    assert!(out.timed_out);
    assert_eq!(out.code, None);
    assert!(took < Duration::from_secs(2), "took {took:?}");
    let log = dir.calls();
    let pid: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("pid\t"))
        .expect("pid logged")
        .parse()
        .unwrap();
    assert!(!is_alive(pid), "child {pid} still running");
}

#[test]
fn run_returns_when_a_grandchild_keeps_the_pipes_open() {
    let start = Instant::now();
    let out = run(
        &fake_exe(),
        &["spawn"],
        &[("FAKE_SCENERY_SPAWN", "4000")],
        Duration::from_secs(10),
    )
    .unwrap();
    let took = start.elapsed();
    assert!(!out.timed_out);
    assert_eq!(out.code, Some(0));
    assert!(took < Duration::from_secs(3), "took {took:?}");
}

#[test]
fn run_reads_large_output_without_deadlock() {
    let dir = TempDir::new();
    let big = "x".repeat(200 * 1024);
    std::fs::write(dir.path().join("big.json"), &big).unwrap();
    std::fs::write(dir.path().join("big.stderr"), &big).unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let out = run(
        &fake_exe(),
        &["big"],
        &[("FAKE_SCENERY_DIR", &dir_s)],
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(!out.timed_out);
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout.len(), big.len());
    assert_eq!(out.stderr.len(), big.len());
}

#[test]
fn run_reports_the_exit_code() {
    let out = run(
        &fake_exe(),
        &["x"],
        &[("FAKE_SCENERY_EXIT", "3")],
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(out.code, Some(3));
    assert!(!out.timed_out);
}

#[test]
fn pair_code_goes_in_env_not_argv() {
    let dir = TempDir::new();
    let result = runner_in(&dir).pair(Some("https://dev.example"), "PAIR-SECRET-123");
    assert!(result.ok);
    let log = dir.calls();
    let args = args_lines(&log);
    assert_eq!(
        args,
        vec!["args\tauth\tpair\t--registry-url\thttps://dev.example"]
    );
    assert!(!args[0].contains("PAIR-SECRET-123"));
    assert!(log
        .lines()
        .any(|l| l == "env\tSCN_PAIR_CODE=PAIR-SECRET-123"));
}

#[test]
fn other_calls_have_no_pair_code() {
    let dir = TempDir::new();
    let _ = runner_in(&dir).sign_in(None);
    assert!(dir.calls().lines().any(|l| l == "env\tSCN_PAIR_CODE="));
}

fn copy_fixture(dir: &TempDir, fixture: &str, as_name: &str) {
    std::fs::copy(Path::new(FIXTURES).join(fixture), dir.path().join(as_name)).unwrap();
}

#[test]
fn failed_restart_message_is_the_json_report_message() {
    let dir = TempDir::new();
    copy_fixture(&dir, "restart-not-installed.json", "daemon.json");
    let result = runner_in(&dir).with_env("FAKE_SCENERY_EXIT", "2").restart();
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("Scenery's background agent is not installed. Run `scenery daemon install` first.")
    );
    assert_eq!(
        args_lines(&dir.calls()),
        vec!["args\tdaemon\trestart\t--json"]
    );
}

#[test]
fn failed_sign_out_message_is_the_json_report_message() {
    let dir = TempDir::new();
    copy_fixture(&dir, "sign-out-not-signed-in.json", "auth.json");
    let result = runner_in(&dir)
        .with_env("FAKE_SCENERY_EXIT", "1")
        .sign_out(None);
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("Not signed in to https://dev.scenery.dev.")
    );
}

#[test]
fn successful_json_action_has_no_message() {
    let dir = TempDir::new();
    copy_fixture(&dir, "sign-out.json", "auth.json");
    let result = runner_in(&dir).sign_out(None);
    assert!(result.ok);
    assert_eq!(result.message, None);
}

#[test]
fn failure_message_is_the_runner_error_line() {
    // The anyhow path, as `daemon restart` on Windows today: no JSON report,
    // one `scenery: error:` line on stderr.
    let dir = TempDir::new();
    std::fs::write(
        dir.path().join("daemon.stderr"),
        "scenery: error: first\nscenery: error: not yet supported on this platform\nscenery: caused by: x\n",
    )
    .unwrap();
    let result = runner_in(&dir).with_env("FAKE_SCENERY_EXIT", "1").restart();
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("not yet supported on this platform")
    );
}

#[test]
fn failed_sign_in_uses_the_runner_error_line() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("auth.json"), "{\"message\": \"not used\"}").unwrap();
    std::fs::write(
        dir.path().join("auth.stderr"),
        "scenery: error: auth login requires the running daemon\n",
    )
    .unwrap();
    let result = runner_in(&dir)
        .with_env("FAKE_SCENERY_EXIT", "1")
        .sign_in(None);
    assert!(!result.ok);
    assert_eq!(
        result.message.as_deref(),
        Some("auth login requires the running daemon")
    );
}

#[test]
fn failed_restart_with_garbage_stdout_has_no_message() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("daemon.json"), "garbage {").unwrap();
    let result = runner_in(&dir).with_env("FAKE_SCENERY_EXIT", "1").restart();
    assert!(!result.ok);
    assert_eq!(result.message, None);
}

#[test]
fn failure_without_error_line_has_no_message() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("auth.stderr"), "something else\n").unwrap();
    let result = runner_in(&dir)
        .with_env("FAKE_SCENERY_EXIT", "2")
        .sign_out(None);
    assert!(!result.ok);
    assert_eq!(result.message, None);
}

#[test]
fn with_env_cannot_send_a_pair_code_to_other_calls() {
    let dir = TempDir::new();
    let _ = runner_in(&dir)
        .with_env("SCN_PAIR_CODE", "LEAKED")
        .restart();
    let log = dir.calls();
    assert!(!log.contains("LEAKED"));
    assert!(log.lines().any(|l| l == "env\tSCN_PAIR_CODE="));
}

#[test]
fn success_has_no_message() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("auth.stderr"), "scenery: error: ignored\n").unwrap();
    let result = runner_in(&dir).sign_in(None);
    assert!(result.ok);
    assert_eq!(result.message, None);
}

#[test]
fn registry_is_passed_only_when_known() {
    let dir = TempDir::new();
    let runner = runner_in(&dir);
    let _ = runner.sign_in(None);
    let _ = runner.sign_in(Some("https://r.example"));
    let _ = runner.sign_out(None);
    let _ = runner.sign_out(Some("https://r.example"));
    let _ = runner.pair(None, "C");
    let log = dir.calls();
    assert_eq!(
        args_lines(&log),
        vec![
            "args\tauth\tlogin",
            "args\tauth\tlogin\t--registry-url\thttps://r.example",
            "args\tauth\tlogout\t--json",
            "args\tauth\tlogout\t--json\t--registry-url\thttps://r.example",
            "args\tauth\tpair",
        ]
    );
}

#[test]
fn run_keeps_at_most_one_mib_of_each_stream() {
    let dir = TempDir::new();
    let big = "y".repeat(3 * 1024 * 1024);
    std::fs::write(dir.path().join("huge.json"), &big).unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let out = run(
        &fake_exe(),
        &["huge"],
        &[("FAKE_SCENERY_DIR", &dir_s)],
        Duration::from_secs(20),
    )
    .unwrap();
    assert_eq!(
        out.code,
        Some(0),
        "the child is never blocked on a full pipe"
    );
    assert_eq!(out.stdout.len(), 1024 * 1024);
}

/// On Windows the job object ends the child's children too on a timeout.
#[cfg(windows)]
#[test]
fn run_timeout_kills_the_whole_tree() {
    let dir = TempDir::new();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let out = run(
        &fake_exe(),
        &["tree"],
        &[
            ("FAKE_SCENERY_DIR", &dir_s),
            ("FAKE_SCENERY_SPAWN", "20000"),
            ("FAKE_SCENERY_SLEEP_MS", "20000"),
        ],
        Duration::from_millis(1500),
    )
    .unwrap();
    assert!(out.timed_out);
    let log = dir.calls();
    let grandchild: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("spawned\t"))
        .expect("grandchild logged")
        .parse()
        .unwrap();
    assert!(
        !is_alive(grandchild),
        "grandchild {grandchild} still running"
    );
}

/// On Windows, a child that exits by itself does not take what it started
/// down with it (a browser, a daemon).
#[cfg(windows)]
#[test]
fn run_normal_exit_leaves_the_grandchild_running() {
    let dir = TempDir::new();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let out = run(
        &fake_exe(),
        &["tree"],
        &[("FAKE_SCENERY_DIR", &dir_s), ("FAKE_SCENERY_SPAWN", "4000")],
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(out.code, Some(0));
    let log = dir.calls();
    let grandchild: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("spawned\t"))
        .expect("grandchild logged")
        .parse()
        .unwrap();
    assert!(is_alive(grandchild), "grandchild {grandchild} was killed");
}

#[test]
fn sleep_for_limits_the_sleep_to_one_command() {
    let dir = TempDir::new();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let env = [
        ("FAKE_SCENERY_DIR", dir_s.as_str()),
        ("FAKE_SCENERY_SLEEP_MS", "5000"),
        ("FAKE_SCENERY_SLEEP_FOR", "auth"),
    ];
    let start = Instant::now();
    let out = run(
        &fake_exe(),
        &["status", "--json"],
        &env,
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(out.code, Some(0));
    assert!(start.elapsed() < Duration::from_secs(2));
    let out = run(
        &fake_exe(),
        &["auth", "login"],
        &env,
        Duration::from_millis(500),
    )
    .unwrap();
    assert!(out.timed_out);
}

/// On Windows, a sign-in-style call (`Scope::ChildOnly`) that times out
/// ends its direct child only: a grandchild (the browser it opened) keeps
/// running. It is in no job of the tray's, so the tray dying cannot end it
/// either.
#[cfg(windows)]
#[test]
fn child_only_timeout_spares_the_grandchild() {
    use scenery_agent::runner::{run_scoped, Scope};
    let dir = TempDir::new();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let out = run_scoped(
        &fake_exe(),
        &["auth", "login"],
        &[
            ("FAKE_SCENERY_DIR", &dir_s),
            ("FAKE_SCENERY_SPAWN", "8000"),
            ("FAKE_SCENERY_SLEEP_MS", "20000"),
        ],
        Duration::from_millis(1500),
        Scope::ChildOnly,
    )
    .unwrap();
    assert!(out.timed_out);
    let log = dir.calls();
    let child: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("pid\t"))
        .expect("child logged")
        .parse()
        .unwrap();
    let grandchild: u32 = log
        .lines()
        .find_map(|l| l.strip_prefix("spawned\t"))
        .expect("grandchild logged")
        .parse()
        .unwrap();
    assert!(!is_alive(child), "child {child} still running");
    assert!(is_alive(grandchild), "grandchild {grandchild} was killed");
}
