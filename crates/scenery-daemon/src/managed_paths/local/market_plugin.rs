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
    apply_native, definition_unreadable_message, release_marketplace, remove_native,
    set_native_enabled, update_native, ApplyCtx, ApplyError, ApplyHooks, ClaudeApplied, StepHook,
    UpdateCtx, UpdateFailed, KEEP_MARK,
};
use crate::market::adapters::config_parts::{
    apply_config, edited_element, remove_config, set_config_enabled, translate_config,
    update_config_typed, ConfigCtx, ConfigHooks, ConfigUndo, INJECTED_CRASH, NOTE_PREFIX,
};
use crate::market::adapters::parts::{
    apply_parts, plugin_store, remove_parts as remove_client_parts, remove_store,
    remove_store_checked, set_parts_enabled, update_parts_deferred, write_store, PartsClient,
    PartsCtx, PartsHooks, UpdateUndo, UPDATE_TURNED_OFF,
};
use crate::market::adapters::{
    names_held_message, parts_client, plan_plugin, Adding, ClientId, ClientPlan, ClientRecord,
    CreatedLedger, Delivery, EditOp, MarketPluginRecord, MarketplaceRecord, PartDelivery, PartKind,
    PartPlan, PlanCtx, PluginParts, PluginPlan, WrittenPath,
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
    safe_copy::{copy_tree, tree_fingerprint_clean, unique_token},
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
    /// The parts engine's step hook for a client: called with the client and
    /// the index of each file written (`Fail` undoes that client, `Crash`
    /// pretends the process died).
    pub(super) parts: std::rc::Rc<dyn Fn(ClientId, usize) -> StepHook>,
    /// The config engine's step hook for a client: called with the client and
    /// the index of each config edit written (`Fail` undoes that client,
    /// `Crash` pretends the process died).
    pub(super) config: std::rc::Rc<dyn Fn(ClientId, usize) -> StepHook>,
    /// An update's store swap: `true` after step 0 (the record names the
    /// clients), 1 (old copy kept) or 2 (new copy in place) pretends the
    /// process died.
    pub(super) store_step: Box<dyn Fn(u8) -> bool>,
    /// `true` makes putting the old plugin copy back fail (an update rollback).
    pub(super) put_back_fails: Box<dyn Fn() -> bool>,
}

impl PluginHooks {
    pub(super) fn real() -> Self {
        Self {
            claude: ApplyHooks::real(),
            after_claude: Box::new(|| false),
            skill_gate: Box::new(|_| StepHook::Go),
            parts: std::rc::Rc::new(|_, _| StepHook::Go),
            config: std::rc::Rc::new(|_, _| StepHook::Go),
            store_step: Box::new(|_| false),
            put_back_fails: Box::new(|| false),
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

fn client_word(c: ClientId) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "client".into())
}

fn client_ledger_id(c: ClientId) -> String {
    format!("ledger:{}", client_word(c))
}

/// What Scenery made in a parts client's folders (`ledger:<client>`).
fn load_client_ledger(conn: &Connection, c: ClientId) -> CreatedLedger {
    local_state::get(conn, &client_ledger_id(c))
        .ok()
        .flatten()
        .and_then(|i| parse(&i))
        .unwrap_or_default()
}

fn save_client_ledger(
    conn: &Connection,
    c: ClientId,
    ledger: &CreatedLedger,
) -> anyhow::Result<()> {
    put(
        conn,
        &client_ledger_id(c),
        KIND_LEDGER,
        &client_word(c),
        "managed",
        ledger,
    )
}

/// Is a parts-delivery record of `c` left on any plugin row?
fn parts_records_remain(conn: &Connection, c: ClientId) -> bool {
    plugin_rows(conn).iter().any(|p| {
        p.rec
            .clients
            .iter()
            .any(|r| r.client == c && r.delivery == Delivery::Parts)
    })
}

/// Save `c`'s ledger, or delete it when no record of that client is left.
fn settle_client_ledger(conn: &Connection, c: ClientId, ledger: &CreatedLedger) {
    if parts_records_remain(conn, c) {
        let _ = save_client_ledger(conn, c, ledger);
    } else {
        let _ = local_state::delete(conn, &client_ledger_id(c));
    }
}

/// Remove the folders a ledger says Scenery made, deepest first, only when
/// they are real folders under `home` and empty.
fn sweep_ledger_dirs(home: &Path, ledger: &mut CreatedLedger) {
    let mut all: Vec<String> = ledger.dirs.iter().cloned().collect();
    all.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in all {
        let p = Path::new(&d);
        let plain = p
            .strip_prefix(home)
            .is_ok_and(|r| r.components().all(|c| matches!(c, Component::Normal(_))));
        if !plain {
            continue;
        }
        let real_dir = fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        let empty = fs::read_dir(p).is_ok_and(|mut r| r.next().is_none());
        if real_dir && empty && fs::remove_dir(p).is_ok() {
            ledger.dirs.remove(&d);
        }
    }
}

/// Remove the empty folders left under `<data>/market/parked` and
/// `<data>/market/plugins` (the top folders themselves stay). Only empty
/// folders; never a file.
fn prune_market_dirs(root: &Path) {
    fn prune(dir: &Path) {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
                    prune(&p);
                    let _ = fs::remove_dir(&p);
                }
            }
        }
    }
    for d in ["parked", "plugins"] {
        prune(&root.join("market").join(d));
    }
}

/// Remove Scenery's copy of the plugin; an edited one is set aside (its new
/// path, `~`-masked, goes to `set_aside`), never deleted.
fn drop_store(
    home: &Path,
    root: &Path,
    st: &WrittenPath,
    set_aside: &mut Vec<String>,
) -> anyhow::Result<()> {
    if let Some(p) = remove_store_checked(home, root, st)? {
        set_aside.push(tilde(home, &p));
    }
    Ok(())
}

/// Take one parts client out: its config entries first (an edited one is set
/// aside), then its translated files. Returns the record as it stands after
/// (edits that could not be taken out stay in it) and the result. A client
/// whose config could not be taken out keeps its files too, so a re-run
/// finishes the job from a record that still tells the truth.
fn take_client_out(
    home: &Path,
    root: &Path,
    c: &ClientRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> (ClientRecord, Result<(), String>) {
    let mut rec = c.clone();
    if !rec.edits.is_empty() {
        let Some(spec) = parts_client(c.client) else {
            return (
                rec,
                Err(format!(
                    "{} cannot take its entries out of the config files.",
                    client_label(c.client)
                )),
            );
        };
        let plugin = c.plugin.clone().unwrap_or_else(|| "plugin".into());
        if let Err(e) = remove_config(home, spec, &plugin, &mut rec, ledger, set_aside) {
            return (rec, Err(e));
        }
    }
    let r = remove_client_parts(home, root, &rec, ledger, set_aside);
    (rec, r)
}

/// Only the config entries of a client out (its files stay).
fn take_config_out(
    home: &Path,
    spec: &dyn PartsClient,
    mut rec: ClientRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> (ClientRecord, Result<(), String>) {
    let plugin = rec.plugin.clone().unwrap_or_else(|| "plugin".into());
    let r = remove_config(home, spec, &plugin, &mut rec, ledger, set_aside);
    (rec, r)
}

/// The config engine's step hook for one client.
fn config_hooks_for(hooks: &PluginHooks, client: ClientId) -> ConfigHooks {
    let h = hooks.config.clone();
    ConfigHooks {
        after_edit: Box::new(move |i| h(client, i)),
    }
}

fn data_root(state: &AppState) -> &Path {
    state.root_dir.as_std_path()
}

/// The record of a parts client, with `rec`'s other clients, as one saved row.
fn with_client(base: &MarketPluginRecord, c: &ClientRecord) -> MarketPluginRecord {
    let mut r = base.clone();
    r.clients.retain(|x| x.client != c.client);
    r.clients.push(c.clone());
    r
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

/// Every file or folder a plugin record owns in a client, with the plugin's
/// name: the recorded `files`, the parked copies' original paths and the
/// shared skills an install in flight is placing. Every record counts, a
/// `pending` one too (its files are on disk before the row settles).
/// Read-only.
pub fn market_owned_paths(conn: &Connection, home: &Path) -> Vec<(PathBuf, String)> {
    let shared = home.join(".agents").join("skills");
    let mut out = Vec::new();
    for p in plugin_rows(conn) {
        let name = p.rec.name.clone();
        for c in &p.rec.clients {
            for f in c.files.iter().chain(c.parked.iter().map(|k| &k.file)) {
                out.push((PathBuf::from(&f.path), name.clone()));
            }
        }
        if let Some(a) = &p.rec.adding {
            for sk in &a.skills {
                out.push((shared.join(sk), name.clone()));
            }
        }
    }
    out
}

/// `(config file, entry name)` of every config edit the records of plugins
/// OTHER than `except` (a row id) hold, turned-off, `pending` and `adding`
/// ones included: names those plugins own, never a clash with the user's.
/// Read-only.
fn config_owned(conn: &Connection, except: &str) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for p in plugin_rows(conn) {
        if p.item.id == except {
            continue;
        }
        for e in p.rec.clients.iter().flat_map(|c| c.edits.iter()) {
            let file = PathBuf::from(&e.file);
            match &e.op {
                EditOp::InsertMember { path, .. } => {
                    if let Some(k) = path.last() {
                        out.push((file, k.clone()));
                    }
                }
                EditOp::TomlBlock { tables, .. } => {
                    for (t, _) in tables {
                        if let Some(k) = t.last() {
                            out.push((file.clone(), k.clone()));
                        }
                    }
                }
                EditOp::AppendElement { .. } => {}
            }
        }
    }
    out
}

/// An MCP entry a market_plugin record wrote into a client config file.
pub struct OwnedEntry {
    pub file: PathBuf,
    /// Where the entry sits in the file (`["mcpServers", key]`, `["mcp_servers", key]`).
    pub path: Vec<String>,
    pub key: String,
    /// A TOML table (else a JSON member).
    pub toml: bool,
    /// What the record wrote: the recorded value, and the value an update in
    /// flight is changing it to.
    pub values: Vec<serde_json::Value>,
}

/// Every MCP edit in any market_plugin record, `pending`, `adding` and
/// turned-off ones included, with the value(s) it wrote. An entry in a file is
/// the plugin's only while its current value equals one of them
/// ([`plugin_owns`]); anything else at that key is the user's. Hook elements
/// are not MCP entries and are not listed. Read-only.
pub fn market_owned_config_entries(conn: &Connection) -> Vec<OwnedEntry> {
    fn add(out: &mut Vec<OwnedEntry>, file: &Path, op: &EditOp) {
        match op {
            EditOp::InsertMember { path, value, .. } => {
                if let Some(k) = path.last() {
                    out.push(OwnedEntry {
                        file: file.to_path_buf(),
                        path: path.clone(),
                        key: k.clone(),
                        toml: false,
                        values: vec![value.clone()],
                    });
                }
            }
            EditOp::TomlBlock { tables, .. } => {
                for (t, v) in tables {
                    if let Some(k) = t.last() {
                        out.push(OwnedEntry {
                            file: file.to_path_buf(),
                            path: t.clone(),
                            key: k.clone(),
                            toml: true,
                            values: vec![v.clone()],
                        });
                    }
                }
            }
            EditOp::AppendElement { .. } => {}
        }
    }
    let mut out = Vec::new();
    for p in plugin_rows(conn) {
        for e in p.rec.clients.iter().flat_map(|c| c.edits.iter()) {
            let file = PathBuf::from(&e.file);
            let at = out.len();
            add(&mut out, &file, &e.op);
            if let Some(next) = &e.next {
                let mut more = Vec::new();
                add(&mut more, &file, next);
                for m in more {
                    match out[at..]
                        .iter_mut()
                        .find(|o| o.path == m.path && o.toml == m.toml)
                    {
                        Some(o) => o.values.extend(m.values),
                        None => out.push(m),
                    }
                }
            }
        }
    }
    out
}

/// Is the entry `key` of `file`, whose JSON value is `value`, one a plugin
/// wrote? True only when its current value equals a recorded one. `toml` is
/// the parsed `file` when it is TOML: the comparison then reads the table with
/// the same conversion the engine recorded it with.
pub fn plugin_owns(
    owned: &[OwnedEntry],
    file: &Path,
    key: &str,
    value: &serde_json::Value,
    toml: Option<&toml_edit::DocumentMut>,
) -> bool {
    owned
        .iter()
        .filter(|o| o.file == file && o.key == key)
        .any(|o| {
            let current = if o.toml {
                toml.and_then(|d| toml_doc_table(d, &o.path))
            } else {
                Some(value.clone())
            };
            current.is_some_and(|c| o.values.contains(&c))
        })
}

/// The final path of Scenery's copy of a plugin: what `${CLAUDE_PLUGIN_ROOT}`
/// points at in the config entries a plan describes.
pub fn plan_store_root(data_root: &Path, desc: &PluginDescription) -> PathBuf {
    plugin_store(data_root, &marketplace_name(&desc.repo), &desc.name)
}

/// `(row id, marketplace)` of EVERY plugin record, a `pending` one too.
/// Read-only.
pub fn market_plugin_row_ids(conn: &Connection) -> Vec<(String, String)> {
    plugin_rows(conn)
        .into_iter()
        .map(|p| (p.item.id, p.rec.marketplace))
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
    /// `(config file, entry name)` that records of OTHER plugins own.
    pub other_config: Vec<(PathBuf, String)>,
}

/// Skill names installed alone (a folder in `~/.agents/skills`, a link
/// counts, or a live skill row that is not one of this plugin's parts), the
/// marketplaces Scenery made, and this plugin's record when it is installed.
///
/// When the names this plugin would use are held by a record another repo
/// (or another catalog item) made, `installed` is that record: the plan then
/// blocks every client, and nothing of that record counts as this plugin's.
pub fn plan_inputs(home: &Path, conn: Option<&Connection>, desc: &PluginDescription) -> PlanInputs {
    inputs_for(home, conn, &desc.name, &desc.repo, Some(&desc.item_id))
}

/// The record that holds the names `desc` would use when another repo or
/// catalog item made it: a plugin row of the same row id, or the marketplace
/// record (and so any plugin row of that marketplace). Read-only.
fn foreign_holder(
    conn: &Connection,
    name: &str,
    repo: &str,
    item_id: Option<&str>,
) -> Option<MarketPluginRecord> {
    let marketplace = marketplace_name(repo);
    let row_id = plugin_row_id(name, &marketplace);
    let rows = plugin_rows(conn);
    let other = |r: &MarketPluginRecord| {
        r.provenance.repo != repo || item_id.is_some_and(|i| r.provenance.item_id != i)
    };
    if let Some(p) = rows.iter().find(|p| p.item.id == row_id) {
        return other(&p.rec).then(|| p.rec.clone());
    }
    let foreign_mk = marketplace_rows(conn)
        .into_iter()
        .any(|m| m.name == marketplace && m.repo != repo);
    rows.into_iter()
        .find(|p| p.rec.marketplace == marketplace && (foreign_mk || p.rec.provenance.repo != repo))
        .map(|p| p.rec)
}

fn inputs_for(
    home: &Path,
    conn: Option<&Connection>,
    name: &str,
    repo: &str,
    item_id: Option<&str>,
) -> PlanInputs {
    let row_id = plugin_row_id(name, &marketplace_name(repo));
    if let Some(r) = conn.and_then(|c| foreign_holder(c, name, repo, item_id)) {
        return PlanInputs {
            shared_taken: BTreeSet::new(),
            owned_marketplaces: BTreeSet::new(),
            installed: Some(r),
            other_config: Vec::new(),
        };
    }
    let installed = conn
        .and_then(|c| find_plugin(c, &row_id))
        .filter(|p| p.item.state == "managed" || p.item.state == "disabled")
        .map(|p| p.rec);
    let mut own: BTreeSet<String> = installed
        .iter()
        .flat_map(|r| r.shared_skills.iter().cloned())
        .collect();
    // A command's skill folder this plugin wrote (Codex) is its own too, on or
    // off: planning the same plugin again never sees it as the user's.
    let shared_dir = home.join(".agents").join("skills");
    for c in installed.iter().flat_map(|r| r.clients.iter()) {
        for f in c.files.iter().chain(c.parked.iter().map(|k| &k.file)) {
            let p = Path::new(&f.path);
            if p.parent() == Some(shared_dir.as_path()) {
                if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                    own.insert(n.to_string());
                }
            }
        }
    }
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
        other_config: conn.map(|c| config_owned(c, &row_id)).unwrap_or_default(),
    }
}

/// The clients that are on this Mac, hold no record of the installed plugin,
/// and would be given something by an install now: Claude Code always (it
/// takes the plugin whole), another client only when one of the plugin's
/// skills is not installed alone. Read-only.
pub fn missing_clients(home: &Path, conn: &Connection, p: &MarketPluginInstall) -> Vec<ClientId> {
    missing_clients_with(home, conn, p, &|| None)
}

/// [`missing_clients`] that, for a skills-only record of a client that now
/// takes parts, asks `fresh_plan` (computed lazily, at most once) what an
/// install would deliver and lists the client only when that is something the
/// record does not hold. A plan that cannot be made counts as "something".
pub fn missing_clients_with(
    home: &Path,
    conn: &Connection,
    p: &MarketPluginInstall,
    fresh_plan: &dyn Fn() -> Option<PluginPlan>,
) -> Vec<ClientId> {
    // Finish install is refused while the plugin is off for any client, so
    // it is not offered either.
    if p.state == "disabled" || partly_turned_off(&p.record) {
        return Vec::new();
    }
    let plan_cell: std::cell::OnceCell<Option<PluginPlan>> = std::cell::OnceCell::new();
    let inputs = inputs_for(
        home,
        Some(conn),
        &p.record.name,
        &p.record.provenance.repo,
        Some(&p.record.provenance.item_id),
    );
    let skills = p.record.parts.as_ref().map(|x| x.skills.clone());
    // Commands or agents a parts client could be given.
    let has_translatable = p
        .record
        .parts
        .as_ref()
        .is_some_and(|x| !x.commands.is_empty() || !x.agents.is_empty());
    // Hooks or MCP servers a parts client could be given.
    let has_config = p
        .record
        .parts
        .as_ref()
        .is_some_and(|x| x.hooks > 0 || !x.mcp_servers.is_empty());
    let skill_free = skills
        .as_ref()
        .is_some_and(|l| l.iter().any(|n| !inputs.shared_taken.contains(n)));
    ClientId::ALL
        .iter()
        .copied()
        .filter(|c| c.is_present(home))
        .filter(|c| match p.record.clients.iter().find(|r| r.client == *c) {
            None => {
                *c == ClientId::ClaudeCode
                    || skill_free
                    || (parts_client(*c).is_some() && has_translatable)
                    // A client with no record that a fresh plan now gives
                    // hooks or MCP servers (and nothing else).
                    || (parts_client(*c).is_some()
                        && has_config
                        && match plan_cell.get_or_init(fresh_plan) {
                            None => true,
                            Some(plan) => plan.clients.iter().any(|cp| {
                                cp.client == *c
                                    && cp.delivery == Delivery::Parts
                                    && cp.parts.iter().any(|x| x.delivery == PartDelivery::Config)
                            }),
                        })
            }
            // A skills-only record of a client that now takes parts
            // (Decision 7): finishing the install adds them.
            Some(r) => {
                (r.delivery == Delivery::SkillsOnly
                    && parts_client(*c).is_some()
                    && has_translatable
                    && r.enabled
                    && match plan_cell.get_or_init(fresh_plan) {
                        None => true,
                        Some(plan) => plan.clients.iter().any(|cp| {
                            cp.client == *c
                                && cp.delivery == Delivery::Parts
                                && cp.parts.iter().any(|x| {
                                    x.delivery == PartDelivery::Translated
                                        && !r
                                            .delivered
                                            .iter()
                                            .any(|d| d.kind == x.kind && d.name == x.name)
                                })
                        }),
                    })
                    // A parts record that holds no config entry while a fresh
                    // plan now delivers a config part (the same rule, no
                    // migration code).
                    || (r.delivery == Delivery::Parts
                        && parts_client(*c).is_some()
                        && has_config
                        && r.enabled
                        && r.edits.is_empty()
                        // Config parts the record lists as delivered while no
                        // edit is left: a client whose uninstall stopped half
                        // way. The next uninstall finishes it.
                        && !r.delivered.iter().any(|d| d.delivery == PartDelivery::Config)
                        && match plan_cell.get_or_init(fresh_plan) {
                            None => true,
                            Some(plan) => plan.clients.iter().any(|cp| {
                                cp.client == *c
                                    && cp.delivery == Delivery::Parts
                                    && cp.parts.iter().any(|x| x.delivery == PartDelivery::Config)
                            }),
                        })
            }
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
    /// Every translated command and agent file (or folder) a parts client
    /// holds for the plugin, where it is now (in the client, or in Scenery's
    /// parked folder while the plugin is off).
    pub parts: Vec<LivePart>,
    /// Scenery's own copy of the plugin (`${CLAUDE_PLUGIN_ROOT}` for the
    /// translated parts), when a parts client holds one.
    pub store: Option<PathBuf>,
    /// Every MCP entry and hook element a parts client holds, as it is now.
    pub config: Vec<LiveConfig>,
    /// `None` when the plugin has no tree at all.
    pub hash: Option<String>,
}

/// One translated file or folder of a parts client.
pub struct LivePart {
    /// `<client>:<command|agent>:<name>`, or the file name for a part-less entry.
    pub label: String,
    pub path: PathBuf,
    pub is_dir: bool,
    /// What the path is on disk, looked at without following a link.
    pub state: PartState,
}

/// One MCP entry or hook element of a parts client, as it is now.
pub struct LiveConfig {
    /// `mcp <client> <key>` or `hook <client> <event>`.
    pub label: String,
    pub is_hook: bool,
    /// The entry's JSON when `state` is `Readable`.
    pub value: Option<serde_json::Value>,
    pub state: PartState,
}

/// Sorted-key text of `v`: the same entry always hashes the same.
fn canonical_json(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(&m[k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

const CONFIG_FILE_CAP: u64 = 16 * 1024 * 1024;

/// A config file's text. The file is opened without following a link and
/// without blocking, and judged on the opened handle (a link or FIFO swapped
/// in after a check is never followed or waited on); the read is bounded. A
/// link, a special file, an oversize or non-UTF-8 file or a path outside the
/// home is `Unsafe`, a missing one `Missing`.
fn read_config_text(path: &Path, home: &Path) -> Result<String, PartState> {
    use std::io::Read;
    if !plain_under(path, home) {
        return Err(PartState::Unsafe);
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut f = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(PartState::Missing),
        Err(_) => return Err(PartState::Unsafe),
    };
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(PartState::Unsafe);
    }
    let mut bytes = Vec::new();
    if (&mut f)
        .take(CONFIG_FILE_CAP + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > CONFIG_FILE_CAP
    {
        return Err(PartState::Unsafe);
    }
    String::from_utf8(bytes).map_err(|_| PartState::Unsafe)
}

fn json_at<'a>(v: &'a serde_json::Value, path: &[String]) -> Option<&'a serde_json::Value> {
    path.iter().try_fold(v, |cur, k| cur.get(k))
}

fn toml_doc_table(doc: &toml_edit::DocumentMut, path: &[String]) -> Option<serde_json::Value> {
    let mut cur: &dyn toml_edit::TableLike = doc.as_table();
    for (i, k) in path.iter().enumerate() {
        let item = cur.get(k)?;
        if i + 1 == path.len() {
            return Some(super::toml_block::item_json(item));
        }
        cur = item.as_table_like()?;
    }
    None
}

/// One config file, read and parsed once for every entry in it. A file that
/// cannot be read or parsed (comments in JSON, invalid TOML, a link) is
/// `Err(Unsafe)` for all of its entries alike.
enum ParsedConfig {
    Json(serde_json::Value),
    Toml(toml_edit::DocumentMut),
}

type ParsedFiles = std::collections::HashMap<(PathBuf, bool), Result<ParsedConfig, PartState>>;

fn cached<'a>(
    files: &'a mut ParsedFiles,
    path: &Path,
    toml: bool,
    home: &Path,
) -> Result<&'a ParsedConfig, PartState> {
    files
        .entry((path.to_path_buf(), toml))
        .or_insert_with(|| parse_config(path, home, toml))
        .as_ref()
        .map_err(|st| *st)
}

fn parse_config(path: &Path, home: &Path, toml: bool) -> Result<ParsedConfig, PartState> {
    let text = read_config_text(path, home)?;
    if toml {
        // A blank file holds no table: entries are missing, not unreadable.
        text.parse::<toml_edit::DocumentMut>()
            .map(ParsedConfig::Toml)
            .map_err(|_| PartState::Unsafe)
    } else {
        serde_json::from_str(&text)
            .map(ParsedConfig::Json)
            .map_err(|_| PartState::Unsafe)
    }
}

/// Every MCP entry and hook element the records of `rec` say a parts client
/// holds, read from the file now (a turned-off entry, or one not written yet,
/// from the recorded value, so the hash is the same on and off). Nothing is
/// followed through a link; an entry that is gone is `Missing`.
pub fn live_config(home: &Path, rec: &MarketPluginRecord) -> Vec<LiveConfig> {
    let mut out = Vec::new();
    // Each file is read and parsed once, whatever the number of entries.
    let mut files = ParsedFiles::new();
    for c in rec.clients.iter().filter(|c| c.delivery == Delivery::Parts) {
        let word = serde_json::to_value(c.client)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        for e in &c.edits {
            let file = PathBuf::from(&e.file);
            let recorded = e.off || !e.written;
            let is_toml = matches!(e.op, EditOp::TomlBlock { .. });
            let mut push =
                |is_hook: bool, name: String, got: Result<serde_json::Value, PartState>| {
                    let (value, state) = match got {
                        Ok(v) => (Some(v), PartState::Readable),
                        Err(st) => (None, st),
                    };
                    out.push(LiveConfig {
                        label: format!("{} {word} {name}", if is_hook { "hook" } else { "mcp" }),
                        is_hook,
                        value,
                        state,
                    });
                };
            match &e.op {
                EditOp::InsertMember { path, value, .. } => {
                    let name = path.last().cloned().unwrap_or_default();
                    let got = if recorded {
                        Ok(value.clone())
                    } else {
                        cached(&mut files, &file, is_toml, home).and_then(|p| match p {
                            ParsedConfig::Json(v) => {
                                json_at(v, path).cloned().ok_or(PartState::Missing)
                            }
                            ParsedConfig::Toml(_) => Err(PartState::Unsafe),
                        })
                    };
                    push(false, name, got);
                }
                EditOp::AppendElement { path, value } => {
                    let event = e
                        .part
                        .as_deref()
                        .and_then(|p| p.strip_prefix("hook:"))
                        .map(str::to_string)
                        .or_else(|| path.last().cloned())
                        .unwrap_or_default();
                    let got = if recorded {
                        Ok(value.clone())
                    } else {
                        cached(&mut files, &file, is_toml, home).and_then(|p| {
                            let ParsedConfig::Json(v) = p else {
                                return Err(PartState::Unsafe);
                            };
                            let arr = json_at(v, path)
                                .and_then(|a| a.as_array())
                                .ok_or(PartState::Missing)?;
                            // As written, else the element that names
                            // Scenery's copy of the plugin (an edited one),
                            // never another edit's own element.
                            edited_element(arr, e, &c.edits).ok_or(PartState::Missing)
                        })
                    };
                    push(true, event, got);
                }
                EditOp::TomlBlock { tables, .. } => {
                    for (t, value) in tables {
                        let name = t.last().cloned().unwrap_or_default();
                        let got = if recorded {
                            Ok(value.clone())
                        } else {
                            cached(&mut files, &file, is_toml, home).and_then(|p| match p {
                                ParsedConfig::Toml(d) => {
                                    toml_doc_table(d, t).ok_or(PartState::Missing)
                                }
                                ParsedConfig::Json(_) => Err(PartState::Unsafe),
                            })
                        };
                        push(false, name, got);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// What a recorded path is, judged with `symlink_metadata` only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PartState {
    /// A regular file (any size) or a real folder: safe to read.
    Readable,
    /// Not there.
    Missing,
    /// A link, a FIFO or other special file, a folder where a file was
    /// written (or the reverse), or a path outside the home and the data
    /// folder. Never read; counts as changed.
    Unsafe,
}

/// Is `path` under `base` with only plain components after it?
fn plain_under(path: &Path, base: &Path) -> bool {
    path.strip_prefix(base).is_ok_and(|rest| {
        rest.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    })
}

/// SHA-256 of a regular file of any size, read in blocks (bounded memory).
pub(super) fn hash_file(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Never follow a link swapped in after the check, never block on a
        // FIFO swapped in after it.
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(mut f) = opts.open(path) else {
        return "unreadable".into();
    };
    // Judge the opened handle, not the path.
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return "unreadable".into();
    }
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(_) => return "unreadable".into(),
        }
    }
    hex::encode(h.finalize())
}

fn part_state(path: &Path, is_dir: bool, home: &Path, root: Option<&Path>) -> PartState {
    if !(plain_under(path, home) || root.is_some_and(|r| plain_under(path, r))) {
        return PartState::Unsafe;
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => PartState::Missing,
        Err(_) => PartState::Unsafe,
        Ok(m) if is_dir && m.is_dir() => PartState::Readable,
        Ok(m) if !is_dir && m.is_file() => PartState::Readable,
        Ok(_) => PartState::Unsafe,
    }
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
    let mut parts: Vec<LivePart> = Vec::new();
    for c in rec.clients.iter().filter(|c| c.delivery == Delivery::Parts) {
        let word = serde_json::to_value(c.client)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let label = |f: &WrittenPath| {
            format!(
                "{word}:{}",
                f.part.clone().unwrap_or_else(|| {
                    Path::new(&f.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
            )
        };
        for f in &c.files {
            let path = PathBuf::from(&f.path);
            let is_dir = f.kind == "dir";
            parts.push(LivePart {
                label: label(f),
                state: part_state(&path, is_dir, home, root),
                path,
                is_dir,
            });
        }
        // Where a turned-off file is kept; the content is what counts, so the
        // hash is the same on and off.
        for k in &c.parked {
            if parts.iter().all(|p| p.path != Path::new(&k.file.path)) {
                let path = PathBuf::from(&k.at);
                let is_dir = k.file.kind == "dir";
                parts.push(LivePart {
                    label: label(&k.file),
                    state: part_state(&path, is_dir, home, root),
                    path,
                    is_dir,
                });
            }
        }
    }
    parts.sort_by(|a, b| a.label.cmp(&b.label));
    let config = live_config(home, rec);
    let store = rec
        .store
        .as_ref()
        .filter(|_| !parts.is_empty() || !config.is_empty())
        .map(|s| PathBuf::from(&s.path));
    let hash = (cache.is_some() || !skills.is_empty() || !parts.is_empty() || !config.is_empty())
        .then(|| {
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
            for p in &parts {
                let fp = match (p.state, p.is_dir) {
                    (PartState::Readable, true) => survey_full(&p.path)
                        .map(|s| s.tree_hash)
                        .unwrap_or_else(|_| "unreadable".into()),
                    (PartState::Readable, false) => hash_file(&p.path),
                    (PartState::Missing, _) => "missing".into(),
                    (PartState::Unsafe, _) => "unreadable".into(),
                };
                h.update(format!("part:{}:{fp}\n", p.label));
            }
            for c in &config {
                let fp = match (&c.value, c.state) {
                    (Some(v), PartState::Readable) => canonical_json(v),
                    (_, PartState::Missing) => "missing".into(),
                    _ => "unreadable".into(),
                };
                h.update(format!("config:{}:{fp}\n", c.label));
            }
            if let Some(st) = &store {
                let fp = match part_state(st, true, home, root) {
                    PartState::Readable => {
                        tree_fingerprint_clean(st).unwrap_or_else(|_| "unreadable".into())
                    }
                    PartState::Missing => "missing".into(),
                    PartState::Unsafe => "unreadable".into(),
                };
                h.update(format!("store:{fp}\n"));
            }
            hex::encode(h.finalize())
        });
    LiveTrees {
        cache,
        skills,
        parts,
        store,
        config,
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
        delivered: Vec::new(),
    }
}

/// The result of a parts client's record.
fn parts_result(rec: &ClientRecord, verb: &str) -> ClientResult {
    let n = rec.skipped.len();
    let message = if n == 0 {
        format!("{verb} in {}.", client_label(rec.client))
    } else {
        format!(
            "{verb} in {}; {n} part{} not added.",
            client_label(rec.client),
            if n == 1 { " was" } else { "s were" }
        )
    };
    let mut r = client_result(
        rec.client,
        if n == 0 { "installed" } else { "partial" },
        None,
        message,
        rec.skipped.clone(),
    );
    r.delivered = rec.delivered.clone();
    r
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
    let (notes, paths): (Vec<&String>, Vec<&String>) =
        set_aside.iter().partition(|p| p.starts_with(NOTE_PREFIX));
    let mut out = String::new();
    if !paths.is_empty() {
        let list: Vec<String> = paths.iter().map(|p| tilde(home, Path::new(p))).collect();
        out.push_str(&format!(" Your changes were kept at {}.", list.join(", ")));
    }
    for n in notes {
        out.push(' ');
        out.push_str(&mask(home, n.trim_start_matches(NOTE_PREFIX)));
    }
    out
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
fn undo_in_flight(ctx: &Locked, row: &PluginRow, kept: &mut Vec<String>) -> Result<(), String> {
    let fresh = row.item.state == "pending";
    let adding = row.rec.adding.clone().unwrap_or_default();
    let in_flight = |c: &ClientRecord| fresh || adding.clients.contains(&c.client);
    let skills: Vec<String> = if fresh {
        with_parts_on_disk(ctx.conn, &row.item.id, &row.rec.shared_skills)
    } else {
        adding.skills.clone()
    };
    let mut ledger = load_ledger(ctx.conn);
    let mut set_aside: Vec<String> = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    // Parts clients: their files come out from the saved record, and their
    // ledgers are settled once the row no longer names them.
    let mut parts_ledgers: Vec<(ClientId, CreatedLedger)> = Vec::new();
    // The record as it stands while clients come out: a client whose config
    // entries could not all be taken out keeps only those, so a retry never
    // meets an entry that was already taken out.
    let mut reduced = row.rec.clone();
    for c in row.rec.clients.iter().rev().filter(|c| in_flight(c)) {
        if c.native.is_some() {
            if let Err(e) = remove_native(ctx.home, c, &mut ledger, &mut set_aside) {
                errs.push(e);
            }
        } else if c.delivery == Delivery::Parts {
            let mut l = load_client_ledger(ctx.conn, c.client);
            let (left, res) =
                take_client_out(ctx.home, data_root(ctx.state), c, &mut l, &mut set_aside);
            if let Err(e) = res {
                errs.push(e);
                if let Some(slot) = reduced.clients.iter_mut().find(|x| x.client == c.client) {
                    *slot = left;
                }
            }
            let _ = save_client_ledger(ctx.conn, c.client, &l);
            parts_ledgers.push((c.client, l));
        }
    }
    if !errs.is_empty() && reduced.clients != row.rec.clients {
        let _ = save_plugin(ctx.conn, &row.item.state, &reduced);
    }
    let _ = save_ledger(ctx.conn, &ledger);
    errs.extend(remove_parts(ctx, &row.item.id, &skills).0);
    // Scenery's copy of the plugin goes with the last parts client.
    let parts_left = row
        .rec
        .clients
        .iter()
        .any(|c| c.delivery == Delivery::Parts && !in_flight(c));
    if errs.is_empty() && !parts_left {
        if let Some(st) = &row.rec.store {
            // Recovery of an interrupted store swap: the record's hash may name
            // either copy, so nothing here can tell an edit from the swap;
            // the copy is Scenery's own and goes unchecked.
            if let Err(e) = remove_store(data_root(ctx.state), st) {
                errs.push(format!("{e:#}"));
            }
        }
    }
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
    kept.extend(set_aside.iter().cloned());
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
        if !parts_left {
            rec.store = None;
        }
        rec.adding = None;
        save_plugin(ctx.conn, &row.item.state, &rec).map_err(|e| format!("{e:#}"))?;
    }
    settle_ledger(ctx.conn, &ledger);
    for (c, l) in &parts_ledgers {
        settle_client_ledger(ctx.conn, *c, l);
    }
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

/// What recovery did: one `(row id, message)` per row that could not be
/// undone (its record is kept for the next command), and every path of the
/// user's it moved to `~/Scenery-restored` on the way.
pub(super) struct Recovered {
    pub failed: Vec<(String, String)>,
    pub set_aside: Vec<String>,
}

impl Recovered {
    /// A sentence for the message of the command that ran recovery.
    fn note(&self, home: &Path) -> String {
        if self.set_aside.is_empty() {
            String::new()
        } else {
            format!(
                " While finishing an earlier interrupted command:{}",
                kept_note(home, &self.set_aside)
            )
        }
    }
}

/// Finish or undo every interrupted plugin command.
fn recover_plugins(ctx: &Locked) -> Recovered {
    sweep_scratch(ctx.state);
    let mut out = Recovered {
        failed: Vec::new(),
        set_aside: Vec::new(),
    };
    for row in plugin_rows(ctx.conn) {
        if row.item.state == "pending" || row.rec.adding.is_some() {
            if let Err(e) = undo_in_flight(ctx, &row, &mut out.set_aside) {
                out.failed.push((row.item.id.clone(), e));
            }
        }
    }
    out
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
    let recovered = recover_plugins(&ctx);
    if let Some(mut r) = recovery_failure(&ctx, &desc.item_id, &row_id, &recovered.failed) {
        // What recovery already set aside is still the user's to know about.
        r.message.push_str(&recovered.note(home));
        return r;
    }
    let mut r = install_locked_plugin(&ctx, req, hooks, &row_id, &marketplace);
    r.message.push_str(&recovered.note(home));
    r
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
    if let Some(other) = foreign_holder(conn, &desc.name, &desc.repo, Some(&desc.item_id)) {
        return result_of(
            desc,
            MarketOutcome::NameTaken,
            names_held_message(desc, &other.provenance.repo),
        );
    }
    let existing = find_plugin(conn, row_id);
    if let Some(e) = &existing {
        if e.item.state == "disabled" {
            return result_of(
                desc,
                MarketOutcome::NotSupported,
                "Turn it on first, then install it in more clients.",
            );
        }
        if partly_turned_off(&e.rec) {
            return result_of(
                desc,
                MarketOutcome::NotSupported,
                partly_off_message(&e.rec, "install it in more clients"),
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

    // The plugin as it will be written. The plan reads this same tree, so what
    // the plan says a translation loses is what the install writes.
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

    // What each client would get.
    let inputs = plan_inputs(home, Some(conn), desc);
    let store_path = plan_store_root(data_root(state), desc);
    let plan_ctx = PlanCtx {
        home,
        shared_taken: &inputs.shared_taken,
        owned_marketplaces: &inputs.owned_marketplaces,
        installed: existing.as_ref().map(|e| &e.rec),
        source: Some(&staging.0),
        store_root: Some(&store_path),
        other_config: &inputs.other_config,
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
    let mut parts_todo: Vec<ClientId> = Vec::new();
    // Parts clients that already hold their files but no config entry while
    // a fresh plan now delivers one (Finish install adds just those).
    let mut config_only: Vec<ClientId> = Vec::new();
    for s in &mut slots {
        let c = &s.plan;
        // A skills-only record of a client that now takes parts is finished.
        let upgrade = c.delivery == Delivery::Parts
            && existing.as_ref().is_some_and(|e| {
                e.rec
                    .clients
                    .iter()
                    .any(|r| r.client == c.client && r.delivery == Delivery::SkillsOnly)
            });
        let finish_config = c.delivery == Delivery::Parts
            && c.parts.iter().any(|p| p.delivery == PartDelivery::Config)
            && existing.as_ref().is_some_and(|e| {
                e.rec.clients.iter().any(|r| {
                    r.client == c.client
                        && r.delivery == Delivery::Parts
                        && r.enabled
                        && r.edits.is_empty()
                        && !r
                            .delivered
                            .iter()
                            .any(|d| d.delivery == PartDelivery::Config)
                })
            });
        if c.installed && !upgrade && !finish_config {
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
        } else if c.delivery == Delivery::Parts && parts_client(c.client).is_some() {
            place.push(c.client);
            parts_todo.push(c.client);
            if finish_config {
                config_only.push(c.client);
            }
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
        drop(staging);
        let _ = fs::remove_dir(market_tmp(state));
        return r;
    }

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
            store: None,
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
            for s in slots
                .iter_mut()
                .filter(|s| place.contains(&s.plan.client) && !parts_todo.contains(&s.plan.client))
            {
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
                    delivered: Vec::new(),
                    plugin: None,
                    parked: Vec::new(),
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

    // The parts clients: Scenery's copy of the plugin, then each client's
    // translated files (all or nothing per client, after the shared skills).
    let mut stuck: Vec<ClientId> = Vec::new();
    if skill_error.is_none() && !parts_todo.is_empty() {
        let store_err = if rec.store.is_none() {
            place_store(
                state,
                home,
                conn,
                &mut rec,
                desc,
                &staging.0,
                marketplace,
                state_name,
            )
            .err()
        } else {
            None
        };
        let phooks_for = |client: ClientId| {
            let h = hooks.parts.clone();
            PartsHooks {
                after_file: Box::new(move |i| h(client, i)),
            }
        };
        let store_str = plan_store_root(data_root(state), desc)
            .to_string_lossy()
            .into_owned();
        let plugin_key = format!("{}@{}", desc.name, marketplace);
        for client in &parts_todo {
            let client = *client;
            let Some(slot_ix) = slots.iter().position(|s| s.plan.client == client) else {
                continue;
            };
            if let Some(why) = &store_err {
                slots[slot_ix].result = Some(client_result(
                    client,
                    "failed",
                    None,
                    format!("Could not store the plugin: {}", m(why)),
                    Vec::new(),
                ));
                if let Some(a) = rec.adding.as_mut() {
                    a.clients.retain(|c| *c != client);
                }
                continue;
            }
            let Some(spec) = parts_client(client) else {
                continue;
            };
            let old_ledger = load_client_ledger(conn, client);
            let phooks = phooks_for(client);
            let pctx = PartsCtx {
                home,
                data_root: data_root(state),
                tree: &staging.0,
                ledger: &old_ledger,
                hooks: &phooks,
            };
            let chooks = config_hooks_for(hooks, client);
            let cctx = ConfigCtx {
                home,
                key: &plugin_key,
                hooks: &chooks,
            };
            let base = rec.clone();
            // Finish install of config parts only: the client already holds
            // its files, so nothing but its config entries is written (and,
            // on a failure, taken out again).
            let held: Option<ClientRecord> = config_only
                .contains(&client)
                .then(|| rec.clients.iter().find(|c| c.client == client).cloned())
                .flatten();
            let last_saved: std::cell::RefCell<Option<(ClientRecord, CreatedLedger)>> =
                std::cell::RefCell::new(None);
            let mut save = |r: &ClientRecord, l: &CreatedLedger| {
                let tx = conn.unchecked_transaction()?;
                save_plugin(&tx, state_name, &with_client(&base, r))?;
                save_client_ledger(&tx, client, l)?;
                tx.commit()?;
                *last_saved.borrow_mut() = Some((r.clone(), l.clone()));
                Ok(())
            };
            let applied = match &held {
                Some(h) => Ok((h.clone(), old_ledger.clone())),
                None => apply_parts(&pctx, spec, desc, &slots[slot_ix].plan, &mut save),
            };
            // The config entries go in right after the files, under the same
            // `adding` window; a failure here undoes this client's files too.
            let applied = match applied {
                Ok((mut crec, mut l)) => {
                    let outs = translate_config(spec, home, desc, &slots[slot_ix].plan, &store_str);
                    match apply_config(
                        &cctx,
                        spec,
                        &slots[slot_ix].plan,
                        &outs,
                        &mut crec,
                        &mut l,
                        &mut save,
                    ) {
                        Ok(()) => Ok((crec, l)),
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            };
            if applied.is_ok() {
                if let Some(a) = rec.adding.as_mut() {
                    a.clients.retain(|c| *c != client);
                }
            }
            match applied {
                Ok((crec, new_ledger)) => {
                    let _ = save_client_ledger(conn, client, &new_ledger);
                    slots[slot_ix].result = Some(parts_result(&crec, "Installed"));
                    rec.clients.retain(|c| c.client != client);
                    rec.clients.push(crec);
                    let _ = save_plugin(conn, state_name, &rec);
                }
                Err(ApplyError::Crash) => return crashed(desc),
                Err(e) => {
                    // The engine undid what it wrote, but its own undo ignores
                    // errors. Run the removal again on the last SAVED record:
                    // the record is dropped only when that succeeds; otherwise
                    // it stays, with `adding`, for the next command to retry.
                    // A client that only gained config entries keeps its files.
                    let mut left_over: Option<String> = None;
                    let mut moved_aside: Vec<String> = Vec::new();
                    if let Some((srec, mut sl)) = last_saved.into_inner() {
                        let (left, res) = if held.is_some() {
                            take_config_out(home, spec, srec, &mut sl, &mut moved_aside)
                        } else {
                            take_client_out(
                                home,
                                data_root(state),
                                &srec,
                                &mut sl,
                                &mut moved_aside,
                            )
                        };
                        if let Err(why) = res {
                            left_over = Some(why);
                            let _ = save_client_ledger(conn, client, &sl);
                            rec.clients.retain(|c| c.client != client);
                            rec.clients.push(left);
                            stuck.push(client);
                        } else if let Some(h) = &held {
                            // Back to the record it had.
                            let _ = save_client_ledger(conn, client, &old_ledger);
                            rec.clients.retain(|c| c.client != client);
                            rec.clients.push(h.clone());
                        }
                    }
                    if left_over.is_none() {
                        if let Some(a) = rec.adding.as_mut() {
                            a.clients.retain(|c| *c != client);
                        }
                        let _ = save_plugin(conn, state_name, &rec);
                        if held.is_none() {
                            settle_client_ledger(conn, client, &old_ledger);
                        }
                    } else {
                        let _ = save_plugin(conn, state_name, &with_stuck(&rec, &stuck));
                    }
                    let (res, reason, mut msg) = match e {
                        ApplyError::Blocked(b) => ("skipped", Some(b.reason), b.message),
                        ApplyError::Failed { message } => ("failed", None, message),
                        ApplyError::Crash => unreachable!(),
                    };
                    if let Some(why) = left_over {
                        msg = format!(
                            "{msg} Some of its files or entries could not be removed ({why}). Fix access to them; the next Scenery command then removes them."
                        );
                    }
                    msg.push_str(&kept_note(home, &moved_aside));
                    slots[slot_ix].result = Some(client_result(
                        client,
                        res,
                        reason.as_deref(),
                        m(&msg),
                        Vec::new(),
                    ));
                }
            }
        }
        // Scenery's copy of the plugin is kept only while a client uses it.
        if rec.store.is_some() && !rec.clients.iter().any(|c| c.delivery == Delivery::Parts) {
            if let Some(st) = rec.store.take() {
                let _ = drop_store(home, data_root(state), &st, &mut Vec::new());
            }
            let _ = save_plugin(conn, state_name, &rec);
        }
        // Nobody took the shared skills this command placed: take them back.
        let any_place_ok = slots.iter().any(|s| {
            place.contains(&s.plan.client)
                && s.result
                    .as_ref()
                    .is_some_and(|r| r.result == "installed" || r.result == "partial")
        });
        if !any_place_ok {
            let _ = remove_parts(ctx, row_id, &new_skills);
            rec.shared_skills.retain(|s| !new_skills.contains(s));
        }
    }

    // Settle the row.
    rec.adding = (!stuck.is_empty()).then(|| Adding {
        clients: stuck.clone(),
        skills: Vec::new(),
    });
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
        // A fresh row whose only clients still hold files to remove stays
        // `pending`, so the next command undoes it whole.
        let st = if fresh && rec.clients.iter().all(|c| stuck.contains(&c.client)) {
            "pending"
        } else {
            "managed"
        };
        save_plugin(conn, st, &rec)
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
    for c in &parts_todo {
        settle_client_ledger(conn, *c, &load_client_ledger(conn, *c));
    }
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

/// Write Scenery's own copy of the plugin (what `${CLAUDE_PLUGIN_ROOT}` points
/// at for a parts client). The record names the copy before it is written, so
/// recovery always finds it; on failure `rec.store` is cleared again.
#[allow(clippy::too_many_arguments)]
fn place_store(
    state: &AppState,
    home: &Path,
    conn: &Connection,
    rec: &mut MarketPluginRecord,
    desc: &PluginDescription,
    staged: &Path,
    marketplace: &str,
    state_name: &str,
) -> Result<(), String> {
    let copy = market_tmp(state).join(format!("new-store-{}", unique_token()));
    let result = (|| -> anyhow::Result<()> {
        copy_tree(staged, &copy).context("could not copy the plugin")?;
        let hash = tree_fingerprint_clean(&copy).context("could not read the plugin copy")?;
        rec.store = Some(WrittenPath {
            path: plugin_store(data_root(state), marketplace, &desc.name)
                .to_string_lossy()
                .into_owned(),
            kind: "dir".into(),
            hash,
            part: None,
            next_hash: None,
        });
        save_plugin(conn, state_name, rec)?;
        rec.store = Some(write_store(
            data_root(state),
            marketplace,
            &desc.name,
            &copy,
        )?);
        Ok(())
    })();
    if let Err(e) = result {
        // Whatever was written (or only planned) goes again.
        if let Some(st) = rec.store.take() {
            let _ = drop_store(home, data_root(state), &st, &mut Vec::new());
        }
        let _ = save_plugin(conn, state_name, rec);
        let _ = remove_any(&copy);
        return Err(format!("{e:#}"));
    }
    Ok(())
}

/// Is any client of the plugin turned off (or part way through turning off or
/// on, with files parked)? Update and finish-install refuse then, so no client
/// is silently left on an old version.
fn partly_turned_off(rec: &MarketPluginRecord) -> bool {
    rec.clients
        .iter()
        .any(|c| !c.enabled || !c.parked.is_empty() || c.edits.iter().any(|e| e.off))
}

/// Why update or Finish install is refused: a client is off, or a file of
/// the plugin is still set aside because something of the user's holds its
/// place (see Turn on).
fn partly_off_message(rec: &MarketPluginRecord, then: &str) -> String {
    let all_on = rec.clients.iter().all(|c| c.enabled);
    if all_on && rec.clients.iter().any(|c| !c.parked.is_empty()) {
        format!(
            "Some translated files are still set aside because something of yours is in their place. Move it, turn the plugin off and on again, then {then}."
        )
    } else if all_on && rec.clients.iter().any(|c| c.edits.iter().any(|e| e.off)) {
        format!(
            "Some servers or hooks are still left out of a client's config because a name of yours is taken. Free the name, turn the plugin off and on again, then {then}."
        )
    } else {
        format!("Some of its clients are turned off. Turn it on first, then {then}.")
    }
}

/// `rec` as saved while `stuck` clients still hold files to remove: they stay
/// named in `adding` so recovery finds them.
fn with_stuck(rec: &MarketPluginRecord, stuck: &[ClientId]) -> MarketPluginRecord {
    let mut r = rec.clone();
    r.adding = Some(Adding {
        clients: stuck.to_vec(),
        skills: Vec::new(),
    });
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
    let interrupted = interrupted_install_name(&ctx, item_id);
    let recovered = recover_plugins(&ctx);
    let mut r = uninstall_locked_plugin(&ctx, item_id, &recovered.failed);
    if let (Some(name), true) = (&interrupted, r.result == MarketOutcome::NotFound) {
        r.message = undone_message(name, "remove");
    }
    r.message.push_str(&recovered.note(home));
    r
}

/// The plugin's name when `id` names a row whose install was interrupted
/// (still `pending`). Read before recovery runs, which undoes it.
fn interrupted_install_name(ctx: &Locked, id: &str) -> Option<String> {
    find_plugin(ctx.conn, id)
        .filter(|r| r.item.state == "pending")
        .map(|r| r.rec.name)
}

/// What a command says when recovery undid the interrupted install it was
/// asked about: not "nothing was changed", which would be untrue.
fn undone_message(name: &str, verb: &str) -> String {
    format!("An interrupted install of {name} was undone, so there is nothing left to {verb}.")
}

fn uninstall_locked_plugin(
    ctx: &Locked,
    item_id: &str,
    failed: &[(String, String)],
) -> MarketResult {
    let (state, home) = (ctx.state, ctx.home);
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
    let mut parts_ledgers: Vec<(ClientId, CreatedLedger)> = Vec::new();
    let mut parts_failed = false;
    // The record as it stands while clients come out: each client that is out
    // is saved as gone at once, so a retry after a partial failure never meets
    // a user's file at the path of a client already removed.
    let mut remaining = rec.clone();
    let progress = |done: ClientId, remaining: &mut MarketPluginRecord| {
        remaining.clients.retain(|x| x.client != done);
        let _ = save_plugin(ctx.conn, &row.item.state, remaining);
    };

    // Last client first.
    for c in rec.clients.iter().rev() {
        let r = if c.delivery == Delivery::Parts {
            // Translated files first, hash-checked; an edited one is set aside.
            let mut l = load_client_ledger(ctx.conn, c.client);
            let mut mine: Vec<String> = Vec::new();
            let (left, res) = take_client_out(home, data_root(state), c, &mut l, &mut mine);
            let _ = save_client_ledger(ctx.conn, c.client, &l);
            parts_ledgers.push((c.client, l.clone()));
            let note = kept_note(home, &mine);
            set_aside.extend(mine);
            if res.is_err() && left.edits != c.edits {
                // Entries already taken out stay out of the record, so a retry
                // never meets one the user made again in the meantime.
                if let Some(slot) = remaining.clients.iter_mut().find(|x| x.client == c.client) {
                    *slot = left;
                }
                let _ = save_plugin(ctx.conn, &row.item.state, &remaining);
            }
            match res {
                Ok(()) => {
                    progress(c.client, &mut remaining);
                    // The client is out of the record: settle its ledger now,
                    // so a failure further on does not leave its row behind.
                    settle_client_ledger(ctx.conn, c.client, &l);
                    client_result(
                        c.client,
                        "removed",
                        None,
                        format!("Removed from {}.{note}", client_label(c.client)),
                        Vec::new(),
                    )
                }
                Err(e) => {
                    parts_failed = true;
                    errs.push(e.clone());
                    client_result(c.client, "failed", None, mask(home, &e), Vec::new())
                }
            }
        } else if is_claude(c) {
            match remove_native(home, c, &mut ledger, &mut set_aside) {
                Ok(()) => {
                    let _ = save_ledger(ctx.conn, &ledger);
                    progress(c.client, &mut remaining);
                    client_result(
                        c.client,
                        "removed",
                        None,
                        "Removed from Claude Code.",
                        Vec::new(),
                    )
                }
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
        ctx,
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
    // Scenery's copy of the plugin goes once every parts client is out.
    if !parts_failed {
        if let Some(st) = &rec.store {
            if let Err(e) = drop_store(home, data_root(state), st, &mut set_aside) {
                errs.push(format!("{e:#}"));
            }
        }
    }
    if errs.is_empty() {
        if let Err(e) = release_if_unused(
            ctx,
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
    for (c, l) in &parts_ledgers {
        settle_client_ledger(ctx.conn, *c, l);
    }
    prune_market_dirs(data_root(state));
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
    /// The ledgers of parts clients, loaded when a plugin of theirs is restored.
    parts_ledgers: std::collections::BTreeMap<String, (ClientId, CreatedLedger)>,
    /// Marketplaces a plugin that could not be removed still lives in.
    held: BTreeSet<String>,
    /// A record could not be undone: the records that name what is left stay.
    failed: bool,
}

/// Finish or undo what an interrupted install or update left (the same
/// recovery every command runs). One `(row id, why)` per row it could not undo.
pub(super) fn recover_for_restore(ctx: &Locked) -> Recovered {
    recover_plugins(ctx)
}

impl PluginRestore {
    pub(super) fn new(ctx: &Locked) -> Self {
        Self {
            ledger: load_ledger(ctx.conn),
            parts_ledgers: std::collections::BTreeMap::new(),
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
            // Parts clients: translated files (parked copies included) come
            // out hash-checked, an edited one is set aside, then the store.
            // When Claude Code's copy could not come out, the plugin stays whole:
            // its translated files, parked copies and store are left for the
            // next run.
            let native_ok = errs.is_empty();
            let mut parts_failed = !native_ok;
            let mut reduced = rec.clone();
            for c in rec
                .clients
                .iter()
                .rev()
                .filter(|c| native_ok && c.delivery == Delivery::Parts)
            {
                let entry = self
                    .parts_ledgers
                    .entry(client_word(c.client))
                    .or_insert_with(|| (c.client, load_client_ledger(ctx.conn, c.client)));
                let (left, r) =
                    take_client_out(ctx.home, data_root(ctx.state), c, &mut entry.1, &mut mine);
                let _ = save_client_ledger(ctx.conn, c.client, &entry.1);
                if r.is_err() && left.edits != c.edits {
                    // What was taken out stays out of the record (for every
                    // client of this plugin that failed, not just this one).
                    if let Some(slot) = reduced.clients.iter_mut().find(|x| x.client == c.client) {
                        *slot = left;
                    }
                    let _ = save_plugin(ctx.conn, &item.state, &reduced);
                }
                match r {
                    // Taken out: it is no longer in the record a later
                    // failing client saves.
                    Ok(()) => reduced.clients.retain(|x| x.client != c.client),
                    Err(e) => {
                        parts_failed = true;
                        errs.push(e);
                    }
                }
            }
            if !parts_failed {
                if let Some(st) = &rec.store {
                    if let Err(e) = drop_store(ctx.home, data_root(ctx.state), st, &mut mine) {
                        errs.push(format!("{e:#}"));
                    }
                }
            }
            let shown: Vec<String> = mine
                .iter()
                .filter(|p| !p.starts_with(NOTE_PREFIX))
                .map(|p| tilde(ctx.home, Path::new(p)))
                .collect();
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
        for (client, ledger) in self.parts_ledgers.values() {
            if !self.failed && !any_failed && !parts_records_remain(ctx.conn, *client) {
                let _ = local_state::delete(ctx.conn, &client_ledger_id(*client));
            } else {
                let _ = save_client_ledger(ctx.conn, *client, ledger);
            }
        }
        // A client ledger no record of that client needs any more (its row
        // outlived the records, e.g. after a crash) goes too: its recorded
        // folders when empty, then the row.
        if !self.failed && !any_failed {
            let stray: Vec<(ClientId, String)> = local_state::list(ctx.conn)
                .unwrap_or_default()
                .into_iter()
                .filter(|r| r.kind == KIND_LEDGER)
                .filter_map(|r| {
                    let c = ClientId::ALL
                        .iter()
                        .copied()
                        .find(|c| client_ledger_id(*c) == r.id)?;
                    Some((c, r.id))
                })
                .filter(|(c, _)| *c != ClientId::ClaudeCode && !parts_records_remain(ctx.conn, *c))
                .collect();
            for (c, id) in stray {
                let mut l = load_client_ledger(ctx.conn, c);
                sweep_ledger_dirs(ctx.home, &mut l);
                let _ = local_state::delete(ctx.conn, &id);
            }
        }
        prune_market_dirs(data_root(ctx.state));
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
    let recovered = recover_plugins(&ctx);
    if let Some(mut r) = recovery_failure(&ctx, &desc.item_id, &row_id, &recovered.failed) {
        // What recovery already set aside is still the user's to know about.
        r.message.push_str(&recovered.note(home));
        return r;
    }
    let mut r = update_locked_plugin(&ctx, req, &row_id, hooks);
    r.message.push_str(&recovered.note(home));
    r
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
    if let Some(other) = foreign_holder(conn, &desc.name, &desc.repo, Some(&desc.item_id)) {
        return result_of(
            desc,
            MarketOutcome::NameTaken,
            names_held_message(desc, &other.provenance.repo),
        );
    }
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
    if partly_turned_off(&row.rec) {
        return result_of(
            desc,
            MarketOutcome::NotSupported,
            partly_off_message(&row.rec, "update"),
        );
    }
    let mut rec = row.rec.clone();
    let with_ids = |mut r: MarketResult, hash: &str| {
        r.inventory_id = Some(row_id.to_string());
        r.content_hash = Some(hash.to_string());
        r
    };
    // Claude Code would load a definition Scenery could not fully read.
    if !desc.unreadable.is_empty() && rec.clients.iter().any(is_claude) {
        return result_of(
            desc,
            MarketOutcome::Failed,
            format!(
                "{} Nothing was changed.",
                definition_unreadable_message(desc)
            ),
        );
    }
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
    let store_path = plan_store_root(data_root(state), desc);
    let plan = plan_plugin(
        desc,
        &hash,
        check,
        &PlanCtx {
            home,
            shared_taken: &inputs.shared_taken,
            owned_marketplaces: &inputs.owned_marketplaces,
            installed: Some(&rec),
            source: Some(&staging.0),
            store_root: Some(&store_path),
            other_config: &inputs.other_config,
        },
    );
    let mut results: Vec<ClientResult> = Vec::new();
    let mut note = String::new();
    let mut claude_problem: Option<String> = None;

    // New provenance, written once everything worked.
    // Never carried over from another source: the repo and item are the
    // ones being installed (`foreign_holder` refused any other).
    let mut new_prov = MarketProvenance {
        repo: desc.repo.clone(),
        item_id: desc.item_id.clone(),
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
            if c.delivery == Delivery::Parts {
                // Its translated files are updated below; a failed shared
                // skill update fails the client here.
                if let Some(why) = &skill_error {
                    results.push(client_result(
                        c.client,
                        "failed",
                        None,
                        format!("Could not update the plugin's skills: {}", m(why)),
                        Vec::new(),
                    ));
                }
                continue;
            }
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

    // The parts clients' translated files.
    let mut parts_problem: Option<String> = None;
    let mut keep_adding = false;
    if skill_error.is_none() {
        match update_parts_clients(
            ctx,
            desc,
            &plan,
            &staging.0,
            &mut rec,
            hooks,
            &mut results,
            &mut note,
        ) {
            Ok(()) => {}
            Err(PartsUpdateStop::Crash) => return crashed(desc),
            Err(PartsUpdateStop::Problem(why)) => parts_problem = Some(why),
            Err(PartsUpdateStop::Stuck(why)) => {
                parts_problem = Some(why);
                keep_adding = true;
            }
        }
    }
    results.sort_by_key(|c| ClientId::ALL.iter().position(|a| *a == c.client));

    // The record catches up only when everything worked, so a failed part is
    // tried again by the next update.
    let problem = skill_error.clone().or(claude_problem).or(parts_problem);
    if problem.is_none() {
        rec.version = desc.version.clone();
        rec.provenance = new_prov;
        rec.parts = Some(PluginParts::of(desc));
    } else {
        rec.provenance.update_backups = new_prov.update_backups;
        rec.provenance.edited_backups = new_prov.edited_backups;
    }
    if !keep_adding {
        rec.adding = None;
    }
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

/// `why` and the orchestrator's `tail`, with the "next command" clean-up
/// sentence said once: when the engine's message already carries
/// [`crate::market::adapters::CLEAN_UP`], only the part of `tail` after the
/// first `;` (what to do afterwards) is added.
pub(super) fn with_cleanup(why: &str, tail: &str) -> String {
    if why.contains(crate::market::adapters::CLEAN_UP) {
        match tail.split_once(';') {
            Some((_, rest)) => {
                let rest = rest.trim();
                let mut cs = rest.chars();
                let first = cs.next().map(|c| c.to_uppercase().to_string());
                format!("{why} {}{}", first.unwrap_or_default(), cs.as_str())
            }
            None => why.to_string(),
        }
    } else {
        format!("{why} {tail}")
    }
}

enum PartsUpdateStop {
    #[cfg_attr(not(test), allow(dead_code))]
    Crash,
    /// Something is left half done: `adding` stays in the record so the next
    /// command takes the parts clients and the store out whole.
    Stuck(String),
    Problem(String),
}

/// Test-only marker the parts engine uses for a simulated crash.
#[cfg(test)]
const ENGINE_CRASH: &str = "injected crash";

/// Update every parts client of `rec` to the staged plugin, all or nothing as
/// a group with Scenery's own copy of the plugin: the record names the clients
/// (`adding`) before the copy is touched, the old copy is kept (copied, so the
/// live one is only ever replaced by `write_store`'s swap), every client is
/// updated but not made final, and only when all of them worked do the old
/// files go. On any failure the clients already updated are rolled back and the
/// old copy of the plugin is put back. A turned-off client is a problem
/// (nothing is changed), never a silent skip. Results are added to `results`.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn update_parts_clients(
    ctx: &Locked,
    desc: &PluginDescription,
    plan: &PluginPlan,
    staged: &Path,
    rec: &mut MarketPluginRecord,
    hooks: &PluginHooks,
    results: &mut Vec<ClientResult>,
    note: &mut String,
) -> Result<(), PartsUpdateStop> {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let m = |s: &str| mask(home, s);
    let marketplace = rec.marketplace.clone();
    let off: Vec<&ClientRecord> = rec
        .clients
        .iter()
        .filter(|c| c.delivery == Delivery::Parts && (!c.enabled || !c.parked.is_empty()))
        .collect();
    if !off.is_empty() {
        for c in &off {
            results.push(client_result(
                c.client,
                "skipped",
                Some("turned_off"),
                format!(
                    "It is turned off in {}, so it was not updated. Turn it on first.",
                    client_label(c.client)
                ),
                c.skipped.clone(),
            ));
        }
        return Err(PartsUpdateStop::Problem(
            "a client of this plugin is turned off".into(),
        ));
    }
    let active: Vec<ClientId> = rec
        .clients
        .iter()
        .filter(|c| c.delivery == Delivery::Parts)
        .map(|c| c.client)
        .collect();
    if active.is_empty() {
        return Ok(());
    }
    let crash_at = |step: u8| (hooks.store_step)(step);

    // The record names the clients before anything is touched: a crash from
    // here on is undone by recovery (every parts client of the update comes
    // out, and with the last one the store).
    rec.adding = Some(Adding {
        clients: active.clone(),
        skills: Vec::new(),
    });
    if let Err(e) = save_plugin(conn, "managed", rec) {
        rec.adding = None;
        let why = format!("Could not record the update: {e:#}");
        for c in &active {
            results.push(client_result(*c, "failed", None, m(&why), Vec::new()));
        }
        return Err(PartsUpdateStop::Problem(why));
    }
    if crash_at(0) {
        return Err(PartsUpdateStop::Crash);
    }

    // Scenery's copy: the old one is copied aside, the new one swapped in.
    let scratch = market_tmp(state);
    let dest = plugin_store(data_root(state), &marketplace, &desc.name);
    let new_copy = scratch.join(format!("new-store-{}", unique_token()));
    let old_keep = scratch.join(format!("old-store-{}", unique_token()));
    let old_store = rec.store.clone();
    let mut kept_old = false;
    let swap = (|| -> anyhow::Result<Option<WrittenPath>> {
        copy_tree(staged, &new_copy).context("could not copy the plugin")?;
        if fs::symlink_metadata(&dest).is_ok() {
            copy_tree(&dest, &old_keep).context("could not keep the old plugin copy")?;
            kept_old = true;
        }
        if crash_at(1) {
            return Ok(None);
        }
        let w = write_store(data_root(state), &marketplace, &desc.name, &new_copy)?;
        Ok(Some(w))
    })();
    let new_store = match swap {
        Ok(Some(w)) => w,
        Ok(None) => return Err(PartsUpdateStop::Crash),
        Err(e) => {
            let _ = remove_any(&new_copy);
            let _ = remove_any(&old_keep);
            rec.adding = None;
            let _ = save_plugin(conn, "managed", rec);
            let why = format!("Could not store the new plugin copy: {e:#}");
            for c in &active {
                results.push(client_result(*c, "failed", None, m(&why), Vec::new()));
            }
            return Err(PartsUpdateStop::Problem(why));
        }
    };
    // The old copy of the plugin back in place: the same atomic swap as the
    // way in, which keeps the new copy when it fails. `old_keep` is only
    // deleted once that worked.
    let put_back = || -> Result<(), String> {
        if (hooks.put_back_fails)() {
            return Err("injected failure".into());
        }
        if kept_old {
            write_store(data_root(state), &marketplace, &desc.name, &old_keep)
                .map(|_| ())
                .map_err(|e| format!("{e:#}"))
        } else {
            // There was no copy before: the new one goes.
            remove_any(&dest).map_err(|e| format!("{e:#}"))
        }
    };
    rec.store = Some(new_store);
    if crash_at(2) {
        return Err(PartsUpdateStop::Crash);
    }

    struct Done {
        client: ClientId,
        ix: usize,
        old: ClientRecord,
        old_ledger: CreatedLedger,
        new_ledger: CreatedLedger,
        undo: UpdateUndo,
        /// The config entries' undo, when the client has any.
        cundo: Option<ConfigUndo>,
        /// Entries a failed config update could not take out again: the
        /// client's record (`rec.clients[ix]`) names them.
        cstuck: Vec<String>,
    }
    let mut done: Vec<Done> = Vec::new();
    let mut problem: Option<String> = None;
    // The client whose config entries failed (its files are in `done`).
    let mut failing_client: Option<ClientId> = None;
    let store_str = plan_store_root(data_root(state), desc)
        .to_string_lossy()
        .into_owned();
    let plugin_key = format!("{}@{}", desc.name, marketplace);
    for client in &active {
        let client = *client;
        let (Some(spec), Some(ix)) = (
            parts_client(client),
            rec.clients.iter().position(|c| c.client == client),
        ) else {
            continue;
        };
        let Some(cplan) = plan.clients.iter().find(|p| p.client == client) else {
            continue;
        };
        let old = rec.clients[ix].clone();
        let old_ledger = load_client_ledger(conn, client);
        let h = hooks.parts.clone();
        let phooks = PartsHooks {
            after_file: Box::new(move |i| h(client, i)),
        };
        let pctx = PartsCtx {
            home,
            data_root: data_root(state),
            tree: staged,
            ledger: &old_ledger,
            hooks: &phooks,
        };
        let base = rec.clone();
        let chooks = config_hooks_for(hooks, client);
        let cctx = ConfigCtx {
            home,
            key: &plugin_key,
            hooks: &chooks,
        };
        let mut save = |r: &ClientRecord, l: &CreatedLedger| {
            let tx = conn.unchecked_transaction()?;
            save_plugin(&tx, "managed", &with_client(&base, r))?;
            save_client_ledger(&tx, client, l)?;
            tx.commit()?;
            Ok(())
        };
        let r = update_parts_deferred(&pctx, spec, desc, cplan, &old, &scratch, &mut save);
        // The config entries follow the files, inside the same all-or-nothing
        // group; a failure here puts this client's files back with the group.
        let r = r.map(|(mut nrec, mut new_ledger, undo)| {
            // The file engine's new record holds no edits: the old ones carry
            // over for the config engine to bring up to date.
            nrec.edits = old.edits.clone();
            let outs = translate_config(spec, home, desc, cplan, &store_str);
            if outs.is_empty() && nrec.edits.is_empty() {
                return (nrec, new_ledger, undo, Ok(None));
            }
            let c = update_config_typed(&cctx, spec, &outs, &mut nrec, &mut new_ledger, &mut save);
            (nrec, new_ledger, undo, c.map(Some))
        });
        match r {
            Ok((nrec, new_ledger, undo, Ok(cundo))) => {
                rec.clients[ix] = nrec;
                done.push(Done {
                    client,
                    ix,
                    old,
                    old_ledger,
                    new_ledger,
                    undo,
                    cundo,
                    cstuck: Vec::new(),
                });
            }
            Ok((_, _, _, Err(f))) if f.message == INJECTED_CRASH => {
                return Err(PartsUpdateStop::Crash)
            }
            Ok((nrec, new_ledger, undo, Err(f))) => {
                let e = f.message;
                // The config engine put its entries back; the files it just
                // updated go back with the rest of the group.
                rec.clients[ix] = nrec;
                done.push(Done {
                    client,
                    ix,
                    old,
                    old_ledger,
                    new_ledger,
                    undo,
                    cundo: None,
                    cstuck: f.stuck,
                });
                failing_client = Some(client);
                problem = Some(e);
                break;
            }
            #[cfg(test)]
            Err(e) if e == ENGINE_CRASH => return Err(PartsUpdateStop::Crash),
            Err(e) => {
                // The engine put this client back: its old record is right.
                let _ = save_client_ledger(conn, client, &old_ledger);
                let turned_off = e == UPDATE_TURNED_OFF;
                results.push(client_result(
                    client,
                    if turned_off { "skipped" } else { "failed" },
                    turned_off.then_some("turned_off"),
                    if turned_off {
                        "It is turned off, so it was not updated. Turn it on first.".to_string()
                    } else {
                        m(&e)
                    },
                    old.skipped.clone(),
                ));
                problem = Some(e);
                break;
            }
        }
    }
    if let Some(why) = problem {
        // All or nothing: the clients already updated go back too, then the
        // old copy of the plugin.
        let failing = failing_client
            .map(client_label)
            .or_else(|| results.last().map(|r| client_label(r.client)))
            .unwrap_or("a client");
        let mut rolled: Vec<(ClientId, ClientRecord)> = Vec::new();
        let mut unplaced: Vec<(ClientId, Vec<String>)> = Vec::new();
        for d in done.into_iter().rev() {
            // The config entries came last, so they go back first.
            let mut stuck_files = Vec::new();
            let mut ledger_after = d.old_ledger.clone();
            let mut old = d.old.clone();
            if !d.cstuck.is_empty() {
                old.edits = rec.clients[d.ix].edits.clone();
                ledger_after = d.new_ledger.clone();
                stuck_files.extend(d.cstuck.clone());
            }
            if let Some(cu) = d.cundo {
                let mut now = rec.clients[d.ix].clone();
                let mut l = d.new_ledger.clone();
                let stuck_cfg = cu.rollback(&mut now, &mut l, &mut |l| {
                    save_client_ledger(conn, d.client, l)
                });
                if !stuck_cfg.is_empty() {
                    // Entries that did not come out are named by the record
                    // as the update left it, so the next command finds them.
                    old.edits = rec.clients[d.ix].edits.clone();
                    ledger_after = l;
                    stuck_files.extend(stuck_cfg);
                }
            }
            stuck_files.extend(d.undo.rollback());
            if !stuck_files.is_empty() {
                unplaced.push((d.client, stuck_files));
            }
            rec.clients[d.ix] = old.clone();
            let _ = save_client_ledger(conn, d.client, &ledger_after);
            rolled.push((d.client, old));
        }
        if !unplaced.is_empty() {
            // Some old files could not go back: the record keeps `adding`, so
            // the next command takes these clients out whole and Finish
            // install adds them back.
            let msg = with_cleanup(
                &why,
                "Some files of the old version could not be put back, so the next Scenery command takes the plugin out of these clients; install it again afterwards.",
            );
            for (client, old) in rolled {
                let left = unplaced.iter().find(|(c, _)| *c == client);
                results.push(client_result(
                    client,
                    "failed",
                    None,
                    match left {
                        Some((_, files)) => m(&format!(
                            "Not updated: {failing} could not be updated ({why}), and these files could not be put back: {}. The next Scenery command takes it out of {}.",
                            files.join(", "),
                            client_label(client)
                        )),
                        None => format!(
                            "{} was put back as it was, but another client could not be; the next Scenery command takes it out.",
                            client_label(client)
                        ),
                    },
                    old.skipped.clone(),
                ));
            }
            let _ = save_plugin(conn, "managed", rec);
            return Err(PartsUpdateStop::Stuck(msg));
        }
        match put_back() {
            Ok(()) => {
                rec.store = old_store;
                for (client, old) in rolled {
                    results.push(client_result(
                        client,
                        "failed",
                        None,
                        format!(
                            "Not updated: {failing} could not be updated ({}), so {} was put back as it was.",
                            m(&why),
                            client_label(client)
                        ),
                        old.skipped.clone(),
                    ));
                }
                let _ = remove_any(&old_keep);
                rec.adding = None;
                return match save_plugin(conn, "managed", rec) {
                    Ok(()) => Err(PartsUpdateStop::Problem(why)),
                    Err(e) => Err(PartsUpdateStop::Stuck(format!(
                        "{why} The update was undone but Scenery could not record that ({e:#}); its next command finishes the clean-up."
                    ))),
                };
            }
            Err(e) => {
                // The old copy could not go back: leave the record naming
                // the clients, so the next command takes them and the new
                // copy out whole. `old_keep` stays.
                let msg = with_cleanup(
                    &why,
                    &format!("The old copy of the plugin could not be put back ({e}), so the next Scenery command removes it from these clients; install it again afterwards."),
                );
                for (client, old) in rolled {
                    results.push(client_result(
                        client,
                        "failed",
                        None,
                        format!(
                            "{} was put back as it was, but the plugin's own copy could not be; the next Scenery command takes it out.",
                            client_label(client)
                        ),
                        old.skipped.clone(),
                    ));
                }
                let _ = save_plugin(conn, "managed", rec);
                return Err(PartsUpdateStop::Stuck(msg));
            }
        }
    }
    // Every client worked: the update is final.
    let mut set_aside: Vec<String> = Vec::new();
    for d in done {
        let mut ledger = d.new_ledger;
        d.undo.commit(&mut ledger, &mut set_aside);
        if let Some(cu) = d.cundo {
            cu.commit(&mut rec.clients[d.ix], &mut set_aside);
        }
        let _ = save_client_ledger(conn, d.client, &ledger);
        results.push(parts_result(&rec.clients[d.ix], "Updated"));
    }
    note.push_str(&kept_note(home, &set_aside));
    let _ = remove_any(&old_keep);
    rec.adding = None;
    if let Err(e) = save_plugin(conn, "managed", rec) {
        // `adding` is still in the saved record, so the next command takes
        // the parts clients out; say so.
        rec.adding = Some(Adding {
            clients: active.clone(),
            skills: Vec::new(),
        });
        return Err(PartsUpdateStop::Stuck(format!(
            "The files were updated but Scenery could not record it ({e:#}); its next command takes the plugin out of those clients, so install it again afterwards."
        )));
    }
    Ok(())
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
    let interrupted = interrupted_install_name(&ctx, row_id);
    let recovered = recover_plugins(&ctx);
    let mut r = set_enabled_locked(&ctx, row_id, on, &recovered.failed);
    if let (Some(name), true) = (&interrupted, r.result == LocalOutcome::NotFound) {
        r.message = undone_message(name, if on { "turn on" } else { "turn off" });
    }
    r.message.push_str(&recovered.note(home));
    r
}

fn set_enabled_locked(
    ctx: &Locked,
    row_id: &str,
    on: bool,
    failed: &[(String, String)],
) -> LocalResult {
    let (state, home) = (ctx.state, ctx.home);
    let fail = |m: String| LocalResult::new(row_id, LocalOutcome::Failed, m);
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
            (Some("managed"), false) | (Some("disabled"), true) if tree_missing(ctx, &slug) => {}
            (Some("managed"), false) => {
                let r = run_command_locked(ctx, &id, toggle::disable);
                if r.result != LocalOutcome::Disabled {
                    errs.push(format!("{slug}: {}", r.message));
                }
            }
            (Some("disabled"), true) => {
                let r = run_command_locked(ctx, &id, toggle::enable);
                if r.result != LocalOutcome::Enabled {
                    errs.push(format!("{slug}: {}", r.message));
                }
            }
            _ => errs.push(format!("{slug}: the skill is missing")),
        }
    }
    // The translated files of a parts client move out of (or back into) the
    // client; the record is saved before every move.
    let plugin_key = format!("{}@{}", rec.name, rec.marketplace);
    let current = row.item.state.clone();
    let mut left_notes: Vec<String> = Vec::new();
    let other = config_owned(ctx.conn, &row.item.id);
    let mut aside: Vec<String> = Vec::new();
    for ix in 0..rec.clients.len() {
        if rec.clients[ix].delivery != Delivery::Parts {
            continue;
        }
        let client = rec.clients[ix].client;
        let mut crec = rec.clients[ix].clone();
        let mut ledger = load_client_ledger(ctx.conn, client);
        let base = rec.clone();
        // Turn on: a file whose place now holds something of the user's stays
        // parked (and recorded, so uninstall and restore still handle it); the
        // rest goes back.
        let mut left_out: Vec<crate::market::adapters::Parked> = Vec::new();
        if on {
            let (stay, go): (Vec<_>, Vec<_>) = crec
                .parked
                .drain(..)
                .partition(|k| fs::symlink_metadata(&k.file.path).is_ok());
            crec.parked = go;
            left_out = stay;
        }
        let pending_left = left_out.clone();
        let r = set_parts_enabled(
            home,
            data_root(state),
            &plugin_key,
            &mut crec,
            &mut ledger,
            &mut |r: &ClientRecord, l: &CreatedLedger| {
                let mut r = r.clone();
                r.parked.extend(pending_left.iter().cloned());
                let tx = ctx.conn.unchecked_transaction()?;
                save_plugin(&tx, &current, &with_client(&base, &r))?;
                save_client_ledger(&tx, client, l)?;
                tx.commit()?;
                Ok(())
            },
            on,
        );
        match r {
            Ok(()) => {
                for k in &left_out {
                    left_notes.push(format!(
                        "{} left out {} ({}): something of yours is already there",
                        client_label(client),
                        k.file.part.as_deref().unwrap_or("a file"),
                        tilde(home, Path::new(&k.file.path))
                    ));
                }
                crec.parked.extend(left_out);
                // The config entries follow the files: out of the config
                // files on Turn off, back in on Turn on (a name taken
                // meanwhile stays out and is named).
                let mut cfg_err: Option<String> = None;
                if let (false, Some(spec)) = (crec.edits.is_empty(), parts_client(client)) {
                    let mut save = |r: &ClientRecord, l: &CreatedLedger| {
                        let tx = ctx.conn.unchecked_transaction()?;
                        save_plugin(&tx, &current, &with_client(&base, r))?;
                        save_client_ledger(&tx, client, l)?;
                        tx.commit()?;
                        Ok(())
                    };
                    match set_config_enabled(
                        home,
                        spec,
                        &plugin_key,
                        &other,
                        &mut crec,
                        &mut ledger,
                        &mut save,
                        &mut aside,
                        on,
                    ) {
                        Ok(names) => {
                            for n in names {
                                left_notes.push(format!(
                                    "{} left out {n}: a name of yours is already taken",
                                    client_label(client)
                                ));
                            }
                        }
                        Err(e) => cfg_err = Some(e),
                    }
                } else if !crec.edits.is_empty() {
                    cfg_err = Some("its config entries cannot be changed".into());
                }
                rec.clients[ix] = crec;
                if let Some(e) = cfg_err {
                    errs.push(format!("{}: {e}", client_label(client)));
                }
            }
            Err(e) => {
                // What the engine left is saved; the record stays as it was.
                errs.push(format!("{}: {e}", client_label(client)));
            }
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
    for c in rec
        .clients
        .iter_mut()
        .filter(|c| c.delivery != Delivery::Parts)
    {
        c.enabled = on;
    }
    if let Err(e) = save_plugin(ctx.conn, if on { "managed" } else { "disabled" }, &rec) {
        return fail(format!(
            "Could not record the change: {}",
            mask(home, &format!("{e:#}"))
        ));
    }
    prune_market_dirs(data_root(state));
    if on {
        // Never claim "every client" while a file is still parked.
        if left_notes.is_empty() {
            for c in rec.clients.iter().filter(|c| !c.parked.is_empty()) {
                left_notes.push(format!(
                    "{} still has files set aside",
                    client_label(c.client)
                ));
            }
        }
        let mut msg = format!("Turned {} on in every client.", rec.name);
        if !left_notes.is_empty() {
            msg = format!(
                "Turned {} on, except: {}. Move it, then turn the plugin off and on again.",
                rec.name,
                left_notes.join("; ")
            );
        }
        msg.push_str(&kept_note(home, &aside));
        LocalResult::new(row_id, LocalOutcome::On, msg)
    } else {
        LocalResult::new(
            row_id,
            LocalOutcome::Off,
            format!(
                "Turned {} off. Nothing was deleted; turn it on to bring it back.{}",
                rec.name,
                kept_note(home, &aside)
            ),
        )
    }
}
