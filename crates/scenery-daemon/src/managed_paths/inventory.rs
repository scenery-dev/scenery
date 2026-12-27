//! Read-only inventory of the skills and MCP servers on this machine, each
//! with a local basic-check result (`scenery inventory --json`).
//!
//! Zero footprint: nothing is created or written. `state.db` is opened
//! read-only when it exists (to mark Scenery-managed skills), otherwise an
//! in-memory schema stands in. No hostname or OS username appears in the
//! output and every path is `~`-masked.

use super::discoveries;
use super::inventory_plugins;
use super::marker::{db_ownership_in, is_builtin_path_in, DbOwnership};
use super::sync_view::{self, SyncView};
use super::{mcp_discovery, paths};
use crate::market::adapters::{ClientId, Delivery, PartKind, PartPlan, PluginParts, SkipReason};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use scenery_core::basic_check::{
    check_command, check_tree, check_tree_full, not_checked, CheckResult, CheckStatus,
};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tracing::debug;

pub const INVENTORY_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct Inventory {
    pub schema: u32,
    pub runner_version: String,
    pub scanned_at: String,
    pub items: Vec<InventoryItem>,
    /// Teams mode: the sync state could not be read (`state.db` locked,
    /// missing or broken). The items then carry no `sync`, and their `state`
    /// is NOT reliable either: a database that would not open reads every item
    /// as `unmanaged`. A consumer must not act on any item while this is true.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sync_unavailable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InventoryItem {
    /// `"<kind>:<client>:<name>"`, stable across runs.
    pub id: String,
    /// `"skill"` | `"plugin"` | `"mcp"`.
    pub kind: String,
    pub client: String,
    pub name: String,
    /// `~`-masked. Skills: the entry in the client's folder (a link stays the
    /// link path); MCP: `<config>#<key>`. Plugins: the client's recorded path,
    /// unresolved. For skills and plugins the check and hash run on the
    /// canonical directory.
    pub path: String,
    /// Whole-tree hash for skills; `None` for MCP servers.
    pub content_hash: Option<String>,
    /// `"unmanaged"` | `"managed"` | `"disabled"` (a skill or plugin that
    /// Scenery turned off in free mode; a skill's files live in Scenery's
    /// data folder).
    pub state: String,
    /// Plugins only.
    pub enabled: Option<bool>,
    /// Plugins only.
    pub marketplace: Option<String>,
    pub protected: bool,
    pub paid_only: bool,
    pub check: CheckResult,
    /// A skill installed from a linked repo: where it came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<InventorySource>,
    /// A marketplace plugin only: what each AI client got of it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clients: Vec<InventoryClient>,
    /// A marketplace plugin only: what the plugin holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<PluginParts>,
    /// Teams mode only (a full runner whose `state.db` could be read): where
    /// this item stands with the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncView>,
    /// Claude Code plugins only: whether free mode's `scenery local remove`
    /// would act on it (the same read-only checks it makes first: user scope
    /// only, files inside Claude Code's plugin cache, readable config, not a
    /// protected marketplace). Absent on every other item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removable: Option<bool>,
    /// A skill Scenery turned off in free mode only: where its files are
    /// now (`~`-masked, `<data>/disabled/<slug>`). `path` still names the
    /// place it goes back to when turned on, which is empty meanwhile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stored_path: Option<String>,
    /// The id the portal's page for this tool is addressed by (MCP server:
    /// the catalog server id; plugin: its slug). Only a tool installed
    /// through Scenery has one; absent on every other item (skills carry
    /// theirs in `sync.skill_id`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portal_id: Option<String>,
}

/// What one AI client got of a marketplace plugin.
#[derive(Debug, Clone, Serialize)]
pub struct InventoryClient {
    /// `claude-code`, `codex`, ...
    pub client: String,
    /// `installed` | `partial`.
    pub result: String,
    pub enabled: bool,
    /// `~`-masked: where the client reads it (Claude Code's plugin folder, the
    /// client's own folder for a parts client, or the shared skills folder),
    /// `None` when it got no files.
    pub path: Option<String>,
    /// The parts this client did not get.
    pub skipped: Vec<SkippedPart>,
    /// Commands, agents and skills this client was given (parts delivery:
    /// each with what the translation could not carry over).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<PartPlan>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedPart {
    pub kind: PartKind,
    pub name: String,
    pub reason: Option<SkipReason>,
    /// The runner's note for the part, when the plan had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The name the client gets (an MCP server's config key).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The `~`-masked config file, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Where an installed skill came from (free-mode marketplace).
#[derive(Debug, Clone, Serialize)]
pub struct InventorySource {
    /// Always `local_market`.
    pub origin: String,
    /// `owner/repo`.
    pub repo: String,
    pub commit: String,
    pub item_id: String,
    /// The user installed it with the basic check's findings accepted
    /// (`--accept-findings`).
    pub accepted_findings: bool,
    /// Set only while that acceptance still applies: the item's current
    /// `content_hash`, given when the installed tree is unchanged (hidden
    /// files included). Any edit drops it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_content_hash: Option<String>,
}

/// Fill `source` on the shared skills that came from a linked repo.
fn mark_market_sources(
    conn: &Connection,
    home: &Path,
    root: Option<&Path>,
    items: &mut [InventoryItem],
) {
    for m in super::local::market_installs(conn) {
        let view = super::local::settled_view(home, &m);
        let accepted = view.accepted_findings && super::local::tree_is_as_installed(home, root, &m);
        for it in items
            .iter_mut()
            .filter(|i| i.kind == "skill" && i.client == "shared" && i.id == m.inventory_id)
        {
            it.source = Some(InventorySource {
                origin: view.origin.clone(),
                repo: view.repo.clone(),
                commit: view.commit.clone(),
                item_id: view.item_id.clone(),
                accepted_findings: view.accepted_findings,
                accepted_content_hash: if accepted {
                    it.content_hash.clone()
                } else {
                    None
                },
            });
        }
    }
}

/// Collect the inventory. `state_db` is `Some(path)` when `state.db` exists;
/// it is opened read-only, and any open or query failure falls back to an
/// in-memory schema (everything reads as `"unmanaged"`).
pub fn collect(home: &Path, state_db: Option<&Path>, now: OffsetDateTime) -> Result<Inventory> {
    collect_with_sync(home, state_db, now, false)
}

/// [`collect`], and when `with_sync` (a full runner) each item also carries its
/// Teams-mode `sync` state. If `state.db` cannot be read then, no item gets a
/// `sync` and `sync_unavailable` is set: never a state that might be wrong.
pub fn collect_with_sync(
    home: &Path,
    state_db: Option<&Path>,
    now: OffsetDateTime,
    with_sync: bool,
) -> Result<Inventory> {
    let (conn, db_opened) = open_marker_db(state_db)?;
    let mut items = collect_skills(&conn, home);
    if let Some(root) = state_db.and_then(Path::parent) {
        items.extend(collect_disabled(&conn, root, home));
    }
    items.extend(collect_mcp(&conn, home));
    let mut plugins = inventory_plugins::collect(home);
    mark_plugins_turned_off(&conn, &mut plugins);
    items.extend(plugins);
    mark_market_sources(&conn, home, state_db.and_then(Path::parent), &mut items);
    fold_market_plugins(&conn, home, state_db.and_then(Path::parent), &mut items);
    // Teams mode: MCP servers and plugins installed for this device through
    // Scenery are ordinary items (with their own `sync`), not protected
    // entries; a plugin's MCP servers are folded into the plugin.
    if let (true, true, Some(root)) = (with_sync, db_opened, state_db.and_then(Path::parent)) {
        super::inventory_governed_mcp::fold(&conn, home, root, &mut items);
        super::inventory_governed_plugin::fold(&conn, home, &mut items);
    }
    items.sort_by(|a, b| {
        (&a.client, &a.kind, &a.name)
            .cmp(&(&b.client, &b.kind, &b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    // A database that did not open (or whose tables cannot be read right now)
    // is "unavailable": no item gets a state it might not have.
    let mut sync_unavailable = with_sync && !(db_opened && sync_view::tables_readable(&conn));
    if with_sync && !sync_unavailable {
        // One read transaction (one snapshot for every item). Any error drops
        // every item's `sync`: a partial or guessed answer is never shown.
        if let Err(e) = attach_sync(&conn, home, &mut items) {
            debug!(error = %e, "inventory: sync state unreadable");
            items.iter_mut().for_each(|i| i.sync = None);
            sync_unavailable = true;
        }
    }
    Ok(Inventory {
        schema: INVENTORY_SCHEMA,
        runner_version: env!("CARGO_PKG_VERSION").to_string(),
        scanned_at: now.format(&Rfc3339)?,
        items,
        sync_unavailable,
    })
}

/// A plugin installed from a linked repo is one item. Claude Code's own
/// listing of it, and the skills it brought to the shared folder, are dropped
/// from the list and the plugin item (from Scenery's records, never from
/// scanning client folders) is added in their place. Read-only.
fn fold_market_plugins(
    conn: &Connection,
    home: &Path,
    root: Option<&Path>,
    items: &mut Vec<InventoryItem>,
) {
    let installs = super::local::market_plugin_installs(conn);
    let made: HashSet<String> = super::local::market_marketplaces(conn)
        .into_iter()
        .map(|m| m.name)
        .collect();
    let part_skills: HashSet<String> = super::local::market_installs(conn)
        .into_iter()
        .filter(|m| m.provenance.part_of.is_some())
        .map(|m| m.inventory_id)
        .collect();
    // Every folder or file any plugin record owns in a client, `pending` ones
    // included (the Codex command-skill folders in the shared skills folder
    // are what the skill scanner can see). Whether the plugin is on, off or
    // still being installed, none of it is listed on its own.
    let owned: HashSet<PathBuf> = super::local::market_owned_paths(conn, home)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let shared_skills = home.join(".agents").join("skills");
    // Claude Code's own listing of a plugin from a Scenery-made marketplace is
    // dropped whatever state the record is in (a `pending` one too).
    let all_rows = super::local::market_plugin_row_ids(conn);
    let native: HashSet<String> = all_rows
        .iter()
        .filter(|(_, m)| made.contains(m) || installs.iter().any(|p| p.record.marketplace == *m))
        .map(|(id, _)| id.replacen("plugin:shared:", "plugin:claude-code:", 1))
        .collect();
    items.retain(|i| {
        !(i.kind == "plugin" && i.client == "claude-code" && native.contains(&i.id))
            && !(i.kind == "skill" && i.client == "shared" && part_skills.contains(&i.id))
            && !(i.kind == "skill"
                && i.client == "shared"
                && owned.contains(&shared_skills.join(&i.name)))
    });
    for p in installs {
        items.push(plugin_item(conn, home, root, &p));
    }
}

/// The command lines of an MCP entry (command and args, or its URL: one) or
/// of a hook element (each `command` in it, checked on its own).
fn config_command_text(value: &serde_json::Value, is_hook: bool) -> Vec<(String, Vec<String>)> {
    if !is_hook {
        return mcp_discovery::raw_check_input(value)
            .map(|r| (r.command, r.args))
            .into_iter()
            .collect();
    }
    fn walk(v: &serde_json::Value, out: &mut Vec<(String, Vec<String>)>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(c) = m.get("command").and_then(|c| c.as_str()) {
                    out.push((c.to_string(), Vec::new()));
                }
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut cmds = Vec::new();
    walk(value, &mut cmds);
    cmds
}

fn plugin_item(
    conn: &Connection,
    home: &Path,
    root: Option<&Path>,
    p: &super::local::MarketPluginInstall,
) -> InventoryItem {
    let rec = &p.record;
    let on = p.state == "managed";
    let claude_dir = home
        .join(".claude/plugins/marketplaces")
        .join(&rec.marketplace)
        .join("plugins")
        .join(&rec.name);
    let has_claude = rec.clients.iter().any(|c| c.native.is_some());
    let shared = home.join(".agents").join("skills");
    let shown = |path: &Path| mask(&path.to_string_lossy(), home);
    // What is hashed and checked is every place an AI client loads the plugin
    // from: Claude Code's cache tree (native install) and each part skill
    // folder this plugin installed. A skill the user installed alone is not
    // one of them.
    let live = super::local::live_trees(conn, home, root, rec, &p.row_id);
    let mut checks: Vec<CheckResult> = Vec::new();
    let mut tree_list: Vec<&Path> = Vec::new();
    if let Some(c) = &live.cache {
        tree_list.push(c);
    }
    tree_list.extend(live.skills.iter().map(|(_, t)| t.as_path()));
    // The store is in the hash (a change to it counts) but not in the check:
    // its files are the same ones the cache and the translated files came from.
    let mut part_files: Vec<(String, PathBuf)> = Vec::new();
    let mut unread = 0usize;
    for part in &live.parts {
        match (part.state, part.is_dir) {
            (super::local::PartState::Readable, true) => tree_list.push(&part.path),
            (super::local::PartState::Readable, false) => {
                part_files.push((shown(&part.path), part.path.clone()))
            }
            _ => unread += 1,
        }
    }
    for t in tree_list {
        if !t.is_dir() {
            checks.push(not_checked());
            continue;
        }
        let mut c = check_tree_full(t);
        let at = shown(t);
        for f in &mut c.findings {
            f.location = format!("{at}/{}", f.location);
        }
        checks.push(c);
    }
    checks.extend((0..unread).map(|_| not_checked()));
    // The MCP entries and hooks written into client config files: the same
    // rules `check_command` runs on any MCP row, on the entry as it is now.
    // One that is gone or cannot be read safely is not checked.
    for c in &live.config {
        match (&c.value, c.state) {
            (Some(v), super::local::PartState::Readable) => {
                for (command, args) in config_command_text(v, c.is_hook) {
                    checks.push(check_command(&c.label, &command, &args));
                }
            }
            _ => checks.push(not_checked()),
        }
    }
    if !part_files.is_empty() {
        checks.push(scenery_core::basic_check::check_files(&part_files, &[]));
    }
    let check = merge_checks(checks);
    let content_hash = live.hash.clone();
    let unchanged = content_hash.is_some() && content_hash == rec.installed_fingerprint;
    let accepted = rec.provenance.accepted_findings && unchanged;
    let clients = rec
        .clients
        .iter()
        .map(|c| InventoryClient {
            client: serde_json::to_value(c.client)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
            result: c.status.clone(),
            enabled: c.enabled,
            path: if c.client == ClientId::ClaudeCode && c.native.is_some() {
                Some(shown(&claude_dir))
            } else if c.delivery == Delivery::Parts {
                Some(shown(&c.client.config_dir(home)))
            } else if c.client != ClientId::ClaudeCode && !rec.shared_skills.is_empty() {
                Some(shown(&shared))
            } else {
                None
            },
            skipped: c
                .skipped
                .iter()
                .map(|s| SkippedPart {
                    kind: s.kind,
                    name: s.name.clone(),
                    reason: s.reason,
                    note: s.note.clone(),
                    key: s.key.clone(),
                    path: s.path.clone(),
                })
                .collect(),
            delivered: c.delivered.clone(),
        })
        .collect();
    InventoryItem {
        id: p.row_id.clone(),
        kind: "plugin".to_string(),
        client: "shared".to_string(),
        name: rec.name.clone(),
        path: if has_claude {
            shown(&claude_dir)
        } else {
            String::new()
        },
        content_hash: content_hash.clone(),
        state: if on { "managed" } else { "disabled" }.to_string(),
        enabled: Some(on),
        marketplace: Some(rec.marketplace.clone()),
        protected: false,
        paid_only: false,
        check,
        source: Some(InventorySource {
            origin: rec.provenance.origin.clone(),
            repo: rec.provenance.repo.clone(),
            commit: rec.provenance.commit.clone(),
            item_id: rec.provenance.item_id.clone(),
            accepted_findings: rec.provenance.accepted_findings,
            accepted_content_hash: if accepted { content_hash } else { None },
        }),
        clients,
        parts: rec.parts.clone(),
        sync: None,
        removable: None,
        stored_path: None,
        portal_id: None,
    }
}

/// One result for several trees: findings together, the worst severity, and
/// anything that was not fully read keeps it from reading as clean. No trees
/// is "not checked".
fn merge_checks(list: Vec<CheckResult>) -> CheckResult {
    use scenery_core::basic_check::CheckStatus;
    let mut it = list.into_iter();
    let Some(mut out) = it.next() else {
        return not_checked();
    };
    for c in it {
        out.status = match (&out.status, &c.status) {
            (CheckStatus::Findings, _) | (_, CheckStatus::Findings) => CheckStatus::Findings,
            (CheckStatus::Incomplete, _) | (_, CheckStatus::Incomplete) => CheckStatus::Incomplete,
            (CheckStatus::NotChecked, _) | (_, CheckStatus::NotChecked) => CheckStatus::NotChecked,
            _ => CheckStatus::NoKnownIndicators,
        };
        out.worst = out.worst.max(c.worst);
        out.findings.extend(c.findings);
        out.files_checked += c.files_checked;
        out.files_skipped += c.files_skipped;
    }
    out
}

/// Fill `sync` on every item: the key `for_item` reads it by is the item's
/// name and where it lives (the inventory's `~`-masked path, made absolute
/// again for skills and MCP entries, which the runner records unmasked; a
/// Claude Code plugin by its `installed_plugins.json#<key>` entry).
fn attach_sync(conn: &Connection, home: &Path, items: &mut [InventoryItem]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let unmask = |p: &str| match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    };
    // An item that came with its own `sync` (a governed MCP server) keeps it.
    for it in items.iter_mut().filter(|i| i.sync.is_none()) {
        let (slug, path) = match it.kind.as_str() {
            "plugin" => {
                let key = it.id.splitn(3, ':').nth(2).unwrap_or(&it.name).to_string();
                let path = if it.client == "claude-code" {
                    home.join(format!(".claude/plugins/installed_plugins.json#{key}"))
                } else {
                    unmask(&it.path)
                };
                (key, path)
            }
            _ => (it.name.clone(), unmask(&it.path)),
        };
        it.sync = Some(sync_view::for_item(&tx, &it.kind, &slug, &path)?);
    }
    Ok(())
}

/// The connection and whether it is the real `state.db` (`false`: the empty
/// in-memory stand-in).
fn open_marker_db(state_db: Option<&Path>) -> Result<(Connection, bool)> {
    if let Some(path) = state_db {
        let opened = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .and_then(|c| {
            // Fail fast on a locked db instead of rusqlite's 5 s default wait.
            c.busy_timeout(std::time::Duration::from_millis(100))?;
            c.query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|_| c)
        });
        match opened {
            Ok(conn) => return Ok((conn, true)),
            Err(e) => debug!(error = %e, "inventory: state.db unusable, treating all as unmanaged"),
        }
    }
    Ok((scenery_core::state::ephemeral_schema_connection()?, false))
}

/// Skill directories directly under `root`, symlinks followed. Each entry is
/// `(link path, canonical directory, slug)`. Hidden entries, non-directories,
/// dangling links, link loops and directories without a `SKILL.md` entry are
/// skipped (an irregular `SKILL.md` is kept: the caller reads it bounded).
/// Nothing is excluded on the strength of a marker file: ownership is decided
/// by `state.db` alone.
pub(super) fn skill_dirs(root: &Path) -> Vec<(PathBuf, PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let link = entry.path();
        let Some(slug) = link
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if slug.starts_with('.') {
            continue;
        }
        // `canonicalize` fails on a dangling link or a loop.
        let Ok(real) = scenery_core::path_key::canonical(&link) else {
            continue;
        };
        // Any `SKILL.md` entry counts, a FIFO or a link to a device too: such
        // a skill is listed (and read as unreadable), never hidden.
        if !real.is_dir() || std::fs::symlink_metadata(real.join("SKILL.md")).is_err() {
            continue;
        }
        out.push((link, real, slug));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn collect_skills(conn: &Connection, home: &Path) -> Vec<InventoryItem> {
    let markers = discoveries::load_marker_index(conn);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();
    for root in discoveries::extra_roots() {
        if !root.exists() {
            continue;
        }
        let client = skill_client(&root, home);
        for (link, real, slug) in skill_dirs(&root) {
            if !seen.insert(real.clone()) || is_builtin_path_in(conn, &markers, &real) {
                continue;
            }
            let managed = matches!(
                db_ownership_in(conn, &markers, &real),
                DbOwnership::Verified | DbOwnership::EditedOwn | DbOwnership::EditedCatalog
            );
            let content_hash = scenery_core::skill_tree::survey(&real)
                .ok()
                .map(|s| s.tree_hash);
            out.push(InventoryItem {
                id: skill_item_id(&client, &slug),
                kind: "skill".to_string(),
                client: client.clone(),
                name: slug,
                path: mask(&link.to_string_lossy(), home),
                content_hash,
                state: state_name(managed),
                enabled: None,
                marketplace: None,
                protected: false,
                paid_only: false,
                check: skill_check(&real),
                source: None,
                clients: Vec::new(),
                parts: None,
                sync: None,
                removable: None,
                stored_path: None,
                portal_id: None,
            });
        }
    }
    out
}

/// The basic check of a skill tree; a `SKILL.md` that cannot be read as a
/// regular file (a FIFO, a device, oversize) makes it not fully checked.
fn skill_check(real: &Path) -> CheckResult {
    let mut check = check_tree(real);
    let readable = scenery_core::bounded_read::read_regular(
        &real.join("SKILL.md"),
        scenery_core::bounded_read::SKILL_MD_MAX_BYTES,
    )
    .is_ok();
    if !readable {
        check.files_skipped += 1;
        if matches!(check.status, CheckStatus::NoKnownIndicators) {
            check.status = CheckStatus::Incomplete;
        }
    }
    check
}

/// A plugin Scenery turned off (a `local_items` plugin row in state `off`)
/// reads `"disabled"`, unless the user turned it back on by hand (`enabled:
/// true`), which keeps its normal state. A plugin the user disabled
/// themselves keeps its state and shows `enabled: false`. Read-only; a
/// missing table or failed query changes nothing.
fn mark_plugins_turned_off(conn: &Connection, plugins: &mut [InventoryItem]) {
    let off: std::collections::HashSet<String> = conn
        .prepare("SELECT id FROM local_items WHERE kind = 'plugin' AND state = 'off'")
        .and_then(|mut st| {
            st.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .unwrap_or_default();
    for p in plugins
        .iter_mut()
        .filter(|p| off.contains(&p.id) && p.enabled != Some(true))
    {
        p.state = "disabled".to_string();
    }
}

/// Skills turned off in free mode: one item per `local_items` skill row in
/// state `disabled`, checked and hashed on `<data>/disabled/<slug>` (`root`
/// is the directory holding `state.db`). Read-only. A missing table, a
/// failed query or an invalid row (bad id or slug, recorded canonical path
/// not `~/.agents/skills/<slug>`, turned-off tree missing or a symlink)
/// gives no item, never an error.
fn collect_disabled(conn: &Connection, root: &Path, home: &Path) -> Vec<InventoryItem> {
    let rows: Vec<(String, String, Option<String>)> = conn
        .prepare(
            "SELECT id, slug, canonical_path FROM local_items \
             WHERE kind = 'skill' AND state = 'disabled' ORDER BY id",
        )
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    let disabled_root = root.join("disabled");
    if std::fs::symlink_metadata(&disabled_root).map_or(true, |m| !m.file_type().is_dir()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (id, slug, canonical) in rows {
        let valid = scenery_core::safe_path::validate_single_component("skill name", &slug).is_ok()
            && id == format!("skill:shared:{slug}");
        let expected = home.join(".agents").join("skills").join(&slug);
        if !valid || canonical.as_deref().map(Path::new) != Some(expected.as_path()) {
            continue;
        }
        let tree = disabled_root.join(&slug);
        if !std::fs::symlink_metadata(&tree).is_ok_and(|m| m.file_type().is_dir()) {
            continue;
        }
        out.push(InventoryItem {
            id,
            kind: "skill".to_string(),
            client: "shared".to_string(),
            name: slug,
            path: mask(&expected.to_string_lossy(), home),
            content_hash: scenery_core::skill_tree::survey(&tree)
                .ok()
                .map(|s| s.tree_hash),
            state: "disabled".to_string(),
            enabled: None,
            marketplace: None,
            protected: false,
            paid_only: false,
            check: check_tree(&tree),
            source: None,
            clients: Vec::new(),
            parts: None,
            sync: None,
            removable: None,
            stored_path: Some(mask(&tree.to_string_lossy(), home)),
            portal_id: None,
        });
    }
    out
}

fn collect_mcp(conn: &Connection, home: &Path) -> Vec<InventoryItem> {
    let clients = scenery_mcp::setup::detect_ai_clients();
    mcp_discovery::collect_mcp_inventory_in(conn, &clients)
        .into_iter()
        .map(|m| {
            let client = mcp_client_label(&m.detail.client_name);
            let name = m.detail.server_key.clone();
            let check = match &m.check_input {
                Some(raw) => check_command(&name, &raw.command, &raw.args),
                None => not_checked(),
            };
            InventoryItem {
                id: mcp_item_id(&client, &name),
                kind: "mcp".to_string(),
                client,
                name,
                path: mask(&m.source_path, home),
                content_hash: None,
                state: state_name(m.db_managed),
                enabled: None,
                marketplace: None,
                // "Looks like Scenery's own entry": no buttons.
                protected: m.scenery_entry,
                paid_only: true,
                check,
                source: None,
                clients: Vec::new(),
                parts: None,
                sync: None,
                removable: None,
                stored_path: None,
                portal_id: None,
            }
        })
        .collect()
}

/// The inventory id of a skill: `skill:<client>:<slug>`.
pub fn skill_item_id(client: &str, slug: &str) -> String {
    format!("skill:{client}:{slug}")
}

/// The inventory id of an MCP server: `mcp:<client>:<server key>`.
pub fn mcp_item_id(client: &str, name: &str) -> String {
    format!("mcp:{client}:{name}")
}

/// An MCP client's inventory label: its display name, lowercased, spaces as `-`.
pub fn mcp_client_label(client_name: &str) -> String {
    client_name.to_lowercase().replace(' ', "-")
}

fn state_name(managed: bool) -> String {
    if managed { "managed" } else { "unmanaged" }.to_string()
}

fn mask(value: &str, home: &Path) -> String {
    scenery_core::path_mask::mask_user_paths_in(value, Some(home))
}

/// Client label of a skill root: the shared folder, Claude Code, else the
/// dot-directory under home it sits in (`~/.foo/skills` is `foo`).
pub fn skill_client(root: &Path, home: &Path) -> String {
    if paths::agents_skills_dir().as_deref() == Some(root) {
        return "shared".to_string();
    }
    if paths::claude_skills_link_dir().as_deref() == Some(root) {
        return "claude-code".to_string();
    }
    root.strip_prefix(home)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| c.as_os_str().to_str())
        .and_then(|first| first.strip_prefix('.'))
        .filter(|n| !n.is_empty())
        .map(str::to_lowercase)
        .unwrap_or_else(|| "other".to_string())
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "inventory_tests.rs"]
mod inventory_tests;
