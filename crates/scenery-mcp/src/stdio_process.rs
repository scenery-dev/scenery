//! Child-process wrapper for stdio MCP backends.
//!
//! `StdioProcess` spawns and manages a child MCP server process, communicating
//! with it over line-delimited JSON-RPC on stdin/stdout.
//!
//! # Protocol
//!
//! Each message is a single UTF-8 JSON object followed by `\n`. This matches
//! the protocol used by most MCP servers (newline-delimited JSON-RPC).
//!
//! # Timeout handling
//!
//! Reading from a blocking pipe can hang forever if the backend stalls. We
//! move the stdout reader into a background thread and communicate via a
//! `std::sync::mpsc::channel`. The caller uses `recv_timeout` so a hung
//! backend is detected after `READ_TIMEOUT`.
//!
//! # Async usage
//!
//! `StdioProcess` is synchronous internally (blocking I/O). Callers in an
//! async context must wrap calls with `tokio::task::spawn_blocking`.

use crate::aggregator::ToolDefinition;
use anyhow::{bail, Context, Result};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, BufWriter, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use tracing::{debug, warn};

/// Timeout for a single JSON-RPC read from a backend process.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Timeout for the initial `initialize` handshake.
const INIT_TIMEOUT: Duration = Duration::from_secs(15);

/// Variables of the runner's own that no MCP server child inherits:
/// `SCENERY_TOKEN` is the runner's sign-in secret (every platform), and the
/// two Windows opt-ins only tell the daemon itself that it may run in session
/// 0 or elevated.
pub(crate) const RUNNER_ONLY_ENV: [&str; 3] = [
    "SCENERY_TOKEN",
    "SCENERY_ALLOW_SESSION_0",
    "SCENERY_ALLOW_ELEVATED",
];

/// The command for a stdio MCP child: `command` with `args`, the runner-only
/// variables removed from the inherited environment, then `env` layered on
/// top (a value the server's own configuration sets is kept), and the
/// working directory `dir` when one is given (otherwise inherited).
pub(crate) fn build_command(
    command: &str,
    args: &[impl AsRef<str>],
    env: &HashMap<String, String>,
    dir: Option<&std::path::Path>,
) -> Command {
    let mut cmd = Command::new(command);
    for arg in args {
        cmd.arg(arg.as_ref());
    }
    for name in RUNNER_ONLY_ENV {
        cmd.env_remove(name);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    cmd
}

/// Windows: the folder a stdio MCP child starts in. The daemon's own working
/// directory is its owner-only data folder; a child started there would drop
/// relative-path files beside `state.db` and hold the folder open against
/// uninstall. The user's home when it is a folder, else the temp folder.
#[cfg(any(windows, test))]
pub(crate) fn windows_child_dir(
    home: Option<&std::path::Path>,
    temp: &std::path::Path,
) -> std::path::PathBuf {
    match home {
        Some(home) if home.is_dir() => home.to_path_buf(),
        _ => temp.to_path_buf(),
    }
}

/// The working directory `spawn` gives a child: on Windows
/// [`windows_child_dir`] of the user's home and temp folders; on Unix `None`
/// (inherited, unchanged).
fn child_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        Some(windows_child_dir(
            scenery_ipc::home::home_dir().as_deref(),
            &std::env::temp_dir(),
        ))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

// ── StdioProcess ──────────────────────────────────────────────────────────────

/// A live child MCP server process communicating over stdio JSON-RPC.
///
/// Owns the child handle, a buffered writer to stdin, and a channel receiver
/// that drains lines from a background reader thread on stdout.
#[derive(Debug)]
pub struct StdioProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    /// Lines received from the child's stdout via the reader thread.
    rx: Receiver<String>,
    /// Monotonically increasing JSON-RPC request ID.
    next_id: u64,
    /// Whether we have successfully completed the MCP initialize handshake.
    initialized: bool,
    /// The child has been waited for (its pid may be reused from now on).
    reaped: bool,
}

impl StdioProcess {
    // ── Construction ──────────────────────────────────────────────────────────

    /// Spawn a child process and return a `StdioProcess` connected to it.
    ///
    /// Environment variables from `env` are layered on top of the current
    /// process environment (inherited) rather than replacing it.
    ///
    /// The child never inherits the runner's own variables
    /// ([`RUNNER_ONLY_ENV`], the sign-in token included), and on Windows it
    /// starts in the user's home folder rather than the daemon's owner-only
    /// data folder (see [`build_command`]).
    pub fn spawn(
        command: &str,
        args: &[impl AsRef<str>],
        env: &HashMap<String, String>,
    ) -> Result<Self> {
        let mut cmd = build_command(command, args, env, child_dir().as_deref());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so everything it starts (`npx` starts `node`,
        // a shell starts the server) can be stopped with it.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        // No parent-death signal: PR_SET_PDEATHSIG fires when the spawning
        // THREAD exits, and tokio's blocking threads retire after a short idle,
        // which would kill healthy servers. If the daemon dies, the child reads
        // EOF on its stdin (Linux and macOS alike) and a well-behaved MCP
        // server exits on that. Normal teardown stops the whole group (`killpg`).

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn stdio backend '{command}'"))?;

        let child_stdin = child
            .stdin
            .take()
            .context("child process did not open a stdin pipe")?;
        let child_stdout = child
            .stdout
            .take()
            .context("child process did not open a stdout pipe")?;

        let rx = spawn_reader_thread(child_stdout);

        Ok(Self {
            child,
            stdin: BufWriter::new(child_stdin),
            rx,
            next_id: 1,
            initialized: false,
            reaped: false,
        })
    }

    // ── Public API ────────────────────────────────────────────────────────────

    /// Perform the MCP `initialize` handshake.
    ///
    /// Must be called before `list_tools` or `call_tool`. Calling it a second
    /// time is a no-op (idempotent).
    pub fn initialize(&mut self) -> Result<()> {
        if self.initialized {
            return Ok(());
        }
        let id = self.next_id();
        self.send_request(
            id,
            "initialize",
            serde_json::json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "scenery-mcp-aggregator",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
        .context("failed to send initialize request")?;

        let resp = self
            .recv_line(INIT_TIMEOUT)
            .context("no response to initialize request")?;
        let body: serde_json::Value =
            serde_json::from_str(&resp).context("initialize response is not valid JSON")?;

        if body.get("error").is_some() {
            bail!(
                "backend rejected initialize: {}",
                body["error"]["message"].as_str().unwrap_or("unknown error")
            );
        }

        // Send the required `notifications/initialized` notification (no response expected).
        self.send_notification("notifications/initialized")
            .context("failed to send initialized notification")?;

        self.initialized = true;
        debug!("MCP initialize handshake complete");
        Ok(())
    }

    /// Fetch the tool list from the backend via `tools/list`.
    ///
    /// Calls `initialize` automatically if not already done.
    pub fn list_tools(&mut self) -> Result<Vec<ToolDefinition>> {
        self.ensure_initialized()?;

        let id = self.next_id();
        self.send_request(id, "tools/list", serde_json::json!({}))
            .context("failed to send tools/list request")?;

        let body = self
            .recv_matching_response(id)
            .context("no response to tools/list")?;

        if let Some(err) = body.get("error") {
            bail!("backend returned JSON-RPC error on tools/list: {err}");
        }

        let tools = extract_tools_from_response(&body);
        debug!(count = tools.len(), "received tool list from backend");
        Ok(tools)
    }

    /// Call a named tool on the backend.
    ///
    /// Returns the raw `result` value from the JSON-RPC response.
    /// Calls `initialize` automatically if not already done.
    pub fn call_tool(
        &mut self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.ensure_initialized()?;

        let id = self.next_id();
        self.send_request(
            id,
            "tools/call",
            serde_json::json!({"name": name, "arguments": arguments}),
        )
        .with_context(|| format!("failed to send tools/call for '{name}'"))?;

        let body = self
            .recv_matching_response(id)
            .with_context(|| format!("no response to tools/call '{name}'"))?;

        if let Some(err) = body.get("error") {
            bail!(
                "backend returned JSON-RPC error: {}",
                err["message"].as_str().unwrap_or("unknown")
            );
        }

        Ok(body
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    /// Returns true if the child process is still running.
    pub fn is_alive(&mut self) -> bool {
        // The server is gone: what it started must not outlive it. The group
        // is signalled while the exited child is still unreaped, so its pid
        // (the group id) cannot have been reused yet.
        if self.exited_unreaped() {
            self.stop_group();
        }
        match self.child.try_wait() {
            Ok(None) => true, // still running
            Ok(Some(_)) | Err(_) => {
                self.reaped = true;
                false
            }
        }
    }

    /// Unix: the child has exited but has not been waited for yet (peeks with
    /// `WNOWAIT`, so it stays a zombie and keeps its pid).
    #[cfg(unix)]
    fn exited_unreaped(&self) -> bool {
        if self.reaped {
            return false;
        }
        let pid: libc::id_t = self.child.id();
        // SAFETY: waitid only fills `info`; zeroed is a valid siginfo_t and
        // WNOWAIT leaves the child waitable.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let r = libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            );
            r == 0 && siginfo_pid(&info) != 0
        }
    }

    #[cfg(not(unix))]
    fn exited_unreaped(&self) -> bool {
        false
    }

    /// SIGKILL everything in the child's process group (Unix). A no-op where
    /// there are no groups; the direct child is killed separately.
    #[cfg(unix)]
    fn stop_group(&self) {
        if self.reaped {
            return; // the pid may belong to something else by now
        }
        if let Ok(pid) = i32::try_from(self.child.id()) {
            // SAFETY: killpg only sends a signal; `pid` is this child's group,
            // made with `process_group(0)`, and the child is not reaped yet so
            // the id cannot belong to another process.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }

    #[cfg(not(unix))]
    fn stop_group(&self) {}

    /// Gracefully shut down the backend: kill the child if still running.
    ///
    /// Drops the stdin pipe first so the child receives EOF, giving it a
    /// chance to exit cleanly before we send SIGKILL (on Unix).
    pub fn shutdown(&mut self) -> Result<()> {
        if !self.is_alive() {
            return Ok(());
        }
        // Flush any buffered writes so the child receives them before EOF.
        let _ = self.stdin.flush();
        // Kill forcefully — cross-platform (SIGKILL on Unix, TerminateProcess on Windows).
        self.stop_group();
        self.child.kill().unwrap_or(());
        let _ = self.child.wait();
        self.reaped = true;
        debug!("stdio backend process terminated");
        Ok(())
    }

    // ── Private helpers ───────────────────────────────────────────────────────

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn ensure_initialized(&mut self) -> Result<()> {
        if !self.initialized {
            self.initialize()
                .context("auto-initialize before tool operation failed")?;
        }
        Ok(())
    }

    /// Serialize and write a JSON-RPC request to the child's stdin.
    fn send_request(&mut self, id: u64, method: &str, params: serde_json::Value) -> Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let line = serde_json::to_string(&msg).context("failed to serialize JSON-RPC request")?;
        self.stdin
            .write_all(line.as_bytes())
            .context("failed to write to child stdin")?;
        self.stdin
            .write_all(b"\n")
            .context("failed to write newline to child stdin")?;
        self.stdin.flush().context("failed to flush child stdin")?;
        Ok(())
    }

    /// Serialize and write a JSON-RPC notification (no id, no response expected).
    fn send_notification(&mut self, method: &str) -> Result<()> {
        let msg = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        let line = serde_json::to_string(&msg).context("failed to serialize notification")?;
        self.stdin
            .write_all(line.as_bytes())
            .context("failed to write notification to child stdin")?;
        self.stdin
            .write_all(b"\n")
            .context("failed to write newline to child stdin")?;
        self.stdin.flush().context("failed to flush child stdin")?;
        Ok(())
    }

    /// Read the next line from the reader-thread channel with a timeout.
    fn recv_line(&self, timeout: Duration) -> Result<String> {
        self.rx
            .recv_timeout(timeout)
            .with_context(|| format!("backend read timed out after {timeout:?}"))
    }

    /// Read frames until we get a JSON-RPC response with the requested `id`,
    /// skipping any notifications (no `id`) or stray frames that arrive in
    /// between. Some MCP servers (e.g. @modelcontextprotocol/server-everything)
    /// emit a `notifications/tools/list_changed` immediately after initialize
    /// or between request-response pairs — without this skip-loop, that
    /// notification would be consumed as the response and discovery would
    /// fail with "missing result.tools array".
    fn recv_matching_response(&self, expected_id: u64) -> Result<serde_json::Value> {
        loop {
            let line = self.recv_line(READ_TIMEOUT)?;
            let body: serde_json::Value = serde_json::from_str(&line)
                .with_context(|| format!("backend produced invalid JSON: {line}"))?;
            // Notifications have no `id`; skip them.
            let Some(id_val) = body.get("id") else {
                debug!(
                    method = body.get("method").and_then(|m| m.as_str()).unwrap_or("?"),
                    "skipping notification while awaiting response"
                );
                continue;
            };
            // Compare by numeric value; ids are u64 in our send_request.
            if id_val.as_u64() == Some(expected_id) {
                return Ok(body);
            }
            debug!(
                got = id_val.to_string(),
                expected = expected_id,
                "skipping stray response with non-matching id"
            );
        }
    }
}

impl Drop for StdioProcess {
    fn drop(&mut self) {
        if self.is_alive() {
            // Normal when a backend is replaced or the daemon stops.
            debug!("StdioProcess dropped while child is still running — killing it and its group");
            self.stop_group();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

#[cfg(all(unix, target_os = "linux"))]
unsafe fn siginfo_pid(info: &libc::siginfo_t) -> i32 {
    // SAFETY: caller passes an initialised siginfo_t from waitid.
    unsafe { info.si_pid() }
}

#[cfg(all(unix, not(target_os = "linux")))]
unsafe fn siginfo_pid(info: &libc::siginfo_t) -> i32 {
    info.si_pid
}

// ── Background reader thread ───────────────────────────────────────────────────

/// Spawn a background thread that reads lines from `stdout` and sends them
/// through the returned `Receiver`. The thread exits when stdout closes (EOF).
fn spawn_reader_thread(stdout: ChildStdout) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(l) if !l.trim().is_empty() => {
                    if tx.send(l).is_err() {
                        break; // receiver dropped — stop reading
                    }
                }
                Ok(_) => {} // skip blank lines
                Err(e) => {
                    debug!(error = %e, "reader thread: error reading stdout — stopping");
                    break;
                }
            }
        }
        debug!("reader thread: stdout closed");
    });
    rx
}

// ── Response parsing helpers ──────────────────────────────────────────────────

/// Extract a `Vec<ToolDefinition>` from a `tools/list` response body.
///
/// Gracefully returns an empty vec if the response does not contain the
/// expected structure — we prefer degraded service over a panic.
pub(crate) fn extract_tools_from_response(body: &serde_json::Value) -> Vec<ToolDefinition> {
    let Some(tools_arr) = body
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|t| t.as_array())
    else {
        warn!("tools/list response missing result.tools array");
        return vec![];
    };

    tools_arr
        .iter()
        .filter_map(|v| {
            let name = v.get("name")?.as_str()?.to_string();
            let description = v
                .get("description")
                .and_then(|d| d.as_str())
                .map(String::from);
            let input_schema = v.get("inputSchema").cloned();
            Some(ToolDefinition {
                name,
                description,
                input_schema,
            })
        })
        .collect()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

/// How a stdio child's command is built (no process is started), on every
/// platform.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod command_tests {
    use super::*;

    /// What `build_command` sets for `name`: `Some(None)` removed,
    /// `Some(Some(v))` set, `None` left to inheritance.
    fn env_of(cmd: &Command, name: &str) -> Option<Option<String>> {
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(name))
            .map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    #[test]
    fn child_never_inherits_the_runner_only_variables() {
        let cmd = build_command("server", &["--flag"], &HashMap::new(), None);
        for name in [
            "SCENERY_TOKEN",
            "SCENERY_ALLOW_SESSION_0",
            "SCENERY_ALLOW_ELEVATED",
        ] {
            assert_eq!(env_of(&cmd, name), Some(None), "{name} is not removed");
        }
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, ["--flag"]);
    }

    #[test]
    fn a_configured_variable_is_still_passed() {
        let env = HashMap::from([("API_KEY".to_string(), "k".to_string())]);
        let cmd = build_command("server", &[] as &[&str], &env, None);
        assert_eq!(env_of(&cmd, "API_KEY"), Some(Some("k".to_string())));
        assert_eq!(env_of(&cmd, "SCENERY_TOKEN"), Some(None));
    }

    #[test]
    fn working_directory_is_set_only_when_given() {
        let cmd = build_command("server", &[] as &[&str], &HashMap::new(), None);
        assert_eq!(cmd.get_current_dir(), None, "inherited when not given");
        let dir = tempfile::tempdir().unwrap();
        let cmd = build_command("server", &[] as &[&str], &HashMap::new(), Some(dir.path()));
        assert_eq!(cmd.get_current_dir(), Some(dir.path()));
    }

    #[test]
    fn windows_child_dir_is_home_else_temp() {
        let home = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            windows_child_dir(Some(home.path()), temp.path()),
            home.path()
        );
        assert_eq!(windows_child_dir(None, temp.path()), temp.path());
        let missing = home.path().join("missing");
        assert_eq!(windows_child_dir(Some(&missing), temp.path()), temp.path());
        let file = home.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(windows_child_dir(Some(&file), temp.path()), temp.path());
    }

    /// What `spawn` passes on this platform: Windows starts the child in the
    /// home (or temp) folder, Unix leaves the working directory inherited.
    #[test]
    fn spawn_dir_per_platform() {
        #[cfg(windows)]
        {
            let dir = child_dir().expect("Windows always sets a folder");
            assert!(dir.is_dir(), "{}", dir.display());
            let expected = windows_child_dir(
                scenery_ipc::home::home_dir().as_deref(),
                &std::env::temp_dir(),
            );
            assert_eq!(dir, expected);
        }
        #[cfg(not(windows))]
        assert_eq!(child_dir(), None);
    }
}

// Windows: these tests spawn `python3`, which stock Windows does not ship; they need a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const ECHO_SCRIPT: &str = r#"
import sys, json

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
    except Exception:
        continue

    req_id = req.get("id")
    method = req.get("method", "")

    if method == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {"listChanged": False}},
            "serverInfo": {"name": "echo-mcp", "version": "0.0.1"}
        }}) + "\n")
        sys.stdout.flush()
    elif method == "notifications/initialized":
        pass
    elif method == "tools/list":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "tools": [{"name": "echo_tool", "description": "Echoes back input",
                       "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]
        }}) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        args = req.get("params", {}).get("arguments", {})
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "content": [{"type": "text", "text": json.dumps(args)}],
            "isError": False
        }}) + "\n")
        sys.stdout.flush()
"#;

    #[cfg(unix)]
    fn spawn_echo() -> StdioProcess {
        let env = {
            let mut m = HashMap::new();
            m.insert("PYTHONUNBUFFERED".to_string(), "1".to_string());
            m
        };
        StdioProcess::spawn("python3", &["-c", ECHO_SCRIPT], &env).expect("spawn echo server")
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn initialize_completes_handshake() {
        let mut proc = spawn_echo();
        proc.initialize().expect("initialize should succeed");
        assert!(proc.initialized);
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn initialize_is_idempotent() {
        let mut proc = spawn_echo();
        proc.initialize().expect("first initialize");
        proc.initialize()
            .expect("second initialize should be no-op");
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn list_tools_returns_expected_tools() {
        let mut proc = spawn_echo();
        let tools = proc.list_tools().expect("list_tools should succeed");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo_tool");
        assert!(tools[0].description.is_some());
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn call_tool_round_trips_arguments() {
        let mut proc = spawn_echo();
        let args = serde_json::json!({"text": "hello"});
        let result = proc
            .call_tool("echo_tool", &args)
            .expect("call_tool should succeed");
        let text = result["content"][0]["text"].as_str().expect("text field");
        let echoed: serde_json::Value = serde_json::from_str(text).expect("echoed JSON");
        assert_eq!(echoed["text"], "hello");
    }

    #[cfg(unix)]
    fn process_exists(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// `npx` starts `node`, a shell starts the server: the child's own child
    /// must be stopped when the process is dropped.
    #[cfg(unix)]
    #[test]
    fn dropping_the_process_stops_what_the_child_started() {
        let mut proc =
            StdioProcess::spawn("sh", &["-c", "sleep 300 & echo $!; wait"], &HashMap::new())
                .expect("spawn");
        let pid: i32 = proc
            .rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the grandchild pid")
            .trim()
            .parse()
            .expect("a pid");
        assert!(process_exists(pid));
        assert!(proc.is_alive());
        drop(proc);
        let mut gone = false;
        for _ in 0..50 {
            if !process_exists(pid) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(gone, "the grandchild is still running");
    }

    /// A server started from a thread that then retires (tokio's blocking
    /// threads do after a short idle) keeps running: nothing ties it to the
    /// thread that forked it.
    #[cfg(unix)]
    #[test]
    fn a_server_started_on_a_thread_that_retires_stays_alive() {
        let mut proc = std::thread::spawn(|| {
            StdioProcess::spawn("sh", &["-c", "sleep 300 & echo $!; wait"], &HashMap::new())
                .expect("spawn")
        })
        .join()
        .expect("the spawning thread has ended");
        // Give a thread-bound death signal time to fire.
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            proc.is_alive(),
            "the server died with the thread that started it"
        );
        proc.shutdown().expect("shutdown");
    }

    /// The same through tokio's blocking pool with a short keep-alive.
    #[cfg(unix)]
    #[test]
    fn a_server_started_on_a_retired_blocking_thread_stays_alive() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .thread_keep_alive(Duration::from_millis(100))
            .enable_all()
            .build()
            .expect("runtime");
        let mut proc = rt.block_on(async {
            tokio::task::spawn_blocking(|| {
                StdioProcess::spawn("sh", &["-c", "sleep 300 & echo $!; wait"], &HashMap::new())
                    .expect("spawn")
            })
            .await
            .expect("blocking task")
        });
        // The blocking thread idles out after 100 ms.
        std::thread::sleep(Duration::from_millis(800));
        assert!(
            proc.is_alive(),
            "the server died when its blocking thread retired"
        );
        proc.shutdown().expect("shutdown");
    }

    /// The server exits on its own but leaves a child behind.
    #[cfg(unix)]
    #[test]
    fn a_child_left_behind_by_an_exited_server_is_stopped() {
        let mut proc = StdioProcess::spawn(
            "sh",
            &["-c", "sleep 300 & echo $!; exit 0"],
            &HashMap::new(),
        )
        .expect("spawn");
        let pid: i32 = proc
            .rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the grandchild pid")
            .trim()
            .parse()
            .expect("a pid");
        for _ in 0..50 {
            if !proc.is_alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut gone = false;
        for _ in 0..50 {
            if !process_exists(pid) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(gone, "the orphan is still running");
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn is_alive_returns_true_for_running_process() {
        let mut proc = spawn_echo();
        assert!(proc.is_alive());
    }

    // Windows: the test spawns a Unix program (`sleep`, `python3`) that stock Windows does not ship; it needs a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8 (Clients plan).
    #[cfg(unix)]
    #[test]
    fn shutdown_terminates_process() {
        let mut proc = spawn_echo();
        proc.initialize().expect("init");
        proc.shutdown().expect("shutdown");
        assert!(!proc.is_alive());
    }
}
