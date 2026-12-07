//! Install, update, uninstall, turn off and turn on one whole plugin from a
//! linked GitHub repo, for every AI client on this Mac (free mode).
//!
//! Claude Code takes the plugin natively, through a marketplace Scenery
//! writes (`market::adapters::claude`). Every other client gets the plugin's
//! skills through the shared `~/.agents/skills` folder: each skill is a phase 1
//! market skill install tied to the plugin (`part_of`), with no Claude Code
//! link. One record per plugin ties it together:
//!
//! - `market_plugin` row `plugin:shared:<name>@<marketplace>` (state `pending`
//!   while a fresh install is in flight, then `managed` or `disabled`), whose
//!   `prev_value` is a [`MarketPluginRecord`];
//! - `market_marketplace` row `marketplace:<m>`, the marketplace Scenery made
//!   for the repo ([`MarketplaceRecord`]), shared by every plugin of the repo;
//! - one `market_ledger` row (`ledger:claude-code`): what Scenery created in
//!   Claude Code's folders, kept once per home. It is deleted once no record
//!   of Claude Code is left, so it never claims something the user makes later.
//!
//! - one `market_dirs` row (`ledger:shared-dirs`): the folders of the shared
//!   skills folder Scenery made (`~/.agents`, `~/.agents/skills`), removed once
//!   empty again, whichever plugin was the last to go.
//!
//! # Order of work (install)
//!
//! lock, finish or undo interrupted work (a `pending` row, or the `adding`
//! part of a `managed` row, is undone from what its record names), hash and
//! check the snapshot, plan, write the row with `adding` naming what this
//! command places, then per client: Claude Code (the writer hands its whole
//! record to a closure that saves it before the first write), then the shared
//! skills. A failure undoes what that step did; a shared skill failure fails
//! every non-Claude client and keeps Claude Code. The plugin is staged in
//! `<data>/market/plugin-tmp/plugin-<token>`, never inside a client folder, and that
//! folder is removed on every path.
//!
//! Every function here runs under the free-mode command lock.

use super::fsops::{back_up_local, remove_any, sync_dir_modes};
use super::market_install::{
    install_locked, open_locked, part_created_dirs, remove_dirs_if_empty, tree_missing,
    uninstall_locked, update_locked, MarketInstallRequest,
};
use super::ops::{parse_record, run_command_locked};
use super::paths::{mask, tilde};
use super::record::{market_of, MarketProvenance};
use super::{toggle, LocalOutcome, LocalResult, Locked};
use crate::market::adapters::claude::{
    apply_native, release_marketplace, remove_native, set_native_enabled, update_native, ApplyCtx,
    ApplyError, ApplyHooks, ClaudeApplied, StepHook, UpdateCtx, UpdateFailed, KEEP_MARK,
};
use crate::market::adapters::{
    plan_plugin, Adding, ClientId, ClientPlan, ClientRecord, CreatedLedger, Delivery,
    MarketPluginRecord, MarketplaceRecord, PartDelivery, PartKind, PartPlan, PlanCtx, PluginParts,
    PluginPlan,
};
use crate::market::plugin::{
    marketplace_name, materialise, plugin_check, plugin_hash, PluginDescription, SkillPart,
};
use crate::market::{ClientResult, MarketOutcome, MarketResult};
use anyhow::Context;
use rusqlite::Connection;
use scenery_core::{
    basic_check::Finding,
    local_state::{self, LocalItem},
    restore_journal::RestoreJournal,
    safe_copy::{tree_fingerprint_clean, unique_token},
    skill_tree::survey_full,
    state::AppState,
};
use std::collections::BTreeSet;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

const KIND_PLUGIN: &str = "market_plugin";
const KIND_MARKETPLACE: &str = "market_marketplace";
const KIND_LEDGER: &str = "market_ledger";
const LEDGER_ID: &str = "ledger:claude-code";
const KIND_DIRS: &str = "market_dirs";
const DIRS_ID: &str = "ledger:shared-dirs";
const PLUGIN_PREFIX: &str = "plugin:shared:";

/// One plugin to install or update from a snapshot.
pub struct PluginRequest<'a> {
    /// From `plugin::describe` on the pinned snapshot, never a stored one.
    pub desc: &'a PluginDescription,
    /// The unpacked repo the description was made from.
    pub snapshot: &'a Path,
    /// The plugin hash the catalog recorded for it.
    pub expected_hash: &'a str,
    pub accept_findings: bool,
}

/// A plugin installed (`managed`) or turned off (`disabled`).
#[derive(Debug, Clone)]
pub struct MarketPluginInstall {
    /// `plugin:shared:<name>@<marketplace>`
    pub row_id: String,
    pub state: String,
    pub record: MarketPluginRecord,
}

/// Test seams of an install.
pub(super) struct PluginHooks {
    /// Claude Code's writer steps.
    pub(super) claude: ApplyHooks,
    /// `true` = pretend the process died after Claude Code was installed.
    pub(super) after_claude: Box<dyn Fn() -> bool>,
    /// Called after each shared skill (0-based): `Fail` makes it fail,
    /// `Crash` pretends the process died.
    pub(super) skill_gate: Box<dyn Fn(usize) -> StepHook>,
}

impl PluginHooks {
    pub(super) fn real() -> Self {
        Self {
            claude: ApplyHooks::real(),
            after_claude: Box::new(|| false),
            skill_gate: Box::new(|_| StepHook::Go),
        }
    }
}

// ── Records ──────────────────────────────────────────────────────────────────

fn plugin_row_id(name: &str, marketplace: &str) -> String {
    format!("{PLUGIN_PREFIX}{name}@{marketplace}")
}

fn marketplace_row_id(name: &str) -> String {
    format!("marketplace:{name}")
}

struct PluginRow {
    item: LocalItem,
    rec: MarketPluginRecord,
}

fn put(
    conn: &Connection,
    id: &str,
    kind: &str,
    slug: &str,
    state: &str,
    value: &impl serde::Serialize,
) -> anyhow::Result<()> {
    local_state::upsert(
        conn,
        &LocalItem {
            id: id.to_string(),
            kind: kind.to_string(),
            slug: slug.to_string(),
            state: state.to_string(),
            canonical_path: None,
            original_paths: Vec::new(),
            prev_value: Some(serde_json::to_string(value).context("encoding a record")?),
            changed_at: scenery_core::timefmt::now_rfc3339(),
        },
    )
}

fn save_plugin(conn: &Connection, state: &str, rec: &MarketPluginRecord) -> anyhow::Result<()> {
    put(
        conn,
        &plugin_row_id(&rec.name, &rec.marketplace),
        KIND_PLUGIN,
        &rec.name,
        state,
        rec,
    )
}

fn save_marketplace(conn: &Connection, mk: &MarketplaceRecord) -> anyhow::Result<()> {
    put(
        conn,
        &marketplace_row_id(&mk.name),
        KIND_MARKETPLACE,
        &mk.name,
        "managed",
        mk,
    )
}

fn save_ledger(conn: &Connection, ledger: &CreatedLedger) -> anyhow::Result<()> {
    put(
        conn,
        LEDGER_ID,
        KIND_LEDGER,
        "claude-code",
        "managed",
        ledger,
    )
}

fn parse<T: serde::de::DeserializeOwned>(item: &LocalItem) -> Option<T> {
    serde_json::from_str(item.prev_value.as_deref()?).ok()
}

fn plugin_rows(conn: &Connection) -> Vec<PluginRow> {
    local_state::list(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.kind == KIND_PLUGIN)
        .filter_map(|item| {
            Some(PluginRow {
                rec: parse(&item)?,
                item,
            })
        })
        .collect()
}

fn marketplace_rows(conn: &Connection) -> Vec<MarketplaceRecord> {
    local_state::list(conn)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.kind == KIND_MARKETPLACE)
        .filter_map(parse)
        .collect()
}

fn load_ledger(conn: &Connection) -> CreatedLedger {
    local_state::get(conn, LEDGER_ID)
        .ok()
        .flatten()
        .and_then(|i| parse(&i))
        .unwrap_or_default()
}

/// Remember folders Scenery made for shared skills.
fn note_shared_dirs(conn: &Connection, new: &[String]) {
    if new.is_empty() {
        return;
    }
    let mut dirs = shared_dirs(conn);
    for d in new {
        if !dirs.contains(d) {
            dirs.push(d.clone());
        }
    }
    let _ = put(conn, DIRS_ID, KIND_DIRS, "shared-dirs", "managed", &dirs);
}

fn shared_dirs(conn: &Connection) -> Vec<String> {
    local_state::get(conn, DIRS_ID)
        .ok()
        .flatten()
        .and_then(|i| parse(&i))
        .unwrap_or_default()
}

/// Remove the remembered folders that are empty now (innermost first), and
/// forget the ones that are gone.
fn sweep_shared_dirs(conn: &Connection) {
    let dirs = shared_dirs(conn);
    if dirs.is_empty() {
        return;
    }
    remove_dirs_if_empty(&dirs);
    let left: Vec<String> = dirs
        .into_iter()
        .filter(|d| fs::symlink_metadata(d).is_ok())
        .collect();
    if left.is_empty() {
        let _ = local_state::delete(conn, DIRS_ID);
    } else {
        let _ = put(conn, DIRS_ID, KIND_DIRS, "shared-dirs", "managed", &left);
    }
}

/// Is any Claude Code record left (a native plugin, or a marketplace)?
fn claude_records_remain(conn: &Connection) -> bool {
    !marketplace_rows(conn).is_empty()
        || plugin_rows(conn)
            .iter()
            .any(|p| p.rec.clients.iter().any(|c| c.native.is_some()))
}

/// Save `ledger`, or delete it when no Claude Code record remains.
fn settle_ledger(conn: &Connection, ledger: &CreatedLedger) {
    if claude_records_remain(conn) {
        let _ = save_ledger(conn, ledger);
    } else {
        let _ = local_state::delete(conn, LEDGER_ID);
    }
}

/// The row of `id`, which is a row id or a catalog item id.
fn find_plugin(conn: &Connection, id: &str) -> Option<PluginRow> {
    plugin_rows(conn)
        .into_iter()
        .find(|p| p.item.id == id || p.rec.provenance.item_id == id)
}

/// Plugins installed or turned off. Read-only; a missing table gives none.
pub fn market_plugin_installs(conn: &Connection) -> Vec<MarketPluginInstall> {
    plugin_rows(conn)
        .into_iter()
        .filter(|p| p.item.state == "managed" || p.item.state == "disabled")
        .map(|p| MarketPluginInstall {
            row_id: p.item.id,
            state: p.item.state,
            record: p.rec,
        })
        .collect()
}

/// The marketplaces Scenery made in Claude Code. Read-only.
pub fn market_marketplaces(conn: &Connection) -> Vec<MarketplaceRecord> {
    marketplace_rows(conn)
}

/// What a plan of `desc` needs from this Mac's records. Read-only.
pub struct PlanInputs {
    pub shared_taken: BTreeSet<String>,
    pub owned_marketplaces: BTreeSet<String>,
    pub installed: Option<MarketPluginRecord>,
}

/// Skill names installed alone (a folder in `~/.agents/skills`, a link
/// counts, or a live skill row that is not one of this plugin's parts), the
/// marketplaces Scenery made, and this plugin's record when it is installed.
pub fn plan_inputs(home: &Path, conn: Option<&Connection>, desc: &PluginDescription) -> PlanInputs {
    inputs_for(home, conn, &desc.name, &desc.repo)
}

fn inputs_for(home: &Path, conn: Option<&Connection>, name: &str, repo: &str) -> PlanInputs {
    let row_id = plugin_row_id(name, &marketplace_name(repo));
    let installed = conn
        .and_then(|c| find_plugin(c, &row_id))
        .filter(|p| p.item.state == "managed" || p.item.state == "disabled")
        .map(|p| p.rec);
    let mut own: BTreeSet<String> = installed
        .iter()
        .flat_map(|r| r.shared_skills.iter().cloned())
        .collect();
    if let Some(c) = conn {
        for r in local_state::list(c).unwrap_or_default() {
            if r.kind == "skill"
                && market_of(&r).and_then(|m| m.part_of).as_deref() == Some(row_id.as_str())
            {
                own.insert(r.slug);
            }
        }
    }
    let mut taken = BTreeSet::new();
    if let Ok(rd) = fs::read_dir(home.join(".agents").join("skills")) {
        for e in rd.flatten() {
            if fs::symlink_metadata(e.path()).is_ok() {
                if let Ok(n) = e.file_name().into_string() {
                    if !own.contains(&n) {
                        taken.insert(n);
                    }
                }
            }
        }
    }
    if let Some(c) = conn {
        for r in local_state::list(c).unwrap_or_default() {
            if r.kind == "skill"
                && r.state != "removed"
                && market_of(&r).and_then(|m| m.part_of).as_deref() != Some(row_id.as_str())
            {
                taken.insert(r.slug);
            }
        }
    }
    let owned = conn
        .map(|c| marketplace_rows(c).into_iter().map(|m| m.name).collect())
        .unwrap_or_default();
    PlanInputs {
        shared_taken: taken,
        owned_marketplaces: owned,
        installed,
    }
}

/// The clients that are on this Mac, hold no record of the installed plugin,
/// and would be given something by an install now: Claude Code always (it
/// takes the plugin whole), another client only when one of the plugin's
/// skills is not installed alone. Read-only.
pub fn missing_clients(home: &Path, conn: &Connection, p: &MarketPluginInstall) -> Vec<ClientId> {
    let inputs = inputs_for(home, Some(conn), &p.record.name, &p.record.provenance.repo);
    let skills = p.record.parts.as_ref().map(|x| x.skills.clone());
    ClientId::ALL
        .iter()
        .copied()
        .filter(|c| c.is_present(home))
        .filter(|c| !p.record.clients.iter().any(|r| r.client == *c))
        .filter(|c| {
            *c == ClientId::ClaudeCode
                || skills
                    .as_ref()
                    .is_some_and(|l| l.iter().any(|n| !inputs.shared_taken.contains(n)))
        })
        .collect()
}

/// Every live tree a plugin is loaded from, and one fingerprint over all of
/// them.
pub struct LiveTrees {
    /// Claude Code's cache folder, when there is a native install.
    pub cache: Option<PathBuf>,
    /// `(slug, folder)` of each part skill this plugin installed, where it is
    /// now (the shared folder, or Scenery's folder while turned off).
    pub skills: Vec<(String, PathBuf)>,
    /// `None` when the plugin has no tree at all.
    pub hash: Option<String>,
}

/// The trees of plugin `rec` (row `row_id`) and their combined fingerprint:
/// the cache fingerprint (`.DS_Store` ignored) and each part skill's tree
/// hash, sorted by slug. A tree that is gone or unreadable counts as such, so
/// removing or breaking it changes the hash. `root` is Scenery's data folder.
/// Read-only; used at install time and by the inventory, so both agree.
pub fn live_trees(
    conn: &Connection,
    home: &Path,
    root: Option<&Path>,
    rec: &MarketPluginRecord,
    row_id: &str,
) -> LiveTrees {
    let cache = rec.clients.iter().find_map(|c| c.native.as_ref()).map(|n| {
        home.join(".claude/plugins/cache")
            .join(&n.marketplace)
            .join(&rec.name)
            .join(&n.version)
    });
    let mut skills: Vec<(String, PathBuf)> = Vec::new();
    for r in local_state::list(conn).unwrap_or_default() {
        if r.kind != "skill"
            || (r.state != "managed" && r.state != "disabled")
            || market_of(&r).and_then(|m| m.part_of).as_deref() != Some(row_id)
        {
            continue;
        }
        let live = home.join(".agents").join("skills").join(&r.slug);
        let path = match (r.state.as_str(), root) {
            ("disabled", Some(root)) => root.join("disabled").join(&r.slug),
            _ => live,
        };
        skills.push((r.slug, path));
    }
    skills.sort();
    let hash = (cache.is_some() || !skills.is_empty()).then(|| {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        if let Some(c) = &cache {
            let fp = if c.is_dir() {
                tree_fingerprint_clean(c).unwrap_or_else(|_| "unreadable".into())
            } else {
                "missing".into()
            };
            h.update(format!("cache:{fp}\n"));
        }
        for (slug, p) in &skills {
            let fp = if p.is_dir() {
                survey_full(p)
                    .map(|s| s.tree_hash)
                    .unwrap_or_else(|_| "unreadable".into())
            } else {
                "missing".into()
            };
            h.update(format!("skill:{slug}:{fp}\n"));
        }
        hex::encode(h.finalize())
    });
    LiveTrees {
        cache,
        skills,
        hash,
    }
}

// ── Small helpers ────────────────────────────────────────────────────────────

fn market_tmp(state: &AppState) -> PathBuf {
    state
        .root_dir
        .as_std_path()
        .join("market")
        .join("plugin-tmp")
}

/// The plugin materialised in Scenery's own scratch space, removed on drop.
struct Staging(PathBuf);

impl Staging {
    fn new(state: &AppState, snapshot: &Path, desc: &PluginDescription) -> anyhow::Result<Self> {
        let tmp = market_tmp(state);
        fs::create_dir_all(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let dir = tmp.join(format!("plugin-{}", unique_token()));
        let s = Staging(dir);
        materialise(snapshot, desc, &s.0)?;
        Ok(s)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = remove_any(&self.0);
    }
}

fn result_of(
    desc: &PluginDescription,
    outcome: MarketOutcome,
    msg: impl Into<String>,
) -> MarketResult {
    MarketResult::new(&desc.item_id, outcome, msg)
}

fn client_result(
    client: ClientId,
    result: &str,
    reason: Option<&str>,
    message: impl Into<String>,
    skipped: Vec<PartPlan>,
) -> ClientResult {
    ClientResult {
        client,
        result: result.into(),
        reason: reason.map(str::to_string),
        message: message.into(),
        skipped,
    }
}

fn skipped_parts(c: &ClientPlan) -> Vec<PartPlan> {
    c.parts
        .iter()
        .filter(|p| p.delivery == PartDelivery::Skipped)
        .cloned()
        .collect()
}

fn is_claude(c: &ClientRecord) -> bool {
    c.client == ClientId::ClaudeCode && c.native.is_some()
}

/// The item id the catalog gives the skill at `s`.
fn skill_item_id(repo: &str, s: &SkillPart) -> String {
    format!(
        "market:{repo}:skill:{}",
        if s.path.is_empty() { "." } else { &s.path }
    )
}

/// The skill's folder inside the staged plugin.
fn skill_dir(staged: &Path, s: &SkillPart) -> Option<PathBuf> {
    let plain = Path::new(&s.dest)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    plain.then(|| staged.join(&s.dest))
}

fn plain_result(r: &MarketResult) -> String {
    r.message.clone()
}

/// A skill of this plugin's own (a part of `row_id`).
fn owns_part(conn: &Connection, slug: &str, row_id: &str) -> bool {
    local_state::get(conn, &format!("skill:shared:{slug}"))
        .ok()
        .flatten()
        .and_then(|r| market_of(&r))
        .is_some_and(|m| m.part_of.as_deref() == Some(row_id))
}

fn kept_note(home: &Path, set_aside: &[String]) -> String {
    if set_aside.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = set_aside
            .iter()
            .map(|p| tilde(home, Path::new(p)))
            .collect();
        format!(" Your changes were kept at {}.", list.join(", "))
    }
}

// ── Recovery ─────────────────────────────────────────────────────────────────

/// Release the marketplace `m` of Claude Code when no plugin row but
/// `except` still has a native install in it.
fn release_if_unused(
    ctx: &Locked,
    m: &str,
    except: &str,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let used = plugin_rows(ctx.conn).iter().any(|p| {
        p.item.id != except
            && p.rec
                .clients
                .iter()
                .any(|c| c.native.as_ref().is_some_and(|n| n.marketplace == m))
    });
    if used {
        return Ok(());
    }
    let id = marketplace_row_id(m);
    let Ok(Some(row)) = local_state::get(ctx.conn, &id) else {
        return Ok(());
    };
    let Some(mk) = parse::<MarketplaceRecord>(&row) else {
        return Err("The saved record of the marketplace is not usable.".into());
    };
    release_marketplace(ctx.home, &mk, ledger, set_aside)?;
    local_state::delete(ctx.conn, &id).map_err(|e| format!("{e:#}"))
}

/// Every skill on this Mac that is a part of `row_id`, listed in `slugs` or not.
fn with_parts_on_disk(conn: &Connection, row_id: &str, slugs: &[String]) -> Vec<String> {
    let mut all: Vec<String> = slugs.to_vec();
    for r in local_state::list(conn).unwrap_or_default() {
        if r.kind == "skill"
            && market_of(&r).and_then(|m| m.part_of).as_deref() == Some(row_id)
            && !all.contains(&r.slug)
        {
            all.push(r.slug);
        }
    }
    all
}

/// Take back every part skill in `slugs` that belongs to `row_id`. Returns
/// the failures and, for each skill the user had edited, a sentence saying
/// where the kept copy is.
fn remove_parts(ctx: &Locked, row_id: &str, slugs: &[String]) -> (Vec<String>, Vec<String>) {
    let mut errs = Vec::new();
    let mut kept = Vec::new();
    for slug in slugs {
        if !owns_part(ctx.conn, slug, row_id) {
            continue;
        }
        note_shared_dirs(ctx.conn, &part_created_dirs(ctx.conn, slug));
        let r = uninstall_locked(ctx, slug);
        if !matches!(
            r.result,
            MarketOutcome::Uninstalled | MarketOutcome::NotFound
        ) {
            errs.push(format!("{slug}: {}", r.message));
            continue;
        }
        // An edited skill stays as a `removed` row with its backup.
        let backup = local_state::get(ctx.conn, &format!("skill:shared:{slug}"))
            .ok()
            .flatten()
            .filter(|r| r.state == "removed")
            .and_then(|r| parse_record(r.prev_value.as_deref()))
            .and_then(|r| r.removed_backup);
        if let Some(b) = backup {
            kept.push(format!(
                "Your edited copy of the skill {slug} is kept at {}; restore puts it back.",
                tilde(ctx.home, Path::new(&b))
            ));
        }
    }
    sweep_shared_dirs(ctx.conn);
    (errs, kept)
}

/// Undo the part of a plugin row an interrupted command was placing: all of a
/// `pending` row, the `adding` part of a `managed` or `disabled` one.
fn undo_in_flight(ctx: &Locked, row: &PluginRow) -> Result<(), String> {
    let fresh = row.item.state == "pending";
    let adding = row.rec.adding.clone().unwrap_or_default();
    let in_flight = |c: &ClientRecord| fresh || adding.clients.contains(&c.client);
    let skills: Vec<String> = if fresh {
        with_parts_on_disk(ctx.conn, &row.item.id, &row.rec.shared_skills)
    } else {
        adding.skills.clone()
    };
    let mut ledger = load_ledger(ctx.conn);
    let mut set_aside = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    for c in row.rec.clients.iter().rev().filter(|c| in_flight(c)) {
        if c.native.is_some() {
            if let Err(e) = remove_native(ctx.home, c, &mut ledger, &mut set_aside) {
                errs.push(e);
            }
        }
    }
    let _ = save_ledger(ctx.conn, &ledger);
    errs.extend(remove_parts(ctx, &row.item.id, &skills).0);
    // The marketplace goes once no native install is left in it.
    if errs.is_empty() && (fresh || adding.clients.contains(&ClientId::ClaudeCode)) {
        if let Err(e) = release_if_unused(
            ctx,
            &row.rec.marketplace,
            &row.item.id,
            &mut ledger,
            &mut set_aside,
        ) {
            errs.push(e);
        }
    }
    if !errs.is_empty() {
        settle_ledger(ctx.conn, &ledger);
        return Err(errs.join(" "));
    }
    if fresh {
        local_state::delete(ctx.conn, &row.item.id).map_err(|e| format!("{e:#}"))?;
    } else {
        let mut rec = row.rec.clone();
        rec.clients.retain(|c| !adding.clients.contains(&c.client));
        rec.shared_skills.retain(|s| !adding.skills.contains(s));
        rec.adding = None;
        save_plugin(ctx.conn, &row.item.state, &rec).map_err(|e| format!("{e:#}"))?;
    }
    settle_ledger(ctx.conn, &ledger);
    Ok(())
}

/// Folders in the plugin scratch space that hold changes of the user's which
/// could not be set aside (marked [`KEEP_MARK`]); the sweep never touches
/// them. Restore moves them to `~/Scenery-restored`. Read-only.
pub(crate) fn kept_scratch_folders(state: &AppState) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(market_tmp(state))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.join(KEEP_MARK).exists())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Remove what a command that died left in Scenery's scratch folder: staged
/// plugins and parked or fresh copies of an update. Runs under the lock, so no
/// command of ours is using them.
fn sweep_scratch(state: &AppState) {
    let Ok(rd) = fs::read_dir(market_tmp(state)) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let kept = e
            .path()
            .join(crate::market::adapters::claude::KEEP_MARK)
            .exists();
        if !kept
            && ["plugin-", "old-", "new-"]
                .iter()
                .any(|p| name.starts_with(p))
        {
            let _ = remove_any(&e.path());
        }
    }
}

/// Finish or undo every interrupted plugin command. One `(row id, message)` per
/// row that could not be undone (its record is kept for the next command).
fn recover_plugins(ctx: &Locked) -> Vec<(String, String)> {
    sweep_scratch(ctx.state);
    let mut failed = Vec::new();
    for row in plugin_rows(ctx.conn) {
        if row.item.state == "pending" || row.rec.adding.is_some() {
            if let Err(e) = undo_in_flight(ctx, &row) {
                failed.push((row.item.id.clone(), e));
            }
        }
    }
    failed
}

fn recovery_failure(
    ctx: &Locked,
    desc_id: &str,
    row_id: &str,
    failed: &[(String, String)],
) -> Option<MarketResult> {
    failed.iter().find(|(id, _)| id == row_id).map(|(_, why)| {
        MarketResult::new(
            desc_id,
            MarketOutcome::Failed,
            format!(
                "An earlier interrupted attempt on this plugin could not be finished: {} Nothing new was changed.",
                mask(ctx.home, why)
            ),
        )
    })
}

// ── Install ──────────────────────────────────────────────────────────────────

/// Install `req.desc` into every AI client on this Mac. See the module docs.
pub fn install_market_plugin(state: &AppState, home: &Path, req: &PluginRequest) -> MarketResult {
    install_with(state, home, req, &PluginHooks::real())
}

fn crashed(desc: &PluginDescription) -> MarketResult {
    result_of(desc, MarketOutcome::Failed, "simulated crash")
}

pub(super) fn install_with(
    state: &AppState,
    home: &Path,
    req: &PluginRequest,
    hooks: &PluginHooks,
) -> MarketResult {
    let desc = req.desc;
    let marketplace = marketplace_name(&desc.repo);
    let row_id = plugin_row_id(&desc.name, &marketplace);
    let ready = match open_locked(state, home, &desc.item_id, |_| false) {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let ctx = ready.locked(state, home);
    if let Some(r) = recovery_failure(&ctx, &desc.item_id, &row_id, &recover_plugins(&ctx)) {
        return r;
    }
    install_locked_plugin(&ctx, req, hooks, &row_id, &marketplace)
}

/// What the install does for each client.
struct Slot {
    plan: ClientPlan,
    result: Option<ClientResult>,
}

#[allow(clippy::too_many_lines)]
fn install_locked_plugin(
    ctx: &Locked,
    req: &PluginRequest,
    hooks: &PluginHooks,
    row_id: &str,
    marketplace: &str,
) -> MarketResult {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let desc = req.desc;
    let m = |s: &str| mask(home, s);
    let existing = find_plugin(conn, row_id);
    if let Some(e) = &existing {
        if e.item.state == "disabled" {
            return result_of(
                desc,
                MarketOutcome::NotSupported,
                "Turn it on first, then install it in more clients.",
            );
        }
        if e.rec.provenance.content_hash != req.expected_hash {
            let mut r = result_of(
                desc,
                MarketOutcome::UpToDate,
                "Already installed. Run update to get the newer version.",
            );
            r.inventory_id = Some(row_id.to_string());
            r.content_hash = Some(e.rec.provenance.content_hash.clone());
            return r;
        }
    }

    // The snapshot is what the catalog said, and has nothing to look at first.
    let hash = match plugin_hash(req.snapshot, desc) {
        Ok(h) => h,
        Err(e) => {
            return result_of(
                desc,
                MarketOutcome::Failed,
                format!(
                    "Could not read the downloaded copy: {}. Nothing was changed.",
                    m(&format!("{e:#}"))
                ),
            )
        }
    };
    if hash != req.expected_hash {
        return result_of(
            desc,
            MarketOutcome::Changed,
            "The downloaded copy no longer matches the catalog. Refresh the repository.",
        );
    }
    let check = plugin_check(req.snapshot, desc);
    let accepted = req.accept_findings
        || existing
            .as_ref()
            .is_some_and(|e| e.rec.provenance.accepted_findings);
    if !check.findings.is_empty() && !accepted {
        let mut r = result_of(
            desc,
            MarketOutcome::HasFindings,
            "The basic check found things you should look at first. Nothing was installed.",
        );
        r.findings = check.findings;
        return r;
    }
    let findings: Vec<Finding> = check.findings.clone();

    // What each client would get.
    let inputs = plan_inputs(home, Some(conn), desc);
    let plan_ctx = PlanCtx {
        home,
        shared_taken: &inputs.shared_taken,
        owned_marketplaces: &inputs.owned_marketplaces,
        installed: existing.as_ref().map(|e| &e.rec),
    };
    let plan: PluginPlan = plan_plugin(desc, &hash, check, &plan_ctx);
    let mut slots: Vec<Slot> = plan
        .clients
        .iter()
        .cloned()
        .map(|plan| Slot { plan, result: None })
        .collect();
    let mut do_claude = false;
    let mut place: Vec<ClientId> = Vec::new();
    for s in &mut slots {
        let c = &s.plan;
        if c.installed {
            s.result = Some(client_result(
                c.client,
                "up_to_date",
                None,
                "Already installed.",
                Vec::new(),
            ));
        } else if !c.present {
            s.result = Some(client_result(
                c.client,
                "skipped",
                Some("client_absent"),
                "This client is not on this Mac.",
                Vec::new(),
            ));
        } else if let Some(b) = &c.blocked {
            s.result = Some(client_result(
                c.client,
                "skipped",
                Some(&b.reason),
                b.message.clone(),
                Vec::new(),
            ));
        } else if c.client == ClientId::ClaudeCode {
            if c.delivery == Delivery::Native {
                do_claude = true;
            }
        } else if c.delivery == Delivery::SkillsOnly {
            place.push(c.client);
        } else {
            s.result = Some(client_result(
                c.client,
                "skipped",
                Some("nothing_yet"),
                "Nothing in this plugin can be installed in this client yet.",
                skipped_parts(c),
            ));
        }
    }
    let planned_skill = |name: &str| {
        slots.iter().any(|s| {
            place.contains(&s.plan.client)
                && s.plan.parts.iter().any(|p| {
                    p.kind == PartKind::Skill
                        && p.name == name
                        && p.delivery == PartDelivery::SharedFolder
                })
        })
    };
    let already: Vec<String> = existing
        .as_ref()
        .map(|e| e.rec.shared_skills.clone())
        .unwrap_or_default();
    let to_place: Vec<&SkillPart> = desc
        .skills
        .iter()
        .filter(|s| planned_skill(&s.name) && !already.contains(&s.name))
        .collect();
    if !do_claude && place.is_empty() {
        let mut r = if existing.is_some() {
            result_of(desc, MarketOutcome::UpToDate, "Already installed.")
        } else {
            result_of(
                desc,
                MarketOutcome::NotSupported,
                "None of the AI clients on this Mac can take this plugin yet. Nothing was installed.",
            )
        };
        r.inventory_id = existing.as_ref().map(|_| row_id.to_string());
        r.content_hash = Some(hash);
        r.clients = slots.into_iter().filter_map(|s| s.result).collect();
        return r;
    }

    let staging = match Staging::new(state, req.snapshot, desc) {
        Ok(s) => s,
        Err(e) => {
            return result_of(
                desc,
                MarketOutcome::Failed,
                format!(
                    "Could not prepare the plugin: {}. Nothing was changed.",
                    m(&format!("{e:#}"))
                ),
            )
        }
    };
    let now = scenery_core::timefmt::now_rfc3339();

    // The row, naming what this command places, before anything is written.
    let fresh = existing.is_none();
    let mut rec = match &existing {
        Some(e) => e.rec.clone(),
        None => MarketPluginRecord {
            provenance: MarketProvenance {
                origin: "local_market".into(),
                item_id: desc.item_id.clone(),
                repo: desc.repo.clone(),
                commit: desc.commit.clone(),
                content_hash: hash.clone(),
                accepted_findings: !findings.is_empty(),
                installed_at: now.clone(),
                update_backups: Vec::new(),
                edited_backups: Vec::new(),
                updating_to: None,
                part_of: None,
            },
            name: desc.name.clone(),
            version: desc.version.clone(),
            marketplace: marketplace.to_string(),
            shared_skills: Vec::new(),
            clients: Vec::new(),
            adding: None,
            parts: Some(PluginParts::of(desc)),
            installed_fingerprint: None,
        },
    };
    let state_name = if fresh { "pending" } else { "managed" };
    let new_skills: Vec<String> = to_place.iter().map(|s| s.name.clone()).collect();
    rec.adding = Some(Adding {
        clients: do_claude
            .then_some(ClientId::ClaudeCode)
            .into_iter()
            .chain(place.iter().copied())
            .collect(),
        skills: new_skills.clone(),
    });
    rec.shared_skills.extend(new_skills.iter().cloned());
    if let Err(e) = save_plugin(conn, state_name, &rec) {
        return result_of(
            desc,
            MarketOutcome::Failed,
            format!(
                "Could not record the install: {}. Nothing was changed.",
                m(&format!("{e:#}"))
            ),
        );
    }
    // Claude Code.
    let mut ledger = load_ledger(conn);
    let mut new_clients: Vec<ClientRecord> = Vec::new();
    let claude_ix = slots
        .iter()
        .position(|s| s.plan.client == ClientId::ClaudeCode)
        .unwrap_or(0);
    if do_claude {
        let old_ledger = ledger.clone();
        let mk = marketplace_rows(conn)
            .into_iter()
            .find(|k| k.name == marketplace);
        let created_mk = mk.is_none();
        let applied = {
            let actx = ApplyCtx {
                home,
                now: &now,
                marketplace: mk.as_ref(),
                ledger: &old_ledger,
                hooks: &hooks.claude,
            };
            let base = rec.clone();
            apply_native(
                &actx,
                desc,
                &staging.0,
                &desc.repo,
                &mut |a: &ClaudeApplied| {
                    let tx = conn.unchecked_transaction()?;
                    let mut r = base.clone();
                    r.clients.retain(|c| c.client != ClientId::ClaudeCode);
                    r.clients.push(a.record.clone());
                    save_plugin(&tx, state_name, &r)?;
                    if let Some(mk) = &a.marketplace {
                        save_marketplace(&tx, mk)?;
                    }
                    save_ledger(&tx, &a.ledger)?;
                    tx.commit()?;
                    Ok(())
                },
            )
        };
        match applied {
            Ok(a) => {
                ledger = a.ledger.clone();
                slots[claude_ix].result = Some(client_result(
                    ClientId::ClaudeCode,
                    "installed",
                    None,
                    "Installed in Claude Code as a plugin.",
                    Vec::new(),
                ));
                new_clients.push(a.record);
            }
            Err(ApplyError::Crash) => return crashed(desc),
            Err(e) => {
                // The writer took everything back: drop what was saved for it.
                if created_mk {
                    let _ = local_state::delete(conn, &marketplace_row_id(marketplace));
                }
                let _ = save_plugin(conn, state_name, &rec);
                settle_ledger(conn, &old_ledger);
                ledger = old_ledger;
                let (res, reason, msg) = match e {
                    ApplyError::Blocked(b) => ("skipped", Some(b.reason), b.message),
                    ApplyError::Failed { message } => ("failed", None, message),
                    ApplyError::Crash => unreachable!(),
                };
                slots[claude_ix].result = Some(client_result(
                    ClientId::ClaudeCode,
                    res,
                    reason.as_deref(),
                    m(&msg),
                    Vec::new(),
                ));
            }
        }
        if let Some(a) = rec.adding.as_mut() {
            a.clients.retain(|c| *c != ClientId::ClaudeCode);
        }
        rec.clients.extend(new_clients.iter().cloned());
        if (hooks.after_claude)() {
            return crashed(desc);
        }
    }

    // The shared skills, for every client that takes them.
    let mut skill_error: Option<String> = None;
    if !place.is_empty() {
        let mut placed: Vec<String> = Vec::new();
        for (i, s) in to_place.iter().enumerate() {
            let Some(dir) = skill_dir(&staging.0, s) else {
                skill_error = Some(format!("The skill {} has an unusable path.", s.name));
                break;
            };
            let sv = match survey_full(&dir) {
                Ok(sv) => sv,
                Err(e) => {
                    skill_error = Some(m(&format!("Could not read the skill {}: {e:#}", s.name)));
                    break;
                }
            };
            let item = skill_item_id(&desc.repo, s);
            let r = install_locked(
                ctx,
                &MarketInstallRequest {
                    item_id: &item,
                    repo: &desc.repo,
                    commit: &desc.commit,
                    install_name: &s.name,
                    staged_from: &dir,
                    expected_hash: &sv.tree_hash,
                    // The plugin as a whole was accepted above.
                    accept_findings: true,
                    part_of: Some(row_id),
                },
            );
            match r.result {
                MarketOutcome::Installed | MarketOutcome::UpToDate => {
                    if owns_part(conn, &s.name, row_id) {
                        note_shared_dirs(conn, &part_created_dirs(conn, &s.name));
                        placed.push(s.name.clone());
                    }
                }
                // Taken between the plan and now: left alone, like a planned one.
                MarketOutcome::NameTaken => {}
                _ => {
                    skill_error = Some(plain_result(&r));
                    break;
                }
            }
            match (hooks.skill_gate)(i) {
                StepHook::Go => {}
                StepHook::Fail => {
                    skill_error = Some("Injected failure of a shared skill.".into());
                    break;
                }
                StepHook::Crash => return crashed(desc),
            }
        }
        if let Some(why) = &skill_error {
            // Everything this command placed in the shared folder goes again.
            let _ = remove_parts(ctx, row_id, &new_skills);
            rec.shared_skills.retain(|s| !new_skills.contains(s));
            for s in slots.iter_mut().filter(|s| place.contains(&s.plan.client)) {
                s.result = Some(client_result(
                    s.plan.client,
                    "failed",
                    None,
                    format!("Could not install the plugin's skills: {}", m(why)),
                    Vec::new(),
                ));
            }
        } else {
            rec.shared_skills.retain(|s| !new_skills.contains(s));
            rec.shared_skills.extend(placed);
            for s in slots.iter_mut().filter(|s| place.contains(&s.plan.client)) {
                let skipped = skipped_parts(&s.plan);
                let delivered = s
                    .plan
                    .parts
                    .iter()
                    .filter(|p| p.delivery == PartDelivery::SharedFolder)
                    .count();
                rec.clients.retain(|c| c.client != s.plan.client);
                rec.clients.push(ClientRecord {
                    client: s.plan.client,
                    delivery: Delivery::SkillsOnly,
                    status: "partial".into(),
                    enabled: true,
                    files: Vec::new(),
                    edits: Vec::new(),
                    skipped: skipped.clone(),
                    native: None,
                });
                s.result = Some(client_result(
                    s.plan.client,
                    "partial",
                    None,
                    format!(
                        "Installed {delivered} skill{} in the shared skills folder.",
                        if delivered == 1 { "" } else { "s" }
                    ),
                    skipped,
                ));
            }
        }
    }

    // Settle the row.
    rec.adding = None;
    rec.clients.sort_by_key(|c| {
        ClientId::ALL
            .iter()
            .position(|a| *a == c.client)
            .unwrap_or(usize::MAX)
    });
    if fresh && rec.clients.is_empty() {
        // Nothing was installed: no record either.
        let _ = local_state::delete(conn, row_id);
    } else if let Err(e) = {
        rec.installed_fingerprint =
            live_trees(conn, home, Some(state.root_dir.as_std_path()), &rec, row_id).hash;
        save_plugin(conn, "managed", &rec)
    } {
        return result_of(
            desc,
            MarketOutcome::Failed,
            format!(
                "Could not record the install: {}. The next Scenery command will undo it.",
                m(&format!("{e:#}"))
            ),
        );
    }
    settle_ledger(conn, &ledger);
    drop(staging);

    let clients: Vec<ClientResult> = slots.into_iter().filter_map(|s| s.result).collect();
    let any_failed = clients.iter().any(|c| c.result == "failed");
    let any_in = clients
        .iter()
        .any(|c| c.result == "installed" || c.result == "partial");
    let outcome = if any_failed {
        MarketOutcome::Failed
    } else if any_in {
        MarketOutcome::Installed
    } else {
        MarketOutcome::NotSupported
    };
    let msg = match outcome {
        MarketOutcome::Installed => {
            let names: Vec<String> = clients
                .iter()
                .filter(|c| c.result == "installed" || c.result == "partial")
                .map(|c| client_label(c.client).to_string())
                .collect();
            format!("Installed {} in {}.", desc.name, names.join(", "))
        }
        MarketOutcome::Failed => clients
            .iter()
            .find(|c| c.result == "failed")
            .map(|c| c.message.clone())
            .unwrap_or_default(),
        _ => "None of the AI clients on this Mac can take this plugin yet. Nothing was installed."
            .into(),
    };
    let mut r = result_of(desc, outcome, msg);
    r.inventory_id = (!rec.clients.is_empty()).then(|| row_id.to_string());
    r.content_hash = Some(hash);
    r.findings = if any_in { findings } else { Vec::new() };
    r.clients = clients;
    r
}

fn client_label(c: ClientId) -> &'static str {
    match c {
        ClientId::ClaudeCode => "Claude Code",
        ClientId::Codex => "Codex",
        ClientId::Cursor => "Cursor",
        ClientId::GeminiCli => "Gemini CLI",
        ClientId::Antigravity => "Antigravity",
        ClientId::VsCode => "VS Code",
        ClientId::Windsurf => "Windsurf",
        ClientId::Pi => "Pi",
    }
}

// ── Uninstall ────────────────────────────────────────────────────────────────

/// Take a plugin out of every client. `item_id` is the catalog id
/// (`market:<repo>:plugin:<name>`) or the row id (`plugin:shared:...`).
pub fn uninstall_market_plugin(state: &AppState, home: &Path, item_id: &str) -> MarketResult {
    let ready = match open_locked(state, home, item_id, |_| false) {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let ctx = ready.locked(state, home);
    let failed = recover_plugins(&ctx);
    let not_found = || {
        MarketResult::new(
            item_id,
            MarketOutcome::NotFound,
            "Not installed from a linked repository; nothing was changed.",
        )
    };
    let own_id = find_plugin(ctx.conn, item_id).map(|r| r.item.id);
    if let Some((_, why)) = failed
        .iter()
        .find(|(id, _)| id == item_id || Some(id) == own_id.as_ref())
    {
        return MarketResult::new(
            item_id,
            MarketOutcome::Failed,
            format!(
                "An earlier interrupted attempt on this plugin could not be finished: {} Nothing new was changed.",
                mask(home, why)
            ),
        );
    }
    let Some(row) = find_plugin(ctx.conn, item_id) else {
        return not_found();
    };
    if row.item.state != "managed" && row.item.state != "disabled" {
        return not_found();
    }
    let rec = &row.rec;
    let mut ledger = load_ledger(ctx.conn);
    let mut set_aside: Vec<String> = Vec::new();
    let mut clients: Vec<ClientResult> = Vec::new();
    let mut errs: Vec<String> = Vec::new();

    // Last client first.
    for c in rec.clients.iter().rev() {
        let r = if is_claude(c) {
            match remove_native(home, c, &mut ledger, &mut set_aside) {
                Ok(()) => client_result(
                    c.client,
                    "removed",
                    None,
                    "Removed from Claude Code.",
                    Vec::new(),
                ),
                Err(e) => {
                    errs.push(e.clone());
                    client_result(c.client, "failed", None, mask(home, &e), Vec::new())
                }
            }
        } else {
            client_result(
                c.client,
                "removed",
                None,
                "Its skills were removed from the shared skills folder.",
                Vec::new(),
            )
        };
        clients.push(r);
    }
    clients.sort_by_key(|c| ClientId::ALL.iter().position(|a| *a == c.client));
    let _ = save_ledger(ctx.conn, &ledger);
    let (part_errs, kept_parts) = remove_parts(
        &ctx,
        &row.item.id,
        &with_parts_on_disk(ctx.conn, &row.item.id, &rec.shared_skills),
    );
    // The other clients' skills live in those folders: a client is "removed"
    // only when its skills really were.
    if !part_errs.is_empty() {
        let why = mask(home, &part_errs.join(" "));
        for c in clients
            .iter_mut()
            .filter(|c| c.client != ClientId::ClaudeCode)
        {
            c.result = "failed".into();
            c.message = format!("Its skills could not be removed: {why}");
        }
    }
    errs.extend(part_errs);
    if errs.is_empty() {
        if let Err(e) = release_if_unused(
            &ctx,
            &rec.marketplace,
            &row.item.id,
            &mut ledger,
            &mut set_aside,
        ) {
            errs.push(e);
        }
    }
    if !errs.is_empty() {
        settle_ledger(ctx.conn, &ledger);
        let mut r = MarketResult::new(
            item_id,
            MarketOutcome::Failed,
            format!(
                "Could not remove everything: {}{} The record is kept so you can try again.",
                mask(home, &errs.join(" ")),
                kept_note(home, &set_aside)
            ),
        );
        r.inventory_id = Some(row.item.id.clone());
        r.clients = clients;
        return r;
    }
    let _ = local_state::delete(ctx.conn, &row.item.id);
    settle_ledger(ctx.conn, &ledger);
    let mut r = MarketResult::new(
        item_id,
        MarketOutcome::Uninstalled,
        format!(
            "Uninstalled {} from every client.{}{}",
            rec.name,
            kept_note(home, &set_aside),
            if kept_parts.is_empty() {
                String::new()
            } else {
                format!(" {}", kept_parts.join(" "))
            }
        ),
    );
    r.inventory_id = Some(row.item.id.clone());
    r.content_hash = Some(rec.provenance.content_hash.clone());
    r.clients = clients;
    r
}

// ── Restore original setup ───────────────────────────────────────────────────

/// What restore did with the market records. Restore holds the command lock
/// and calls these in order: [`recover_for_restore`], [`PluginRestore::plugins`],
/// the skills loop (which takes the part skills), then
/// [`PluginRestore::marketplaces`] and [`PluginRestore::finish`].
pub(super) struct PluginRestore {
    ledger: CreatedLedger,
    /// Marketplaces a plugin that could not be removed still lives in.
    held: BTreeSet<String>,
    /// A record could not be undone: the records that name what is left stay.
    failed: bool,
}

/// Finish or undo what an interrupted install or update left (the same
/// recovery every command runs). One `(row id, why)` per row it could not undo.
pub(super) fn recover_for_restore(ctx: &Locked) -> Vec<(String, String)> {
    recover_plugins(ctx)
}

impl PluginRestore {
    pub(super) fn new(ctx: &Locked) -> Self {
        Self {
            ledger: load_ledger(ctx.conn),
            held: BTreeSet::new(),
            failed: false,
        }
    }

    /// Take every plugin out of Claude Code (hash-checked; what does not match
    /// goes to `~/Scenery-restored`). The part skills are restored by the
    /// skill rows. A plugin that fails keeps its row.
    pub(super) fn plugins(
        &mut self,
        ctx: &Locked,
        rows: &[LocalItem],
        earlier: &std::collections::BTreeMap<String, String>,
        set_aside: &mut Vec<String>,
    ) -> Vec<LocalResult> {
        let mut out = Vec::new();
        for item in rows {
            let fail = |why: String| {
                LocalResult::new(
                    &item.id,
                    LocalOutcome::Failed,
                    format!("Not restored: {why} It was left as it is; your backups are kept."),
                )
            };
            let Some(rec) = parse::<MarketPluginRecord>(item) else {
                self.failed = true;
                out.push(fail(
                    "the saved record of this plugin is not usable.".into(),
                ));
                continue;
            };
            if let Some(why) = earlier.get(&item.id) {
                self.fail_plugin(&rec);
                out.push(fail(mask(ctx.home, why)));
                continue;
            }
            if item.state != "managed" && item.state != "disabled" {
                self.fail_plugin(&rec);
                out.push(fail(format!(
                    "the plugin record is in an unknown state ({}).",
                    item.state
                )));
                continue;
            }
            let mut mine: Vec<String> = Vec::new();
            let mut errs: Vec<String> = Vec::new();
            for c in rec.clients.iter().rev().filter(|c| is_claude(c)) {
                if let Err(e) = remove_native(ctx.home, c, &mut self.ledger, &mut mine) {
                    errs.push(e);
                }
            }
            let _ = save_ledger(ctx.conn, &self.ledger);
            let shown: Vec<String> = mine.iter().map(|p| tilde(ctx.home, Path::new(p))).collect();
            set_aside.extend(shown.iter().cloned());
            if !errs.is_empty() {
                self.fail_plugin(&rec);
                out.push(fail(format!(
                    "{}{}",
                    mask(ctx.home, &errs.join(" ")),
                    kept_note(ctx.home, &mine)
                )));
                continue;
            }
            if let Err(e) = local_state::delete(ctx.conn, &item.id) {
                self.fail_plugin(&rec);
                out.push(fail(mask(ctx.home, &format!("{e:#}"))));
                continue;
            }
            out.push(LocalResult::new(
                &item.id,
                LocalOutcome::Removed,
                format!(
                    "Installed from {}; removed from every client.{}",
                    rec.provenance.repo,
                    kept_note(ctx.home, &mine)
                ),
            ));
        }
        out
    }

    fn fail_plugin(&mut self, rec: &MarketPluginRecord) {
        self.failed = true;
        self.held.insert(rec.marketplace.clone());
    }

    /// Release every marketplace Scenery made in Claude Code (not one a
    /// failed plugin is still installed from). A result only when it fails.
    pub(super) fn marketplaces(
        &mut self,
        ctx: &Locked,
        rows: &[LocalItem],
        set_aside: &mut Vec<String>,
    ) -> Vec<LocalResult> {
        let mut out = Vec::new();
        for item in rows {
            let fail = |why: String| {
                LocalResult::new(
                    &item.id,
                    LocalOutcome::Failed,
                    format!("Not restored: {why} It was left as it is."),
                )
            };
            let Some(mk) = parse::<MarketplaceRecord>(item) else {
                self.failed = true;
                out.push(fail(
                    "the saved record of this marketplace is not usable.".into(),
                ));
                continue;
            };
            if self.held.contains(&mk.name) {
                continue;
            }
            let mut mine: Vec<String> = Vec::new();
            let r = release_marketplace(ctx.home, &mk, &mut self.ledger, &mut mine);
            let _ = save_ledger(ctx.conn, &self.ledger);
            set_aside.extend(mine.iter().map(|p| tilde(ctx.home, Path::new(p))));
            match r {
                Ok(()) => {
                    if let Err(e) = local_state::delete(ctx.conn, &item.id) {
                        self.failed = true;
                        out.push(fail(mask(ctx.home, &format!("{e:#}"))));
                    }
                }
                Err(e) => {
                    self.failed = true;
                    out.push(fail(format!(
                        "{}{}",
                        mask(ctx.home, &e),
                        kept_note(ctx.home, &mine)
                    )));
                }
            }
        }
        out
    }

    /// Delete the ledger and the shared-folders record once nothing is left
    /// to reverse: `failed` is true when any item of this restore failed.
    pub(super) fn finish(self, ctx: &Locked, any_failed: bool) {
        if !self.failed && !any_failed && !claude_records_remain(ctx.conn) {
            let _ = local_state::delete(ctx.conn, LEDGER_ID);
        } else if local_state::get(ctx.conn, LEDGER_ID)
            .ok()
            .flatten()
            .is_some()
        {
            let _ = save_ledger(ctx.conn, &self.ledger);
        }
        let dirs = shared_dirs(ctx.conn);
        remove_dirs_if_empty(&dirs);
        if !any_failed {
            let _ = local_state::delete(ctx.conn, DIRS_ID);
        }
    }
}

/// Move every scratch folder that holds the user's changes (marked
/// [`KEEP_MARK`]) to `~/Scenery-restored`, then remove the scratch folder.
/// One result per folder moved or not moved.
pub(super) fn restore_kept_scratch(ctx: &Locked, set_aside: &mut Vec<String>) -> Vec<LocalResult> {
    let mut out = Vec::new();
    for folder in kept_scratch_folders(ctx.state) {
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "plugin-copy".into());
        let _ = fs::remove_file(folder.join(KEEP_MARK));
        match super::fsops::set_aside_dir(ctx.home, &format!("plugin-{name}"), &folder) {
            Ok(dest) => {
                let shown = tilde(ctx.home, &dest);
                set_aside.push(shown.clone());
                out.push(LocalResult::new(
                    &format!("market:plugin-copy:{name}"),
                    LocalOutcome::Removed,
                    format!("Your changes to a plugin copy that could not be set aside earlier are kept at {shown}."),
                ));
            }
            Err(e) => {
                let _ = fs::write(folder.join(KEEP_MARK), "");
                out.push(LocalResult::new(
                    &format!("market:plugin-copy:{name}"),
                    LocalOutcome::Failed,
                    format!(
                        "Not restored: {} It was left where it is.",
                        mask(ctx.home, &format!("{e:#}"))
                    ),
                ));
            }
        }
    }
    if out.iter().all(|r| r.result != LocalOutcome::Failed) {
        let _ = remove_any(&market_tmp(ctx.state));
    }
    out
}

// ── Update ───────────────────────────────────────────────────────────────────

/// Update an installed plugin to `req.desc` (the last refreshed snapshot).
pub fn update_market_plugin(state: &AppState, home: &Path, req: &PluginRequest) -> MarketResult {
    update_with(state, home, req, &PluginHooks::real())
}

pub(super) fn update_with(
    state: &AppState,
    home: &Path,
    req: &PluginRequest,
    hooks: &PluginHooks,
) -> MarketResult {
    let desc = req.desc;
    let row_id = plugin_row_id(&desc.name, &marketplace_name(&desc.repo));
    let ready = match open_locked(state, home, &desc.item_id, |_| false) {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let ctx = ready.locked(state, home);
    if let Some(r) = recovery_failure(&ctx, &desc.item_id, &row_id, &recover_plugins(&ctx)) {
        return r;
    }
    update_locked_plugin(&ctx, req, &row_id, hooks)
}

#[allow(clippy::too_many_lines)]
fn update_locked_plugin(
    ctx: &Locked,
    req: &PluginRequest,
    row_id: &str,
    hooks: &PluginHooks,
) -> MarketResult {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let desc = req.desc;
    let m = |s: &str| mask(home, s);
    let Some(row) = find_plugin(conn, row_id).filter(|r| r.item.state != "pending") else {
        return result_of(
            desc,
            MarketOutcome::NotFound,
            "This plugin is not installed from here; nothing was changed.",
        );
    };
    if row.item.state == "disabled" {
        return result_of(
            desc,
            MarketOutcome::NotSupported,
            "Turn it on first, then update.",
        );
    }
    let mut rec = row.rec.clone();
    let with_ids = |mut r: MarketResult, hash: &str| {
        r.inventory_id = Some(row_id.to_string());
        r.content_hash = Some(hash.to_string());
        r
    };
    if rec.provenance.content_hash == req.expected_hash {
        return with_ids(
            result_of(desc, MarketOutcome::UpToDate, "Already up to date."),
            &rec.provenance.content_hash,
        );
    }
    let hash = match plugin_hash(req.snapshot, desc) {
        Ok(h) => h,
        Err(e) => {
            return result_of(
                desc,
                MarketOutcome::Failed,
                format!(
                    "Could not read the downloaded copy: {}. Nothing was changed.",
                    m(&format!("{e:#}"))
                ),
            )
        }
    };
    if hash != req.expected_hash {
        return result_of(
            desc,
            MarketOutcome::Changed,
            "The downloaded copy no longer matches the catalog. Refresh the repository.",
        );
    }
    let check = plugin_check(req.snapshot, desc);
    if !check.findings.is_empty() && !req.accept_findings {
        let mut r = result_of(
            desc,
            MarketOutcome::HasFindings,
            "The basic check found things you should look at first. Nothing was updated.",
        );
        r.findings = check.findings;
        return r;
    }
    let findings = check.findings.clone();
    let staging = match Staging::new(state, req.snapshot, desc) {
        Ok(s) => s,
        Err(e) => {
            return result_of(
                desc,
                MarketOutcome::Failed,
                format!(
                    "Could not prepare the plugin: {}. Nothing was changed.",
                    m(&format!("{e:#}"))
                ),
            )
        }
    };
    let now = scenery_core::timefmt::now_rfc3339();
    let inputs = plan_inputs(home, Some(conn), desc);
    let plan = plan_plugin(
        desc,
        &hash,
        check,
        &PlanCtx {
            home,
            shared_taken: &inputs.shared_taken,
            owned_marketplaces: &inputs.owned_marketplaces,
            installed: Some(&rec),
        },
    );
    let mut results: Vec<ClientResult> = Vec::new();
    let mut note = String::new();
    let mut claude_problem: Option<String> = None;

    // New provenance, written once everything worked.
    let mut new_prov = MarketProvenance {
        commit: desc.commit.clone(),
        content_hash: hash.clone(),
        accepted_findings: !findings.is_empty(),
        installed_at: now.clone(),
        ..rec.provenance.clone()
    };

    // Claude Code.
    if let Some(i) = rec.clients.iter().position(is_claude) {
        let old = rec.clients[i].clone();
        // The user's own edits to the plugin folder are backed up first.
        let src = old.files.first().cloned();
        if let Some(w) = &src {
            let p = Path::new(&w.path);
            // Edited means: it holds none of the hashes the old record names
            // for it (after a crash the record also names the new one).
            let now = tree_fingerprint_clean(p).ok();
            let edited = fs::symlink_metadata(p).is_ok()
                && !old
                    .files
                    .iter()
                    .any(|f| Path::new(&f.path) == p && Some(&f.hash) == now.as_ref());
            if edited {
                match back_up_plugin_folder(state, &desc.name, p) {
                    Ok(b) => {
                        new_prov.update_backups.push(b.clone());
                        new_prov.edited_backups.push(b.clone());
                        note = format!(" Your edits are kept in {}.", tilde(home, Path::new(&b)));
                        // Named before anything changes.
                        let mut named = rec.clone();
                        named.provenance.update_backups = new_prov.update_backups.clone();
                        named.provenance.edited_backups = new_prov.edited_backups.clone();
                        if let Err(e) = save_plugin(conn, "managed", &named) {
                            return result_of(
                                desc,
                                MarketOutcome::Failed,
                                format!(
                                    "Could not record the update: {}. Nothing was changed; a backup is at {}.",
                                    m(&format!("{e:#}")),
                                    tilde(home, Path::new(&b))
                                ),
                            );
                        }
                        rec = named;
                    }
                    Err(e) => {
                        return result_of(
                            desc,
                            MarketOutcome::Failed,
                            format!("{} Nothing was changed.", m(&e)),
                        )
                    }
                }
            }
        }
        let scratch = market_tmp(state);
        let uctx = UpdateCtx {
            home,
            now: &now,
            scratch: &scratch,
            hooks: &hooks.claude,
        };
        let before = rec.clone();
        let updated = update_native(&uctx, desc, &staging.0, &old, &mut |nc: &ClientRecord| {
            let mut r = before.clone();
            r.clients[i] = nc.clone();
            save_plugin(conn, "managed", &r)
        });
        match updated {
            Ok(done) => {
                note.push_str(&kept_note(home, &done.set_aside));
                rec.clients[i] = done.record;
                match done.problem {
                    None => results.push(client_result(
                        ClientId::ClaudeCode,
                        "installed",
                        None,
                        "Updated in Claude Code.",
                        Vec::new(),
                    )),
                    Some(why) => {
                        results.push(client_result(
                            ClientId::ClaudeCode,
                            "failed",
                            None,
                            m(&why),
                            Vec::new(),
                        ));
                        claude_problem = Some(why);
                    }
                }
            }
            // The process "died": the in-flight record stays for recovery.
            Err(UpdateFailed {
                error: ApplyError::Crash,
                ..
            }) => return crashed(desc),
            Err(UpdateFailed { error, set_aside }) => {
                let _ = save_plugin(conn, "managed", &before);
                let e = error;
                let msg = match e {
                    ApplyError::Failed { message } => message,
                    ApplyError::Blocked(b) => b.message,
                    ApplyError::Crash => "simulated crash".into(),
                };
                results.push(client_result(
                    ClientId::ClaudeCode,
                    "failed",
                    None,
                    m(&msg),
                    Vec::new(),
                ));
                let mut r = result_of(
                    desc,
                    MarketOutcome::Failed,
                    if set_aside.is_empty() {
                        format!(
                            "Could not update Claude Code: {} Nothing was changed there.",
                            m(&msg)
                        )
                    } else {
                        // Something of the user's was moved before it failed.
                        format!(
                            "Could not update Claude Code: {}{}",
                            m(&msg),
                            kept_note(home, &set_aside)
                        )
                    },
                );
                r.inventory_id = Some(row_id.to_string());
                r.clients = results;
                return r;
            }
        }
    }

    // The shared skills.
    let others: Vec<ClientId> = rec
        .clients
        .iter()
        .filter(|c| c.client != ClientId::ClaudeCode)
        .map(|c| c.client)
        .collect();
    let mut skill_error: Option<String> = None;
    if !others.is_empty() {
        let mut kept: Vec<String> = Vec::new();
        // Skills this update puts in place for the first time. The record
        // names them BEFORE they are placed, so a crash leaves recovery (and
        // uninstall) something to find them by.
        let existing_before = rec.shared_skills.clone();
        let wanted_new = |name: &str| {
            plan.clients.iter().any(|c| {
                others.contains(&c.client)
                    && c.parts.iter().any(|p| {
                        p.kind == PartKind::Skill
                            && p.name == name
                            && p.delivery == PartDelivery::SharedFolder
                    })
            })
        };
        let to_add: Vec<String> = desc
            .skills
            .iter()
            .filter(|s| {
                !existing_before.contains(&s.name)
                    && !owns_part(conn, &s.name, row_id)
                    && wanted_new(&s.name)
            })
            .map(|s| s.name.clone())
            .collect();
        if !to_add.is_empty() {
            rec.shared_skills.extend(to_add.iter().cloned());
            rec.adding = Some(Adding {
                clients: Vec::new(),
                skills: to_add.clone(),
            });
            if let Err(e) = save_plugin(conn, "managed", &rec) {
                return result_of(
                    desc,
                    MarketOutcome::Failed,
                    format!(
                        "Could not record the update: {}. Its Claude Code part is done; run update again.",
                        m(&format!("{e:#}"))
                    ),
                );
            }
        }
        let mut added: Vec<String> = Vec::new();
        for s in &desc.skills {
            let Some(dir) = skill_dir(&staging.0, s) else {
                continue;
            };
            let Ok(sv) = survey_full(&dir) else {
                skill_error = Some(format!("Could not read the skill {}.", s.name));
                break;
            };
            let item = skill_item_id(&desc.repo, s);
            let req_s = MarketInstallRequest {
                item_id: &item,
                repo: &desc.repo,
                commit: &desc.commit,
                install_name: &s.name,
                staged_from: &dir,
                expected_hash: &sv.tree_hash,
                accept_findings: true,
                part_of: Some(row_id),
            };
            let ours_already =
                existing_before.contains(&s.name) || owns_part(conn, &s.name, row_id);
            if ours_already {
                // A skill of this plugin that is already there (adopted when the
                // record had lost it): updated, or put back when it is gone.
                // A folder the user deleted by hand is dropped first so it can
                // be put back from the snapshot.
                if tree_missing(ctx, &s.name) {
                    let r = uninstall_locked(ctx, &s.name);
                    if !matches!(
                        r.result,
                        MarketOutcome::Uninstalled | MarketOutcome::NotFound
                    ) {
                        skill_error = Some(r.message);
                        break;
                    }
                }
                let r = update_locked(ctx, &req_s);
                match r.result {
                    MarketOutcome::Updated | MarketOutcome::UpToDate => kept.push(s.name.clone()),
                    // Gone from the Mac: put it back.
                    MarketOutcome::NotFound => {
                        let r = install_locked(ctx, &req_s);
                        if r.result == MarketOutcome::Installed {
                            kept.push(s.name.clone());
                        } else {
                            skill_error = Some(r.message);
                            break;
                        }
                    }
                    _ => {
                        skill_error = Some(r.message);
                        break;
                    }
                }
            } else {
                // A skill the new version adds, for the clients that take it.
                if !to_add.contains(&s.name) {
                    continue;
                }
                let r = install_locked(ctx, &req_s);
                match r.result {
                    MarketOutcome::Installed => {
                        note_shared_dirs(conn, &part_created_dirs(conn, &s.name));
                        added.push(s.name.clone());
                        kept.push(s.name.clone());
                        match (hooks.skill_gate)(added.len() - 1) {
                            StepHook::Go => {}
                            StepHook::Fail => {
                                skill_error = Some("Injected failure of a shared skill.".into());
                                break;
                            }
                            StepHook::Crash => return crashed(desc),
                        }
                    }
                    MarketOutcome::NameTaken => {}
                    _ => {
                        skill_error = Some(r.message);
                        break;
                    }
                }
            }
        }
        if skill_error.is_none() {
            // A skill the new version no longer has.
            let gone: Vec<String> = existing_before
                .iter()
                .filter(|s| !kept.contains(s))
                .cloned()
                .collect();
            let errs = remove_parts(ctx, row_id, &gone).0;
            if !errs.is_empty() {
                skill_error = Some(errs.join(" "));
            }
        }
        if skill_error.is_some() {
            // What this update added goes again, so no part skill is left that
            // the record does not list.
            let _ = remove_parts(ctx, row_id, &added);
        }
        rec.shared_skills = if skill_error.is_none() {
            kept
        } else {
            existing_before
        };
        rec.adding = None;
        for c in rec
            .clients
            .iter_mut()
            .filter(|c| c.client != ClientId::ClaudeCode)
        {
            if let Some(p) = plan.clients.iter().find(|p| p.client == c.client) {
                c.skipped = skipped_parts(p);
            }
            let res = match &skill_error {
                Some(why) => client_result(
                    c.client,
                    "failed",
                    None,
                    format!("Could not update the plugin's skills: {}", m(why)),
                    Vec::new(),
                ),
                None => client_result(
                    c.client,
                    "partial",
                    None,
                    "Updated its skills in the shared skills folder.",
                    c.skipped.clone(),
                ),
            };
            results.push(res);
        }
    }
    results.sort_by_key(|c| ClientId::ALL.iter().position(|a| *a == c.client));

    // The record catches up only when everything worked, so a failed part is
    // tried again by the next update.
    let problem = skill_error.clone().or(claude_problem);
    if problem.is_none() {
        rec.version = desc.version.clone();
        rec.provenance = new_prov;
        rec.parts = Some(PluginParts::of(desc));
    } else {
        rec.provenance.update_backups = new_prov.update_backups;
        rec.provenance.edited_backups = new_prov.edited_backups;
    }
    rec.adding = None;
    rec.installed_fingerprint =
        live_trees(conn, home, Some(state.root_dir.as_std_path()), &rec, row_id).hash;
    let saved = save_plugin(conn, "managed", &rec);
    drop(staging);
    let outcome = match (&problem, &saved) {
        (None, Ok(())) => MarketOutcome::Updated,
        _ => MarketOutcome::Failed,
    };
    let msg = match (&problem, &saved) {
        (None, Ok(())) => format!("Updated {}.{note}", desc.name),
        (Some(why), _) => format!("Could not update every client: {}{note}", m(why)),
        (_, Err(e)) => format!("Could not record the update: {}", m(&format!("{e:#}"))),
    };
    let mut r = with_ids(result_of(desc, outcome, msg), &hash);
    r.findings = findings;
    r.clients = results;
    r
}

/// Back up the plugin folder in the marketplace through the restore journal.
fn back_up_plugin_folder(state: &AppState, name: &str, folder: &Path) -> Result<String, String> {
    let journal = RestoreJournal::for_state(state);
    let slug = format!("{name}-plugin");
    let backup = back_up_local(&journal, &slug, folder)
        .map(camino::Utf8PathBuf::into_std_path_buf)
        .map_err(|e| format!("Could not back up the plugin folder: {e:#}"))?;
    sync_dir_modes(folder, &backup);
    if tree_fingerprint_clean(folder).ok() != tree_fingerprint_clean(&backup).ok() {
        return Err(
            "The plugin folder changed while it was being backed up, so nothing was updated. Try again."
                .into(),
        );
    }
    Ok(backup.to_string_lossy().to_string())
}

// ── Turn off and on ──────────────────────────────────────────────────────────

/// Turn a plugin off (`on == false`) or back on in every client: Claude Code's
/// `enabledPlugins` value, and each shared skill moved out of or back into
/// `~/.agents/skills`. Every step is repeatable, so a command that stopped
/// half way is finished by running it again. `Off`, `On`, `NotFound` or
/// `Failed`.
pub fn set_market_plugin_enabled(
    state: &AppState,
    home: &Path,
    row_id: &str,
    on: bool,
) -> LocalResult {
    let fail = |m: String| LocalResult::new(row_id, LocalOutcome::Failed, m);
    let ready = match open_locked(state, home, row_id, |_| false) {
        Ok(r) => r,
        Err(r) => return fail(r.message),
    };
    let ctx = ready.locked(state, home);
    let failed = recover_plugins(&ctx);
    let own = find_plugin(ctx.conn, row_id).map(|r| r.item.id);
    if let Some((_, why)) = failed
        .iter()
        .find(|(id, _)| id == row_id || Some(id) == own.as_ref())
    {
        return fail(format!(
            "An earlier interrupted attempt on this plugin could not be finished: {} Nothing was changed.",
            mask(home, why)
        ));
    }
    let Some(row) = find_plugin(ctx.conn, row_id)
        .filter(|r| r.item.state == "managed" || r.item.state == "disabled")
    else {
        return LocalResult::new(
            row_id,
            LocalOutcome::NotFound,
            "Scenery has not installed this plugin; nothing was changed.",
        );
    };
    let mut rec = row.rec.clone();
    let mut errs: Vec<String> = Vec::new();
    if let Some(c) = rec.clients.iter_mut().find(|c| is_claude(c)) {
        if let Err(e) = set_native_enabled(home, c, on) {
            errs.push(e);
        }
    }
    for slug in rec.shared_skills.clone() {
        let id = format!("skill:shared:{slug}");
        let state_now = local_state::get(ctx.conn, &id)
            .ok()
            .flatten()
            .map(|r| r.state);
        match (state_now.as_deref(), on) {
            (Some("disabled"), false) | (Some("managed"), true) => {}
            // A folder the user deleted by hand has nothing to move.
            (Some("managed"), false) | (Some("disabled"), true) if tree_missing(&ctx, &slug) => {}
            (Some("managed"), false) => {
                let r = run_command_locked(&ctx, &id, toggle::disable);
                if r.result != LocalOutcome::Disabled {
                    errs.push(format!("{slug}: {}", r.message));
                }
            }
            (Some("disabled"), true) => {
                let r = run_command_locked(&ctx, &id, toggle::enable);
                if r.result != LocalOutcome::Enabled {
                    errs.push(format!("{slug}: {}", r.message));
                }
            }
            _ => errs.push(format!("{slug}: the skill is missing")),
        }
    }
    if !errs.is_empty() {
        return fail(format!(
            "Could not turn {} {}: {} Run the command again to finish.",
            rec.name,
            if on { "on" } else { "off" },
            mask(home, &errs.join(" "))
        ));
    }
    for c in &mut rec.clients {
        c.enabled = on;
    }
    if let Err(e) = save_plugin(ctx.conn, if on { "managed" } else { "disabled" }, &rec) {
        return fail(format!(
            "Could not record the change: {}",
            mask(home, &format!("{e:#}"))
        ));
    }
    if on {
        LocalResult::new(
            row_id,
            LocalOutcome::On,
            format!("Turned {} on in every client.", rec.name),
        )
    } else {
        LocalResult::new(
            row_id,
            LocalOutcome::Off,
            format!(
                "Turned {} off. Nothing was deleted; turn it on to bring it back.",
                rec.name
            ),
        )
    }
}
