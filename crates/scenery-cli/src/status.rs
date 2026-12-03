//! `scenery status [--json]`: a read-only snapshot of Scenery on this Mac for
//! the Scenery Mac app. It creates no file or folder (no `state.db`, no
//! `-wal`/`-shm`, no log, no lock), makes no network call, never touches the
//! keychain, starts nothing and works with the data folder missing.
//! `state.db` is opened read-only and immutable, only if it exists; a read
//! that fails gives the conservative value (null, false or 0).
//!
//! ```json
//! {"schema": 1, "command": "status", "presence": "none|free_mode|full_runner",
//!  "signed_in": false, "user": null, "org": null, "registry": null,
//!  "daemon_running": false, "install_kind": "pkg|brew|user_agent" | null,
//!  "mdm_managed": false, "managed": {"skills": 0, "plugins": 0, "mcp": 0},
//!  "last_sync": null, "backup_location": null}
//! ```
//!
//! Exit 0; 2 when run as root (`--json` then prints
//! `{"schema": 1, "command": "status", "error": "run_as_root"}`).

use crate::install::presence::{self, InstallKind};
use crate::install::RunnerPresence;
use anyhow::{Context, Result};
use camino::Utf8PathBuf;
use clap::Args;
use rusqlite::Connection;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Args)]
pub struct StatusArgs {
    /// Print the status as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Everything the command reads from the machine, injected for tests.
pub(crate) struct StatusEnv {
    pub euid: u32,
    pub home: PathBuf,
    /// The Scenery data folder (where `state.db` would live).
    pub root: Utf8PathBuf,
    pub system_plist: PathBuf,
    pub managed_prefs_plist: PathBuf,
    /// The daemon socket (`scenery_core::state::socket_path_in(root)`).
    pub socket: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Managed {
    pub skills: u64,
    pub plugins: u64,
    pub mcp: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct StatusReport {
    schema: u32,
    command: &'static str,
    presence: &'static str,
    pub signed_in: bool,
    pub user: Option<String>,
    pub org: Option<String>,
    pub registry: Option<String>,
    pub daemon_running: bool,
    pub install_kind: Option<&'static str>,
    pub mdm_managed: bool,
    pub managed: Managed,
    pub last_sync: Option<String>,
    pub backup_location: Option<String>,
}

pub fn run(args: StatusArgs) -> Result<i32> {
    let home = dirs::home_dir().context("could not resolve the home directory")?;
    // Only resolves the path; nothing is created.
    let root = scenery_core::state::AppState::resolve_root_dir()
        .context("could not resolve Scenery's data folder")?;
    let socket = scenery_core::state::socket_path_in(&root).into_std_path_buf();
    let env = StatusEnv {
        euid: crate::inventory::real_euid(),
        home,
        root,
        system_plist: PathBuf::from(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
        managed_prefs_plist: PathBuf::from(format!(
            "{}.plist",
            scenery_core::pkg_mode::MANAGED_PREFS_DOMAIN
        )),
        socket,
        xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
    };
    run_to(&args, &env, &mut std::io::stdout())
}

pub(crate) fn run_to(
    args: &StatusArgs,
    env: &StatusEnv,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.euid == 0 {
        if args.json {
            writeln!(
                out,
                r#"{{"schema": 1, "command": "status", "error": "run_as_root"}}"#
            )?;
        } else {
            eprintln!(
                "scenery status: refusing to run as root. Run it as the user whose \
                 Scenery you want to check, not with sudo."
            );
        }
        return Ok(2);
    }
    let report = collect(env);
    if args.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
    } else {
        write!(out, "{}", summary(&report))?;
    }
    Ok(0)
}

fn presence_name(p: RunnerPresence) -> &'static str {
    match p {
        RunnerPresence::None => "none",
        RunnerPresence::FreeMode => "free_mode",
        RunnerPresence::FullRunner => "full_runner",
    }
}

pub(crate) fn collect(env: &StatusEnv) -> StatusReport {
    let xdg = env.xdg_config_home.as_deref();
    let presence =
        presence::detect_in_immutable(env.root.as_std_path(), &env.home, &env.system_plist, xdg);
    let install_kind = presence::install_kind(&env.home, &env.system_plist, xdg).map(|k| match k {
        InstallKind::Pkg => "pkg",
        InstallKind::Brew => "brew",
        InstallKind::UserAgent => "user_agent",
    });
    let state_db = env.root.as_std_path().join("state.db");
    let conn = state_db.is_file().then(|| open(&state_db)).flatten();
    let count = |sql: &str| -> u64 {
        conn.as_ref()
            .and_then(|c| c.query_row(sql, [], |r| r.get::<_, i64>(0)).ok())
            .map_or(0, |n| n.max(0) as u64)
    };
    let text = |sql: &str| -> Option<String> {
        conn.as_ref()
            .and_then(|c| c.query_row(sql, [], |r| r.get::<_, String>(0)).ok())
    };

    let signed_in = count("SELECT COUNT(*) FROM auth_tokens") > 0;
    let registry = text("SELECT registry_url FROM auth_tokens ORDER BY saved_at DESC LIMIT 1")
        .or_else(|| text("SELECT value FROM sync_state WHERE key = 'registry_url'"));
    let (mut user, mut org) = (None, None);
    if signed_in {
        let identity = text(&format!(
            "SELECT value FROM sync_state WHERE key = '{}'",
            scenery_core::auth::ACCOUNT_IDENTITY_KEY
        ))
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        if let Some(v) = identity.filter(|v| {
            v.get("registry_url").and_then(|r| r.as_str()).is_some()
                && v.get("registry_url").and_then(|r| r.as_str()) == registry.as_deref()
        }) {
            let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
            user = field("email");
            org = field("org_name");
        }
    }

    let managed = Managed {
        skills: count(
            "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' \
             AND origin IN ('local_managed', 'auto_managed')",
        ) + count(
            "SELECT COUNT(*) FROM local_items WHERE kind = 'skill' AND state = 'disabled'",
        ),
        plugins: count("SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'plugin'")
            + count("SELECT COUNT(*) FROM local_items WHERE kind = 'plugin' AND state = 'off'"),
        mcp: count("SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'mcp'"),
    };
    let last_sync = text("SELECT value FROM meta WHERE key = 'last_sync_at'")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .and_then(|ts| time::OffsetDateTime::from_unix_timestamp(ts).ok())
        .map(scenery_core::timefmt::to_rfc3339);
    let backups = env.root.as_std_path().join("restore-backups");
    let backup_location = backups
        .is_dir()
        .then(|| mask_home(&env.home, &backups.display().to_string()));

    StatusReport {
        schema: 1,
        command: "status",
        presence: presence_name(presence),
        signed_in,
        user,
        org,
        registry,
        daemon_running: daemon_running(&env.socket),
        install_kind,
        mdm_managed: env.managed_prefs_plist.exists(),
        managed,
        last_sync,
        backup_location,
    }
}

/// Read-only and immutable: no lock, no journal, no `-wal`/`-shm`.
fn open(path: &Path) -> Option<Connection> {
    let c = scenery_core::state::open_read_only_immutable(path).ok()?;
    c.busy_timeout(Duration::from_millis(100)).ok()?;
    Some(c)
}

/// True when a connect to the daemon socket succeeds within 500 ms. Nothing
/// is sent; the connection is closed at once. A missing socket or a stale
/// socket file with no listener is `false`.
fn daemon_running(socket: &Path) -> bool {
    #[cfg(unix)]
    {
        if !socket.exists() {
            return false;
        }
        let socket = socket.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(std::os::unix::net::UnixStream::connect(&socket).is_ok());
        });
        rx.recv_timeout(Duration::from_millis(500)).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = socket;
        false
    }
}

fn mask_home(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        text.to_string()
    } else {
        text.replace(&h, "~")
    }
}

/// `key: value` lines, one per field.
fn summary(r: &StatusReport) -> String {
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".to_string());
    let yn = |b: bool| if b { "yes" } else { "no" };
    format!(
        "presence: {}\nsigned in: {}\nuser: {}\norg: {}\nregistry: {}\ndaemon running: {}\n\
         install kind: {}\nmanaged by IT (MDM): {}\nmanaged skills: {}\nmanaged plugins: {}\n\
         managed MCP servers: {}\nlast sync: {}\nbackups: {}\n",
        r.presence,
        yn(r.signed_in),
        opt(&r.user),
        opt(&r.org),
        opt(&r.registry),
        yn(r.daemon_running),
        r.install_kind.unwrap_or("none"),
        yn(r.mdm_managed),
        r.managed.skills,
        r.managed.plugins,
        r.managed.mcp,
        opt(&r.last_sync),
        opt(&r.backup_location),
    )
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
