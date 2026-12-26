//! `scenery market`: link public GitHub repos, list their catalog of skills
//! and plugins, and (later tasks) install single skills. Free mode only, no
//! daemon, no account. The network is reached only by `add` and `refresh`,
//! through [`scenery_daemon::market::fetch::RepoFetcher`]; `list`, `install`,
//! `update`, `uninstall` and `remove` never make a request.
//!
//! Exit codes, in order of precedence: 1 at least one `failed`,
//! `repo_not_found` or `rate_limited`; 3 at least one `has_findings`,
//! `name_taken` or `changed`; 2 usage error, run as root, or `refused` (a
//! full runner is present); 0 otherwise.

use crate::install::RunnerPresence;
use crate::local::FULL_RUNNER_MSG;
use anyhow::{Context, Result};
use camino::Utf8PathBuf;
use clap::{Args, Subcommand};
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::local::{
    install_market_plugin, install_market_skill, market_installs, market_plugin_installs,
    missing_clients_with, plan_inputs, plan_store_root, uninstall_market_plugin,
    uninstall_market_skill, update_market_plugin, update_market_skill, MarketInstallRequest,
    PluginRequest,
};
use scenery_daemon::market::adapters::{plan_plugin, PlanCtx, PluginPlan};
use scenery_daemon::market::catalog::{CatalogItem, InstalledInfo};
use scenery_daemon::market::fetch::{FetchError, GithubEndpoints, GithubFetcher, RepoFetcher};
use scenery_daemon::market::input::{parse_repo_input, RepoRef};
use scenery_daemon::market::plugin::{describe, plugin_check, plugin_hash};
use scenery_daemon::market::store::{self, AddOutcome, StoredSource};
use scenery_daemon::market::{MarketOutcome, MarketResult};
use serde::Serialize;
use std::path::{Path, PathBuf};

const USAGE: &str =
    "Paste a GitHub repository: a github.com link, owner/repo, or a /plugin marketplace add line.";
const BUSY: &str = "Another Scenery command is running; try again in a moment.";
const TOO_LARGE: &str =
    "This repository is too large for Scenery (over 50 MB, 2000 files or 200 MB unpacked).";
const ITEM_NOT_FOUND: &str = "No item with this id; nothing was changed.";

#[derive(Debug, Clone, Args)]
pub struct MarketArgs {
    #[command(subcommand)]
    pub command: MarketCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum MarketCommand {
    /// Link a public GitHub repository and read its catalog.
    Add(InputArgs),
    /// List linked repositories and their catalogs (no network).
    List(JsonArgs),
    /// Check linked repositories for a newer commit.
    Refresh(SourceArgs),
    /// Install skills from a linked repository.
    Install(ItemArgs),
    /// Update installed skills to the last refreshed snapshot.
    Update(ItemArgs),
    /// Uninstall skills installed from a linked repository.
    Uninstall(ItemArgs),
    /// Forget a linked repository (skills installed from it stay).
    Remove(SourceArgs),
    /// Show what installing a plugin would do in each AI client. Writes nothing.
    Plan(PlanArgs),
}

#[derive(Debug, Clone, Args)]
pub struct PlanArgs {
    /// A plugin id, as printed by `scenery market list --json`.
    pub id: String,
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct InputArgs {
    /// A github.com link, owner/repo, or a `/plugin marketplace add` line.
    pub input: String,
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

#[derive(Debug, Clone, Args)]
pub struct SourceArgs {
    /// `owner/repo`. `refresh` takes every linked repo when omitted.
    pub source: Option<String>,
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ItemArgs {
    /// Item ids, as printed by `scenery market list --json`.
    #[arg(required = true)]
    pub ids: Vec<String>,
    /// Install even when the basic check has findings.
    #[arg(long)]
    pub accept_findings: bool,
    /// Print the results as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Everything the command needs from the machine, injected so tests use a
/// fixture home.
pub(crate) struct MarketEnv {
    pub euid: u32,
    pub home: PathBuf,
    pub root: Utf8PathBuf,
    pub presence: RunnerPresence,
    pub endpoints: GithubEndpoints,
}

/// The fetcher of commands that must never reach the network.
struct NoNetwork;

impl RepoFetcher for NoNetwork {
    fn pin(&self, _: &RepoRef) -> Result<String, FetchError> {
        Err(FetchError::Network("this command makes no request".into()))
    }
    fn download(&self, _: &RepoRef, _: &str, _: &Path) -> Result<u64, FetchError> {
        Err(FetchError::Network("this command makes no request".into()))
    }
}

pub fn run(args: MarketArgs) -> Result<i32> {
    // Windows: every command that writes is refused before anything is read
    // or created: install, update and uninstall write AI-client folders, and
    // add, refresh and remove write Scenery's data folder, which on Windows
    // only the daemon creates (with its owner-only access list). `list` and
    // `plan` are read-only.
    let writes = match &args.command {
        MarketCommand::Add(_) => Some("market add"),
        MarketCommand::Refresh(_) => Some("market refresh"),
        MarketCommand::Install(_) => Some("market install"),
        MarketCommand::Update(_) => Some("market update"),
        MarketCommand::Uninstall(_) => Some("market uninstall"),
        MarketCommand::Remove(_) => Some("market remove"),
        MarketCommand::List(_) | MarketCommand::Plan(_) => None,
    };
    if let Some(command) = writes {
        scenery_core::platform::require_client_files_ready(command)?;
    }
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    let root = AppState::resolve_root_dir()?;
    let presence = crate::install::presence::detect(root.as_std_path(), &home);
    let env = MarketEnv {
        euid: crate::inventory::real_euid(),
        home,
        root,
        presence,
        endpoints: GithubEndpoints::from_env(),
    };
    let uses_network = matches!(
        args.command,
        MarketCommand::Add(_) | MarketCommand::Refresh(_)
    );
    if uses_network && env.euid != 0 && env.presence != RunnerPresence::FullRunner {
        let fetcher = GithubFetcher::new(env.endpoints.clone())?;
        run_to(args, &env, &fetcher, &mut std::io::stdout())
    } else {
        run_to(args, &env, &NoNetwork, &mut std::io::stdout())
    }
}

#[derive(Serialize)]
struct Report<'a> {
    schema: u32,
    command: &'a str,
    presence: &'a str,
    sources: &'a [StoredSource],
    results: &'a [MarketResult],
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<&'a PluginPlan>,
}

fn presence_name(p: RunnerPresence) -> &'static str {
    match p {
        RunnerPresence::None => "none",
        RunnerPresence::FreeMode => "free_mode",
        RunnerPresence::FullRunner => "full_runner",
    }
}

fn outcome_name(o: MarketOutcome) -> String {
    serde_json::to_value(o)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn exit_code(results: &[MarketResult]) -> i32 {
    use MarketOutcome::*;
    let any = |set: &[MarketOutcome]| results.iter().any(|r| set.contains(&r.result));
    if any(&[Failed, RepoNotFound, RateLimited]) {
        1
    } else if any(&[HasFindings, NameTaken, Changed]) {
        3
    } else if any(&[Refused]) {
        2
    } else {
        0
    }
}

struct Done {
    command: &'static str,
    results: Vec<MarketResult>,
    plan: Option<PluginPlan>,
}

pub(crate) fn run_to(
    args: MarketArgs,
    env: &MarketEnv,
    fetcher: &dyn RepoFetcher,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.euid == 0 {
        eprintln!(
            "scenery market: refusing to run as root. Run it as the user whose \
             skills you want to manage, not with sudo."
        );
        return Ok(2);
    }
    let json = match &args.command {
        MarketCommand::Add(a) => a.json,
        MarketCommand::List(a) => a.json,
        MarketCommand::Refresh(a) | MarketCommand::Remove(a) => a.json,
        MarketCommand::Plan(a) => a.json,
        MarketCommand::Install(a) | MarketCommand::Update(a) | MarketCommand::Uninstall(a) => {
            a.json
        }
    };
    let (command, ids) = match &args.command {
        MarketCommand::Add(a) => ("add", vec![a.input.clone()]),
        MarketCommand::List(_) => ("list", Vec::new()),
        MarketCommand::Refresh(a) => ("refresh", a.source.clone().into_iter().collect()),
        MarketCommand::Remove(a) => ("remove", a.source.clone().into_iter().collect()),
        MarketCommand::Install(a) => ("install", a.ids.clone()),
        MarketCommand::Update(a) => ("update", a.ids.clone()),
        MarketCommand::Uninstall(a) => ("uninstall", a.ids.clone()),
        MarketCommand::Plan(a) => ("plan", vec![a.id.clone()]),
    };
    // Usage errors never reach stdout.
    if let MarketCommand::Add(a) = &args.command {
        if parse_repo_input(&a.input).is_err() {
            eprintln!("scenery market: {USAGE}");
            return Ok(2);
        }
    }
    if let MarketCommand::Remove(SourceArgs { source: None, .. }) = &args.command {
        eprintln!("scenery market: name the repository to forget, as owner/repo.");
        return Ok(2);
    }

    if env.presence == RunnerPresence::FullRunner {
        let mut results: Vec<MarketResult> = ids
            .iter()
            .map(|id| MarketResult::new(id, MarketOutcome::Refused, FULL_RUNNER_MSG))
            .collect();
        if results.is_empty() {
            results.push(MarketResult::new(
                "*",
                MarketOutcome::Refused,
                FULL_RUNNER_MSG,
            ));
        }
        let done = Done {
            command,
            results,
            plan: None,
        };
        return emit(&done, env, &[], json, out);
    }

    let mut plan = None;
    let results = match args.command {
        MarketCommand::Add(a) => add(&a.input, env, fetcher),
        MarketCommand::List(_) => Vec::new(),
        MarketCommand::Refresh(a) => refresh(a.source.as_deref(), env, fetcher),
        MarketCommand::Remove(a) => remove(a.source.as_deref().unwrap_or_default(), env),
        MarketCommand::Install(a) => items(Kind::Install, &a.ids, a.accept_findings, env),
        MarketCommand::Update(a) => items(Kind::Update, &a.ids, a.accept_findings, env),
        MarketCommand::Uninstall(a) => items(Kind::Uninstall, &a.ids, false, env),
        MarketCommand::Plan(a) => {
            let (r, p) = plan_one(&a.id, env);
            plan = p;
            vec![r]
        }
    };
    let sources = current_sources(env);
    let done = Done {
        command,
        results,
        plan,
    };
    emit(&done, env, &sources, json, out)
}

fn emit(
    done: &Done,
    env: &MarketEnv,
    sources: &[StoredSource],
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if json {
        let r = Report {
            schema: 1,
            command: done.command,
            presence: presence_name(env.presence),
            sources,
            results: &done.results,
            plan: done.plan.as_ref(),
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
    } else {
        for r in &done.results {
            writeln!(out, "{}  {}  {}", r.id, outcome_name(r.result), r.message)?;
        }
        if done.command == "list" {
            for s in sources {
                writeln!(
                    out,
                    "{}  {}  {} skills, {} plugins",
                    s.id,
                    s.commit.get(..7).unwrap_or(&s.commit),
                    s.skills_found,
                    s.plugins_found
                )?;
            }
        }
    }
    Ok(exit_code(&done.results))
}

/// Every linked source with its state overlaid from this Mac. Reads only.
fn current_sources(env: &MarketEnv) -> Vec<StoredSource> {
    let mut sources = store::load_sources(env.root.as_std_path()).unwrap_or_default();
    store::overlay_states(&mut sources, &env.home, &read_installs(env));
    sources
}

/// What is installed from linked repos (item id, what was installed). Opens
/// `state.db` read-only and only when it exists.
fn read_installs(env: &MarketEnv) -> Vec<(String, InstalledInfo)> {
    let db = env.root.as_std_path().join("state.db");
    if !db.exists() {
        return Vec::new();
    }
    let Ok(conn) = scenery_core::state::open_read_only_no_new_files(&db) else {
        return Vec::new();
    };
    let plugins = market_plugin_installs(&conn).into_iter().map(|p| {
        // Present clients (their folder exists) that hold no record of it.
        // A skills-only record of a client that now takes parts is offered
        // Finish install only when a fresh plan would deliver something new.
        let fresh = || {
            let sources = store::load_sources(env.root.as_std_path()).ok()?;
            let (src, item) = find(&sources, &p.record.provenance.item_id)?;
            plan_core(&p.record.provenance.item_id, env, src, item).1
        };
        let missing: Vec<String> = missing_clients_with(&env.home, &conn, &p, &fresh)
            .iter()
            .filter_map(|c| serde_json::to_value(c).ok()?.as_str().map(str::to_string))
            .collect();
        (
            p.record.provenance.item_id.clone(),
            InstalledInfo {
                inventory_id: p.row_id,
                commit: p.record.provenance.commit,
                content_hash: p.record.provenance.content_hash,
                accepted_findings: p.record.provenance.accepted_findings,
                state: p.state,
                missing_clients: missing,
                part_of: None,
            },
        )
    });
    // A part skill names its plugin by row id; the catalog knows it by item id.
    let plugin_items: std::collections::BTreeMap<String, String> = market_plugin_installs(&conn)
        .into_iter()
        .map(|p| (p.row_id, p.record.provenance.item_id))
        .collect();
    market_installs(&conn)
        .into_iter()
        .map(|m| {
            let p = scenery_daemon::managed_paths::local::settled_view(&env.home, &m);
            (
                p.item_id.clone(),
                InstalledInfo {
                    inventory_id: m.inventory_id,
                    commit: p.commit,
                    content_hash: p.content_hash,
                    accepted_findings: p.accepted_findings,
                    state: m.state,
                    missing_clients: Vec::new(),
                    part_of: p
                        .part_of
                        .as_ref()
                        .map(|r| plugin_items.get(r).unwrap_or(r).clone()),
                },
            )
        })
        .chain(plugins)
        .collect()
}

fn mask(env: &MarketEnv, text: &str) -> String {
    crate::uninstall::free::mask_home(&env.home, text)
}

enum Lock {
    Held(#[allow(dead_code)] store::MarketLock),
    /// No `market/` folder and none is needed.
    Absent,
    Busy,
    Error(String),
}

/// Take the market lock. `create`: `add` and `refresh` may make `market/`;
/// every other command works without it when it does not exist.
fn lock(env: &MarketEnv, create: bool) -> Lock {
    let root = env.root.as_std_path();
    if !create && !store::market_dir(root).exists() {
        return Lock::Absent;
    }
    match store::try_lock(root) {
        Ok(Some(l)) => Lock::Held(l),
        Ok(None) => Lock::Busy,
        Err(e) => Lock::Error(mask(env, &format!("{e:#}"))),
    }
}

fn fail(id: &str, msg: impl Into<String>) -> Vec<MarketResult> {
    vec![MarketResult::new(id, MarketOutcome::Failed, msg)]
}

/// `HH:MM` (UTC) of an RFC 3339 time.
fn clock_utc(rfc3339: &str) -> Option<String> {
    let t = time::OffsetDateTime::parse(rfc3339, &time::format_description::well_known::Rfc3339)
        .ok()?
        .to_offset(time::UtcOffset::UTC);
    Some(format!("{:02}:{:02}", t.hour(), t.minute()))
}

fn fetch_failure(env: &MarketEnv, id: &str, e: &FetchError) -> MarketResult {
    match e {
        FetchError::RepoNotFound => MarketResult::new(
            id,
            MarketOutcome::RepoNotFound,
            format!(
                "No public GitHub repository at {id}. It may be private; private repos need Scenery for Teams."
            ),
        ),
        FetchError::RateLimited { reset_at } => {
            let when = reset_at
                .as_deref()
                .and_then(clock_utc)
                .map(|c| format!("Try again after {c} UTC."))
                .unwrap_or_else(|| "Try again in an hour.".into());
            MarketResult::new(
                id,
                MarketOutcome::RateLimited,
                format!("GitHub's limit for requests without sign-in is used up. {when}"),
            )
        }
        FetchError::TooLarge => MarketResult::new(id, MarketOutcome::Failed, TOO_LARGE),
        FetchError::Unsafe(m) => MarketResult::new(
            id,
            MarketOutcome::Failed,
            format!(
                "This repository holds files Scenery will not unpack ({}); nothing was saved.",
                mask(env, m)
            ),
        ),
        FetchError::HostNotAllowed(_) => MarketResult::new(
            id,
            MarketOutcome::Failed,
            "GitHub redirected somewhere Scenery does not go; nothing was saved.",
        ),
        FetchError::Http(code) => MarketResult::new(
            id,
            MarketOutcome::Failed,
            format!("GitHub answered with an unexpected status ({code}); nothing was saved."),
        ),
        FetchError::Network(m) => MarketResult::new(
            id,
            MarketOutcome::Failed,
            format!("Could not reach GitHub: {}. Nothing was saved.", mask(env, m)),
        ),
        FetchError::Local(m) => MarketResult::new(
            id,
            MarketOutcome::Failed,
            format!("Could not save the repository: {}.", mask(env, m)),
        ),
    }
}

fn counts(s: &StoredSource) -> String {
    format!(
        "{} skill{} and {} plugin{} found{}.",
        s.skills_found,
        if s.skills_found == 1 { "" } else { "s" },
        s.plugins_found,
        if s.plugins_found == 1 { "" } else { "s" },
        if s.truncated {
            " (the list is shortened)"
        } else {
            ""
        }
    )
}

fn one_fetch(env: &MarketEnv, repo: &RepoRef, fetcher: &dyn RepoFetcher) -> MarketResult {
    let id = repo.id();
    let now = scenery_core::timefmt::now_rfc3339();
    match store::add_or_refresh(env.root.as_std_path(), repo, fetcher, &now) {
        Ok(AddOutcome::Added(s)) => MarketResult::new(
            &id,
            MarketOutcome::Added,
            format!("Linked {id}. {}", counts(&s)),
        ),
        Ok(AddOutcome::Refreshed(s)) => MarketResult::new(
            &id,
            MarketOutcome::Refreshed,
            format!("{id} has a newer version. {}", counts(&s)),
        ),
        Ok(AddOutcome::UpToDate(_)) => {
            MarketResult::new(&id, MarketOutcome::UpToDate, format!("{id} is up to date."))
        }
        Err(e) => fetch_failure(env, &id, &e),
    }
}

fn add(input: &str, env: &MarketEnv, fetcher: &dyn RepoFetcher) -> Vec<MarketResult> {
    let Ok(repo) = parse_repo_input(input) else {
        return fail(input, USAGE);
    };
    match lock(env, true) {
        Lock::Held(_l) => vec![one_fetch(env, &repo, fetcher)],
        Lock::Busy => fail(&repo.id(), BUSY),
        Lock::Error(m) => fail(
            &repo.id(),
            format!("Could not take the Scenery lock: {m}. Nothing was changed."),
        ),
        Lock::Absent => fail(&repo.id(), BUSY),
    }
}

fn refresh(source: Option<&str>, env: &MarketEnv, fetcher: &dyn RepoFetcher) -> Vec<MarketResult> {
    let wanted = source.map(|s| {
        parse_repo_input(s)
            .map(|r| r.id())
            .unwrap_or_else(|_| s.trim().to_lowercase())
    });
    let id_or_star = wanted.clone().unwrap_or_else(|| "*".into());
    let _held = match lock(env, false) {
        Lock::Held(l) => Some(l),
        Lock::Absent => None,
        Lock::Busy => return fail(&id_or_star, BUSY),
        Lock::Error(m) => {
            return fail(
                &id_or_star,
                format!("Could not take the Scenery lock: {m}. Nothing was changed."),
            )
        }
    };
    let linked = match store::load_sources(env.root.as_std_path()) {
        Ok(s) => s,
        Err(e) => return fail(&id_or_star, mask(env, &format!("{e:#}"))),
    };
    let targets: Vec<&StoredSource> = match &wanted {
        Some(w) => match linked.iter().find(|s| &s.id == w) {
            Some(s) => vec![s],
            None => {
                return vec![MarketResult::new(
                    w,
                    MarketOutcome::NotFound,
                    "No linked repository with this id; nothing was changed.",
                )]
            }
        },
        None => linked.iter().collect(),
    };
    targets
        .into_iter()
        .map(|s| match parse_repo_input(&s.id) {
            Ok(repo) => one_fetch(env, &repo, fetcher),
            Err(_) => MarketResult::new(
                &s.id,
                MarketOutcome::Failed,
                "The saved repository name is not usable; remove it and add it again.",
            ),
        })
        .collect()
}

fn remove(source: &str, env: &MarketEnv) -> Vec<MarketResult> {
    let id = parse_repo_input(source)
        .map(|r| r.id())
        .unwrap_or_else(|_| source.trim().to_lowercase());
    match lock(env, false) {
        Lock::Held(_l) => match store::remove_source(env.root.as_std_path(), &id) {
            Ok(true) => vec![MarketResult::new(
                &id,
                MarketOutcome::Removed,
                format!("Forgot {id}. Skills installed from it stay."),
            )],
            Ok(false) => vec![not_linked(&id)],
            Err(e) => fail(&id, mask(env, &format!("{e:#}"))),
        },
        Lock::Absent => vec![not_linked(&id)],
        Lock::Busy => fail(&id, BUSY),
        Lock::Error(m) => fail(
            &id,
            format!("Could not take the Scenery lock: {m}. Nothing was changed."),
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Install,
    Update,
    Uninstall,
}

/// Opens Scenery's state the first time an item needs it, so a command that
/// changes nothing never creates `state.db`.
struct LazyState {
    root: Utf8PathBuf,
    state: Option<std::result::Result<AppState, String>>,
}

impl LazyState {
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

fn items(kind: Kind, ids: &[String], accept: bool, env: &MarketEnv) -> Vec<MarketResult> {
    let first = ids.first().map(String::as_str).unwrap_or("*");
    let _held = match lock(env, false) {
        Lock::Held(l) => Some(l),
        Lock::Absent => None,
        Lock::Busy => return fail(first, BUSY),
        Lock::Error(m) => {
            return fail(
                first,
                format!("Could not take the Scenery lock: {m}. Nothing was changed."),
            )
        }
    };
    let sources = current_sources(env);
    let mut state = LazyState {
        root: env.root.clone(),
        state: None,
    };
    ids.iter()
        .map(|id| match kind {
            Kind::Uninstall => uninstall_one(id, env, &mut state),
            _ => match find(&sources, id) {
                None => MarketResult::new(id, MarketOutcome::NotFound, ITEM_NOT_FOUND),
                Some((src, item)) => change_one(kind, src, item, accept, env, &mut state),
            },
        })
        .collect()
}

fn find<'a>(sources: &'a [StoredSource], id: &str) -> Option<(&'a StoredSource, &'a CatalogItem)> {
    sources
        .iter()
        .find_map(|s| s.items.iter().find(|i| i.id == id).map(|i| (s, i)))
}

fn state_failed(env: &MarketEnv, id: &str, why: &str) -> MarketResult {
    MarketResult::new(
        id,
        MarketOutcome::Failed,
        format!("Could not open Scenery's state: {}", mask(env, why)),
    )
}

fn uninstall_one(id: &str, env: &MarketEnv, state: &mut LazyState) -> MarketResult {
    // No `state.db`: nothing was installed, and nothing is created to say so.
    if !env.root.as_std_path().join("state.db").exists() {
        return MarketResult::new(id, MarketOutcome::NotFound, ITEM_NOT_FOUND);
    }
    match state.get() {
        Ok(s) => {
            let mut r = if is_plugin_id(id) {
                uninstall_market_plugin(s, &env.home, id)
            } else {
                uninstall_market_skill(s, &env.home, id)
            };
            mask_result(env, &mut r);
            r
        }
        Err(e) => state_failed(env, id, &e),
    }
}

/// `market:<owner/repo>:plugin:<name>`
fn is_plugin_id(id: &str) -> bool {
    id.strip_prefix("market:")
        .and_then(|r| r.split_once(':'))
        .is_some_and(|(_, rest)| rest.starts_with("plugin:"))
}

fn mask_result(env: &MarketEnv, r: &mut MarketResult) {
    r.message = mask(env, &r.message);
    for c in &mut r.clients {
        c.message = mask(env, &c.message);
    }
}

/// `install` and `update` of a plugin: every AI client on this Mac, from the
/// saved snapshot. Nothing is downloaded.
fn plugin_change(
    kind: Kind,
    src: &StoredSource,
    item: &CatalogItem,
    accept: bool,
    env: &MarketEnv,
    state: &mut LazyState,
) -> MarketResult {
    let id = item.id.as_str();
    if !matches!(
        item.state.as_str(),
        "available" | "installed" | "update_available"
    ) {
        return MarketResult::new(
            id,
            MarketOutcome::NotSupported,
            not_supported_message(item.reason.as_deref()),
        );
    }
    let snapshot = store::snapshot_dir(env.root.as_std_path(), &src.id, &src.commit);
    let (Ok(desc), Some(hash)) = (describe(&snapshot, src, item), item.content_hash.as_deref())
    else {
        return MarketResult::new(
            id,
            MarketOutcome::Failed,
            "The saved copy of this repository is missing or unreadable. Refresh it and try again.",
        );
    };
    let req = PluginRequest {
        desc: &desc,
        snapshot: &snapshot,
        expected_hash: hash,
        accept_findings: accept,
    };
    let s = match state.get() {
        Ok(s) => s,
        Err(e) => return state_failed(env, id, &e),
    };
    let mut r = if kind == Kind::Install {
        install_market_plugin(s, &env.home, &req)
    } else {
        update_market_plugin(s, &env.home, &req)
    };
    mask_result(env, &mut r);
    r
}

fn change_one(
    kind: Kind,
    src: &StoredSource,
    item: &CatalogItem,
    accept: bool,
    env: &MarketEnv,
    state: &mut LazyState,
) -> MarketResult {
    use MarketOutcome::*;
    let id = item.id.as_str();
    if item.kind == "plugin" {
        return plugin_change(kind, src, item, accept, env, state);
    }
    if item.kind != "skill" {
        return MarketResult::new(id, NotSupported, "Scenery cannot install this item yet.");
    }
    let early = match (kind, item.state.as_str()) {
        (Kind::Install, "available") | (Kind::Update, "update_available") => None,
        (Kind::Install, "installed") => Some(MarketResult::new(id, UpToDate, "Already installed.")),
        (Kind::Install, "update_available") => Some(MarketResult::new(
            id,
            UpToDate,
            "Already installed. Run update to get the newer version.",
        )),
        (Kind::Update, "installed") => Some(MarketResult::new(id, UpToDate, "Already up to date.")),
        (Kind::Update, _) => Some(MarketResult::new(
            id,
            NotFound,
            "This skill is not installed; nothing was changed.",
        )),
        (_, "name_taken") => Some(MarketResult::new(
            id,
            NameTaken,
            format!(
                "A skill named {} already exists on this Mac. Scenery left it alone and installed nothing.",
                item.install_name.as_deref().unwrap_or(&item.name)
            ),
        )),
        (_, "not_supported") => Some(MarketResult::new(
            id,
            NotSupported,
            match item.reason.as_deref() {
                Some("invalid_name") => "This skill's folder name cannot be used as an install name.",
                Some("has_symlink") => "This skill contains a link, which Scenery does not copy.",
                _ => "Scenery cannot install this item yet.",
            },
        )),
        _ => Some(MarketResult::new(id, NotSupported, "Scenery cannot install this item yet.")),
    };
    if let Some(r) = early {
        return r;
    }
    let (Some(name), Some(hash)) = (item.install_name.as_deref(), item.content_hash.as_deref())
    else {
        return MarketResult::new(id, NotSupported, "Scenery cannot install this item yet.");
    };
    let plain = Path::new(&item.path)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    let snapshot = store::snapshot_dir(env.root.as_std_path(), &src.id, &src.commit);
    let staged = snapshot.join(&item.path);
    if !plain || !staged.is_dir() {
        return MarketResult::new(
            id,
            MarketOutcome::Failed,
            "The saved copy of this repository is missing. Refresh it and try again.",
        );
    }
    let req = MarketInstallRequest {
        item_id: id,
        repo: &src.id,
        commit: &src.commit,
        install_name: name,
        staged_from: &staged,
        expected_hash: hash,
        accept_findings: accept,
        part_of: None,
    };
    let s = match state.get() {
        Ok(s) => s,
        Err(e) => return state_failed(env, id, &e),
    };
    let mut r = if kind == Kind::Install {
        install_market_skill(s, &env.home, &req)
    } else {
        update_market_skill(s, &env.home, &req)
    };
    mask_result(env, &mut r);
    r
}

/// `market plan`: reads the saved snapshot and this Mac's client folders,
/// writes nothing (no `state.db`, no temp folder).
fn plan_one(id: &str, env: &MarketEnv) -> (MarketResult, Option<PluginPlan>) {
    use MarketOutcome::*;
    // No lock: taking it would create `market/market.lock` (and `market/`).
    // A refresh that swaps the snapshot mid-plan makes this fail cleanly.
    let sources = current_sources(env);
    let Some((src, item)) = find(&sources, id) else {
        return (MarketResult::new(id, NotFound, ITEM_NOT_FOUND), None);
    };
    if item.kind != "plugin" {
        return (
            MarketResult::new(
                id,
                NotSupported,
                "Only a plugin can be planned. Install a skill with market install.",
            ),
            None,
        );
    }
    if item.state == "not_supported" {
        return (
            MarketResult::new(
                id,
                NotSupported,
                not_supported_message(item.reason.as_deref()),
            ),
            None,
        );
    }
    plan_core(id, env, src, item)
}

/// The plan of one plugin item from the saved snapshot. Reads only.
fn plan_core(
    id: &str,
    env: &MarketEnv,
    src: &StoredSource,
    item: &CatalogItem,
) -> (MarketResult, Option<PluginPlan>) {
    use MarketOutcome::*;
    let snapshot = store::snapshot_dir(env.root.as_std_path(), &src.id, &src.commit);
    let planned = describe(&snapshot, src, item)
        .map_err(|e| format!("{e:?}"))
        .and_then(|d| {
            let hash = plugin_hash(&snapshot, &d).map_err(|e| format!("{e:#}"))?;
            let check = plugin_check(&snapshot, &d);
            Ok((d, hash, check))
        });
    let (desc, hash, check) = match planned {
        Ok(t) => t,
        Err(_) => {
            return (
                MarketResult::new(
                    id,
                    Failed,
                    "The saved copy of this repository is missing or unreadable. Refresh it and try again.",
                ),
                None,
            )
        }
    };
    // Read-only: the records only when Scenery has a `state.db` already.
    let db = env.root.as_std_path().join("state.db");
    let conn = db
        .exists()
        .then(|| scenery_core::state::open_read_only_no_new_files(&db).ok())
        .flatten();
    let inputs = plan_inputs(&env.home, conn.as_ref(), &desc);
    // The plugin's own folder in the snapshot: the same files an install
    // stages, so a translation loses here exactly what it loses when written.
    let source = snapshot.join(&desc.folder);
    let store_root = plan_store_root(env.root.as_std_path(), &desc);
    let ctx = PlanCtx {
        home: &env.home,
        shared_taken: &inputs.shared_taken,
        owned_marketplaces: &inputs.owned_marketplaces,
        installed: inputs.installed.as_ref(),
        source: Some(&source),
        store_root: Some(&store_root),
        other_config: &inputs.other_config,
    };
    let plan = plan_plugin(&desc, &hash, check, &ctx);
    let mut r = MarketResult::new(
        id,
        Planned,
        format!("Planned {}. Nothing was changed.", desc.name),
    );
    r.content_hash = Some(hash);
    (r, Some(plan))
}

fn not_supported_message(reason: Option<&str>) -> &'static str {
    match reason {
        Some("invalid_name") => "This plugin's name cannot be used as an install name.",
        Some("duplicate_name") => "Another plugin in this repository has the same name.",
        Some("source_missing") => "This plugin's folder is missing or empty in the repository.",
        Some("source_unreadable") => "Scenery could not read this plugin's files.",
        Some("external_source") => {
            "This plugin lives in another repository. Link that repository instead."
        }
        _ => "Scenery cannot install this item yet.",
    }
}

fn not_linked(id: &str) -> MarketResult {
    MarketResult::new(
        id,
        MarketOutcome::NotFound,
        "No linked repository with this id; nothing was changed.",
    )
}

#[cfg(test)]
#[path = "market_tests.rs"]
mod tests;
