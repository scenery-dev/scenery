//! `scenery local`: free local mode. Manage a skill, turn skills and plugins
//! off and on, remove a skill or a Claude Code plugin, and put everything
//! back. No daemon, no agent,
//! no network, no keychain. The work is done by
//! `scenery_daemon::managed_paths::local`; this file only reads the
//! arguments, decides which function an id goes to, and reports.
//!
//! Exit codes, in order of precedence: 1 at least one `failed`; 3 at least one
//! `changed` or `conflict` (rescan or ask); 2 usage error, run as root, or
//! refused (a full runner is present); 0 every result is a success or a
//! no-op.

use crate::install::RunnerPresence;
use anyhow::{Context, Result};
use camino::Utf8PathBuf;
use clap::{Args, Subcommand};
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::local::{
    archive_items, claude_plugin_remove_preflight, disable_own_skill, disable_skill, enable_skill,
    enable_skill_under_runner, governed_plugin_slug, manage_skill, market_plugin_row_ids,
    plugin_preflight, remove_claude_plugin, remove_governed_mcp, remove_governed_plugin,
    remove_skill, remove_skill_under_runner, restore_one, set_market_plugin_enabled,
    set_plugin_enabled, set_plugin_enabled_under_runner, uninstall_market_plugin, LocalOutcome,
    LocalResult, SkillSource, REMOVED_PLUGIN_PREFIX,
};
use scenery_daemon::market::MarketOutcome;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub(crate) const FULL_RUNNER_MSG: &str = "Scenery is already managing this Mac";

/// `remove` of a plugin Scenery did not install, under a full runner.
const PLUGIN_NOT_GOVERNED: &str =
    "Scenery did not install this plugin on this Mac, so there is nothing to remove here. Nothing was changed.";

#[derive(Debug, Clone, Args)]
pub struct LocalArgs {
    #[command(subcommand)]
    pub command: LocalCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum LocalCommand {
    /// Manage skills found by `scenery inventory --json`.
    Manage(ManageArgs),
    /// Turn managed skills or plugins off.
    Disable(IdsArgs),
    /// Turn skills or plugins back on.
    Enable(IdsArgs),
    /// Remove managed or turned-off skills, or Claude Code plugins (a backup
    /// is kept in the Archive).
    Remove(IdsArgs),
    /// Put everything free mode changed back where it was.
    Restore(JsonArgs),
    /// List the skills and plugins removed from this Mac that can be added back.
    Archive(JsonArgs),
    /// Add removed skills and plugins back from the Archive (never over anything).
    RestoreOne(IdsArgs),
    /// Show how the differing copies of one skill differ (read-only).
    Compare(CompareArgs),
}

#[derive(Debug, Clone, Args)]
pub struct CompareArgs {
    /// Inventory id of one copy, as printed by `scenery inventory --json`.
    pub id: String,
    /// Print the report as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ManageArgs {
    /// Inventory file written by `scenery inventory --json`.
    #[arg(long)]
    pub from: PathBuf,
    /// Manage every unmanaged, unprotected skill in the file.
    #[arg(long, conflicts_with = "id", required_unless_present = "id")]
    pub all: bool,
    /// Manage this item (repeatable).
    #[arg(long)]
    pub id: Vec<String>,
    /// When copies of a skill differ, keep the content of this item.
    #[arg(long)]
    pub keep: Vec<String>,
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct IdsArgs {
    /// Item ids, as printed by `scenery inventory --json`.
    #[arg(required = true)]
    pub ids: Vec<String>,
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct JsonArgs {
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Everything the command needs from the machine, injected so tests use a
/// fixture home and need no real euid.
pub(crate) struct LocalEnv {
    pub euid: u32,
    pub home: PathBuf,
    pub root: Utf8PathBuf,
    pub presence: RunnerPresence,
}

pub async fn run(args: LocalArgs) -> Result<i32> {
    // Windows: every command that writes skill, plugin or client folders is
    // refused before anything is read or created; `archive` and `compare`
    // are read-only.
    let writes = match &args.command {
        LocalCommand::Manage(_) => Some("local manage"),
        LocalCommand::Disable(_) => Some("local disable"),
        LocalCommand::Enable(_) => Some("local enable"),
        LocalCommand::Remove(_) => Some("local remove"),
        LocalCommand::Restore(_) => Some("local restore"),
        LocalCommand::RestoreOne(_) => Some("local restore-one"),
        LocalCommand::Archive(_) | LocalCommand::Compare(_) => None,
    };
    if let Some(command) = writes {
        scenery_core::platform::require_client_files_ready(command)?;
    }
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    let root = AppState::resolve_root_dir()?;
    let presence = crate::install::presence::detect(root.as_std_path(), &home);
    let env = LocalEnv {
        euid: crate::inventory::real_euid(),
        home,
        root,
        presence,
    };
    let (code, kick) = run_to_kick(args, &env, &mut std::io::stdout())?;
    if kick {
        // A skill turned off, on or removed under a runner: ask it to sync now. A
        // runner that is not running is not a failure of the command.
        let _ = crate::sync_attention::now_report_in(&env.root).await;
    }
    Ok(code)
}

// ── Inventory file ────────────────────────────────────────────────────────────

/// The fields of `scenery inventory --json` this command reads.
#[derive(Debug, Deserialize)]
struct InvFile {
    schema: u32,
    items: Vec<InvItem>,
}

#[derive(Debug, Deserialize)]
struct InvItem {
    id: String,
    kind: String,
    name: String,
    path: String,
    #[serde(default)]
    content_hash: Option<String>,
    state: String,
    #[serde(default)]
    protected: bool,
    #[serde(default)]
    paid_only: bool,
}

/// A usage error: printed to stderr, exit 2.
struct Usage(String);

fn read_inventory(path: &Path) -> std::result::Result<InvFile, Usage> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Usage(format!("cannot read {}: {e}", path.display())))?;
    let inv: InvFile = serde_json::from_str(&text)
        .map_err(|e| Usage(format!("{} is not an inventory file: {e}", path.display())))?;
    if inv.schema != 1 {
        return Err(Usage(format!(
            "{} has inventory schema {}; this scenery reads schema 1",
            path.display(),
            inv.schema
        )));
    }
    Ok(inv)
}

// ── Output ────────────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct Report<'a> {
    schema: u32,
    command: &'a str,
    presence: &'a str,
    results: &'a [LocalResult],
    #[serde(skip_serializing_if = "Option::is_none")]
    set_aside: Option<&'a [String]>,
    /// `restore` only: `null` when Scenery's data folder was removed, else the
    /// `~`-masked path where anything was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    data_kept: Option<Option<&'a str>>,
}

pub(crate) fn presence_name(p: RunnerPresence) -> &'static str {
    match p {
        RunnerPresence::None => "none",
        RunnerPresence::FreeMode => "free_mode",
        RunnerPresence::FullRunner => "full_runner",
    }
}

fn outcome_name(o: &LocalOutcome) -> String {
    serde_json::to_value(o)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

struct Done {
    command: &'static str,
    results: Vec<LocalResult>,
    set_aside: Option<Vec<String>>,
    /// `restore` only; see [`Report::data_kept`].
    data_kept: Option<Option<String>>,
    /// Extra plain-text lines (not in the JSON).
    notes: Vec<String>,
    /// Exit 2: the command did not run (a refusal).
    refused: bool,
    /// A skill was turned off, on or removed under a full runner: ask it to
    /// sync.
    kick: bool,
}

impl Done {
    fn new(command: &'static str, results: Vec<LocalResult>) -> Self {
        Self {
            command,
            results,
            set_aside: None,
            data_kept: None,
            notes: Vec::new(),
            refused: false,
            kick: false,
        }
    }
}

fn exit_code(results: &[LocalResult], refused: bool) -> i32 {
    // A failure or a change the app must act on outranks a refusal, so one
    // refused item never hides them.
    if results.iter().any(|r| r.result == LocalOutcome::Failed) {
        1
    } else if results.iter().any(|r| {
        matches!(
            r.result,
            LocalOutcome::Changed | LocalOutcome::Conflict | LocalOutcome::NameTaken
        )
    }) {
        3
    } else if refused {
        2
    } else {
        0
    }
}

fn emit(
    done: &Done,
    presence: RunnerPresence,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if json {
        let r = Report {
            schema: 1,
            command: done.command,
            presence: presence_name(presence),
            results: &done.results,
            set_aside: done.set_aside.as_deref(),
            data_kept: done.data_kept.as_ref().map(|k| k.as_deref()),
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
    } else {
        for r in &done.results {
            writeln!(out, "{}  {}  {}", r.id, outcome_name(&r.result), r.message)?;
        }
        for p in done.set_aside.iter().flatten() {
            writeln!(
                out,
                "Kept Scenery's copy at {p} (the original path holds something else)."
            )?;
        }
        for n in &done.notes {
            writeln!(out, "{n}")?;
        }
    }
    Ok(exit_code(&done.results, done.refused))
}

// ── Dispatch ──────────────────────────────────────────────────────────────────

#[cfg(all(test, unix))]
pub(crate) fn run_to(args: LocalArgs, env: &LocalEnv, out: &mut dyn std::io::Write) -> Result<i32> {
    run_to_kick(args, env, out).map(|(code, _)| code)
}

/// [`run_to`], and whether the runner should be asked to sync now (a skill
/// was turned off, on or removed while a full runner manages this Mac).
pub(crate) fn run_to_kick(
    args: LocalArgs,
    env: &LocalEnv,
    out: &mut dyn std::io::Write,
) -> Result<(i32, bool)> {
    if let LocalCommand::Compare(a) = &args.command {
        return Ok((
            crate::local_compare::run_in(env, &a.id, a.json, out)?,
            false,
        ));
    }
    if env.euid == 0 {
        eprintln!(
            "scenery local: refusing to run as root. Run it as the user whose \
             skills you want to manage, not with sudo."
        );
        return Ok((2, false));
    }
    let (done, json) = match args.command {
        LocalCommand::Manage(a) => match manage(&a, env) {
            Ok(d) => (d, a.json),
            Err(Usage(m)) => {
                eprintln!("scenery local: {m}");
                return Ok((2, false));
            }
        },
        LocalCommand::Disable(a) => (toggle(&a.ids, false, env), a.json),
        LocalCommand::Enable(a) => (toggle(&a.ids, true, env), a.json),
        LocalCommand::Remove(a) => (remove(&a.ids, env), a.json),
        LocalCommand::Restore(a) => (restore(env), a.json),
        LocalCommand::Archive(a) => return Ok((archive(env, a.json, out)?, false)),
        LocalCommand::RestoreOne(a) => (restore_ids(&a.ids, env), a.json),
        LocalCommand::Compare(_) => unreachable!("handled above"),
    };
    let kick = done.kick;
    Ok((emit(&done, env.presence, json, out)?, kick))
}

/// Which function an id goes to.
#[derive(Debug, PartialEq, Eq)]
enum IdKind {
    Skill,
    Plugin,
    Mcp,
    Unknown,
}

fn id_kind(id: &str) -> IdKind {
    match id.split_once(':').map(|(k, _)| k) {
        Some("skill") => IdKind::Skill,
        Some("plugin") => IdKind::Plugin,
        Some("mcp") => IdKind::Mcp,
        _ => IdKind::Unknown,
    }
}

fn paid_only(id: &str) -> LocalResult {
    LocalResult::new(
        id,
        LocalOutcome::PaidOnly,
        "MCP servers are listed but not managed in free mode; nothing was changed.",
    )
}

fn not_found(id: &str) -> LocalResult {
    LocalResult::new(
        id,
        LocalOutcome::NotFound,
        "No item with this id; nothing was changed.",
    )
}

/// The inventory lists every managed or turned-off skill as
/// `skill:shared:<slug>`; any other skill id is one that is not managed.
fn not_managed(id: &str) -> LocalResult {
    LocalResult::new(
        id,
        LocalOutcome::NotFound,
        "This skill is not managed. Manage it first with `scenery local manage`; nothing was changed.",
    )
}

/// With no `state.db`, the daemon's own read-only checks answer a plugin
/// command that would change nothing, so it never creates Scenery's state.
fn plugin_no_op(id: &str, on: bool, env: &LocalEnv) -> Option<LocalResult> {
    if env.root.join("state.db").exists() {
        return None;
    }
    plugin_preflight(&env.home, id, on)
}

fn refused(id: &str) -> LocalResult {
    LocalResult::new(id, LocalOutcome::Refused, FULL_RUNNER_MSG)
}

/// Opens Scenery's state the first time a command needs it, so a command
/// that changes nothing never creates `state.db`.
struct LazyState {
    root: Utf8PathBuf,
    state: Option<std::result::Result<AppState, String>>,
}

impl LazyState {
    fn new(root: &Utf8PathBuf) -> Self {
        Self {
            root: root.clone(),
            state: None,
        }
    }

    fn get(&mut self) -> std::result::Result<&AppState, String> {
        let root = &self.root;
        self.state
            .get_or_insert_with(|| {
                AppState::bootstrap_in(root.clone()).map_err(|e| format!("{e:#}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

fn state_failed(id: &str, why: &str) -> LocalResult {
    LocalResult::new(
        id,
        LocalOutcome::Failed,
        format!("Could not open Scenery's state: {why}"),
    )
}

/// Does this Mac have a `state.db` at all? A command that only reads it
/// answers without creating one when it does not.
fn db_exists(env: &LocalEnv) -> bool {
    env.root.as_std_path().join("state.db").exists()
}

/// The `market_plugin` row a plugin id names, when there is one: a
/// `plugin:shared:<name>@<marketplace>` id, or the `plugin:claude-code:` form
/// of a plugin Scenery installed from a linked repo. Reads `state.db` only
/// when it exists, and never creates anything.
fn market_plugin_row(id: &str, env: &LocalEnv) -> Option<String> {
    if id.starts_with("plugin:shared:") {
        return Some(id.to_string());
    }
    let key = id.strip_prefix("plugin:claude-code:")?;
    let row = format!("plugin:shared:{key}");
    let db = env.root.as_std_path().join("state.db");
    if !db.exists() {
        return None;
    }
    let conn = scenery_core::state::open_read_only_no_new_files(&db).ok()?;
    market_plugin_row_ids(&conn)
        .iter()
        .any(|(id, _)| *id == row)
        .then_some(row)
}

fn mask_text(env: &LocalEnv, text: &str) -> String {
    crate::uninstall::free::mask_home(&env.home, text)
}

/// `disable` / `enable` of a plugin installed from a linked repo.
fn toggle_market_plugin(
    id: &str,
    row: &str,
    on: bool,
    env: &LocalEnv,
    state: &mut LazyState,
) -> LocalResult {
    if env.presence == RunnerPresence::FullRunner {
        return refused(id);
    }
    if !db_exists(env) {
        return LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery has not installed this plugin; nothing was changed.",
        );
    }
    match state.get() {
        Ok(s) => {
            let mut r = set_market_plugin_enabled(s, &env.home, row, on);
            r.id = id.to_string();
            r.message = mask_text(env, &r.message);
            r
        }
        Err(e) => state_failed(id, &e),
    }
}

/// `disable` (`on == false`) and `enable` (`on == true`).
fn toggle(ids: &[String], on: bool, env: &LocalEnv) -> Done {
    let command = if on { "enable" } else { "disable" };
    let mut state = LazyState::new(&env.root);
    let mut refused_any = false;
    let mut results = Vec::new();
    for id in ids {
        let r = match id_kind(id) {
            IdKind::Mcp => paid_only(id),
            IdKind::Unknown => not_found(id),
            IdKind::Skill if !id.starts_with("skill:shared:") => not_managed(id),
            // A full runner with no `state.db` manages no skill of the user's.
            IdKind::Skill
                if !on && env.presence == RunnerPresence::FullRunner && !db_exists(env) =>
            {
                refused_any = true;
                refused(id)
            }
            // No `state.db` (no runner, or an agent whose daemon never ran):
            // nothing is managed, and nothing is created to say so.
            IdKind::Skill if !db_exists(env) => {
                LocalResult::new(id, LocalOutcome::NotFound, "Scenery manages nothing here.")
            }
            IdKind::Skill => match state.get() {
                // A running daemon owns its conversions in flight: leave them.
                Ok(s) if on && env.presence == RunnerPresence::FullRunner => {
                    let mut r = enable_skill_under_runner(s, &env.home, id);
                    if r.result == LocalOutcome::Refused {
                        refused_any = true;
                    }
                    r.message = mask_text(env, &r.message);
                    r
                }
                Ok(s) if on => enable_skill(s, &env.home, id),
                // Under a runner only the user's OWN skills can be turned off
                // (anything else answers `refused`, nothing changed).
                Ok(s) if env.presence == RunnerPresence::FullRunner => {
                    let mut r = disable_own_skill(s, &env.home, id);
                    if r.result == LocalOutcome::Refused {
                        refused_any = true;
                    }
                    r.message = mask_text(env, &r.message);
                    r
                }
                Ok(s) => disable_skill(s, &env.home, id),
                Err(e) => state_failed(id, &e),
            },
            IdKind::Plugin if market_plugin_row(id, env).is_some() => {
                let row = market_plugin_row(id, env).unwrap_or_default();
                if env.presence == RunnerPresence::FullRunner {
                    refused_any = true;
                }
                toggle_market_plugin(id, &row, on, env, &mut state)
            }
            // Turning a plugin back on needs a row that turned it off.
            IdKind::Plugin if on && !db_exists(env) => LocalResult::new(
                id,
                LocalOutcome::NotFound,
                "Scenery has not turned anything off here.",
            ),
            IdKind::Plugin => match plugin_no_op(id, on, env) {
                Some(r) => r,
                None => match state.get() {
                    Ok(s) if env.presence == RunnerPresence::FullRunner => {
                        set_plugin_enabled_under_runner(s, &env.home, id, on)
                    }
                    Ok(s) => set_plugin_enabled(s, &env.home, id, on),
                    Err(e) => state_failed(id, &e),
                },
            },
        };
        results.push(r);
    }
    let mut d = Done::new(command, results);
    d.refused = refused_any;
    d.kick = env.presence == RunnerPresence::FullRunner
        && ids.iter().zip(&d.results).any(|(id, r)| {
            id_kind(id) == IdKind::Skill
                && matches!(r.result, LocalOutcome::Disabled | LocalOutcome::Enabled)
        });
    d
}

/// `remove` of a plugin installed from a linked repo: the whole plugin comes
/// out of every client.
fn remove_market_plugin(
    id: &str,
    row: &str,
    env: &LocalEnv,
    state: &mut LazyState,
    refused_any: &mut bool,
) -> LocalResult {
    if env.presence == RunnerPresence::FullRunner {
        *refused_any = true;
        return refused(id);
    }
    if !db_exists(env) {
        return not_found(id);
    }
    let s = match state.get() {
        Ok(s) => s,
        Err(e) => return state_failed(id, &e),
    };
    let r = uninstall_market_plugin(s, &env.home, row);
    let outcome = match r.result {
        MarketOutcome::Uninstalled => LocalOutcome::Removed,
        MarketOutcome::NotFound => LocalOutcome::NotFound,
        MarketOutcome::Changed => LocalOutcome::Changed,
        _ => LocalOutcome::Failed,
    };
    LocalResult::new(id, outcome, mask_text(env, &r.message))
}

fn remove(ids: &[String], env: &LocalEnv) -> Done {
    let mut state = LazyState::new(&env.root);
    let mut refused_any = false;
    let mut results = Vec::new();
    let under_runner = env.presence == RunnerPresence::FullRunner;
    for id in ids {
        let r = match id_kind(id) {
            // Teams Remove of an MCP server installed through Scenery: the
            // per-device uninstall (see `device_remove.rs`).
            IdKind::Mcp if under_runner => {
                let r = if db_exists(env) {
                    match state.get() {
                        Ok(s) => {
                            let mut r = remove_governed_mcp(s, &env.home, id);
                            r.message = mask_text(env, &r.message);
                            r
                        }
                        Err(e) => state_failed(id, &e),
                    }
                } else {
                    refused(id)
                };
                if r.result == LocalOutcome::Refused {
                    refused_any = true;
                }
                r
            }
            IdKind::Mcp => paid_only(id),
            IdKind::Unknown => not_found(id),
            // Teams Remove of a catalog plugin installed through Scenery: the
            // per-device uninstall (see `device_remove_plugin.rs`). Anything
            // else (a plugin Scenery did not install) is refused.
            IdKind::Plugin if under_runner => {
                let r = match (governed_plugin_slug(id), db_exists(env)) {
                    (Some(_), true) => match state.get() {
                        Ok(s) => {
                            let mut r = remove_governed_plugin(s, &env.home, id);
                            r.message = mask_text(env, &r.message);
                            r
                        }
                        Err(e) => state_failed(id, &e),
                    },
                    _ => LocalResult::new(id, LocalOutcome::Refused, PLUGIN_NOT_GOVERNED),
                };
                if r.result == LocalOutcome::Refused {
                    refused_any = true;
                }
                r
            }
            IdKind::Plugin if market_plugin_row(id, env).is_some() => {
                let row = market_plugin_row(id, env).unwrap_or_default();
                remove_market_plugin(id, &row, env, &mut state, &mut refused_any)
            }
            // A plugin the user installed with Claude Code itself: kept in the
            // Archive, then taken out of Claude Code. With no `state.db`, a
            // refusal is answered from the files alone, so nothing is created.
            IdKind::Plugin => {
                let early = if db_exists(env) {
                    None
                } else {
                    claude_plugin_remove_preflight(&env.home, id)
                };
                let mut r = match early {
                    Some(r) => r,
                    None => match state.get() {
                        Ok(s) => remove_claude_plugin(s, &env.home, id),
                        Err(e) => state_failed(id, &e),
                    },
                };
                r.message = mask_text(env, &r.message);
                r
            }
            IdKind::Skill if !id.starts_with("skill:shared:") => not_managed(id),
            // A full runner with no `state.db` manages no skill of the user's.
            IdKind::Skill if env.presence == RunnerPresence::FullRunner && !db_exists(env) => {
                refused_any = true;
                refused(id)
            }
            // No `state.db` (no runner, or an agent whose daemon never ran):
            // nothing is managed, and nothing is created to say so.
            IdKind::Skill if !db_exists(env) => {
                LocalResult::new(id, LocalOutcome::NotFound, "Scenery manages nothing here.")
            }
            IdKind::Skill => match state.get() {
                // Under a runner only the user's OWN skills can be removed,
                // through the user uninstall (anything else answers
                // `refused`, nothing changed).
                Ok(s) if env.presence == RunnerPresence::FullRunner => {
                    let mut r = remove_skill_under_runner(s, &env.home, id);
                    if r.result == LocalOutcome::Refused {
                        refused_any = true;
                    }
                    r.message = mask_text(env, &r.message);
                    r
                }
                Ok(s) => remove_skill(s, &env.home, id),
                Err(e) => state_failed(id, &e),
            },
        };
        results.push(r);
    }
    let mut d = Done::new("remove", results);
    d.refused = refused_any;
    d.kick = under_runner
        && ids.iter().zip(&d.results).any(|(id, r)| {
            matches!(id_kind(id), IdKind::Skill | IdKind::Mcp | IdKind::Plugin)
                && r.result == LocalOutcome::Removed
        });
    d
}

// ── archive / restore-one ─────────────────────────────────────────────────────

#[derive(Serialize)]
struct ArchiveReport<'a> {
    schema: u32,
    command: &'a str,
    presence: &'a str,
    items: &'a [scenery_daemon::managed_paths::local::ArchiveItem],
}

/// `archive`: read-only. Opens `state.db` the way `status` does (no journal,
/// `-wal` or `-shm` file is created); with no `state.db` the Archive is
/// empty. Exit 0, or 1 when `state.db` cannot be read (words on stderr).
fn archive(env: &LocalEnv, json: bool, out: &mut dyn std::io::Write) -> Result<i32> {
    let root = env.root.as_std_path();
    let db = root.join("state.db");
    let items = if db.exists() {
        let read = scenery_core::state::open_read_only_no_new_files(&db)
            .map_err(anyhow::Error::from)
            .and_then(|conn| archive_items(&conn, root, &env.home));
        match read {
            Ok(items) => items,
            Err(e) => {
                eprintln!(
                    "scenery local: could not read Scenery's state: {}",
                    mask_text(env, &format!("{e:#}"))
                );
                return Ok(1);
            }
        }
    } else {
        Vec::new()
    };
    if json {
        let r = ArchiveReport {
            schema: 1,
            command: "archive",
            presence: presence_name(env.presence),
            items: &items,
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
    } else if items.is_empty() {
        writeln!(out, "Nothing has been removed from this Mac.")?;
    } else {
        for i in &items {
            writeln!(
                out,
                "{}  {}  removed {}  backup {}",
                i.id,
                i.name,
                i.removed_at.as_deref().unwrap_or("at an unknown time"),
                i.backup
            )?;
        }
    }
    Ok(0)
}

/// `restore-one`: add archived skills and plugins back, one result per id.
fn restore_ids(ids: &[String], env: &LocalEnv) -> Done {
    let mut state = LazyState::new(&env.root);
    let mut refused_any = false;
    let mut results = Vec::new();
    let under_runner = env.presence == RunnerPresence::FullRunner;
    for id in ids {
        let archived = id.starts_with("skill:shared:")
            || id.starts_with("removed:")
            || id.starts_with(REMOVED_PLUGIN_PREFIX);
        let r = if !archived || !db_exists(env) {
            LocalResult::new(
                id,
                LocalOutcome::NotFound,
                "This is not in the Archive; nothing was changed.",
            )
        } else {
            match state.get() {
                Ok(s) => {
                    let mut r = restore_one(s, &env.home, id, under_runner);
                    r.message = mask_text(env, &r.message);
                    r
                }
                Err(e) => state_failed(id, &e),
            }
        };
        refused_any |= r.result == LocalOutcome::Refused;
        results.push(r);
    }
    let mut d = Done::new("restore_one", results);
    d.refused = refused_any;
    d.kick = under_runner && d.results.iter().any(|r| r.result == LocalOutcome::Restored);
    d
}

/// Exactly what `scenery uninstall` does in free mode, minus the prompt.
/// With data free mode did not make in the data folder (full-runner
/// leftovers), every free-mode item is still restored and only the backups
/// that restore used are deleted; the rest is left as it is.
fn restore(env: &LocalEnv) -> Done {
    let mut d = restore_inner(env);
    d.data_kept.get_or_insert(None);
    d
}

fn restore_inner(env: &LocalEnv) -> Done {
    use crate::uninstall::free::restore_free_mode;
    match env.presence {
        RunnerPresence::None => {
            let mut d = Done::new("restore", Vec::new());
            d.set_aside = Some(Vec::new());
            // Linked repositories with nothing installed: forget them.
            let root = env.root.as_std_path();
            match crate::uninstall::free::forget_market(root) {
                Ok(true) => {
                    let _ = std::fs::remove_dir(root); // only if empty
                    d.results.push(LocalResult::new(
                        "market",
                        LocalOutcome::Removed,
                        "Linked repositories forgotten.",
                    ));
                }
                Ok(false) => d.notes.push("nothing to restore".to_string()),
                Err(e) => d.results.push(LocalResult::new(
                    "market",
                    LocalOutcome::Failed,
                    format!("Could not forget the linked repositories: {e}."),
                )),
            }
            d
        }
        RunnerPresence::FullRunner => {
            let mut d = Done::new("restore", vec![refused("*")]);
            d.refused = true;
            d
        }
        RunnerPresence::FreeMode => {
            let state = match AppState::bootstrap_in(env.root.clone()) {
                Ok(s) => s,
                Err(e) => {
                    // Nothing was restored; Scenery's data stays where it is.
                    let mut d = Done::new("restore", vec![state_failed("*", &format!("{e:#}"))]);
                    if env.root.as_std_path().exists() {
                        d.data_kept = Some(Some(mask_data_dir(env)));
                    }
                    return d;
                }
            };
            let done = restore_free_mode(&state, &env.home, true);
            let mut results = done.report.results;
            if done.failed && !results.iter().any(|r| r.result == LocalOutcome::Failed) {
                results.push(LocalResult::new(
                    "*",
                    LocalOutcome::Failed,
                    done.purge_error
                        .clone()
                        .unwrap_or_else(|| "Some items were not restored.".to_string()),
                ));
            }
            let mut d = Done::new("restore", results);
            d.set_aside = Some(done.report.set_aside);
            d.data_kept = Some(done.kept_at.clone());
            if let Some(at) = done.kept_at {
                d.notes
                    .push(format!("Scenery's data and your backups are kept at {at}."));
            }
            d
        }
    }
}

/// Scenery's data folder, `~`-masked.
fn mask_data_dir(env: &LocalEnv) -> String {
    crate::uninstall::free::mask_home(&env.home, &env.root.as_std_path().display().to_string())
}

// ── manage ────────────────────────────────────────────────────────────────────

/// Expand a `~`-masked inventory path against `home`. The result must be
/// inside `home` and contain no `..`.
fn expand_path(home: &Path, masked: &str) -> std::result::Result<PathBuf, String> {
    let full = match masked.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if masked == "~" => home.to_path_buf(),
        None => PathBuf::from(masked),
    };
    let clean = full.is_absolute()
        && full.starts_with(home)
        && !full.components().any(|c| c == Component::ParentDir);
    if clean {
        Ok(full)
    } else {
        Err(format!(
            "The path {masked} is not inside your home folder; nothing was changed."
        ))
    }
}

/// What `manage` does with each requested item, before any state is opened.
struct ManagePlan {
    /// One slot per requested item; `None` waits for a `manage_skill` result.
    results: Vec<Option<LocalResult>>,
    /// slug -> (slot, source), in request order.
    groups: BTreeMap<String, Vec<(usize, SkillSource)>>,
}

fn select<'a>(inv: &'a InvFile, args: &ManageArgs) -> Vec<(String, Option<&'a InvItem>)> {
    if args.all {
        inv.items
            .iter()
            .filter(|i| i.kind == "skill" && i.state == "unmanaged" && !i.protected)
            .map(|i| (i.id.clone(), Some(i)))
            .collect()
    } else {
        args.id
            .iter()
            .map(|id| (id.clone(), inv.items.iter().find(|i| &i.id == id)))
            .collect()
    }
}

/// Managing a skill makes one shared copy linked from every client, so every
/// other unmanaged, unprotected copy of a requested skill's name belongs to
/// the same request (one result each, in inventory order after the requested).
fn with_siblings<'a>(
    inv: &'a InvFile,
    mut requested: Vec<(String, Option<&'a InvItem>)>,
) -> Vec<(String, Option<&'a InvItem>)> {
    let names: BTreeSet<&str> = requested
        .iter()
        .filter_map(|(_, i)| i.filter(|i| manageable_skill(i)).map(|i| i.name.as_str()))
        .collect();
    let asked: BTreeSet<String> = requested.iter().map(|(id, _)| id.clone()).collect();
    for i in &inv.items {
        if manageable_skill(i) && names.contains(i.name.as_str()) && !asked.contains(&i.id) {
            requested.push((i.id.clone(), Some(i)));
        }
    }
    requested
}

fn manageable_skill(i: &InvItem) -> bool {
    i.kind == "skill" && i.state == "unmanaged" && !i.protected && !i.paid_only
}

fn plan_manage(requested: &[(String, Option<&InvItem>)], home: &Path) -> ManagePlan {
    let mut plan = ManagePlan {
        results: Vec::new(),
        groups: BTreeMap::new(),
    };
    // A managed copy asked for together with an unmanaged copy of its name
    // takes part in that choice (keep it, or replace it with the other).
    let choosing: BTreeSet<&str> = requested
        .iter()
        .filter_map(|(_, i)| i.filter(|i| manageable_skill(i)).map(|i| i.name.as_str()))
        .collect();
    for (slot, (id, item)) in requested.iter().enumerate() {
        let counterpart = item.is_some_and(|i| {
            i.kind == "skill"
                && i.state == "managed"
                && !i.protected
                && !i.paid_only
                && choosing.contains(i.name.as_str())
        });
        let early = match item {
            None => Some(not_found(id)),
            Some(i) if i.kind == "mcp" || i.paid_only || id_kind(id) == IdKind::Mcp => {
                Some(paid_only(id))
            }
            Some(i) if i.protected => Some(LocalResult::new(
                id,
                LocalOutcome::Protected,
                "This item belongs to the AI client and is left as it is.",
            )),
            Some(i) if i.kind != "skill" => Some(LocalResult::new(
                id,
                LocalOutcome::Unsupported,
                "Only skills can be managed in free mode; nothing was changed.",
            )),
            Some(i) if i.state != "unmanaged" && !counterpart => Some(LocalResult::new(
                id,
                LocalOutcome::Refused,
                format!("Already {}; nothing was changed.", i.state),
            )),
            Some(i) => match expand_path(home, &i.path) {
                Err(m) => Some(LocalResult::new(id, LocalOutcome::Failed, m)),
                Ok(path) => {
                    plan.groups.entry(i.name.clone()).or_default().push((
                        slot,
                        SkillSource {
                            id: id.clone(),
                            path,
                            expected_hash: i.content_hash.clone(),
                        },
                    ));
                    None
                }
            },
        };
        plan.results.push(early);
    }
    plan
}

fn manage(args: &ManageArgs, env: &LocalEnv) -> std::result::Result<Done, Usage> {
    let inv = read_inventory(&args.from)?;
    let requested = with_siblings(&inv, select(&inv, args));
    if env.presence == RunnerPresence::FullRunner {
        let mut d = Done::new(
            "manage",
            requested.iter().map(|(id, _)| refused(id)).collect(),
        );
        d.refused = true;
        return Ok(d);
    }
    let mut plan = plan_manage(&requested, &env.home);
    let mut state = LazyState::new(&env.root);
    for (slug, members) in &plan.groups {
        let sources: Vec<SkillSource> = members
            .iter()
            .map(|(_, s)| SkillSource {
                id: s.id.clone(),
                path: s.path.clone(),
                expected_hash: s.expected_hash.clone(),
            })
            .collect();
        // The managed copy of the name (`skill:shared:<name>`) may be kept
        // even when it was not asked for: the runner finds it itself.
        let managed_id = format!("skill:shared:{slug}");
        let keep = args
            .keep
            .iter()
            .find(|k| sources.iter().any(|s| &s.id == *k) || **k == managed_id)
            .map(String::as_str);
        let results = match state.get() {
            Ok(s) => manage_skill(s, &env.home, slug, &sources, keep),
            Err(e) => sources.iter().map(|s| state_failed(&s.id, &e)).collect(),
        };
        for ((slot, _), r) in members.iter().zip(results) {
            plan.results[*slot] = Some(r);
        }
    }
    let results = plan
        .results
        .into_iter()
        .zip(&requested)
        .map(|(r, (id, _))| {
            r.unwrap_or_else(|| {
                LocalResult::new(id, LocalOutcome::Failed, "No result was produced.")
            })
        })
        .collect();
    Ok(Done::new("manage", results))
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "local_tests.rs"]
mod tests;
