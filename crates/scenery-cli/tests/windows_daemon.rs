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

/// What a mock backend saw, one `"<METHOD> <path> <body>"` per request.
type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// A mock backend for a signed-in daemon. `snapshot` answers the SSE stream
/// and the snapshot route, and `live` (raw SSE text) follows the snapshot
/// on the stream; each `(skill_id, version, tar.gz)` in `artifacts` is
/// served unsigned (metadata, then download; the daemon takes it with
/// `SCENERY_INSECURE_UNSIGNED=1`); everything else answers `{}`.
struct Backend {
    server: mockito::ServerGuard,
    seen: Seen,
    _mocks: Vec<mockito::Mock>,
}

impl Backend {
    fn new(snapshot: &serde_json::Value, artifacts: &[(&str, &str, Vec<u8>)]) -> Backend {
        Backend::with_live(snapshot, artifacts, "")
    }

    fn with_live(
        snapshot: &serde_json::Value,
        artifacts: &[(&str, &str, Vec<u8>)],
        live: &str,
    ) -> Backend {
        use sha2::{Digest, Sha256};
        let mut server = mockito::Server::new();
        let url = server.url();
        let snapshot = snapshot.to_string();
        let mut files: std::collections::HashMap<String, Vec<u8>> = Default::default();
        for (id, version, tgz) in artifacts {
            let dl = format!("/dl/{id}-{version}.cskill");
            let meta = serde_json::json!({
                "skill_id": id, "version": version,
                "download_url": format!("{url}{dl}"),
                "sha256": hex::encode(Sha256::digest(tgz)),
                "size_bytes": tgz.len(),
            });
            files.insert(
                format!("/skills/{id}/versions/{version}"),
                meta.to_string().into_bytes(),
            );
            files.insert(dl, tgz.clone());
        }
        let files = std::sync::Arc::new(files);
        let seen: Seen = Default::default();
        // One catch-all per method (mockito matches the method exactly);
        // each records the request and answers by path.
        let mut mocks = Vec::new();
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            let (record, snap, files, live) = (
                std::sync::Arc::clone(&seen),
                snapshot.clone(),
                std::sync::Arc::clone(&files),
                live.to_string(),
            );
            mocks.push(
                server
                    .mock(method, mockito::Matcher::Any)
                    .with_status(200)
                    .with_header("content-type", "text/event-stream")
                    .with_body_from_request(move |req| {
                        let path = req.path().to_string();
                        let body = req
                            .utf8_lossy_body()
                            .map(|b| b.into_owned())
                            .unwrap_or_default();
                        record
                            .lock()
                            .unwrap()
                            .push(format!("{} {path} {body}", req.method()));
                        if let Some(b) = files.get(&path) {
                            b.clone()
                        } else if path.starts_with("/api/devices/register") {
                            br#"{"device_id":"win-test-device"}"#.to_vec()
                        } else if path.starts_with("/api/sync/events") {
                            format!("event: snapshot\ndata: {snap}\n\n{live}").into_bytes()
                        } else if path.starts_with("/api/sync/snapshot") {
                            snap.clone().into_bytes()
                        } else {
                            b"{}".to_vec()
                        }
                    })
                    .create(),
            );
        }
        Backend {
            server,
            seen,
            _mocks: mocks,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

const SKILL_ID: &str = "win-test-skill";
const SKILL_INSTALL_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

/// The test skill's artifact: a SKILL.md and one script, as a tar.gz.
fn skill_artifact() -> Vec<u8> {
    let src = tempfile::tempdir().unwrap();
    std::fs::write(
        src.path().join("SKILL.md"),
        format!(
            "---\nname: {SKILL_ID}\ndescription: A catalog skill for the Windows test\n\
             metadata:\n  scenery:\n    version: 1.0.0\n---\nbody\n"
        ),
    )
    .unwrap();
    std::fs::create_dir_all(src.path().join("scripts")).unwrap();
    std::fs::write(
        src.path().join("scripts").join("run.ps1"),
        "Write-Output hi\n",
    )
    .unwrap();
    scenery_core::pack::pack_dir_to_tar_gz(src.path()).unwrap()
}

fn skill_installation() -> serde_json::Value {
    serde_json::json!({
        "installation_id": SKILL_INSTALL_ID,
        "skill_id": SKILL_ID,
        "version": "1.0.0",
        "state": "desired"
    })
}

/// What one profile path looks like: its modification time, `None` when
/// it is missing.
type Stamp = Option<Option<std::time::SystemTime>>;

/// What a profile holds where these tests could write: each AI-client entry
/// at the top, the two skills folders, and the test skill's folder in each
/// with everything inside it (links listed, never followed), each with its
/// modification time. Read only.
fn profile_state(home: &Path) -> Vec<(String, Stamp)> {
    fn stamp(p: &Path) -> Stamp {
        p.symlink_metadata().ok().map(|m| m.modified().ok())
    }
    fn tree(dir: &Path, out: &mut Vec<(String, Stamp)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            out.push((p.display().to_string(), stamp(&p)));
            let is_dir = p.symlink_metadata().is_ok_and(|m| m.file_type().is_dir());
            if is_dir && out.len() < 10_000 {
                tree(&p, out);
            }
        }
    }
    let mut out: Vec<(String, Stamp)> = [
        ".claude",
        ".claude.json",
        ".agents",
        ".cursor",
        ".codex",
        ".gemini",
    ]
    .into_iter()
    .map(|p| (p.to_string(), stamp(&home.join(p))))
    .collect();
    for root in [
        home.join(".agents").join("skills"),
        home.join(".claude").join("skills"),
    ] {
        out.push((root.display().to_string(), stamp(&root)));
        let skill = root.join(SKILL_ID);
        out.push((skill.display().to_string(), stamp(&skill)));
        // A link here (a junction) is listed above, not followed.
        if skill
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_dir())
        {
            tree(&skill, &mut out);
        }
    }
    out
}

/// The first request that carries `home` unmasked. Matched by the folder's
/// own name (a unique `.tmpXXXXXX`), which reads the same with either
/// separator, a `\\?\` prefix or the doubled backslashes of a JSON body.
fn carries_home<'a>(requests: &'a [String], home: &Path) -> Option<&'a String> {
    let name = home.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.len() >= 6, "a temp folder name unique enough: {name}");
    requests.iter().find(|r| r.contains(&name))
}

/// The upload check can fail: a JSON body that carries the home (its
/// backslashes doubled, as every JSON encoder writes them) is caught, which
/// a match on the raw path text never does.
#[test]
fn the_upload_check_sees_a_home_in_a_json_body() {
    let home = tempfile::tempdir().unwrap();
    let body = serde_json::json!({"path": home.path().join("x").display().to_string()});
    let request = format!("POST /api/runner/discoveries {body}");
    assert!(
        !request.contains(&home.path().display().to_string()),
        "the raw path text is not in a JSON body: {request}"
    );
    assert_eq!(
        carries_home(std::slice::from_ref(&request), home.path()),
        Some(&request)
    );
    let clean = r#"POST /api/x {"path":"~\\.claude"}"#.to_string();
    assert_eq!(carries_home(&[clean], home.path()), None);
}

/// The profile check can fail at the depth the daemon writes: a rewrite two
/// levels inside an existing skill folder, and a skill folder made inside an
/// existing skills folder. Temp folders only.
#[test]
fn the_profile_check_sees_a_write_inside_an_existing_skills_folder() {
    let home = tempfile::tempdir().unwrap();
    let skill = home.path().join(".claude").join("skills").join(SKILL_ID);
    std::fs::create_dir_all(skill.join("scripts")).unwrap();
    std::fs::write(skill.join("scripts").join("run.ps1"), "a").unwrap();
    std::fs::create_dir_all(home.path().join(".agents").join("skills")).unwrap();
    let before = profile_state(home.path());
    assert_eq!(profile_state(home.path()), before, "steady when untouched");
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(skill.join("scripts").join("run.ps1"), "b").unwrap();
    assert_ne!(
        profile_state(home.path()),
        before,
        "a rewrite two levels in"
    );
    let before = profile_state(home.path());
    std::fs::create_dir_all(home.path().join(".agents").join("skills").join(SKILL_ID)).unwrap();
    assert_ne!(profile_state(home.path()), before, "a new skill folder");
}

/// A signed-in daemon (PAT) in `h`'s data folder with `home` as its home
/// folder (`SCENERY_TEST_HOME`, debug builds only), against `backend`, with
/// unsigned artifacts allowed. The PAT goes in the child's environment only.
fn start_signed_in<'a>(h: &'a Harness, home: &Path, backend: &Backend) -> DaemonGuard<'a> {
    start_signed_in_with(h, home, backend, &[])
}

/// [`start_signed_in`] with extra environment for the child (a log filter).
fn start_signed_in_with<'a>(
    h: &'a Harness,
    home: &Path,
    backend: &Backend,
    env: &[(&str, &str)],
) -> DaemonGuard<'a> {
    let mut cmd = h.command(&["daemon", "run", "--foreground"]);
    cmd.envs(env.iter().copied());
    cmd.env_remove("SCENERY_DISABLE_FILESYSTEM_RECONCILER")
        .env("SCENERY_REGISTRY_URL", backend.server.url())
        .env("SCENERY_TOKEN", "scn_pat_windows_test")
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env(scenery_core::trust::INSECURE_UNSIGNED_ENV, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    DaemonGuard {
        h,
        child: Some(cmd.spawn().unwrap()),
    }
}

/// Polls `done` every 200 ms for up to `within`; fails with `what`, the
/// requests and the log if it never holds or the daemon exits.
fn wait_until(
    d: &mut DaemonGuard<'_>,
    backend: &Backend,
    within: Duration,
    what: &str,
    mut done: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + within;
    while !done() {
        if let Some(status) = d.child().try_wait().unwrap() {
            panic!("daemon exited ({status}); log: {}", d.h.log());
        }
        assert!(
            Instant::now() < deadline,
            "{what} not within {within:?}; requests: {:?}\nlog: {}",
            backend.requests(),
            d.h.log()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The skill's two places in a home: the real copy and Claude Code's link.
fn skill_places(home: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        home.join(".agents").join("skills").join(SKILL_ID),
        home.join(".claude").join("skills").join(SKILL_ID),
    )
}

/// The install status PATCH for the test skill with state `installed`.
fn reported_installed(requests: &[String]) -> bool {
    requests.iter().any(|r| {
        r.starts_with(&format!("PATCH /api/installations/{SKILL_INSTALL_ID} "))
            && r.contains(r#""state":"installed""#)
    })
}

/// A daemon signed in with a PAT against a mock backend whose snapshot wants
/// one skill and one MCP server: the skill is delivered (a real copy in
/// `~/.agents/skills`, a junction to it at `~/.claude/skills`, the install
/// reported `installed`), the MCP server is held by the client config gate
/// (no `~/.claude.json`, nothing recorded, nothing reported for it, the hold
/// in the log), and the real profile is untouched.
#[test]
fn signed_in_daemon_delivers_a_skill_and_holds_mcp() {
    let h = Harness::new();
    let home = tempfile::tempdir().unwrap();
    let real_home = dirs_home();
    let real_before = profile_state(&real_home);

    let mcp_install_id = "650e8400-e29b-41d4-a716-446655440000";
    let mcp = serde_json::json!({
        "installation_id": mcp_install_id,
        "mcp_server_id": "750e8400-e29b-41d4-a716-446655440000",
        "mcp_server_name": "Win Test Server",
        "package_source": "npm:@example/win-test-mcp",
        "version_pin": null,
        "server_config": {"command": "npx", "args": ["-y", "@example/win-test-mcp"]},
        "auth_type": "none",
        "gateway_server_id": null,
        "state": "desired"
    });
    let snapshot = serde_json::json!({
        "installations": [skill_installation()],
        "mcp_installations": [mcp],
        "plugin_installations": [],
        "revocations": []
    });
    // The same server as a live event too: the reconciler logs its hold of a
    // live MCP event by name (a snapshot's MCP work is skipped silently).
    let live = format!("event: install_mcp\ndata: {mcp}\n\n");
    let backend = Backend::with_live(&snapshot, &[(SKILL_ID, "1.0.0", skill_artifact())], &live);
    let mut d = start_signed_in_with(
        &h,
        home.path(),
        &backend,
        &[("RUST_LOG", "info,scenery_daemon::sync::reconciler=debug")],
    );

    let (real, link) = skill_places(home.path());
    wait_until(
        &mut d,
        &backend,
        Duration::from_secs(30),
        "the skill delivered and reported installed",
        || {
            scenery_core::links::points_at(&link, &real)
                && real.join("SKILL.md").is_file()
                && reported_installed(&backend.requests())
        },
    );
    // A moment for anything else the snapshot would have started.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());

    let log = h.log();
    let requests = backend.requests();
    // The link is a junction (no privilege needed), and the copy is whole.
    assert!(
        matches!(
            scenery_core::reparse::classify(&link),
            Ok(scenery_core::reparse::Entry::Link(
                scenery_core::reparse::LinkKind::Junction
            ))
        ),
        "{:?}",
        scenery_core::reparse::classify(&link)
    );
    assert!(real.join("scripts").join("run.ps1").is_file());
    assert!(real.join(".scenery-managed.json").is_file(), "the sidecar");
    // The MCP server is held by the client config gate, whether or not this
    // machine has `npx`: the hold's own line names the live MCP event, and
    // nothing was sent for it. Any run of the MCP install handler reports
    // `installing` (`PATCH /api/mcp-installations/<id>`) before it starts
    // anything, so no such request means the handler never ran.
    let held_mcp: Vec<_> = log
        .lines()
        .filter(|l| {
            l.contains("reconciler: held on Windows") && l.contains("event=\"install_mcp\"")
        })
        .collect();
    assert!(
        !held_mcp.is_empty(),
        "the MCP hold was not logged; log: {log}"
    );
    assert!(!home.path().join(".claude.json").exists());
    for r in &requests {
        assert!(
            !r.contains("/api/mcp-installations"),
            "{r}; all: {requests:?}"
        );
        assert!(!r.contains(mcp_install_id), "{r}; all: {requests:?}");
    }
    let conn = rusqlite::Connection::open(h.root().join("state.db")).unwrap();
    let mcp: i64 = conn
        .query_row("SELECT COUNT(*) FROM mcp_installations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mcp, 0, "the MCP server is not recorded as installed");
    let skills: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = ?1",
            [SKILL_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(skills, 1);
    // The gate's warning, once per process (it is logged for any event the
    // reconciler sees, so it shows the gate is closed, not why MCP was held).
    let warned: Vec<_> = log
        .lines()
        .filter(|l| {
            l.contains(scenery_core::platform::WINDOWS_NOT_READY)
                && l.contains("entry_point=\"reconciler (MCP and plugin events)\"")
        })
        .collect();
    assert_eq!(
        warned.len(),
        1,
        "the gate's warning, once: {warned:?}\nlog: {log}"
    );
    assert!(warned[0].contains("WARN"), "{}", warned[0]);
    // No uploaded string carries the test home unmasked.
    assert_eq!(carries_home(&requests, home.path()), None, "unmasked home");
    assert_eq!(
        profile_state(&real_home),
        real_before,
        "the real profile changed"
    );
}

/// A Windows build that held all file work recorded IT's revoke of an
/// installed skill (the `artifact_revocations` row) and left the skill in
/// place: its marker row and sidecar, the real copy and Claude Code's
/// junction. The state is made the way a daemon makes it (a first run
/// installs the skill), then the revoke is recorded with the daemon stopped,
/// as that build's revoke handler did. A daemon of this build, against a
/// snapshot that carries the revocation (and still lists the install),
/// takes the skill out within 30 s (its marker row and sidecar prove the
/// folder is Scenery's), does not put it back, and records the revoke
/// applied: a later pass over the unchanged home has nothing due.
#[test]
fn a_revoke_recorded_while_the_gate_was_closed_is_applied_when_it_opens() {
    let h = Harness::new();
    let home = tempfile::tempdir().unwrap();
    let real_home = dirs_home();
    let real_before = profile_state(&real_home);
    let (real, link) = skill_places(home.path());

    // The skill as an earlier run left it.
    {
        let snapshot = serde_json::json!({
            "installations": [skill_installation()],
            "mcp_installations": [],
            "plugin_installations": [],
            "revocations": []
        });
        let backend = Backend::new(&snapshot, &[(SKILL_ID, "1.0.0", skill_artifact())]);
        let mut d = start_signed_in(&h, home.path(), &backend);
        wait_until(
            &mut d,
            &backend,
            Duration::from_secs(30),
            "the first run installed the skill",
            || {
                scenery_core::links::points_at(&link, &real)
                    && reported_installed(&backend.requests())
            },
        );
        assert_eq!(d.stop(), Some(0), "log: {}", h.log());
    }
    let db = h.root().join("state.db");
    let marker_rows = |db: &Path| -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' AND slug = ?1",
                [SKILL_ID],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(marker_rows(&db), 1, "the marker row");
    assert!(real.join(".scenery-managed.json").is_file(), "the sidecar");
    assert!(matches!(
        scenery_core::reparse::classify(&link),
        Ok(scenery_core::reparse::Entry::Link(
            scenery_core::reparse::LinkKind::Junction
        ))
    ));
    // The revoke the gated build recorded: the row only, nothing applied.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO artifact_revocations (artifact_type, artifact_key, version, revoked_at) \
             VALUES ('skill', ?1, '', CURRENT_TIMESTAMP)",
            [SKILL_ID],
        )
        .unwrap();
    let log_before = h.log().len();

    let snapshot = serde_json::json!({
        "installations": [skill_installation()],
        "mcp_installations": [],
        "plugin_installations": [],
        "revocations": [{"artifact_type": "skill", "artifact_key": SKILL_ID, "version": null}]
    });
    let backend = Backend::new(&snapshot, &[(SKILL_ID, "1.0.0", skill_artifact())]);
    let mut d = start_signed_in(&h, home.path(), &backend);
    wait_until(
        &mut d,
        &backend,
        Duration::from_secs(30),
        "the revoked skill out of both places",
        || real.symlink_metadata().is_err() && link.symlink_metadata().is_err(),
    );
    // Applied: a later pass over the unchanged home has nothing due. The
    // teardown itself changed the home, so that is the pass after the next.
    let settled = "entries=1 due=0 new_sweep=\"no\"";
    wait_until(
        &mut d,
        &backend,
        Duration::from_secs(30),
        "a pass with the revoke applied",
        || {
            h.log().get(log_before..).is_some_and(|l| {
                l.lines()
                    .any(|x| x.contains("revocation redelivery") && x.contains(settled))
            })
        },
    );
    assert_eq!(d.stop(), Some(0), "log: {}", h.log());

    let log = h.log();
    let log = log
        .get(log_before..)
        .expect("the log still holds the first run's text at its start");
    assert!(
        real.symlink_metadata().is_err() && link.symlink_metadata().is_err(),
        "put back after the revoke"
    );
    assert_eq!(marker_rows(&db), 0, "the marker row went with it");
    assert!(
        !log.contains("not applied"),
        "the sweep found the skill still there: {log}"
    );
    // The copy was exactly what Scenery installed from the catalog (nobody
    // edited it), so nothing of the user's was in it: it is removed, not
    // backed up, on every platform (`pusher::remove_skill_locked` backs up
    // only an own or handed-over skill, or one with an online-only file).
    let backups = h.root().join("restore-backups");
    let mut kept = Vec::new();
    let mut stack = vec![backups.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "SKILL.md") {
                kept.push(p);
            }
        }
    }
    assert!(
        kept.iter().all(|p| !p.to_string_lossy().contains(SKILL_ID)),
        "an unedited catalog copy was backed up: {kept:?}"
    );
    // Nothing reinstalled it: no second `installed` report from this run.
    assert!(
        !reported_installed(&backend.requests()),
        "reinstalled after the revoke: {:?}",
        backend.requests()
    );
    assert_eq!(
        profile_state(&real_home),
        real_before,
        "the real profile changed"
    );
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
