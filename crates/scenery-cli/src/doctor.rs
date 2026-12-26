//! `scenery doctor`: one report of checks, printed as JSON (`--json`, for the
//! Mac app) or rendered to text from the same report.
//!
//! Network failures in a check's `detail` use fixed words (`could not
//! connect`, `timed out`, `HTTP <code>`) and paths are `~`-masked, so the
//! app can show them as they are. A `detail` is plain words: no command, no
//! backtick, no parentheses note. What to type goes in `hint`, which only
//! the text output shows (`detail; hint`) and the JSON leaves out.

use std::path::Path;

use serde::Serialize;

use scenery_core::http::AsyncSendTrackedExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Check {
    pub id: &'static str,
    pub status: CheckStatus,
    pub detail: String,
    /// What to type to fix it, for the text output only. The app shows
    /// `detail` as it is, so commands never go there.
    #[serde(skip)]
    pub hint: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct DoctorReport {
    pub schema: u32,
    pub command: &'static str,
    pub runner_version: String,
    pub registry: String,
    /// `~`-masked paths, for the text header.
    pub state_dir: String,
    pub state_db: String,
    pub socket: String,
    pub checks: Vec<Check>,
}

const NO_DATA_FOLDER: &str = "could not open Scenery's data folder";

/// What the details call this machine: "this computer" on Windows, "this
/// Mac" elsewhere (the Linux and macOS text stays as it was).
#[cfg(windows)]
pub(crate) const THIS_MACHINE: &str = "this computer";
/// What the details call this machine: "this computer" on Windows, "this
/// Mac" elsewhere (the Linux and macOS text stays as it was).
#[cfg(not(windows))]
pub(crate) const THIS_MACHINE: &str = "this Mac";

/// The header label for [`DoctorReport::socket`]: the socket path on Unix,
/// the pipe name on Windows. Padded to the header's column.
#[cfg(windows)]
const ENDPOINT_LABEL: &str = "Pipe:           ";
#[cfg(not(windows))]
const ENDPOINT_LABEL: &str = "Socket path:    ";

fn check(id: &'static str, status: CheckStatus, detail: impl Into<String>) -> Check {
    Check {
        id,
        status,
        detail: detail.into(),
        hint: None,
    }
}

fn check_hint(
    id: &'static str,
    status: CheckStatus,
    detail: impl Into<String>,
    hint: impl Into<String>,
) -> Check {
    Check {
        hint: Some(hint.into()),
        ..check(id, status, detail)
    }
}

/// The label the text output puts before each check.
pub(crate) fn text_label(id: &str) -> &'static str {
    match id {
        "daemon_running" => "Daemon status:",
        "service_installed" => "Daemon install:",
        "signed_in" => "Auth:",
        "device_active" => "Device:",
        "server_reachable" => "Registry:",
        "scan_service" => "Scan endpoint:",
        "live_updates" => "SSE sync:",
        "last_sync" => "Last sync:",
        "tools_in_sync" => "Reconcile:",
        "kill_switch_check" => "Kill switch check:",
        "skills_held" => "Held skills:",
        "auto_manage" => "Auto-manage:",
        "upload_queue" => "Audit queue:",
        "sign_in_helper" => "OAuth listener:",
        "version_match" => "Version:",
        "claude_code_port" => "Claude Code callback port:",
        "claude_code_config" => "Claude Code config:",
        "state_db" => "state.db:",
        "restore_backups" => "Restore backups:",
        _ => "Check:",
    }
}

/// The header lines, then one line per check.
pub(crate) fn render_text(r: &DoctorReport) -> String {
    let mut out = format!(
        "Scenery runner version: {}\nState directory: {}\nState database:  {}\n\
         {ENDPOINT_LABEL} {}\nRegistry URL: {}\n",
        r.runner_version, r.state_dir, r.state_db, r.socket, r.registry
    );
    for c in &r.checks {
        let suffix = match c.status {
            CheckStatus::Ok => "",
            CheckStatus::Warn => "  (warning)",
            CheckStatus::Fail => "  (problem)",
        };
        let label = text_label(c.id);
        let width = label.len().max(16) + 1;
        let hint = c
            .hint
            .as_deref()
            .map(|h| format!("; {h}"))
            .unwrap_or_default();
        out.push_str(&format!("{label:<width$}{}{hint}{suffix}\n", c.detail));
    }
    out
}

/// Whether the runner this binary bundles is the one that last started.
/// A difference or an unknown version is a warning, never a problem.
pub(crate) fn version_check(bundled: &str, running: Option<&str>) -> Check {
    match running {
        Some(v) if v == bundled => check("version_match", CheckStatus::Ok, bundled),
        Some(v) => check("version_match", CheckStatus::Warn, format!("running {v}")),
        None => check(
            "version_match",
            CheckStatus::Warn,
            "running version not known",
        ),
    }
}

pub(crate) fn http_status_word(code: u16) -> String {
    format!("HTTP {code}")
}

fn error_word(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timed out"
    } else {
        "could not connect"
    }
}

/// Total size in bytes of everything under `dir` (links not followed).
pub(crate) fn dir_size_bytes(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for e in rd.flatten() {
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.is_dir() {
            total += dir_size_bytes(&e.path());
        } else {
            total += m.len();
        }
    }
    total
}

/// The words for a failed connect to the daemon's endpoint. Unix: every
/// error is "not running" (a missing or stale socket file). Windows: no
/// pipe of that name is "not running"; a pipe another account owns is not
/// called a daemon; a pipe that stays busy is "not answering".
fn connect_failure_words(e: &std::io::Error) -> String {
    #[cfg(windows)]
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => {
            return "not running; another account holds the name of its pipe".to_string()
        }
        std::io::ErrorKind::TimedOut => return "not answering".to_string(),
        _ => {}
    }
    let _ = e;
    "not running".to_string()
}

/// Windows: the pipe answered, but its server is not this user's Scenery
/// daemon (the pipe owner check already passed, so it is this account's).
#[cfg(windows)]
const HELD_BY_OTHER_PROGRAM: &str = "not running; another program holds the name of its pipe";

/// Windows: who answered on the daemon pipe.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeServer {
    /// Its server pid is this user's `scenery daemon run` process.
    Daemon,
    /// Any other pipe server (the pipe's owner check already passed, so it
    /// is this account's), or one whose pid could not be read.
    OtherProgram,
}

/// Windows: connect to the daemon pipe once, blocking for at most `timeout`
/// (busy wait included), and say whether its server is the daemon. Nothing is
/// sent. The one check `doctor` and `status` share: a server counts as the
/// daemon only when its pid is a `scenery daemon run` process.
#[cfg(windows)]
pub(crate) fn pipe_server_blocking(
    endpoint: &scenery_ipc::Endpoint,
    timeout: std::time::Duration,
) -> std::io::Result<PipeServer> {
    use scenery_daemon::process_probe::{ProcessInspector, SystemProcessOps};
    let stream = scenery_ipc::blocking::Stream::connect(endpoint, timeout)?;
    Ok(match stream.server_pid() {
        Some(pid) if SystemProcessOps.is_daemon_run(pid) => PipeServer::Daemon,
        _ => PipeServer::OtherProgram,
    })
}

/// Windows: [`pipe_server_blocking`] bounded to 500 ms on its own thread, so
/// nothing outlives the probe and holds up the runtime's shutdown. Any pipe
/// server that is not the daemon is named as such.
#[cfg(windows)]
async fn probe_daemon_socket(endpoint: &scenery_ipc::Endpoint) -> String {
    use std::time::Duration;

    let endpoint = endpoint.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let words = match pipe_server_blocking(&endpoint, Duration::from_millis(500)) {
            Ok(PipeServer::Daemon) => "running".to_string(),
            Ok(PipeServer::OtherProgram) => HELD_BY_OTHER_PROGRAM.to_string(),
            Err(e) => connect_failure_words(&e),
        };
        let _ = tx.send(words);
    });
    match tokio::time::timeout(Duration::from_secs(2), rx).await {
        Ok(Ok(words)) => words,
        _ => "not answering".to_string(),
    }
}

/// Attempt a daemon connection with a 500 ms deadline. Nothing is sent.
/// Returns a human-readable status string.
#[cfg(unix)]
async fn probe_daemon_socket(endpoint: &scenery_ipc::Endpoint) -> String {
    use tokio::time::{timeout, Duration};

    // No socket file means no daemon, whatever the path looks like (a path
    // too long for a socket is also "not there"), so the words never depend
    // on the machine. (Windows has its own probe above: a metadata call on
    // `\\.\pipe\...` would open a pipe instance without the owner check.)
    if !endpoint.as_path().exists() {
        return "not running".to_string();
    }
    match timeout(
        Duration::from_millis(500),
        scenery_ipc::IpcStream::connect(endpoint),
    )
    .await
    {
        Ok(Ok(_)) => "running".to_string(),
        Ok(Err(e)) => connect_failure_words(&e),
        Err(_) => "not answering".to_string(),
    }
}

/// Query the running daemon for its OAuth callback listener port.
///
/// Issues `auth/get_oauth_listener_port` over the daemon socket (500 ms timeout).
/// Returns a human-readable status string:
/// - "running on port 39127"          — success (any port)
/// - "not running"                    — daemon unreachable or listener not bound
async fn probe_oauth_listener_port(endpoint: &scenery_ipc::Endpoint) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::{timeout, Duration};

    let connected = match timeout(
        Duration::from_millis(500),
        scenery_ipc::IpcStream::connect(endpoint),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return "not running".to_string(),
    };

    let (mut reader, mut writer) = connected.into_split();

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "auth/get_oauth_listener_port",
        "params": {}
    });

    let body = match serde_json::to_vec(&request) {
        Ok(b) => b,
        Err(_) => return "not running".to_string(),
    };
    let len = body.len() as u32;

    if writer.write_all(&len.to_be_bytes()).await.is_err() {
        return "not running".to_string();
    }
    if writer.write_all(&body).await.is_err() {
        return "not running".to_string();
    }
    if writer.flush().await.is_err() {
        return "not running".to_string();
    }

    // Read response with a 500 ms timeout.
    //
    // Skip any unsolicited notification frame (no `id`) — e.g. the pending
    // adoption alert `socket_dispatch::run_loop` writes to every fresh
    // connection within `ALERT_WINDOW` of daemon boot — the same class of bug
    // that made `daemon_auth_reload` misreport sync status; see its doc
    // comment for the full mechanism.
    let read_result = timeout(Duration::from_millis(500), async {
        loop {
            let mut len_buf = [0u8; 4];
            reader.read_exact(&mut len_buf).await?;
            let resp_len = u32::from_be_bytes(len_buf) as usize;
            let mut resp_body = vec![0u8; resp_len];
            reader.read_exact(&mut resp_body).await?;
            let is_notification = serde_json::from_slice::<serde_json::Value>(&resp_body)
                .map(|v| v.get("id").is_none())
                .unwrap_or(false);
            if is_notification {
                continue;
            }
            return Ok::<Vec<u8>, tokio::io::Error>(resp_body);
        }
    })
    .await;

    let resp_bytes = match read_result {
        Ok(Ok(b)) => b,
        _ => return "not running".to_string(),
    };

    let resp: serde_json::Value = match serde_json::from_slice(&resp_bytes) {
        Ok(v) => v,
        Err(_) => return "not running".to_string(),
    };

    if resp.get("error").is_some() {
        return "not running".to_string();
    }

    let port = match resp
        .get("result")
        .and_then(|r| r.get("port"))
        .and_then(|p| p.as_u64())
    {
        Some(p) => p as u16,
        None => return "not running".to_string(),
    };

    format!("running on port {port}")
}

// ── M8 / H3: doctor checks for Claude Code's HTTP+OAuth entry ────────────────

/// Parse `lsof -iTCP:<port> -sTCP:LISTEN -P -n` output for the `COMMAND`
/// column of the first listening process, if any. Pure/offline so it's
/// unit-testable without actually shelling out to `lsof` — [`port_holder_process_name`]
/// is the (untested, impure) caller that does the real shell-out.
///
/// `lsof`'s default output is whitespace-column-aligned text with a header
/// row; the command name is always the first whitespace-separated token on
/// the first data row.
fn parse_lsof_output_command_name(stdout: &str) -> Option<String> {
    let mut lines = stdout.lines();
    lines.next(); // header row ("COMMAND  PID  USER  FD  TYPE ...")
    let first_data_row = lines.next()?;
    first_data_row.split_whitespace().next().map(str::to_string)
}

/// Best-effort: who (if anyone) is listening on `port` right now, by name.
/// `None` on any failure — `lsof` missing from PATH, it errors, or nothing
/// is listening — so callers degrade silently rather than treating this as
/// a doctor-run failure. Deliberately never kills or signals anything; this
/// only ever shells out to `lsof`, which is read-only.
fn port_holder_process_name(port: u16) -> Option<String> {
    let output = std::process::Command::new("lsof")
        .args(["-iTCP", "-sTCP:LISTEN", "-P", "-n"])
        .arg(format!("-iTCP:{port}"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_lsof_output_command_name(&String::from_utf8_lossy(&output.stdout))
}

/// M8: human-readable status of Claude Code's configured callback port, if
/// it has an HTTP+OAuth entry at all (stdio-only clients have nothing to
/// check here). Binds-then-releases to check freeness — the same "free at
/// setup time" snapshot [`scenery_mcp::setup::pick_free_callback_port`]
/// uses, not a persistent listener of our own.
fn claude_code_callback_port_status(port: u16) -> PortStatus {
    match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(_) => PortStatus::Free,
        Err(_) => match port_holder_process_name(port) {
            Some(name) if !name.to_lowercase().contains("claude") => PortStatus::HeldByOther(name),
            Some(name) => PortStatus::HeldByClaude(name),
            None => PortStatus::HolderUnknown,
        },
    }
}

enum PortStatus {
    Free,
    HeldByClaude(String),
    HeldByOther(String),
    HolderUnknown,
}

/// H3: whether `path` is readable or writable by anyone other than its
/// owner — the mode the Zero-CLI Phase 2 spike found `~/.claude.json` at
/// (0664) on Linux, which would hand the local key this file holds to
/// every other local user. On Windows: an allow entry gives another account
/// read or write access ([`scenery_core::owner_only::readable_by_others`]).
/// `None` on any I/O error (doctor just omits the line rather than failing
/// the whole run over it).
fn config_file_is_group_or_world_readable(path: &std::path::Path) -> Option<bool> {
    scenery_core::owner_only::readable_by_others(path).ok()
}

/// Probe `<base>/health`. `Ok` on a 2xx; `Err` carries a fixed word.
async fn probe_registry(base_url: &str) -> std::result::Result<(), String> {
    use tokio::time::{timeout, Duration};

    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let client = scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|_| "could not connect".to_string())?;
    match timeout(Duration::from_secs(2), client.get(&url).send_tracked()).await {
        Ok(Ok(resp)) if resp.status().is_success() => Ok(()),
        Ok(Ok(resp)) => Err(http_status_word(resp.status().as_u16())),
        Ok(Err(e)) => Err(error_word(&e).to_string()),
        Err(_) => Err("timed out".to_string()),
    }
}

/// Probe the registry's scan endpoint. It needs auth, so any answer below
/// 500 means the server is listening.
async fn probe_scan_endpoint(base_url: &str) -> std::result::Result<(), String> {
    use tokio::time::{timeout, Duration};

    let url = format!("{}/runner/scan", base_url.trim_end_matches('/'));
    let client = scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|_| "could not connect".to_string())?;
    match timeout(Duration::from_secs(2), client.get(&url).send_tracked()).await {
        Ok(Ok(resp)) if resp.status().is_server_error() => {
            Err(http_status_word(resp.status().as_u16()))
        }
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(error_word(&e).to_string()),
        Err(_) => Err("timed out".to_string()),
    }
}

/// What the data checks say when the database could not be read at all
/// (locked, or a read failed): never "signed out" or "not registered".
const UNREADABLE: &str = "could not read Scenery's data";

/// Why [`Db::open`] gave no database.
#[derive(Debug)]
pub(crate) enum OpenErr {
    /// No `state.db` file.
    Missing,
    /// It exists but is locked right now (a daemon is writing).
    Busy,
    /// It exists but is not a readable database.
    Bad(String),
}

/// Read-only view of `state.db`, opened the way `scenery status` does (no
/// file is created, nothing is written) and read inside ONE read
/// transaction, so every check sees the same committed state.
pub(crate) struct Db {
    conn: rusqlite::Connection,
}

/// A table or column an older database lacks. SQLite reports it as a plain
/// SQLITE_ERROR; rusqlite exposes no finer code, so the message is the only
/// thing that tells it from other SQL errors.
fn is_missing_schema(e: &rusqlite::Error) -> bool {
    let says_missing =
        |msg: &str| msg.starts_with("no such table") || msg.starts_with("no such column");
    match e {
        rusqlite::Error::SqliteFailure(f, Some(msg)) => {
            f.code == rusqlite::ErrorCode::Unknown && says_missing(msg)
        }
        rusqlite::Error::SqlInputError { error, msg, .. } => {
            error.code == rusqlite::ErrorCode::Unknown && says_missing(msg)
        }
        _ => false,
    }
}

pub(crate) fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

impl Db {
    #[cfg(test)]
    pub(crate) fn open(root: &camino::Utf8Path) -> Result<Db, OpenErr> {
        Self::open_with(root, std::time::Duration::from_secs(2))
    }

    pub(crate) fn open_with(
        root: &camino::Utf8Path,
        busy: std::time::Duration,
    ) -> Result<Db, OpenErr> {
        let path = root.join("state.db");
        if !path.is_file() {
            return Err(OpenErr::Missing);
        }
        let started = (|| {
            let c = scenery_core::state::open_read_only_no_new_files(path.as_std_path())?;
            // Longer than the 100 ms the shared open sets: a daemon commit
            // must not read as "no data".
            c.busy_timeout(busy)?;
            c.execute_batch("BEGIN")?;
            c.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok::<_, rusqlite::Error>(c)
        })();
        match started {
            Ok(conn) => Ok(Db { conn }),
            Err(e) if is_busy(&e) => Err(OpenErr::Busy),
            Err(e) => Err(OpenErr::Bad(e.to_string())),
        }
    }

    /// The connection, inside its one read transaction.
    pub(crate) fn conn(&self) -> &rusqlite::Connection {
        &self.conn
    }

    /// `Ok(None)`: no row, or a table or column an older database lacks.
    /// `Err`: the read failed (locked or broken), which says nothing about
    /// whether the data exists.
    fn read<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Result<Option<T>, ()> {
        match f(&self.conn) {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) if is_missing_schema(&e) => Ok(None),
            Err(_) => Err(()),
        }
    }

    fn count(&self, sql: &str) -> Result<Option<i64>, ()> {
        self.read(|c| c.query_row(sql, [], |r| r.get::<_, i64>(0)))
    }

    fn text(&self, sql: &str, key: &str) -> Result<Option<String>, ()> {
        self.read(|c| c.query_row(sql, [key], |r| r.get::<_, String>(0)))
    }

    fn sync_state(&self, key: &str) -> Result<Option<String>, ()> {
        self.text("SELECT value FROM sync_state WHERE key = ?1", key)
    }

    fn meta(&self, key: &str) -> Result<Option<String>, ()> {
        self.text("SELECT value FROM meta WHERE key = ?1", key)
    }

    /// All rows of `sql`; a missing table gives none.
    fn rows<T>(
        &self,
        sql: &str,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, ()> {
        self.read(|c| {
            c.prepare(sql)?
                .query_map([], map)?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map(Option::unwrap_or_default)
    }
}

fn unreadable(id: &'static str) -> Check {
    check(id, CheckStatus::Warn, UNREADABLE)
}

/// How the revoke sweep's change check runs (recorded by the daemon,
/// `REVOKE_SWEEP_MODE_KEY`). A note about speed, never a problem: a full
/// sweep still applies every revocation, and the user cannot change it, so
/// every state is `Ok`. No record: no walk has run yet (never synced, or
/// the Windows client files gate holds the sweep).
fn kill_switch_check(db: &Db) -> Check {
    const ID: &str = "kill_switch_check";
    const FULL: &str = "checks every blocked tool in full each time, which is slower";
    let raw = match db.sync_state(scenery_daemon::sync::REVOKE_SWEEP_MODE_KEY) {
        Err(()) => return unreadable(ID),
        Ok(None) => return check(ID, CheckStatus::Ok, "not checked yet"),
        Ok(Some(raw)) => raw,
    };
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let causes: Option<Vec<&str>> = v["causes"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| c.as_str()).collect());
    let detail = match (causes, v["roots"].as_u64()) {
        (Some(c), Some(0)) if c.is_empty() => "redoes work only when something changed".to_string(),
        (Some(c), Some(n)) if !c.is_empty() => format!(
            "{FULL}: {} in {n} {}",
            c.join("; "),
            if n == 1 { "folder" } else { "folders" }
        ),
        _ => format!("{FULL}, reason not known"),
    };
    check(ID, CheckStatus::Ok, detail)
}

fn query_audit_queue_depth(db: &Db) -> Check {
    match db.count("SELECT COUNT(*) FROM audit_events WHERE uploaded = 0") {
        Err(()) => unreadable("upload_queue"),
        Ok(n) => match n.unwrap_or(0) {
            n if n <= 1000 => check("upload_queue", CheckStatus::Ok, format!("{n} pending")),
            n => check(
                "upload_queue",
                CheckStatus::Warn,
                format!("{n} pending, more than 1000"),
            ),
        },
    }
}

fn query_last_sync_time(db: &Db) -> Check {
    let val = match db.meta("last_sync_at") {
        Err(()) => return unreadable("last_sync"),
        Ok(None) => return check("last_sync", CheckStatus::Warn, "never"),
        Ok(Some(v)) => v,
    };
    let Ok(ts) = val.parse::<i64>() else {
        return check("last_sync", CheckStatus::Warn, "not known");
    };
    let when = format_unix_timestamp(ts);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(ts);
    if now - ts <= 24 * 3600 {
        check("last_sync", CheckStatus::Ok, when)
    } else {
        check(
            "last_sync",
            CheckStatus::Warn,
            format!("{when}, more than 24 hours ago"),
        )
    }
}

/// Live updates: the device must be registered and the stream not degraded.
fn query_sync_status(db: &Db) -> Check {
    let (Ok(device), Ok(degraded), Ok(last)) = (
        db.sync_state("device_id"),
        db.sync_state(scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY),
        db.sync_state("last_event_id"),
    ) else {
        return unreadable("live_updates");
    };
    if device.is_none() {
        return check_hint(
            "live_updates",
            CheckStatus::Fail,
            format!("{THIS_MACHINE} is not registered for live updates"),
            "run `scenery auth login`",
        );
    }
    if let Some(since) = degraded {
        return check_hint(
            "live_updates",
            CheckStatus::Warn,
            format!(
                "not working since {since}: the server did not accept {THIS_MACHINE}'s sign-in. \
                 The runner tries again every 5 to 15 minutes"
            ),
            "if it persists, run `scenery auth login`",
        );
    }
    if last.is_some() {
        check(
            "live_updates",
            CheckStatus::Ok,
            "registered, updates arriving",
        )
    } else {
        check(
            "live_updates",
            CheckStatus::Ok,
            "registered, no updates received yet",
        )
    }
}

fn query_reconcile_status(db: &Db) -> Check {
    let (Ok(installed), Ok(deactivated), Ok(errors)) = (
        db.count(
            "SELECT COUNT(*) FROM installed_skills WHERE deactivated = 0 AND source = 'registry'",
        ),
        db.count("SELECT COUNT(*) FROM installed_skills WHERE deactivated = 1"),
        // The Mac app's rule too: a tool turned off is not one with errors.
        db.count(
            "SELECT COUNT(*) FROM installed_skills WHERE current_status = 'error' \
             AND COALESCE(deactivated, 0) = 0",
        ),
    ) else {
        return unreadable("tools_in_sync");
    };
    let (installed, deactivated, errors) = (
        installed.unwrap_or(0),
        deactivated.unwrap_or(0),
        errors.unwrap_or(0),
    );
    let detail = format!(
        "{installed} installed, {deactivated} turned off, {}",
        count_words(errors, "error", "errors")
    );
    if errors > 0 {
        check_hint(
            "tools_in_sync",
            CheckStatus::Warn,
            detail,
            "run `scenery sync status`",
        )
    } else {
        check("tools_in_sync", CheckStatus::Ok, detail)
    }
}

/// "1 error", "2 errors".
fn count_words(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn format_unix_timestamp(ts: i64) -> String {
    scenery_core::timefmt::format_unix_utc(ts).unwrap_or_else(|| ts.to_string())
}

/// Auto-manage: the organization's policy and what Scenery converted or
/// tracks. Skills it holds back are in [`held_skills_check`].
pub(crate) fn auto_manage_check(db: &Db) -> Check {
    let (Ok(managed), Ok(tracked), Ok(policy)) = (
        db.count(
            "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' \
             AND origin = 'auto_managed'",
        ),
        db.rows(
            "SELECT slug, neutralized, neutralized_reason FROM tracked_skills ORDER BY path",
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        ),
        db.sync_state(scenery_core::state::AUTO_MANAGE_POLICY_KEY),
    ) else {
        return unreadable("auto_manage");
    };
    let policy = policy
        .and_then(|raw| serde_json::from_str::<scenery_core::state::AutoManagePolicy>(&raw).ok());
    let (status, policy) = match policy {
        Some(p) if p.auto_manage_skills => (CheckStatus::Ok, "on"),
        Some(_) => (CheckStatus::Ok, "off, set by your organization"),
        None => (CheckStatus::Warn, "waiting for the server"),
    };
    let mut detail = format!(
        "{policy}; {} converted, {} tracked in place",
        managed.unwrap_or(0),
        tracked.len()
    );
    for (slug, neutralized, reason) in &tracked {
        if *neutralized {
            detail.push_str(&format!(
                "; turned off: {slug}, {}",
                reason.as_deref().unwrap_or("revoked")
            ));
        }
    }
    check("auto_manage", status, detail)
}

/// Every skill Scenery holds back, blocks, retries or cannot find, with the
/// reason, so nothing is skipped silently. `home` is only needed to spot
/// handed-over skills whose folder was deleted.
pub(crate) fn held_skills_check(db: &Db, home: Option<&Path>) -> Check {
    let (Ok(attempts), Ok(blocked)) = (
        db.rows(
            "SELECT slug, source_path, status, reason FROM auto_manage_attempts \
             WHERE status IN ('held','blocked','failed') ORDER BY last_try DESC",
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        ),
        db.rows(
            "SELECT key FROM sync_state WHERE key LIKE 'update_blocked:%'",
            |r| r.get::<_, String>(0),
        ),
    ) else {
        return unreadable("skills_held");
    };
    let mut items: Vec<String> = Vec::new();
    for (slug, source_path, status, reason) in attempts {
        let what = match status.as_str() {
            "held" => "held back, not uploaded and not changed",
            "blocked" => "blocked by your organization, not changed",
            _ => "will retry",
        };
        items.push(format!(
            "{what}: {slug} at {source_path}, {}",
            reason.as_deref().unwrap_or("reason not known")
        ));
    }
    let mut deleted = false;
    if let Some(home) = home {
        for slug in scenery_daemon::managed_paths::local::synced_folders_missing_in(&db.conn, home)
        {
            deleted = true;
            items.push(format!(
                "deleted on {THIS_MACHINE}: {slug}, your own skill synced from free mode; \
                 reinstall it from the portal"
            ));
        }
    }
    for key in blocked {
        if let Some(slug) = key.strip_prefix("update_blocked:") {
            items.push(format!(
                "update blocked: {slug}, local edits are not uploaded yet and the catalog \
                 update waits"
            ));
        }
    }
    if items.is_empty() {
        check("skills_held", CheckStatus::Ok, "none")
    } else if deleted {
        check_hint(
            "skills_held",
            CheckStatus::Warn,
            items.join("; "),
            "`scenery uninstall` brings a deleted skill's original back",
        )
    } else {
        check("skills_held", CheckStatus::Warn, items.join("; "))
    }
}

pub(crate) fn restore_backups_check(root: &camino::Utf8Path, home: &Path) -> Check {
    let backups = root.join("restore-backups");
    let bytes = dir_size_bytes(backups.as_std_path());
    if bytes == 0 {
        return check("restore_backups", CheckStatus::Ok, "none");
    }
    check_hint(
        "restore_backups",
        CheckStatus::Ok,
        format!(
            "{:.1} MB in {}",
            bytes as f64 / 1_048_576.0,
            crate::status::mask_home(home, backups.as_str())
        ),
        "originals of converted skills; not pruned automatically",
    )
}

fn signed_in_check(db: &Db, root: Option<&camino::Utf8Path>) -> Check {
    let (Ok(revoked), Ok(registry)) = (
        db.sync_state(scenery_core::auth::USER_REVOKED_KEY),
        db.read(|c| {
            c.query_row("SELECT registry_url FROM auth_tokens LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
        }),
    ) else {
        return unreadable("signed_in");
    };
    if let Some(at) = revoked {
        return check_hint(
            "signed_in",
            CheckStatus::Fail,
            format!(
                "your access was turned off by your organization at {at}; \
                 ask your admin to restore it"
            ),
            "then run `scenery auth pair`",
        );
    }
    // IT revoked this device: the same rule as `status`'s `revoked`, ahead of
    // `ended`. Only a new pairing brings it back.
    if scenery_core::auth::device_revoked(db.conn()).unwrap_or(false) {
        return check_hint(
            "signed_in",
            CheckStatus::Fail,
            format!("your organization signed {THIS_MACHINE} out; pair it again"),
            "run `scenery auth pair` with a code from the portal",
        );
    }
    // The server ended the session (no deliberate sign-out): the same rule
    // as `status`'s `ended`.
    if scenery_core::auth::session_ended(db.conn()).unwrap_or(false) {
        return check(
            "signed_in",
            CheckStatus::Warn,
            format!("the server ended {THIS_MACHINE}'s sign-in; sign in again"),
        );
    }
    match registry {
        Some(r) => match crate::status::SignIn::from_access(sign_in_access(root, &r)) {
            SignIn::Unreadable => check(
                "signed_in",
                CheckStatus::Warn,
                format!("sign-in can't be read on {THIS_MACHINE}; sign in again"),
            ),
            SignIn::Locked => check(
                "signed_in",
                CheckStatus::Warn,
                if cfg!(windows) {
                    "Windows Credential Manager could not be read; sync resumes when it can be"
                } else {
                    "the Mac's keychain is locked; sync resumes when it is unlocked"
                },
            ),
            SignIn::Missing => check(
                "signed_in",
                CheckStatus::Warn,
                format!("the sign-in is missing on {THIS_MACHINE}; sign in again"),
            ),
            // `from_access` never gives `ended`, `revoked` (checked above) or `none`.
            SignIn::Ok | SignIn::None | SignIn::Ended | SignIn::Revoked => {
                check("signed_in", CheckStatus::Ok, format!("signed in to {r}"))
            }
        },
        None => check("signed_in", CheckStatus::Fail, "not signed in"),
    }
}

use crate::status::SignIn;
use scenery_core::auth::KeychainAccess;

/// Whether the saved sign-in for `registry` can be read: a fresh, no-UI
/// keychain probe.
#[cfg(not(test))]
pub(crate) fn sign_in_access(root: Option<&camino::Utf8Path>, registry: &str) -> KeychainAccess {
    // Debug builds only: lets the app-contract fixtures record the states a
    // real keychain would give, without ever touching one.
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("SCENERY_TEST_SIGN_IN_ACCESS") {
        match v.as_str() {
            "refused" => return KeychainAccess::Refused,
            "locked" => return KeychainAccess::Locked,
            "missing" => return KeychainAccess::Missing,
            _ => {}
        }
    }
    match root {
        Some(root) => scenery_core::auth::probe_keychain_access(root.as_std_path(), registry),
        None => KeychainAccess::Readable,
    }
}

/// Tests never touch a keychain: registries listed here read as given.
#[cfg(test)]
pub(crate) static TEST_SIGN_IN_ACCESS: std::sync::Mutex<Vec<(String, KeychainAccess)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn sign_in_access(_root: Option<&camino::Utf8Path>, registry: &str) -> KeychainAccess {
    TEST_SIGN_IN_ACCESS
        .lock()
        .ok()
        .and_then(|v| v.iter().find(|(r, _)| r == registry).map(|(_, a)| *a))
        .unwrap_or(KeychainAccess::Readable)
}

fn device_active_check(db: &Db) -> Check {
    match db.sync_state("device_revoked_at") {
        Err(()) => unreadable("device_active"),
        Ok(Some(at)) => check_hint(
            "device_active",
            CheckStatus::Fail,
            format!("access for {THIS_MACHINE} was turned off by your organization at {at}"),
            "run `scenery auth pair`",
        ),
        Ok(None) => check("device_active", CheckStatus::Ok, "allowed"),
    }
}

/// Windows: nothing starts Scenery at sign-in yet (the installer adds that).
#[cfg(windows)]
fn service_installed_check(_home: &Path) -> Check {
    check(
        "service_installed",
        CheckStatus::Warn,
        "Scenery is not set to start when you sign in to this computer",
    )
}

#[cfg(not(windows))]
fn service_installed_check(home: &Path) -> Check {
    use crate::install::presence;
    let system = Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH);
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    let Some(kind) = presence::install_kind(home, system, xdg.as_deref()) else {
        return check("service_installed", CheckStatus::Fail, "not installed");
    };
    let path = presence::install_agent_path(kind, home, system, xdg.as_deref())
        .map(|p| crate::status::mask_home(home, &p.display().to_string()));
    check(
        "service_installed",
        CheckStatus::Ok,
        service_installed_detail(kind, path.as_deref()),
    )
}

/// Who installed the agent, in plain words, and where its file is.
#[cfg(not(windows))]
pub(crate) fn service_installed_detail(
    kind: crate::install::presence::InstallKind,
    path: Option<&str>,
) -> String {
    use crate::install::presence::InstallKind;
    let name = match kind {
        InstallKind::Pkg => "installed by your IT department",
        InstallKind::Brew => "installed with Homebrew",
        InstallKind::UserAgent => "installed for this user",
    };
    match path {
        Some(p) => format!("{name}: {p}"),
        None => name.to_string(),
    }
}

/// Claude Code's HTTP+OAuth entry, if it has one: its callback port and
/// whether the config holding the local key is private.
fn claude_code_checks(home: &Path) -> Vec<Check> {
    let Some(config) = scenery_mcp::setup::detect_claude_code() else {
        return Vec::new();
    };
    let Some(port) =
        scenery_mcp::setup::read_claude_code_callback_port(&config.config_path, &config.mcp_key)
    else {
        return Vec::new();
    };
    let mut out = vec![claude_code_port_check(
        port,
        &claude_code_callback_port_status(port),
    )];
    let path = crate::status::mask_home(home, &config.config_path.display().to_string());
    if let Some(open) = config_file_is_group_or_world_readable(&config.config_path) {
        out.push(claude_code_config_check(&path, open));
    }
    out
}

/// Whether Claude Code's sign-in callback port is free or Claude Code's own.
fn claude_code_port_check(port: u16, status: &PortStatus) -> Check {
    let detail = match status {
        PortStatus::Free => format!("port {port} is free"),
        PortStatus::HeldByClaude(n) => format!("port {port} is held by '{n}'"),
        PortStatus::HeldByOther(n) => {
            return check_hint(
                "claude_code_port",
                CheckStatus::Warn,
                format!(
                    "port {port} is held by '{n}', not Claude Code; sign-in fails until it is free"
                ),
                "re-run `scenery mcp setup` to pick a different one",
            )
        }
        PortStatus::HolderUnknown => format!("port {port} is busy and its holder is not known"),
    };
    let ok = matches!(status, PortStatus::Free | PortStatus::HeldByClaude(_));
    check(
        "claude_code_port",
        if ok {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail,
    )
}

/// Whether Claude Code's settings file (`path`, masked) is private.
fn claude_code_config_check(path: &str, readable_by_others: bool) -> Check {
    if readable_by_others {
        check_hint(
            "claude_code_config",
            CheckStatus::Warn,
            format!(
                "Claude Code's settings file {path} can be read by other users on {THIS_MACHINE}"
            ),
            "it holds the local key; run `scenery mcp setup --rotate-local-key` to rotate it \
             and tighten the file",
        )
    } else {
        check(
            "claude_code_config",
            CheckStatus::Ok,
            format!("Claude Code's settings file {path} can be read only by you"),
        )
    }
}

/// Runs every probe and builds the report. Never fails and never writes:
/// what cannot be read is reported as a check.
pub(crate) async fn collect(registry: &str) -> DoctorReport {
    let home = scenery_core::home::home_dir();
    let root = scenery_core::state::AppState::resolve_root_dir().ok();
    collect_in(registry, home.as_deref(), root.as_deref()).await
}

pub(crate) async fn collect_in(
    registry: &str,
    home: Option<&Path>,
    root: Option<&camino::Utf8Path>,
) -> DoctorReport {
    collect_with(registry, home, root, std::time::Duration::from_secs(2)).await
}

/// [`collect_in`] with the time to wait for a locked database.
pub(crate) async fn collect_with(
    registry: &str,
    home: Option<&Path>,
    root: Option<&camino::Utf8Path>,
    busy: std::time::Duration,
) -> DoctorReport {
    collect_hooked(registry, home, root, busy, &|| {}).await
}

/// The checks that read `state.db`, all taken in one read transaction.
struct DbChecks {
    signed_in: Check,
    device_active: Check,
    live_updates: Check,
    last_sync: Check,
    tools_in_sync: Check,
    kill_switch_check: Check,
    skills_held: Check,
    auto_manage: Check,
    upload_queue: Check,
    state_db: Check,
    running_version: Option<String>,
}

/// Reads everything `state.db` holds in one read transaction, then closes
/// it: the database is never held across a slow probe.
fn read_db_checks(
    root: Option<&camino::Utf8Path>,
    home: Option<&Path>,
    busy: std::time::Duration,
) -> DbChecks {
    let fail_folder = |id: &'static str| check(id, CheckStatus::Fail, NO_DATA_FOLDER);
    let db = root.map(|r| Db::open_with(r, busy));
    let db_ok = db.as_ref().and_then(|d| d.as_ref().ok());
    // A check that reads state.db: fails when there is no database, and
    // only warns when there is one that is locked right now.
    let with_db = |id: &'static str, f: &dyn Fn(&Db) -> Check| match (&db, db_ok) {
        (_, Some(d)) => f(d),
        (Some(Err(OpenErr::Busy)), _) => unreadable(id),
        _ => fail_folder(id),
    };
    DbChecks {
        signed_in: with_db("signed_in", &|d| signed_in_check(d, root)),
        device_active: with_db("device_active", &device_active_check),
        live_updates: with_db("live_updates", &query_sync_status),
        last_sync: with_db("last_sync", &query_last_sync_time),
        tools_in_sync: with_db("tools_in_sync", &query_reconcile_status),
        kill_switch_check: with_db("kill_switch_check", &kill_switch_check),
        skills_held: with_db("skills_held", &|d| held_skills_check(d, home)),
        auto_manage: with_db("auto_manage", &auto_manage_check),
        upload_queue: with_db("upload_queue", &query_audit_queue_depth),
        state_db: match &db {
            Some(Ok(_)) => check("state_db", CheckStatus::Ok, "present"),
            Some(Err(OpenErr::Missing)) => check("state_db", CheckStatus::Fail, "missing"),
            Some(Err(OpenErr::Busy)) => unreadable("state_db"),
            Some(Err(OpenErr::Bad(why))) => check_hint(
                "state_db",
                CheckStatus::Fail,
                "could not be read",
                why.clone(),
            ),
            None => fail_folder("state_db"),
        },
        running_version: db_ok.and_then(|d| d.meta("daemon_version").ok().flatten()),
    }
    // `db` drops here: the read transaction ends and the file is closed.
}

/// [`collect_with`] that calls `before_probes` once the database is closed
/// and before the first socket, network or port probe (a test seam).
pub(crate) async fn collect_hooked(
    registry: &str,
    home: Option<&Path>,
    root: Option<&camino::Utf8Path>,
    busy: std::time::Duration,
    before_probes: &dyn Fn(),
) -> DoctorReport {
    let bundled = env!("CARGO_PKG_VERSION");
    let home_path = home.map(Path::to_path_buf).unwrap_or_default();
    // `Err` (Windows: no SID for the pipe name) reads as not running.
    let endpoint = root.map(scenery_core::state::endpoint_in);
    let fail_folder = |id: &'static str| check(id, CheckStatus::Fail, NO_DATA_FOLDER);

    let d = read_db_checks(root, home, busy);
    before_probes();

    let daemon = match &endpoint {
        Some(Ok(e)) => {
            let probe = probe_daemon_socket(e).await;
            if probe == "running" {
                check("daemon_running", CheckStatus::Ok, probe)
            } else {
                check("daemon_running", CheckStatus::Fail, probe)
            }
        }
        Some(Err(_)) => check("daemon_running", CheckStatus::Fail, "not running"),
        None => fail_folder("daemon_running"),
    };
    let server = match probe_registry(registry).await {
        Ok(()) => check("server_reachable", CheckStatus::Ok, "reachable"),
        Err(why) => check("server_reachable", CheckStatus::Fail, why),
    };
    let scan = match probe_scan_endpoint(registry).await {
        Ok(()) => check("scan_service", CheckStatus::Ok, "reachable"),
        Err(why) => check("scan_service", CheckStatus::Warn, why),
    };
    // The helper is asked only when the daemon probe found the daemon: any
    // other answer means there is no daemon to ask (the words are the same
    // "not running" the helper probe gives then), and a pipe that is busy or
    // not Scenery's is never opened a second time.
    let daemon_found = daemon.status == CheckStatus::Ok;
    let helper = match &endpoint {
        Some(Ok(_)) if !daemon_found => check("sign_in_helper", CheckStatus::Warn, "not running"),
        Some(Ok(e)) => {
            let status = probe_oauth_listener_port(e).await;
            let ok = status.starts_with("running");
            check(
                "sign_in_helper",
                if ok {
                    CheckStatus::Ok
                } else {
                    CheckStatus::Warn
                },
                status,
            )
        }
        Some(Err(_)) => check("sign_in_helper", CheckStatus::Warn, "not running"),
        None => fail_folder("sign_in_helper"),
    };

    let mut checks: Vec<Check> = vec![
        daemon,
        service_installed_check(&home_path),
        d.signed_in,
        d.device_active,
        server,
        scan,
        d.live_updates,
        d.last_sync,
        d.tools_in_sync,
        d.kill_switch_check,
        d.skills_held,
        d.auto_manage,
        d.upload_queue,
        helper,
        version_check(bundled, d.running_version.as_deref()),
    ];
    checks.extend(claude_code_checks(&home_path));
    checks.push(d.state_db);
    checks.push(match root {
        Some(r) if r.is_dir() => restore_backups_check(r, &home_path),
        _ => fail_folder("restore_backups"),
    });

    // No home path in anything the app or a log shows.
    for c in &mut checks {
        c.detail = crate::status::mask_home(&home_path, &c.detail);
        if let Some(h) = &mut c.hint {
            *h = crate::status::mask_home(&home_path, h);
        }
    }
    let masked = |p: Option<String>| match p {
        Some(p) => crate::status::mask_home(&home_path, &p),
        None => "(unavailable)".to_string(),
    };
    DoctorReport {
        schema: 1,
        command: "doctor",
        runner_version: bundled.to_string(),
        registry: registry.to_string(),
        state_dir: masked(root.map(|r| r.to_string())),
        state_db: masked(root.map(|r| r.join("state.db").to_string())),
        socket: masked(endpoint.and_then(Result::ok).map(|e| e.to_string())),
        checks,
    }
}

/// `scenery doctor [--json]`. Exit 0 always, or 2 as root.
pub(crate) async fn run(registry: &str, json: bool) -> anyhow::Result<i32> {
    if crate::inventory::real_euid() == 0 {
        if json {
            println!(r#"{{"schema": 1, "command": "doctor", "error": "run_as_root"}}"#);
        } else {
            eprintln!(
                "scenery doctor: refusing to run as root. Run it as the user whose \
                 Scenery you want to check, not with sudo."
            );
        }
        return Ok(2);
    }
    let report = collect(registry).await;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render_text(&report));
    }
    Ok(0)
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod doctor_tests;
