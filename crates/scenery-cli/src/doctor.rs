//! `scenery doctor`: one report of checks, printed as JSON (`--json`, for the
//! Mac app) or rendered to text from the same report.
//!
//! Network failures in a check's `detail` use fixed words (`could not
//! connect`, `timed out`, `HTTP <code>`) and paths are `~`-masked, so the
//! app can show them as they are.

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

fn check(id: &'static str, status: CheckStatus, detail: impl Into<String>) -> Check {
    Check {
        id,
        status,
        detail: detail.into(),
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
         Socket path:     {}\nRegistry URL: {}\n",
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
        out.push_str(&format!("{label:<width$}{}{suffix}\n", c.detail));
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

/// Attempt a Unix socket connection with a 500 ms deadline.
/// Returns a human-readable status string.
#[cfg(unix)]
async fn probe_daemon_socket(path: &str) -> String {
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

    let path = path.to_string();
    match timeout(Duration::from_millis(500), UnixStream::connect(&path)).await {
        Ok(Ok(_)) => "running".to_string(),
        Ok(Err(e)) => format!("not running ({e})"),
        Err(_) => "not running (timeout)".to_string(),
    }
}

#[cfg(not(unix))]
async fn probe_daemon_socket(_path: &str) -> String {
    "unknown (daemon socket probe not supported on this platform)".to_string()
}

/// Query the running daemon for its OAuth callback listener port.
///
/// Issues `auth/get_oauth_listener_port` over the Unix socket (500 ms timeout).
/// Returns a human-readable status string:
/// - "running on port 39127"          — success (any port)
/// - "not running"                    — daemon unreachable or listener not bound
#[cfg(unix)]
async fn probe_oauth_listener_port(socket_path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

    let path = socket_path.to_string();
    let connected = match timeout(Duration::from_millis(500), UnixStream::connect(&path)).await {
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

#[cfg(not(unix))]
async fn probe_oauth_listener_port(_socket_path: &str) -> String {
    "not running (Unix sockets not supported on this platform)".to_string()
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
/// every other local user. Unix only; `None` on Windows or any I/O error
/// (doctor just omits the line rather than failing the whole run over it).
#[cfg(unix)]
fn config_file_is_group_or_world_readable(path: &std::path::Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    Some(mode & 0o077 != 0)
}

#[cfg(not(unix))]
fn config_file_is_group_or_world_readable(_path: &std::path::Path) -> Option<bool> {
    None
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

/// Read-only view of `state.db`, opened the way `scenery status` does: no
/// file is created and nothing is written.
pub(crate) struct Db {
    conn: rusqlite::Connection,
    pub(crate) root: camino::Utf8PathBuf,
    pub(crate) path: camino::Utf8PathBuf,
}

impl Db {
    /// `Err` carries the plain reason: `missing`, or `could not be read (..)`.
    pub(crate) fn open(root: &camino::Utf8Path) -> Result<Db, String> {
        let path = root.join("state.db");
        if !path.is_file() {
            return Err("missing".to_string());
        }
        let conn = scenery_core::state::open_read_only_no_new_files(path.as_std_path())
            .and_then(|c| {
                c.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| {
                    r.get::<_, i64>(0)
                })?;
                Ok(c)
            })
            .map_err(|e| format!("could not be read ({e})"))?;
        Ok(Db {
            conn,
            root: root.to_path_buf(),
            path,
        })
    }

    fn count(&self, sql: &str) -> Option<i64> {
        self.conn.query_row(sql, [], |r| r.get(0)).ok()
    }

    fn text(&self, sql: &str, key: &str) -> Option<String> {
        self.conn
            .query_row(sql, [key], |r| r.get::<_, String>(0))
            .ok()
    }

    fn sync_state(&self, key: &str) -> Option<String> {
        self.text("SELECT value FROM sync_state WHERE key = ?1", key)
    }

    fn meta(&self, key: &str) -> Option<String> {
        self.text("SELECT value FROM meta WHERE key = ?1", key)
    }
}

fn query_audit_queue_depth(db: &Db) -> Check {
    match db.count("SELECT COUNT(*) FROM audit_events WHERE uploaded = 0") {
        Some(n) if n <= 1000 => check("upload_queue", CheckStatus::Ok, format!("{n} pending")),
        Some(n) => check(
            "upload_queue",
            CheckStatus::Warn,
            format!("{n} pending (more than 1000)"),
        ),
        None => check(
            "upload_queue",
            CheckStatus::Warn,
            "could not read the queue",
        ),
    }
}

fn query_last_sync_time(db: &Db) -> Check {
    let Some(val) = db.meta("last_sync_at") else {
        return check("last_sync", CheckStatus::Warn, "never");
    };
    let Ok(ts) = val.parse::<i64>() else {
        return check("last_sync", CheckStatus::Warn, "unknown (bad timestamp)");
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
            format!("{when} (more than 24 hours ago)"),
        )
    }
}

/// Live updates: the device must be registered and the stream not degraded.
fn query_sync_status(db: &Db) -> Check {
    if db.sync_state("device_id").is_none() {
        return check(
            "live_updates",
            CheckStatus::Fail,
            "not registered; run `scenery auth login` to enable live updates",
        );
    }
    if let Some(since) = db.sync_state(scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY) {
        return check(
            "live_updates",
            CheckStatus::Warn,
            format!(
                "not working since {since}: the server did not accept this Mac's sign-in. \
                 The runner retries every 5 to 15 minutes; if it persists, run `scenery auth login`"
            ),
        );
    }
    if db.sync_state("last_event_id").is_some() {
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
    let count = |sql: &str| db.count(sql).unwrap_or(0);
    let installed = count(
        "SELECT COUNT(*) FROM installed_skills WHERE deactivated = 0 AND source = 'registry'",
    );
    let deactivated = count("SELECT COUNT(*) FROM installed_skills WHERE deactivated = 1");
    let errors = count("SELECT COUNT(*) FROM installed_skills WHERE current_status = 'error'");
    if errors > 0 {
        check(
            "tools_in_sync",
            CheckStatus::Warn,
            format!(
                "{installed} installed, {deactivated} deactivated, {errors} errors; \
                 run `scenery sync status`"
            ),
        )
    } else {
        check(
            "tools_in_sync",
            CheckStatus::Ok,
            format!("{installed} installed, {deactivated} deactivated, 0 errors"),
        )
    }
}

fn format_unix_timestamp(ts: i64) -> String {
    scenery_core::timefmt::format_unix_utc(ts).unwrap_or_else(|| ts.to_string())
}

/// Auto-manage: the organization's policy and what Scenery converted or
/// tracks. Skills it holds back are in [`held_skills_check`].
pub(crate) fn auto_manage_check(db: &Db) -> Check {
    let managed = db
        .count(
            "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' \
             AND origin = 'auto_managed'",
        )
        .unwrap_or(0);
    let tracked: Vec<(String, bool, Option<String>)> = db
        .conn
        .prepare("SELECT slug, neutralized, neutralized_reason FROM tracked_skills ORDER BY path")
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    let policy = db
        .sync_state(scenery_core::state::AUTO_MANAGE_POLICY_KEY)
        .and_then(|raw| serde_json::from_str::<scenery_core::state::AutoManagePolicy>(&raw).ok());
    let (status, policy) = match policy {
        Some(p) if p.auto_manage_skills => (CheckStatus::Ok, "on"),
        Some(_) => (CheckStatus::Ok, "off (set by your organization)"),
        None => (CheckStatus::Warn, "waiting for the server"),
    };
    let mut detail = format!(
        "{policy}; {managed} skill(s) converted, {} tracked in place",
        tracked.len()
    );
    for (slug, neutralized, reason) in &tracked {
        if *neutralized {
            detail.push_str(&format!(
                "; disabled: {slug} ({})",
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
    let mut items: Vec<String> = Vec::new();
    let attempts: Vec<(String, String, String, Option<String>)> = db
        .conn
        .prepare(
            "SELECT slug, source_path, status, reason FROM auto_manage_attempts \
             WHERE status IN ('held','blocked','failed') ORDER BY last_try DESC",
        )
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    for (slug, source_path, status, reason) in attempts {
        let what = match status.as_str() {
            "held" => "HELD (not uploaded, not changed)",
            "blocked" => "BLOCKED by the backend (not changed)",
            _ => "will retry",
        };
        items.push(format!(
            "{what}: {slug} at {source_path} ({})",
            reason.as_deref().unwrap_or("unknown reason")
        ));
    }
    if let Some(home) = home {
        // Same read-only lookup the daemon crate offers; it only needs the path.
        let state = scenery_core::state::AppState {
            root_dir: db.root.clone(),
            db_path: db.path.clone(),
            block_third_party_inference: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
        };
        for slug in scenery_daemon::managed_paths::local::synced_folders_missing(&state, home) {
            items.push(format!(
                "deleted on this Mac: {slug} (your own skill, synced from free mode; reinstall it from the portal, or `scenery uninstall` brings the original back)"
            ));
        }
    }
    let blocked: Vec<String> = db
        .conn
        .prepare("SELECT key FROM sync_state WHERE key LIKE 'update_blocked:%'")
        .and_then(|mut st| {
            st.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    for key in blocked {
        if let Some(slug) = key.strip_prefix("update_blocked:") {
            items.push(format!(
                "update blocked: {slug} (local edits not uploaded yet; the catalog update waits)"
            ));
        }
    }
    if items.is_empty() {
        check("skills_held", CheckStatus::Ok, "none")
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
    check(
        "restore_backups",
        CheckStatus::Ok,
        format!(
            "{:.1} MB in {} (originals of converted skills; not pruned automatically)",
            bytes as f64 / 1_048_576.0,
            crate::status::mask_home(home, backups.as_str())
        ),
    )
}

fn signed_in_check(db: &Db) -> Check {
    if let Some(at) = db.sync_state(scenery_core::auth::USER_REVOKED_KEY) {
        return check(
            "signed_in",
            CheckStatus::Fail,
            format!("your account was removed or revoked by an admin (at {at}); ask your admin to restore access, then run `scenery auth pair`"),
        );
    }
    let registry: Option<String> = db
        .conn
        .query_row("SELECT registry_url FROM auth_tokens LIMIT 1", [], |r| {
            r.get(0)
        })
        .ok();
    match registry {
        Some(r) => check("signed_in", CheckStatus::Ok, format!("signed in to {r}")),
        None => check("signed_in", CheckStatus::Fail, "not signed in"),
    }
}

fn device_active_check(db: &Db) -> Check {
    match db.sync_state("device_revoked_at") {
        Some(at) => check(
            "device_active",
            CheckStatus::Fail,
            format!("this device was revoked by an admin (at {at}); run `scenery auth pair`"),
        ),
        None => check("device_active", CheckStatus::Ok, "allowed"),
    }
}

fn service_installed_check(home: &Path) -> Check {
    use crate::install::presence::{self, InstallKind};
    let system = Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH);
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    let Some(kind) = presence::install_kind(home, system, xdg.as_deref()) else {
        return check("service_installed", CheckStatus::Fail, "not installed");
    };
    let name = match kind {
        InstallKind::Pkg => "pkg agent",
        InstallKind::Brew => "brew service",
        InstallKind::UserAgent => "per-user agent",
    };
    let detail = match presence::install_agent_path(kind, home, system, xdg.as_deref()) {
        Some(p) => format!(
            "{name} at {}",
            crate::status::mask_home(home, &p.display().to_string())
        ),
        None => name.to_string(),
    };
    check("service_installed", CheckStatus::Ok, detail)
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
    let mut out = Vec::new();
    let status = claude_code_callback_port_status(port);
    let detail = match &status {
        PortStatus::Free => format!("port {port} is free"),
        PortStatus::HeldByClaude(n) => format!("port {port} is held by '{n}'"),
        PortStatus::HeldByOther(n) => format!(
            "port {port} is held by '{n}' (not Claude Code); sign-in will fail until it is free. Re-run `scenery mcp setup` to pick a different one"
        ),
        PortStatus::HolderUnknown => format!("port {port} is busy (holder unknown)"),
    };
    let ok = matches!(status, PortStatus::Free | PortStatus::HeldByClaude(_));
    out.push(check(
        "claude_code_port",
        if ok {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail,
    ));
    let path = crate::status::mask_home(home, &config.config_path.display().to_string());
    match config_file_is_group_or_world_readable(&config.config_path) {
        Some(true) => out.push(check(
            "claude_code_config",
            CheckStatus::Warn,
            format!(
                "{path} is readable by other users on this machine and holds the local key; \
                 run `scenery mcp setup --rotate-local-key` to rotate it and tighten the file"
            ),
        )),
        Some(false) => out.push(check(
            "claude_code_config",
            CheckStatus::Ok,
            format!("{path} is readable only by you"),
        )),
        None => {}
    }
    out
}

/// Runs every probe and builds the report. Never fails and never writes:
/// what cannot be read is reported as a check.
pub(crate) async fn collect(registry: &str) -> DoctorReport {
    let home = dirs::home_dir();
    let root = scenery_core::state::AppState::resolve_root_dir().ok();
    collect_in(registry, home.as_deref(), root.as_deref()).await
}

pub(crate) async fn collect_in(
    registry: &str,
    home: Option<&Path>,
    root: Option<&camino::Utf8Path>,
) -> DoctorReport {
    let bundled = env!("CARGO_PKG_VERSION");
    let home_path = home.map(Path::to_path_buf).unwrap_or_default();
    let socket = root.map(scenery_core::state::socket_path_in);
    let db = root.map(Db::open);
    let db_ok = db.as_ref().and_then(|d| d.as_ref().ok());
    let fail_folder = |id: &'static str| check(id, CheckStatus::Fail, NO_DATA_FOLDER);
    // A check that reads state.db: fails when there is no readable database.
    let with_db = |id: &'static str, f: &dyn Fn(&Db) -> Check| match db_ok {
        Some(d) => f(d),
        None => fail_folder(id),
    };

    let mut checks: Vec<Check> = Vec::new();
    checks.push(match &socket {
        Some(s) => {
            let probe = probe_daemon_socket(s.as_str()).await;
            if probe == "running" {
                check("daemon_running", CheckStatus::Ok, probe)
            } else {
                check("daemon_running", CheckStatus::Fail, probe)
            }
        }
        None => fail_folder("daemon_running"),
    });
    checks.push(service_installed_check(&home_path));
    checks.push(with_db("signed_in", &signed_in_check));
    checks.push(with_db("device_active", &device_active_check));
    checks.push(match probe_registry(registry).await {
        Ok(()) => check("server_reachable", CheckStatus::Ok, "reachable"),
        Err(why) => check("server_reachable", CheckStatus::Fail, why),
    });
    checks.push(match probe_scan_endpoint(registry).await {
        Ok(()) => check("scan_service", CheckStatus::Ok, "reachable"),
        Err(why) => check("scan_service", CheckStatus::Warn, why),
    });
    checks.push(with_db("live_updates", &query_sync_status));
    checks.push(with_db("last_sync", &query_last_sync_time));
    checks.push(with_db("tools_in_sync", &query_reconcile_status));
    checks.push(with_db("skills_held", &|d| held_skills_check(d, home)));
    checks.push(with_db("auto_manage", &auto_manage_check));
    checks.push(with_db("upload_queue", &query_audit_queue_depth));
    checks.push(match &socket {
        Some(s) => {
            let status = probe_oauth_listener_port(s.as_str()).await;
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
        None => fail_folder("sign_in_helper"),
    });
    let running = db_ok.and_then(|d| d.meta("daemon_version"));
    checks.push(version_check(bundled, running.as_deref()));
    checks.extend(claude_code_checks(&home_path));
    checks.push(match &db {
        Some(Ok(_)) => check("state_db", CheckStatus::Ok, "present"),
        Some(Err(why)) => check("state_db", CheckStatus::Fail, why.clone()),
        None => fail_folder("state_db"),
    });
    checks.push(match root {
        Some(r) if r.is_dir() => restore_backups_check(r, &home_path),
        _ => fail_folder("restore_backups"),
    });

    // No home path in anything the app or a log shows.
    for c in &mut checks {
        c.detail = crate::status::mask_home(&home_path, &c.detail);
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
        socket: masked(socket.map(|s| s.to_string())),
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
