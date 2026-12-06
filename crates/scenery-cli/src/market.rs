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
use scenery_daemon::market::catalog::InstalledInfo;
use scenery_daemon::market::fetch::{FetchError, GithubEndpoints, GithubFetcher, RepoFetcher};
use scenery_daemon::market::input::{parse_repo_input, RepoRef};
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
    let home = dirs::home_dir().context("could not resolve the home directory")?;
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
        return emit(&Done { command, results }, env, &[], json, out);
    }

    let results = match args.command {
        MarketCommand::Add(a) => add(&a.input, env, fetcher),
        MarketCommand::List(_) => Vec::new(),
        MarketCommand::Refresh(a) => refresh(a.source.as_deref(), env, fetcher),
        MarketCommand::Remove(a) => remove(a.source.as_deref().unwrap_or_default(), env),
        MarketCommand::Install(a) | MarketCommand::Update(a) | MarketCommand::Uninstall(a) => a
            .ids
            .iter()
            .map(|id| MarketResult::new(id, MarketOutcome::NotFound, ITEM_NOT_FOUND))
            .collect(),
    };
    let sources = current_sources(env);
    emit(&Done { command, results }, env, &sources, json, out)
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

/// What is installed from linked repos (item id, what was installed).
fn read_installs(_env: &MarketEnv) -> Vec<(String, InstalledInfo)> {
    Vec::new()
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
