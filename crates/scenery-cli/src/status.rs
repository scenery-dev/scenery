//! `scenery status [--json]`: a read-only snapshot of Scenery on this Mac for
//! the Scenery Mac app. It creates no file or folder (no `state.db`, no
//! `-wal`/`-shm`, no log, no lock), makes no network call, starts nothing and
//! works with the data folder missing. Its only keychain access is the same
//! fresh, no-UI probe `scenery doctor` makes (and only when an `auth_tokens`
//! row exists); `main` has already turned keychain prompts off for the
//! process, so the probe fails instead of ever showing a password dialog.
//! `state.db` is opened only if it exists, read-only with a 100 ms busy
//! timeout (immutable only when no `-wal` file exists), inside one read
//! transaction. A value that cannot be read is null or 0; `signed_in` is then
//! taken from presence (true for a full runner), never a confident "signed
//! out", and the text output says the state could not be read.
//!
//! ```json
//! {"schema": 1, "command": "status", "presence": "none|free_mode|full_runner",
//!  "signed_in": false, "sign_in": "ok|none|unreadable|locked|missing|ended",
//!  "user": null, "user_name": null, "org": null, "registry": null,
//!  "daemon_running": false, "install_kind": "pkg|brew|user_agent" | null,
//!  "mdm_managed": false, "managed": {"skills": 0, "plugins": 0, "mcp": 0},
//!  "last_sync": null, "backup_location": null, "daemon_version": null}
//! ```
//!
//! `user` is the signed-in email; `user_name` is the display name cached at
//! sign-in (null when the cache predates it). The backend fills a missing name
//! with the part of the email before the `@`, so a consumer treats that as "no name".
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
use std::collections::{BTreeMap, BTreeSet};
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
    /// The daemon endpoint (`scenery_core::state::endpoint_in(root)`); `None`
    /// when it cannot be derived, which reads as "not running".
    pub endpoint: Option<scenery_ipc::Endpoint>,
    pub xdg_config_home: Option<PathBuf>,
    /// The IT-set server (`scenery_core::win_policy::registry_url`; always
    /// `None` off Windows), used when `state.db` names none.
    pub policy_registry: Option<String>,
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
    pub presence: &'static str,
    pub signed_in: bool,
    /// `ok`, `none`, `unreadable`, `locked`, `missing` or `ended`; the same
    /// classification as `scenery doctor`'s `signed_in` check.
    pub sign_in: SignIn,
    pub user: Option<String>,
    /// The display name cached at sign-in; absent from caches written before it was kept.
    pub user_name: Option<String>,
    pub org: Option<String>,
    pub registry: Option<String>,
    pub daemon_running: bool,
    pub install_kind: Option<&'static str>,
    pub mdm_managed: bool,
    pub managed: Managed,
    pub last_sync: Option<String>,
    pub backup_location: Option<String>,
    /// The version the daemon recorded in `state.db` at its last start; null
    /// for a daemon older than this release or one that never started.
    pub daemon_version: Option<String>,
    /// `state.db` exists but could not be read (fully or in part). Not in
    /// the JSON; the text output says so.
    #[serde(skip)]
    pub state_unreadable: bool,
}

pub fn run(args: StatusArgs) -> Result<i32> {
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    // Only resolves the path; nothing is created.
    let root = scenery_core::state::AppState::resolve_root_dir()
        .context("could not resolve Scenery's data folder")?;
    let endpoint = scenery_core::state::endpoint_in(&root).ok();
    let env = StatusEnv {
        euid: crate::inventory::real_euid(),
        home,
        root,
        system_plist: PathBuf::from(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
        managed_prefs_plist: PathBuf::from(format!(
            "{}.plist",
            scenery_core::pkg_mode::MANAGED_PREFS_DOMAIN
        )),
        endpoint,
        xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        policy_registry: scenery_core::win_policy::registry_url(),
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

/// How the saved sign-in reads on this Mac. The one classification of a
/// keychain probe, shared with `scenery doctor`, so the two cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SignIn {
    Ok,
    None,
    Unreadable,
    Locked,
    Missing,
    /// The sign-in ended without a deliberate sign-out: the server rejected
    /// the refresh token, revoked the user, or the session was cleared for
    /// another reason (`scenery_core::auth::session_ended`). `none` stays
    /// the answer for a Mac that was never signed in or signed out on
    /// purpose.
    Ended,
    /// IT revoked this device (directly, or by revoking the user):
    /// `sync_state.device_revoked_at` is set. Only `scenery auth pair`
    /// brings it back (a sign-in cannot), and it wins over `ended` and `ok`.
    Revoked,
}

impl SignIn {
    pub(crate) fn from_access(a: scenery_core::auth::KeychainAccess) -> Self {
        use scenery_core::auth::KeychainAccess as K;
        match a {
            K::Readable => Self::Ok,
            K::Refused => Self::Unreadable,
            K::Locked => Self::Locked,
            K::Missing => Self::Missing,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::None => "none",
            Self::Unreadable => "unreadable",
            Self::Locked => "locked",
            Self::Missing => "missing",
            Self::Ended => "ended",
            Self::Revoked => "revoked",
        }
    }

    /// `signed_in` is true only for `ok` and `locked`.
    pub(crate) fn signed_in(self) -> bool {
        matches!(self, Self::Ok | Self::Locked)
    }
}

/// `has_row`: an `auth_tokens` row exists (or, when `state.db` cannot be
/// read, presence says a full runner). `registry` is that row's URL. A row
/// whose registry could not be read is not probed and reads `ok`: it is
/// signed in as far as anything can tell, and a failed read must never claim
/// a problem (or a sign-out) it has not seen. `probe` is only called with a
/// registry. `ended` is `scenery_core::auth::session_ended` (false when it
/// could not be read): with no row it turns `none` into `ended`; with a row
/// (the server rejected its refresh token) it wins over the keychain probe,
/// since a fresh sign-in fixes both. `revoked`
/// (`scenery_core::auth::device_revoked`) wins over everything: only a new
/// pairing brings the device back, and pairing also signs in.
fn classify_sign_in(
    has_row: bool,
    registry: Option<&str>,
    ended: bool,
    revoked: bool,
    probe: impl FnOnce(&str) -> scenery_core::auth::KeychainAccess,
) -> SignIn {
    if revoked {
        return SignIn::Revoked;
    }
    match (has_row, registry) {
        (false, _) if ended => SignIn::Ended,
        (false, _) => SignIn::None,
        (true, Some(_)) if ended => SignIn::Ended,
        (true, Some(r)) => SignIn::from_access(probe(r)),
        (true, None) => SignIn::Ok,
    }
}

/// The sign-in as `status` and `sync attention` both report it: the row
/// check, whether the device was revoked or the session ended, plus the
/// no-UI keychain probe for the row's registry.
pub(crate) fn sign_in_of(
    has_row: bool,
    registry: Option<&str>,
    ended: bool,
    revoked: bool,
    root: &camino::Utf8Path,
) -> SignIn {
    classify_sign_in(has_row, registry, ended, revoked, |r| {
        crate::doctor::sign_in_access(Some(root), r)
    })
}

/// `meta.last_sync_at` (unix seconds as text) as RFC 3339.
pub(crate) fn last_sync_rfc3339(raw: &str) -> Option<String> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .and_then(|ts| time::OffsetDateTime::from_unix_timestamp(ts).ok())
        .map(scenery_core::timefmt::to_rfc3339)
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
    let db = Db::open(&state_db);

    let has_row = match db.count("SELECT COUNT(*) FROM auth_tokens") {
        Some(n) => n > 0,
        // Unknown: follow presence, which reads an unreadable `state.db` as
        // a full runner. Never a confident "signed out".
        None => presence == RunnerPresence::FullRunner,
    };
    let auth_registry =
        db.text("SELECT registry_url FROM auth_tokens ORDER BY saved_at DESC LIMIT 1");
    // After the server ended the session the row is gone: the server whose
    // sign-in ended is still the one to sign in to again.
    let registry = auth_registry
        .clone()
        .or_else(|| {
            db.text(&format!(
                "SELECT value FROM sync_state WHERE key = '{}'",
                scenery_core::auth::SESSION_ENDED_KEY
            ))
        })
        .or_else(|| db.text("SELECT value FROM sync_state WHERE key = 'registry_url'"))
        // Windows: the server IT set, before any sign-in recorded one.
        .or_else(|| env.policy_registry.clone());
    let ended = db.read(scenery_core::auth::session_ended).unwrap_or(false);
    let revoked = db.read(scenery_core::auth::device_revoked).unwrap_or(false);
    // The sign-in needs its `auth_tokens` row and a readable keychain item.
    // Same probe and labels as doctor, so the two cannot disagree.
    let sign_in = sign_in_of(has_row, auth_registry.as_deref(), ended, revoked, &env.root);
    let signed_in = sign_in.signed_in();
    let (mut user, mut user_name, mut org) = (None, None, None);
    if signed_in {
        let identity = db
            .text(&format!(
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
            user_name = field("display_name");
            org = field("org_name");
        }
    }

    let managed = Managed {
        skills: managed_skills(&db),
        plugins: db
            .count("SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'plugin'")
            .unwrap_or(0)
            + db.count("SELECT COUNT(*) FROM local_items WHERE kind = 'plugin' AND state = 'off'")
                .unwrap_or(0)
            + db.count("SELECT COUNT(*) FROM local_items WHERE kind = 'market_plugin'")
                .unwrap_or(0),
        mcp: managed_mcp(&db),
    };
    let last_sync = db
        .text("SELECT value FROM meta WHERE key = 'last_sync_at'")
        .and_then(|v| last_sync_rfc3339(&v));
    let daemon_version = db.text(&format!(
        "SELECT value FROM meta WHERE key = '{}'",
        scenery_core::state::META_DAEMON_VERSION
    ));
    let backups = env.root.as_std_path().join("restore-backups");
    let backup_location = backups
        .is_dir()
        .then(|| mask_home(&env.home, &backups.display().to_string()));

    StatusReport {
        schema: 1,
        command: "status",
        presence: presence_name(presence),
        signed_in,
        sign_in,
        user,
        user_name,
        org,
        registry,
        daemon_running: daemon_running(env),
        install_kind,
        mdm_managed: env.managed_prefs_plist.exists(),
        managed,
        last_sync,
        backup_location,
        daemon_version,
        state_unreadable: db.failed.get(),
    }
}

/// `state.db`, opened with [`scenery_core::state::open_read_only_no_new_files`]
/// (only if it exists) and read inside one read transaction, so every value
/// comes from the same committed state. A failed open or read sets `failed`;
/// a missing row or table (an older runner's database) is not a failure.
struct Db {
    conn: Option<Connection>,
    failed: std::cell::Cell<bool>,
}

impl Db {
    fn open(path: &Path) -> Self {
        if !path.is_file() {
            return Self {
                conn: None,
                failed: std::cell::Cell::new(false),
            };
        }
        let conn = scenery_core::state::open_read_only_no_new_files(path)
            .ok()
            .filter(|c| c.execute_batch("BEGIN").is_ok());
        Self {
            failed: std::cell::Cell::new(conn.is_none()),
            conn,
        }
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        let c = self.conn.as_ref()?;
        match f(c) {
            Ok(v) => Some(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) if e.to_string().contains("no such table") => None,
            Err(_) => {
                self.failed.set(true);
                None
            }
        }
    }

    fn count(&self, sql: &str) -> Option<u64> {
        self.read(|c| c.query_row(sql, [], |r| r.get::<_, i64>(0)))
            .map(|n| n.max(0) as u64)
    }

    fn text(&self, sql: &str) -> Option<String> {
        self.read(|c| c.query_row(sql, [], |r| r.get::<_, String>(0)))
    }

    fn rows2(&self, sql: &str) -> Vec<(String, String)> {
        self.read(|c| {
            let mut stmt = c.prepare(sql)?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default()
    }

    fn strings(&self, sql: &str) -> Vec<String> {
        self.read(|c| {
            let mut stmt = c.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default()
    }
}

/// Every skill Scenery manages on this Mac, each once (by folder name):
/// free-mode skills (managed or turned off), the user's own skills Scenery
/// took over, and catalog skills installed from the registry (active
/// `installed_skills` rows, named by their local folder). Scenery's built-in
/// skill and skills installed as members of a linked-repo plugin (`market.part_of`) are not counted.
fn managed_skills(db: &Db) -> u64 {
    let mut names: BTreeSet<String> = BTreeSet::new();
    names.extend(db.strings(
        "SELECT slug FROM managed_path_markers WHERE kind = 'skill' \
         AND (origin IS NULL OR origin <> 'builtin')",
    ));
    names.extend(
        db.strings("SELECT slug FROM local_items WHERE kind = 'skill' AND state = 'disabled'"),
    );
    let members: BTreeSet<String> = db
        .rows2("SELECT slug, prev_value FROM local_items WHERE kind = 'skill' AND prev_value IS NOT NULL")
        .into_iter()
        .filter(|(_, prev)| is_plugin_member(prev))
        .map(|(slug, _)| slug)
        .collect();
    let local_names: BTreeMap<String, String> = db
        .strings("SELECT registry_id || char(31) || local_slug FROM skill_local_names")
        .into_iter()
        .filter_map(|r| {
            r.split_once('\u{1f}')
                .map(|(a, b)| (a.to_string(), b.to_string()))
        })
        .collect();
    for id in db.strings("SELECT skill_id FROM installed_skills WHERE current_status = 'active'") {
        let name = local_names.get(&id).cloned().unwrap_or_else(|| {
            id.rsplit_once('~')
                .map_or_else(|| id.clone(), |(_, slug)| slug.to_string())
        });
        names.insert(name);
    }
    names.retain(|n| !members.contains(n));
    names.len() as u64
}

/// True when a `local_items` `prev_value` carries a non-empty `market.part_of`.
fn is_plugin_member(prev_value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(prev_value)
        .ok()
        .and_then(|v| {
            v.pointer("/market/part_of")?
                .as_str()
                .map(|s| !s.is_empty())
        })
        .unwrap_or(false)
}

/// Every MCP server Scenery manages or brokers on this Mac, each once (by
/// its key, case-insensitive): servers it took over from a client config (MCP
/// markers) and servers installed or brokered from the catalog
/// (`mcp_installations`, keyed by the aggregator key the inventory's
/// `mcp:shared:<key>` item and the pusher's marker row use, so a server with
/// both counts once).
fn managed_mcp(db: &Db) -> u64 {
    let mut names: BTreeSet<String> = db
        .strings("SELECT slug FROM managed_path_markers WHERE kind = 'mcp'")
        .into_iter()
        .map(|n| n.to_lowercase())
        .collect();
    names.extend(
        db.strings("SELECT mcp_server_name FROM mcp_installations")
            .into_iter()
            .map(|n| scenery_daemon::mcp_server_slug(&n)),
    );
    names.len() as u64
}

/// True when the daemon answers on its endpoint within 500 ms. Nothing is
/// sent; the connection is closed at once. Unix: a connect that succeeds; a
/// missing socket or a stale socket file with no listener is `false`.
/// Windows: the daemon's named pipe for this data dir (never probed with
/// `exists()`, which would open an instance), and only when its server is
/// this user's `scenery daemon run` process, the same check `doctor` makes
/// (`doctor::pipe_server_blocking`); no pipe, one another user owns, or any
/// other program serving the name is `false`.
fn daemon_running(env: &StatusEnv) -> bool {
    let Some(endpoint) = env.endpoint.clone() else {
        return false;
    };
    #[cfg(unix)]
    if !endpoint.as_path().exists() {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        #[cfg(unix)]
        let running =
            scenery_ipc::blocking::Stream::connect(&endpoint, Duration::from_millis(500)).is_ok();
        #[cfg(windows)]
        let running = matches!(
            crate::doctor::pipe_server_blocking(&endpoint, Duration::from_millis(500)),
            Ok(crate::doctor::PipeServer::Daemon)
        );
        let _ = tx.send(running);
    });
    rx.recv_timeout(Duration::from_millis(500)).unwrap_or(false)
}

pub(crate) fn mask_home(home: &Path, text: &str) -> String {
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
    let mut text = format!(
        "presence: {}\nsigned in: {}\nsign-in state: {}\nuser: {}\norg: {}\nregistry: {}\ndaemon running: {}\n\
         install kind: {}\nmanaged by IT (MDM): {}\nmanaged skills: {}\nmanaged plugins: {}\n\
         managed MCP servers: {}\nlast sync: {}\nbackups: {}\ndaemon version: {}\n",
        r.presence,
        yn(r.signed_in),
        r.sign_in.as_str(),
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
        opt(&r.daemon_version),
    );
    if r.state_unreadable {
        text.push_str(
            "note: Scenery's state could not be read just now, so some values above \
             may be missing. Run `scenery status` again.\n",
        );
    }
    text
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
