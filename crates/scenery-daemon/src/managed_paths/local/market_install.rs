//! Install, update and uninstall one skill from a linked GitHub repo
//! (free mode). The result is exactly what `scenery local manage` leaves
//! behind (see the module docs of [`super`]): a real copy at
//! `~/.agents/skills/<name>` plus the sidecar, a Claude Code symlink, a
//! `local_managed` marker row and a `managed` `local_items` row. The market
//! provenance rides in that row's record ([`MarketProvenance`]); the marker
//! stays `local_managed`, so turn off / on, remove, restore and every
//! paid-path skip already know the skill.
//!
//! # Install
//!
//! lock, recover interrupted work, refuse a name that is taken, check the
//! snapshot (hash, basic check), keep a `removed` row of the same name aside,
//! write a `pending` row that records everything an undo needs (no backups:
//! nothing of the user's is touched), then build the tree in a staging
//! directory beside the canonical path (copy, hash again, sidecar), swap it
//! in under the conversion protocol, commit, write the marker row, link
//! Claude Code, and turn the row `managed`. A crash or failure is undone by
//! the same [`super::recover::rollback_info`] manage uses: it removes the
//! new tree only while it still hashes to what was installed.
//!
//! # Update
//!
//! The current tree is backed up first (journal entry tagged
//! `local_managed`, with `market_item`), the backup is named in the row, then
//! the new tree is swapped in the same way. Edits are therefore never lost.
//!
//! # Uninstall
//!
//! `remove_skill`: a backup of the tree is kept, the row becomes `removed`.

use super::super::conversion::{recover_interrupted, Conversion};
use super::super::links::LinkMode;
use super::super::marker::{
    delete_marker_row, insert_db_marker, marker_provenance, set_marker_provenance,
    write_file_marker_with, ManagedPathMarker, Provenance, HASH_VERSION_TREE, ORIGIN_LOCAL_MANAGED,
};
use super::compare::tree_equal;
use super::fsops::{back_up_local, drop_backup, sync_dir_modes};
use super::lock::try_lock_commands;
use super::manage::{finish_undo, stash_removed_row};
use super::ops::{link_status, recover_ops, LinkStatus, OpHooks};
use super::paths::{
    canonical_path, claude_link_path, exists_no_follow, mask, missing_ancestors, skey, tilde,
};
use super::record::{
    managed_record, market_of, persist, row_id, MarketProvenance, PendingInfo, PendingUpdate,
};
use super::recover::{recover_pending_locked, rollback_info};
use super::{is_local_entry, remove_skill, Hooks, LocalOutcome, Locked, Stage};
use crate::market::{MarketOutcome, MarketResult};
use rusqlite::Connection;
use scenery_core::{
    basic_check::check_tree_full,
    local_state::{self, LocalItem},
    restore_journal::{sha256_hex, RestoreJournal},
    safe_copy::copy_tree,
    safe_path::validate_single_component,
    skill_tree::{survey, survey_full},
    state::AppState,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const BUSY: &str = "Another Scenery command is running; try again in a moment.";
const CHANGED_MSG: &str =
    "The downloaded copy no longer matches the catalog. Refresh the repository.";

/// One skill to install or update from a snapshot.
pub struct MarketInstallRequest<'a> {
    pub item_id: &'a str,
    /// `owner/repo`.
    pub repo: &'a str,
    pub commit: &'a str,
    /// The folder name the skill gets under `~/.agents/skills`.
    pub install_name: &'a str,
    /// The item's folder inside the snapshot.
    pub staged_from: &'a Path,
    /// The tree hash the catalog recorded for it.
    pub expected_hash: &'a str,
    pub accept_findings: bool,
    /// The `market_plugin` row id when the skill is one part of a plugin: no
    /// Claude Code link is made (Claude Code gets the plugin natively), and
    /// the name only has to be free in `~/.agents/skills`.
    pub part_of: Option<&'a str>,
}

/// A skill on this Mac that came from a linked repo.
#[derive(Debug, Clone)]
pub struct MarketInstall {
    /// `skill:shared:<name>`
    pub inventory_id: String,
    pub slug: String,
    /// `managed` or `disabled`.
    pub state: String,
    pub provenance: MarketProvenance,
}

/// Skills from linked repos that are installed (`managed`) or turned off
/// (`disabled`). Read-only; a missing table gives an empty list.
pub fn market_installs(conn: &Connection) -> Vec<MarketInstall> {
    let Ok(rows) = local_state::list(conn) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter(|r| r.kind == "skill" && (r.state == "managed" || r.state == "disabled"))
        .filter_map(|r| {
            let provenance = market_of(&r)?;
            Some(MarketInstall {
                inventory_id: r.id,
                slug: r.slug,
                state: r.state,
                provenance,
            })
        })
        .collect()
}

fn result(id: &str, outcome: MarketOutcome, msg: impl Into<String>) -> MarketResult {
    MarketResult::new(id, outcome, msg)
}

fn installed(
    req: &MarketInstallRequest,
    outcome: MarketOutcome,
    msg: String,
    hash: &str,
) -> MarketResult {
    let mut r = result(req.item_id, outcome, msg);
    r.inventory_id = Some(row_id(req.install_name));
    r.content_hash = Some(hash.to_string());
    r
}

/// Why a step stopped: `Crash` is a test pretending the process died (no undo).
enum Stop {
    Crash,
    Changed,
    Other(String),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        Stop::Other(format!("{e:#}"))
    }
}

fn crash(hooks: &Hooks, st: Stage) -> Result<(), Stop> {
    if (hooks.crash)(st) {
        Err(Stop::Crash)
    } else {
        Ok(())
    }
}

/// Everything the three commands share: the lock, interrupted work finished
/// or undone, and the open state. `Err` is the final result.
pub(super) struct Ready {
    _lock: fs::File,
    pub(super) conn: Connection,
}

impl Ready {
    pub(super) fn locked<'a>(&'a self, state: &'a AppState, home: &'a Path) -> Locked<'a> {
        Locked {
            state,
            home,
            conn: &self.conn,
        }
    }
}

fn ready(state: &AppState, home: &Path, id: &str, slug: &str) -> Result<Ready, Box<MarketResult>> {
    let ready = open_locked(state, home, id, |r| r == row_id(slug))?;
    settle_interrupted_update(home, &ready.conn, slug);
    Ok(ready)
}

/// Take the command lock, finish or undo interrupted work and open the
/// state. An earlier attempt that cannot be finished and is `mine` (a row id)
/// stops the command.
pub(super) fn open_locked(
    state: &AppState,
    home: &Path,
    id: &str,
    mine: impl Fn(&str) -> bool,
) -> Result<Ready, Box<MarketResult>> {
    let fail = |m: String| result(id, MarketOutcome::Failed, m);
    let lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => return Err(Box::new(fail(BUSY.into()))),
        Err(e) => {
            return Err(Box::new(fail(format!(
                "Could not take the Scenery lock: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ))))
        }
    };
    recover_interrupted(state);
    let conn = Connection::open(&state.db_path).map_err(|e| {
        Box::new(fail(format!(
            "Could not open Scenery's state: {}. Nothing was changed.",
            mask(home, &e.to_string())
        )))
    })?;
    let root = state.root_dir.as_std_path();
    let earlier = recover_pending_locked(root, home, &conn)
        .into_iter()
        .chain(recover_ops(state, home, &conn, &OpHooks::real()));
    for r in earlier {
        if mine(&r.id) && r.result == LocalOutcome::Failed {
            return Err(Box::new(fail(format!(
                "An earlier interrupted attempt on this skill could not be finished: {} Nothing new was changed.",
                r.message
            ))));
        }
    }
    Ok(Ready { _lock: lock, conn })
}

/// An update that died after the swap leaves a `managed` row that names the
/// version it was moving to (`updating_to`). Once the conversion was
/// recovered, the tree is either the new version (the row catches up) or the
/// old one (the mark is dropped). Best effort; a failure leaves the row as it
/// is for the next command.
fn settle_interrupted_update(home: &Path, conn: &Connection, slug: &str) {
    let Ok(Some(row)) = local_state::get(conn, &row_id(slug)) else {
        return;
    };
    let Some(prov) = market_of(&row).filter(|m| m.updating_to.is_some()) else {
        return;
    };
    if row.state != "managed" {
        return;
    }
    let Some(target) = prov.updating_to.clone() else {
        return;
    };
    let canonical = canonical_path(home, slug);
    let landed = survey_full(&canonical).is_ok_and(|sv| sv.tree_hash == target.content_hash);
    let settled = MarketProvenance {
        commit: if landed {
            target.commit
        } else {
            prov.commit.clone()
        },
        content_hash: if landed {
            target.content_hash.clone()
        } else {
            prov.content_hash.clone()
        },
        updating_to: None,
        ..prov
    };
    let mut record: PendingInfo = row
        .prev_value
        .as_deref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    record.market = Some(settled.clone());
    let Ok(json) = serde_json::to_string(&record) else {
        return;
    };
    if landed {
        let sha = fs::read(canonical.join("SKILL.md")).map(|b| sha256_hex(&b));
        let now = scenery_core::timefmt::now_rfc3339();
        match sha {
            Ok(sha) if write_marker_row(conn, slug, &canonical, &sha, &now).is_ok() => {}
            _ => return,
        }
    }
    let _ = local_state::upsert(
        conn,
        &LocalItem {
            prev_value: Some(json),
            changed_at: scenery_core::timefmt::now_rfc3339(),
            ..row
        },
    );
}

/// What is on this Mac for `m`, read-only: when an update died after its swap
/// and the tree already is the new version, the row's own record still names
/// the old one until a writing command settles it. Reads nothing but the
/// tree, so `market list` and the inventory tell the truth.
pub fn settled_view(home: &Path, m: &MarketInstall) -> MarketProvenance {
    let prov = m.provenance.clone();
    let Some(target) = prov.updating_to.clone() else {
        return prov;
    };
    if m.state != "managed" {
        return prov;
    }
    let landed = survey_full(&canonical_path(home, &m.slug))
        .is_ok_and(|sv| sv.tree_hash == target.content_hash);
    if !landed {
        return MarketProvenance {
            updating_to: None,
            ..prov
        };
    }
    MarketProvenance {
        commit: target.commit,
        content_hash: target.content_hash,
        updating_to: None,
        ..prov
    }
}

/// Does the tree of `m` (in `~/.agents/skills`, or `<root>/disabled` when it
/// is turned off) still equal what was installed, hidden files included?
/// Read-only.
pub fn tree_is_as_installed(home: &Path, root: Option<&Path>, m: &MarketInstall) -> bool {
    let dir = if m.state == "disabled" {
        match root {
            Some(r) => r.join("disabled").join(&m.slug),
            None => return false,
        }
    } else {
        canonical_path(home, &m.slug)
    };
    survey_full(&dir).is_ok_and(|sv| sv.tree_hash == settled_view(home, m).content_hash)
}

/// Phase 1's skill folder-name rule (also used for plugin command skills).
pub fn valid_name(name: &str) -> bool {
    validate_single_component("skill name", name).is_ok() && !name.starts_with('.')
}

/// Hash the snapshot folder, and run the basic check on it. `Err` is the
/// final result (`Changed` or `HasFindings`).
fn check_snapshot(
    home: &Path,
    req: &MarketInstallRequest,
) -> Result<Vec<scenery_core::basic_check::Finding>, Box<MarketResult>> {
    match survey_full(req.staged_from) {
        Ok(sv) if sv.tree_hash == req.expected_hash => {}
        Ok(_) => {
            return Err(Box::new(result(
                req.item_id,
                MarketOutcome::Changed,
                CHANGED_MSG,
            )))
        }
        Err(e) => {
            return Err(Box::new(result(
                req.item_id,
                MarketOutcome::Failed,
                format!(
                    "Could not read the downloaded copy: {}. Nothing was changed.",
                    mask(home, &format!("{e:#}"))
                ),
            )))
        }
    }
    if !req.staged_from.join("SKILL.md").is_file() {
        return Err(Box::new(result(
            req.item_id,
            MarketOutcome::NotSupported,
            "This folder has no SKILL.md.",
        )));
    }
    let findings = check_tree_full(req.staged_from).findings;
    if !findings.is_empty() && !req.accept_findings {
        let mut r = result(
            req.item_id,
            MarketOutcome::HasFindings,
            "The basic check found things you should look at first. Nothing was installed.",
        );
        r.findings = findings;
        return Err(Box::new(r));
    }
    Ok(findings)
}

/// Install `req` as a managed skill. See the module docs.
pub fn install_market_skill(
    state: &AppState,
    home: &Path,
    req: &MarketInstallRequest,
) -> MarketResult {
    install_with(state, home, req, &Hooks::real())
}

pub(super) fn install_with(
    state: &AppState,
    home: &Path,
    req: &MarketInstallRequest,
    hooks: &Hooks,
) -> MarketResult {
    let slug = req.install_name;
    if !valid_name(slug) {
        return result(
            req.item_id,
            MarketOutcome::NotSupported,
            "This skill's folder name cannot be used as an install name.",
        );
    }
    let ready = match ready(state, home, req.item_id, slug) {
        Ok(r) => r,
        Err(r) => return *r,
    };
    install_locked_with(&ready.locked(state, home), req, hooks)
}

/// [`install_market_skill`] for a caller that already holds the command lock
/// and has recovered interrupted work (a whole-plugin install).
pub(super) fn install_locked(ctx: &Locked, req: &MarketInstallRequest) -> MarketResult {
    install_locked_with(ctx, req, &Hooks::real())
}

fn install_locked_with(ctx: &Locked, req: &MarketInstallRequest, hooks: &Hooks) -> MarketResult {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let slug = req.install_name;
    if !valid_name(slug) {
        return result(
            req.item_id,
            MarketOutcome::NotSupported,
            "This skill's folder name cannot be used as an install name.",
        );
    }
    let part = req.part_of.is_some();
    let canonical = canonical_path(home, slug);
    let claude_link = claude_link_path(home, slug);

    // The name must be free everywhere Scenery would write, and a folder a
    // plugin owns (even one it holds turned off) is not free.
    if !part {
        if let Some(plugin) = super::ops::owning_plugin(conn, home, slug) {
            return result(
                req.item_id,
                MarketOutcome::NameTaken,
                format!(
                    "The name {slug} is in use by the {plugin} plugin. Scenery left it alone and installed nothing."
                ),
            );
        }
    }
    match local_state::get(conn, &row_id(slug)) {
        Ok(Some(row)) if row.state != "removed" => {
            if market_of(&row).is_some_and(|m| m.item_id == req.item_id) {
                return result(req.item_id, MarketOutcome::UpToDate, "Already installed.");
            }
            return name_taken(req.item_id, slug);
        }
        Ok(_) => {}
        Err(e) => {
            return result(
                req.item_id,
                MarketOutcome::Failed,
                format!(
                    "The saved record for this skill is not usable ({}), so nothing was changed.",
                    mask(home, &format!("{e:#}"))
                ),
            )
        }
    }
    if exists_no_follow(&canonical) || (!part && exists_no_follow(&claude_link)) {
        return name_taken(req.item_id, slug);
    }
    let findings = match check_snapshot(home, req) {
        Ok(f) => f,
        Err(r) => return *r,
    };
    // A plugin's skill is not linked into Claude Code (it gets the plugin
    // natively), so nothing there can be in the way.
    let link = if part {
        LinkStatus::Covered
    } else {
        link_status(&canonical, &claude_link)
    };
    if !matches!(link, LinkStatus::Free | LinkStatus::Covered) {
        return name_taken(req.item_id, slug);
    }

    if let Err(e) = stash_removed_row(conn, slug) {
        return result(
            req.item_id,
            MarketOutcome::Failed,
            format!(
                "Could not keep the record of the removed {slug}: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ),
        );
    }

    let now = scenery_core::timefmt::now_rfc3339();
    let prov = MarketProvenance {
        origin: "local_market".into(),
        item_id: req.item_id.to_string(),
        repo: req.repo.to_string(),
        commit: req.commit.to_string(),
        content_hash: req.expected_hash.to_string(),
        accepted_findings: !findings.is_empty(),
        installed_at: now.clone(),
        update_backups: Vec::new(),
        edited_backups: Vec::new(),
        updating_to: None,
        part_of: req.part_of.map(str::to_string),
    };
    let mut info = PendingInfo {
        canonical_touched: true,
        market: Some(prov.clone()),
        ..Default::default()
    };
    let mut dirs: Vec<PathBuf> = canonical
        .parent()
        .map(missing_ancestors)
        .unwrap_or_default();
    if link == LinkStatus::Free {
        for d in claude_link
            .parent()
            .map(missing_ancestors)
            .unwrap_or_default()
        {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    info.created_dirs = dirs.iter().map(|d| skey(d)).collect();
    if let Err(e) = persist(conn, slug, &canonical, &[], &info) {
        return result(
            req.item_id,
            MarketOutcome::Failed,
            format!(
                "Could not record the install: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ),
        );
    }

    let run = build_and_link(state, home, req, hooks, conn, &mut info, &prov, link, &now);
    match run {
        Ok(()) => {
            let msg = if part {
                format!(
                    "Installed {slug} from {} at {}.",
                    req.repo,
                    tilde(home, &canonical)
                )
            } else {
                format!(
                    "Installed {slug} from {}. Claude Code links to {}; Cursor, Codex and Gemini CLI read it there.",
                    req.repo,
                    tilde(home, &canonical)
                )
            };
            let mut r = installed(req, MarketOutcome::Installed, msg, req.expected_hash);
            r.findings = findings;
            r
        }
        Err(Stop::Crash) => result(req.item_id, MarketOutcome::Failed, "simulated crash"),
        Err(stop) => {
            let rb = rollback_info(
                state.root_dir.as_std_path(),
                &info,
                slug,
                &canonical,
                &claude_link,
                conn,
                home,
            );
            let undone = finish_undo(rb, "the restore-backups folder");
            match stop {
                Stop::Changed => result(
                    req.item_id,
                    MarketOutcome::Changed,
                    format!("{CHANGED_MSG} {undone}"),
                ),
                Stop::Other(why) => result(
                    req.item_id,
                    MarketOutcome::Failed,
                    format!("Could not install {slug}: {}. {undone}", mask(home, &why)),
                ),
                Stop::Crash => unreachable!(),
            }
        }
    }
}

fn name_taken(id: &str, slug: &str) -> MarketResult {
    result(
        id,
        MarketOutcome::NameTaken,
        format!("A skill named {slug} already exists on this Mac. Scenery left it alone and installed nothing."),
    )
}

/// Build the tree in a staging directory (copy, hash again, sidecar), swap
/// it in, commit, write the marker row, link Claude Code, turn the row
/// `managed`.
#[allow(clippy::too_many_arguments)]
fn build_and_link(
    state: &AppState,
    home: &Path,
    req: &MarketInstallRequest,
    hooks: &Hooks,
    conn: &Connection,
    info: &mut PendingInfo,
    prov: &MarketProvenance,
    link: LinkStatus,
    now: &str,
) -> Result<(), Stop> {
    let slug = req.install_name;
    let canonical = canonical_path(home, slug);
    let claude_link = claude_link_path(home, slug);
    crash(hooks, Stage::AfterPendingRow)?;

    if let Some(parent) = canonical.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| anyhow::anyhow!("creating ~/.agents/skills: {e}"))?;
    }
    let sha = swap_in(state, req, hooks, &canonical, prov, now, false)?;

    // The marker row, after the commit.
    write_marker_row(conn, slug, &canonical, &sha, now)?;
    crash(hooks, Stage::AfterMarkerRow)?;

    if link == LinkStatus::Free {
        if exists_no_follow(&claude_link) {
            return Err(Stop::Other(format!(
                "something appeared at {} while installing",
                tilde(home, &claude_link)
            )));
        }
        if let Some(parent) = claude_link.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| anyhow::anyhow!("creating ~/.claude/skills: {e}"))?;
        }
        info.link_created = true;
        persist(conn, slug, &canonical, &[], info)?;
        crash(hooks, Stage::AfterLinkRecorded)?;
        match (hooks.link)(&canonical, &claude_link) {
            Ok(LinkMode::Symlink) => {}
            other => {
                let _ = super::fsops::remove_any(&claude_link);
                info.link_created = false;
                return Err(match other {
                    Err(e) => e.into(),
                    _ => Stop::Other(
                        "a symlink for Claude Code could not be made on this system".into(),
                    ),
                });
            }
        }
    }
    crash(hooks, Stage::AfterLink)?;

    let record = managed_record(Default::default(), Default::default());
    let record = PendingInfo {
        market: Some(prov.clone()),
        // Restore removes these again when they are empty.
        created_dirs: info.created_dirs.clone(),
        ..record
    };
    local_state::upsert(
        conn,
        &LocalItem {
            id: row_id(slug),
            kind: "skill".into(),
            slug: slug.to_string(),
            state: "managed".into(),
            canonical_path: Some(skey(&canonical)),
            original_paths: Vec::new(),
            prev_value: Some(
                serde_json::to_string(&record)
                    .map_err(|e| anyhow::anyhow!("encoding the managed record: {e}"))?,
            ),
            changed_at: now.to_string(),
        },
    )?;
    crash(hooks, Stage::AfterManaged)?;
    Ok(())
}

/// Copy the snapshot into a staging directory beside `canonical`, check it,
/// write the sidecar, swap it in and commit. For an update (`replace`) the
/// tree being replaced was backed up by the caller. Returns the SKILL.md
/// hash for the marker row.
fn swap_in(
    state: &AppState,
    req: &MarketInstallRequest,
    hooks: &Hooks,
    canonical: &Path,
    prov: &MarketProvenance,
    now: &str,
    replace: bool,
) -> Result<String, Stop> {
    let slug = req.install_name;
    let mut conv = Conversion::begin_with(state.root_dir.as_std_path(), slug, canonical, true)
        .map_err(|e| anyhow::anyhow!("could not start the conversion: {e:#}"))?;
    let built = (|| -> Result<Option<String>, Stop> {
        let stats = copy_tree(req.staged_from, conv.staging())
            .map_err(|e| anyhow::anyhow!("could not copy the skill: {e:#}"))?;
        if !stats.skipped_special.is_empty() {
            return Err(Stop::Other(
                "the skill contains a special file (pipe, socket or device) that cannot be copied"
                    .into(),
            ));
        }
        let sv = survey_full(conv.staging()).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        if sv.tree_hash != req.expected_hash {
            return Ok(None);
        }
        // The marker keeps the hash every other free-mode path compares.
        let marker_hash = survey(conv.staging()).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let sha = sha256_hex(
            &fs::read(conv.staging().join("SKILL.md"))
                .map_err(|e| anyhow::anyhow!("could not read SKILL.md: {e}"))?,
        );
        let marker = Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
            tree_hash: Some(marker_hash.tree_hash),
            hash_version: Some(HASH_VERSION_TREE),
            ..Default::default()
        };
        write_file_marker_with(conv.staging(), None, &sha, now, &marker)
            .map_err(|e| anyhow::anyhow!("could not write the marker file: {e:#}"))?;
        sync_dir_modes(req.staged_from, conv.staging());
        Ok(Some(sha))
    })();
    let sha = match built {
        Ok(Some(sha)) => sha,
        Ok(None) => {
            conv.rollback();
            return Err(Stop::Changed);
        }
        Err(e) => {
            conv.rollback();
            return Err(e);
        }
    };
    if let Err(e) = (hooks.before_swap)() {
        conv.rollback();
        return Err(e.into());
    }
    if let Err(e) = conv.swap_prebacked() {
        conv.rollback();
        return Err(e.into());
    }
    if crash(hooks, Stage::AfterSwap).is_err() {
        return Err(Stop::Crash); // `conv` is dropped: the intent stays
    }
    if replace {
        // What the swap moved out is deleted by `finish`; it must still be
        // what was backed up.
        let backed_up = prov
            .update_backups
            .last()
            .map(Path::new)
            .is_some_and(|b| tree_equal(conv.old(), b, None, true));
        if !backed_up {
            conv.rollback();
            return Err(Stop::Changed);
        }
    }
    if let Err(e) = (hooks.before_commit)().and_then(|()| conv.commit_checked()) {
        conv.rollback();
        return Err(e.into());
    }
    crash(hooks, Stage::AfterCommitRecorded)?;
    conv.finish();
    crash(hooks, Stage::AfterCommit)?;
    Ok(sha)
}

fn write_marker_row(
    conn: &Connection,
    slug: &str,
    canonical: &Path,
    skill_sha: &str,
    now: &str,
) -> Result<(), Stop> {
    let key = skey(canonical);
    // Free mode's own hash of the tree (what the marker row has always held).
    let tree_hash = survey(canonical)
        .map_err(|e| anyhow::anyhow!("could not hash the installed copy: {e:#}"))?
        .tree_hash;
    // A leftover row (or the one of the tree an update replaced): replace it.
    delete_marker_row(conn, &key)?;
    insert_db_marker(
        conn,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: slug.to_string(),
            installation_id: None,
            source_sha256: skill_sha.to_string(),
            migrated_at: now.to_string(),
        },
    )?;
    set_marker_provenance(
        conn,
        &key,
        &Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
            tree_hash: Some(tree_hash),
            hash_version: Some(HASH_VERSION_TREE),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// Update an installed skill to `req`'s snapshot. See the module docs.
pub fn update_market_skill(
    state: &AppState,
    home: &Path,
    req: &MarketInstallRequest,
) -> MarketResult {
    update_with(state, home, req, &Hooks::real())
}

pub(super) fn update_with(
    state: &AppState,
    home: &Path,
    req: &MarketInstallRequest,
    hooks: &Hooks,
) -> MarketResult {
    let slug = req.install_name;
    let id = req.item_id;
    if !valid_name(slug) {
        return result(
            id,
            MarketOutcome::NotFound,
            "Not installed; nothing was changed.",
        );
    }
    let ready = match ready(state, home, id, slug) {
        Ok(r) => r,
        Err(r) => return *r,
    };
    let ctx = ready.locked(state, home);
    // A skill that came with a plugin is updated with the plugin, never alone.
    if let Ok(Some(row)) = local_state::get(ctx.conn, &row_id(slug)) {
        if let Some(plugin) = market_of(&row)
            .filter(|m| m.item_id == id)
            .and_then(|m| m.part_of)
        {
            let mut r = result(
                id,
                MarketOutcome::NotSupported,
                super::ops::part_message(&plugin),
            );
            r.inventory_id = Some(row_id(slug));
            return r;
        }
    }
    update_locked_with(&ctx, req, hooks)
}

/// [`update_market_skill`] for a caller that already holds the command lock
/// and has recovered interrupted work (a whole-plugin update).
pub(super) fn update_locked(ctx: &Locked, req: &MarketInstallRequest) -> MarketResult {
    update_locked_with(ctx, req, &Hooks::real())
}

fn update_locked_with(ctx: &Locked, req: &MarketInstallRequest, hooks: &Hooks) -> MarketResult {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let slug = req.install_name;
    let id = req.item_id;
    let not_installed = || {
        result(
            id,
            MarketOutcome::NotFound,
            "This skill is not installed from here; nothing was changed.",
        )
    };
    let Ok(Some(row)) = local_state::get(conn, &row_id(slug)) else {
        return not_installed();
    };
    let Some(prov) = market_of(&row).filter(|m| m.item_id == id) else {
        return not_installed();
    };
    if row.state == "disabled" {
        return result(
            id,
            MarketOutcome::NotSupported,
            "Turn it on first, then update.",
        );
    }
    if row.state != "managed" {
        return not_installed();
    }
    if prov.content_hash == req.expected_hash {
        return installed(
            req,
            MarketOutcome::UpToDate,
            "Already up to date.".into(),
            &prov.content_hash,
        );
    }
    let findings = match check_snapshot(home, req) {
        Ok(f) => f,
        Err(r) => return *r,
    };

    let canonical = canonical_path(home, slug);
    let ours =
        marker_provenance(conn, &skey(&canonical)).origin.as_deref() == Some(ORIGIN_LOCAL_MANAGED);
    let real_dir = fs::symlink_metadata(&canonical).is_ok_and(|m| m.file_type().is_dir());
    if !ours || !real_dir {
        return result(
            id,
            MarketOutcome::Failed,
            format!(
                "{} is not recorded as Scenery's copy; nothing was changed.",
                tilde(home, &canonical)
            ),
        );
    }
    let edited = survey_full(&canonical)
        .map(|sv| sv.tree_hash != prov.content_hash)
        .unwrap_or(true);

    // Back the current tree up before anything changes, and name the backup.
    let journal = RestoreJournal::for_state(state);
    let backup = match back_up_local(&journal, slug, &canonical) {
        Ok(b) => b.into_std_path_buf(),
        Err(e) => {
            return result(
                id,
                MarketOutcome::Failed,
                format!(
                    "Could not back up {}: {}. Nothing was changed.",
                    tilde(home, &canonical),
                    mask(home, &format!("{e:#}"))
                ),
            )
        }
    };
    sync_dir_modes(&canonical, &backup);
    let key = backup.to_string_lossy().to_string();
    let _ = journal.update_where(|e| {
        if !(is_local_entry(e) && e.backup_path.as_deref() == Some(key.as_str())) {
            return false;
        }
        if let Some(obj) = e.detail.as_object_mut() {
            obj.insert("market_item".into(), serde_json::Value::String(id.into()));
        }
        true
    });
    if !tree_equal(&canonical, &backup, None, true) {
        let _ = drop_backup(&journal, &backup);
        return result(
            id,
            MarketOutcome::Changed,
            format!(
                "{} changed while it was being backed up, so nothing was updated. Try again.",
                tilde(home, &canonical)
            ),
        );
    }

    let now = scenery_core::timefmt::now_rfc3339();
    let new_prov = MarketProvenance {
        commit: req.commit.to_string(),
        content_hash: req.expected_hash.to_string(),
        accepted_findings: !findings.is_empty(),
        installed_at: now.clone(),
        update_backups: prov
            .update_backups
            .iter()
            .cloned()
            .chain([key.clone()])
            .collect(),
        // A backup that holds the user's edits is theirs to keep.
        edited_backups: prov
            .edited_backups
            .iter()
            .cloned()
            .chain(edited.then(|| key.clone()))
            .collect(),
        ..prov.clone()
    };
    // The backup is named before the tree is replaced.
    let write_row = |p: &MarketProvenance| -> anyhow::Result<()> {
        let mut record: PendingInfo = row
            .prev_value
            .as_deref()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default();
        record.market = Some(p.clone());
        local_state::upsert(
            conn,
            &LocalItem {
                prev_value: Some(serde_json::to_string(&record)?),
                changed_at: scenery_core::timefmt::now_rfc3339(),
                ..row.clone()
            },
        )
    };
    let named = MarketProvenance {
        commit: prov.commit.clone(),
        content_hash: prov.content_hash.clone(),
        update_backups: new_prov.update_backups.clone(),
        edited_backups: new_prov.edited_backups.clone(),
        updating_to: Some(PendingUpdate {
            commit: req.commit.to_string(),
            content_hash: req.expected_hash.to_string(),
        }),
        ..prov.clone()
    };
    if let Err(e) = write_row(&named) {
        return result(
            id,
            MarketOutcome::Failed,
            format!(
                "Could not record the update: {}. Nothing was changed; a backup is at {}.",
                mask(home, &format!("{e:#}")),
                tilde(home, &backup)
            ),
        );
    }

    let swapped = swap_in(state, req, hooks, &canonical, &new_prov, &now, true).and_then(|sha| {
        write_marker_row(conn, slug, &canonical, &sha, &now)?;
        write_row(&new_prov)?;
        Ok(())
    });
    match swapped {
        Ok(()) => {
            let tail = if edited {
                format!(" Your edits are kept in {}.", tilde(home, &backup))
            } else {
                String::new()
            };
            installed(
                req,
                MarketOutcome::Updated,
                format!("Updated {slug}.{tail}"),
                &new_prov.content_hash,
            )
        }
        Err(Stop::Crash) => result(id, MarketOutcome::Failed, "simulated crash"),
        Err(Stop::Changed) => result(
            id,
            MarketOutcome::Changed,
            format!(
                "{CHANGED_MSG} Nothing was updated; a backup of the current copy is at {}.",
                tilde(home, &backup)
            ),
        ),
        Err(Stop::Other(why)) => result(
            id,
            MarketOutcome::Failed,
            format!(
                "Could not update {slug}: {}. A backup of the current copy is at {}.",
                mask(home, &why),
                tilde(home, &backup)
            ),
        ),
    }
}

/// Uninstall the skill installed from `item_id`: its tree is backed up and
/// removed, the row becomes `removed` (restore can put it back). A skill the
/// user made or installed another way is never touched.
pub fn uninstall_market_skill(state: &AppState, home: &Path, item_id: &str) -> MarketResult {
    let not_found = || {
        result(
            item_id,
            MarketOutcome::NotFound,
            "Not installed from a linked repository; nothing was changed.",
        )
    };
    let Ok(conn) = Connection::open(&state.db_path) else {
        return not_found();
    };
    let found = market_installs(&conn)
        .into_iter()
        .find(|m| m.provenance.item_id == item_id);
    drop(conn);
    let Some(found) = found else {
        return not_found();
    };
    if let Some(plugin) = &found.provenance.part_of {
        let mut r = result(
            item_id,
            MarketOutcome::NotSupported,
            super::ops::part_message(plugin),
        );
        r.inventory_id = Some(found.inventory_id);
        return r;
    }
    let r = remove_skill(state, home, &found.inventory_id);
    let mut out = result(
        item_id,
        match r.result {
            LocalOutcome::Removed => MarketOutcome::Uninstalled,
            LocalOutcome::Changed => MarketOutcome::Changed,
            LocalOutcome::NotFound => MarketOutcome::NotFound,
            _ => MarketOutcome::Failed,
        },
        if r.result == LocalOutcome::Removed {
            format!("Uninstalled {}. {}", found.slug, r.message)
        } else {
            r.message
        },
    );
    out.inventory_id = Some(found.inventory_id);
    out
}

/// Uninstall one skill that belongs to a whole-plugin install, for the caller
/// that holds the command lock. A tree that still is what was installed (and
/// whose earlier updates held no edit of the user's) leaves nothing behind:
/// no row, no backup. A skill the user edited is kept as `removed`, with its
/// backup, for restore to put back.
pub(super) fn uninstall_locked(ctx: &Locked, item_slug: &str) -> MarketResult {
    let id = row_id(item_slug);
    let not_found = |why: &str| result(&id, MarketOutcome::NotFound, why);
    let Ok(Some(row)) = local_state::get(ctx.conn, &id) else {
        return not_found("Not installed; nothing was changed.");
    };
    let Some(prov) = market_of(&row).filter(|p| p.part_of.is_some()) else {
        return not_found("This skill does not belong to a plugin; nothing was changed.");
    };
    let root = ctx.state.root_dir.as_std_path();
    let tree = if row.state == "disabled" {
        root.join("disabled").join(item_slug)
    } else {
        canonical_path(ctx.home, item_slug)
    };
    // A folder the user deleted by hand counts as already removed.
    let missing =
        fs::symlink_metadata(&tree).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let unedited = if missing {
        prov.edited_backups.is_empty()
    } else {
        survey_full(&tree).is_ok_and(|sv| sv.tree_hash == prov.content_hash)
            && prov.edited_backups.is_empty()
    };
    let r = super::ops::run_command_locked(
        ctx,
        &id,
        if missing {
            super::remove::remove_missing
        } else {
            super::remove::remove
        },
    );
    let mut out = result(
        &prov.item_id,
        match r.result {
            LocalOutcome::Removed => MarketOutcome::Uninstalled,
            LocalOutcome::Changed => MarketOutcome::Changed,
            LocalOutcome::NotFound => MarketOutcome::NotFound,
            _ => MarketOutcome::Failed,
        },
        r.message.clone(),
    );
    out.inventory_id = Some(id.clone());
    if r.result == LocalOutcome::Removed && unedited {
        forget_removed_part(ctx, &id, &prov);
    }
    out
}

/// Is the folder of the market skill `slug` gone from where its row says it
/// lives (`~/.agents/skills/<slug>` when on, Scenery's turned-off folder when
/// off)? False when there is no such skill.
pub(super) fn tree_missing(ctx: &Locked, slug: &str) -> bool {
    let Ok(Some(row)) = local_state::get(ctx.conn, &row_id(slug)) else {
        return false;
    };
    let tree = match row.state.as_str() {
        "managed" => canonical_path(ctx.home, slug),
        "disabled" => ctx.state.root_dir.as_std_path().join("disabled").join(slug),
        _ => return false,
    };
    fs::symlink_metadata(&tree).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Drop the backups and the `removed` row of a part skill that was removed
/// while it still was what was installed. Anything that cannot be shown
/// redundant is kept (the row stays `removed`, restorable).
fn forget_removed_part(ctx: &Locked, id: &str, prov: &MarketProvenance) {
    let Ok(Some(row)) = local_state::get(ctx.conn, id) else {
        return;
    };
    let mut backups: Vec<String> = prov.update_backups.clone();
    if let Some(b) =
        super::ops::parse_record(row.prev_value.as_deref()).and_then(|r| r.removed_backup)
    {
        backups.push(b);
    }
    let journal = RestoreJournal::for_state(ctx.state);
    for b in &backups {
        if drop_backup(&journal, Path::new(b)).is_err() {
            return;
        }
    }
    let _ = local_state::delete(ctx.conn, id);
}

/// The folders the install of skill `slug` made (outermost first), read from
/// its row. Empty when there is no such row.
pub(super) fn part_created_dirs(conn: &Connection, slug: &str) -> Vec<String> {
    local_state::get(conn, &row_id(slug))
        .ok()
        .flatten()
        .and_then(|r| super::record::info_of(&r))
        .map(|i| i.created_dirs)
        .unwrap_or_default()
}

/// Remove each folder that is empty, innermost first. Never anything else.
pub(super) fn remove_dirs_if_empty(dirs: &[String]) {
    let mut dirs: Vec<&String> = dirs.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    dirs.dedup();
    for d in dirs {
        let _ = fs::remove_dir(d);
    }
}
