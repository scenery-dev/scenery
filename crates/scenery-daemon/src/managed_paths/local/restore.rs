//! Restore original setup (free mode): put back everything free mode changed.
//!
//! Acts only from `local_items` rows, never from journal entries alone, and
//! re-validates every path a row names (rule D) before touching anything.
//! Takes the command lock and first finishes or undoes whatever a crash left
//! half done (`recover_interrupted`, `recover_pending`, `recover_ops`).
//!
//! # A `managed` or `disabled` skill
//!
//! The current tree (`~/.agents/skills/<slug>`, or `<data>/disabled/<slug>`)
//! is the source: the user's edits since managing are kept, and the backups
//! are only the fallback when the current tree is gone.
//!
//! 1. remove Scenery's Claude Code link (only a symlink to the canonical path);
//! 2. remove Scenery's sidecar from the tree;
//! 3. copy the tree to every free original path but one (built in
//!    `<data>/restore-staging`, verified, then moved in under an exclusive
//!    claim of the destination);
//! 4. if an original path now holds something else, it is left as it is and
//!    one copy goes to `~/Scenery-restored/<slug>[-N]` (unless an identical
//!    copy is already there, from a run that was cut short);
//! 5. move the tree to the remaining free original path (or, with none free,
//!    to `~/Scenery-restored`); a tree already at an original path (managed
//!    in place) stays;
//! 6. delete the marker row (only a `local_managed` one), then the row.
//!
//! A skill handed over to sync (state `synced`) is restored like a `managed`
//! one, with free mode's semantics: its current content goes back to its
//! original paths. Its sidecar and marker row are the `auto_managed` ones
//! hand-over wrote. Once it is back, the paid side's copy goes with the row
//! (`installed_skills` / `skill_versions` / `skill_local_state` rows, name
//! mappings, `<data>/skills/<id>`, the hand-over key and kept sources); a
//! failure there fails the item and keeps the row, so a re-run finishes it.
//!
//! Every step is idempotent and decided from the disk, so a run cut short at
//! any point is finished by the next one: an original that already holds the
//! tree counts as done, a tree that is gone was moved by the earlier run.
//!
//! A user's own `.scenery-managed.json` that manage replaced with Scenery's
//! is put back: every copy placed at (or kept for) an original path gets
//! that path's own sidecar from its manage backup, inside the copy before it
//! is moved into place.
//!
//! # A `removed` skill
//!
//! The backup of the removed tree (`removed_backup`) is copied to every free
//! original path, with the same handling of taken paths; the backup itself
//! is never touched.
//!
//! A removed skill whose name was managed again keeps its record under a row
//! of its own (kind [`REMOVED_STASH_KIND`], see `manage.rs`). Those rows are
//! restored after the live rows of their name, the same way: back at each of
//! their own original paths that is free, otherwise one copy under
//! `~/Scenery-restored`. Their content never goes to a path it did not live
//! at, and nothing else of the name (its marker row, its shared folder) is
//! touched.
//!
//! # Plugins
//!
//! Every Claude Code plugin removed in free mode (kind
//! [`super::REMOVED_PLUGIN_KIND`], in the Archive or cut short while being
//! removed) goes back into Claude Code from its backup, with the
//! `enabledPlugins` value it had before Scenery; one whose key or cache path
//! is in use again fails and stays in the backups, named in the report.
//!
//! Every `off` plugin row is turned on with [`super::set_plugin_enabled`]
//! (after the lock is released: it takes the lock itself).
//!
//! # What is never deleted
//!
//! Only Scenery's own link, sidecar, staging copies, a remnant of the tree
//! whose content is verified present elsewhere, and leftover manage asides
//! equal to their backup. Anything left under `<data>/disabled` or
//! `<data>/asides` after the run is reported `Failed`, so the caller keeps
//! the data dir.

use super::super::conversion::{recover_interrupted, remove_tree};
use super::super::marker::{
    delete_marker_row, marker_provenance, read_file_marker, ORIGIN_AUTO_MANAGED,
    ORIGIN_LOCAL_MANAGED,
};
use super::compare::{has_our_sidecar, tree_equal};
use super::fsops::{drop_aside, move_dir, set_aside_dir, sync_dir_modes};
use super::lock::try_lock_commands;
use super::ops::{is_real_dir, parse_record, points_at, recover_ops, validate_row, OpHooks};
use super::paths::{
    canonical_path, claude_link_path, exists_no_follow, inside, mask, recorded_original_ok,
    same_path, skey, tilde,
};
use super::record::{
    backups_named_by, info_of, market_of, validate_info, MarketProvenance, PendingInfo,
};
use super::recover::recover_pending_locked;
use super::{Hooks, LocalOutcome, LocalResult, Locked, RestoreReport, REMOVED_STASH_KIND, SIDECAR};
use anyhow::Context;
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem, STATE_SYNCED},
    restore_journal::RestoreJournal,
    safe_copy::{copy_tree, unique_token},
    safe_path::validate_single_component,
    skill_tree::survey_full,
    state::AppState,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Scratch space for copies being built (never the only copy of anything).
const STAGING: &str = "restore-staging";

/// Points at which a test can simulate the process dying (no undo runs).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RestoreStage {
    /// Scenery's Claude Code link is removed.
    AfterUnlink,
    /// The sidecar is removed from the tree.
    AfterSidecar,
    /// One copy is in place at an original path.
    AfterCopy,
    /// A copy is kept under `~/Scenery-restored`.
    AfterAsideCopy,
    /// The tree was moved to its original path (or set aside).
    AfterMove,
    /// The marker row is deleted; the row is not yet.
    AfterMarker,
}

/// Injection points (tests only replace these).
pub(super) struct RestoreHooks {
    /// Moves (`rename`, `remove_dir`).
    pub(super) base: Hooks,
    /// `true` = pretend the process died here.
    pub(super) crash: fn(RestoreStage) -> bool,
}

impl RestoreHooks {
    pub(super) fn real() -> Self {
        Self {
            base: Hooks::real(),
            crash: |_| false,
        }
    }
}

/// Why one item stopped.
enum Stop {
    /// A test pretends the process died: stop the whole run.
    Crash,
    /// This item failed; the message says why. Its row is kept.
    Fail(String),
}

impl From<String> for Stop {
    fn from(s: String) -> Self {
        Stop::Fail(s)
    }
}

type Step<T = ()> = Result<T, Stop>;

/// Everything a skill restore needs.
struct Ctx<'a> {
    state: &'a AppState,
    root: &'a Path,
    home: &'a Path,
    conn: &'a Connection,
    hooks: &'a RestoreHooks,
    /// Add back (`restore-one`): a removed tree with no original path of its
    /// own goes to `~/.agents/skills/<slug>` (it is managed again there)
    /// instead of `~/Scenery-restored`.
    add_back: bool,
    /// Add back in free mode: the replaced content a choice kept (`kept`)
    /// stays in its backups; the caller names it in the new record.
    carry_kept: bool,
}

impl Ctx<'_> {
    fn crash(&self, st: RestoreStage) -> Step {
        if (self.hooks.crash)(st) {
            Err(Stop::Crash)
        } else {
            Ok(())
        }
    }
    fn t(&self, p: &Path) -> String {
        tilde(self.home, p)
    }
    fn m(&self, e: impl std::fmt::Display) -> String {
        mask(self.home, &format!("{e:#}"))
    }
}

/// See the module docs. One result per row acted on (plus `Failed` for
/// anything left in the turned-off or aside folders without a row).
pub(super) fn restore_all_with(
    state: &AppState,
    home: &Path,
    hooks: &RestoreHooks,
) -> RestoreReport {
    let mut report = RestoreReport::default();
    let fail_all = |report: &mut RestoreReport, m: String| {
        report
            .results
            .push(LocalResult::new("skill:*", LocalOutcome::Failed, m));
    };
    let plugins: Vec<LocalItem>;
    {
        let _lock = match try_lock_commands(state) {
            Ok(Some(f)) => f,
            Ok(None) => {
                fail_all(&mut report, "Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.".into());
                return report;
            }
            Err(e) => {
                fail_all(
                    &mut report,
                    format!(
                        "Could not take the Scenery lock: {}. Nothing was changed.",
                        mask(home, &format!("{e:#}"))
                    ),
                );
                return report;
            }
        };
        recover_interrupted(state);
        let root = state.root_dir.as_std_path();
        let conn = match Connection::open(&state.db_path) {
            Ok(c) => c,
            Err(e) => {
                fail_all(
                    &mut report,
                    format!(
                        "Could not open Scenery's state: {}. Nothing was changed.",
                        mask(home, &e.to_string())
                    ),
                );
                return report;
            }
        };
        let mut earlier: BTreeMap<String, String> = BTreeMap::new();
        for r in recover_pending_locked(root, home, &conn)
            .into_iter()
            .chain(recover_ops(state, home, &conn, &OpHooks::real()))
        {
            if r.result == LocalOutcome::Failed {
                earlier.insert(r.id, r.message);
            }
        }
        let _ = remove_tree(&root.join(STAGING));
        // Interrupted plugin installs and updates are undone before anything
        // is restored (the same recovery every plugin command runs).
        let locked = Locked {
            state,
            home,
            conn: &conn,
        };
        let recovered = super::market_plugin::recover_for_restore(&locked);
        // What recovery moved to `~/Scenery-restored` is listed with the rest.
        report
            .set_aside
            .extend(recovered.set_aside.iter().map(|p| mask(home, p)));
        let plugin_earlier: BTreeMap<String, String> = recovered.failed.into_iter().collect();
        let rows = match local_state::list(&conn) {
            Ok(r) => r,
            Err(e) => {
                fail_all(
                    &mut report,
                    format!(
                        "Could not read Scenery's records: {}. Nothing was changed.",
                        mask(home, &format!("{e:#}"))
                    ),
                );
                return report;
            }
        };
        let ctx = Ctx {
            state,
            root,
            home,
            conn: &conn,
            hooks,
            add_back: false,
            carry_kept: false,
        };
        let (skills, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.kind == "skill");
        let (stashed, rest): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|r| r.kind == REMOVED_STASH_KIND);
        let (plugin_rows, rest): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|r| r.kind == "plugin");
        let (market_plugins, rest): (Vec<_>, Vec<_>) =
            rest.into_iter().partition(|r| r.kind == "market_plugin");
        let (marketplaces, rest): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|r| r.kind == "market_marketplace");
        let (removed_plugins, rest): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|r| r.kind == super::REMOVED_PLUGIN_KIND);
        // The ledger and the shared-folders record are deleted with the last
        // plugin that needed them, never listed on their own.
        let (_ledgers, unknown): (Vec<_>, Vec<_>) = rest
            .into_iter()
            .partition(|r| r.kind == "market_ledger" || r.kind == "market_dirs");
        plugins = plugin_rows;
        let mut market_state = super::market_plugin::PluginRestore::new(&locked);
        // Marketplace plugins come out of Claude Code first; their part skills
        // are skill rows, restored below.
        report.results.extend(market_state.plugins(
            &locked,
            &market_plugins,
            &plugin_earlier,
            &mut report.set_aside,
        ));
        // Live rows first: a removed copy of the same name then finds its
        // original paths free again (the shared copy's link is gone).
        // Skill folders market installs created, removed once everything is
        // restored (and only when empty).
        let mut created: Vec<String> = Vec::new();
        // A plugin whose removal failed keeps its part skills too: its record
        // still names them, so a re-run (or Turn on and off) finds them.
        let held_plugins: std::collections::BTreeSet<String> = report
            .results
            .iter()
            .filter(|r| {
                r.result == LocalOutcome::Failed && market_plugins.iter().any(|p| p.id == r.id)
            })
            .map(|r| r.id.clone())
            .collect();
        for row in skills.iter().chain(&stashed) {
            if let Some(plugin) = market_of(row)
                .and_then(|m| m.part_of)
                .filter(|p| held_plugins.contains(p))
            {
                report.results.push(LocalResult::new(
                    &row.id,
                    LocalOutcome::Failed,
                    format!(
                        "Not restored: it belongs to {plugin}, which could not be removed yet. It was left as it is; run restore again."
                    ),
                ));
                continue;
            }
            if let Some(why) = earlier.get(&row.id) {
                report.results.push(LocalResult::new(
                    &row.id,
                    LocalOutcome::Failed,
                    format!("Not restored: {why}"),
                ));
                continue;
            }
            let market = market_of(row);
            let restored = if let Some(prov) = &market {
                restore_market(&ctx, row, prov, &mut report.set_aside, &mut created)
            } else if row.kind == REMOVED_STASH_KIND {
                restore_stashed(&ctx, row, &mut report.set_aside)
                    .map(|m| (LocalOutcome::Restored, m))
            } else {
                restore_skill(&ctx, row, &mut report.set_aside).map(|m| (LocalOutcome::Restored, m))
            };
            match restored {
                Ok((outcome, msg)) => report.results.push(LocalResult::new(&row.id, outcome, msg)),
                Err(Stop::Crash) => {
                    report.results.push(LocalResult::new(
                        &row.id,
                        LocalOutcome::Failed,
                        "simulated crash",
                    ));
                    return report;
                }
                Err(Stop::Fail(why)) => report.results.push(LocalResult::new(
                    &row.id,
                    LocalOutcome::Failed,
                    format!("Not restored: {why} It was left as it is; your backups are kept."),
                )),
            }
        }
        remove_created_dirs(&created);
        // Claude Code plugins removed in free mode go back into Claude Code,
        // with the setting they had before Scenery (before the turned-off
        // plugins below are turned on again).
        for row in &removed_plugins {
            report
                .results
                .push(super::claude_plugin_remove::restore_for_whole_mac(
                    home,
                    root,
                    &conn,
                    row,
                    &mut report.set_aside,
                ));
        }
        report.results.extend(market_state.marketplaces(
            &locked,
            &marketplaces,
            &mut report.set_aside,
        ));
        report
            .results
            .extend(super::market_plugin::restore_kept_scratch(
                &locked,
                &mut report.set_aside,
            ));
        let any_failed = report
            .results
            .iter()
            .any(|r| r.result == LocalOutcome::Failed)
            || !unknown.is_empty();
        market_state.finish(&locked, any_failed);
        for row in &unknown {
            report.results.push(LocalResult::new(
                &row.id,
                LocalOutcome::Failed,
                "Not restored: this record is of a kind this version of Scenery does not know; it was left as it is.",
            ));
        }
        report_leftovers(root, home, &mut report);
        let _ = remove_tree(&root.join(STAGING));
    }
    for row in &plugins {
        report.results.push(restore_plugin(state, home, row));
    }
    report
}

/// Turn an `off` plugin back on. Anything but `On` is a failed restore.
fn restore_plugin(state: &AppState, home: &Path, row: &LocalItem) -> LocalResult {
    if row.state != "off" {
        return LocalResult::new(
            &row.id,
            LocalOutcome::Failed,
            format!(
                "Not restored: the plugin record is in an unknown state ({}).",
                row.state
            ),
        );
    }
    let r = super::set_plugin_enabled(state, home, &row.id, true);
    match r.result {
        LocalOutcome::On => LocalResult::new(&row.id, LocalOutcome::Restored, r.message),
        _ => LocalResult::new(
            &row.id,
            LocalOutcome::Failed,
            format!("Not turned back on: {}", r.message),
        ),
    }
}

/// Anything still in `<data>/disabled` or `<data>/asides` may be the only
/// copy of the user's content: report it `Failed` (unless its item already
/// failed), so the data dir is kept. Empty aside token folders are removed.
fn report_leftovers(root: &Path, home: &Path, report: &mut RestoreReport) {
    let failed: Vec<String> = report
        .results
        .iter()
        .filter(|r| r.result == LocalOutcome::Failed)
        .map(|r| r.id.clone())
        .collect();
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(root.join("disabled")) {
        for e in rd.flatten() {
            found.push((e.file_name().to_string_lossy().to_string(), e.path()));
        }
    }
    if let Ok(rd) = fs::read_dir(root.join("asides")) {
        for token in rd.flatten() {
            let tp = token.path();
            let _ = fs::remove_dir(&tp); // only if empty
            if let Ok(inner) = fs::read_dir(&tp) {
                for e in inner.flatten() {
                    found.push((e.file_name().to_string_lossy().to_string(), e.path()));
                }
            } else if exists_no_follow(&tp) {
                found.push((token.file_name().to_string_lossy().to_string(), tp));
            }
        }
    }
    for (name, path) in found {
        let id = format!("skill:shared:{name}");
        if failed.contains(&id) {
            continue;
        }
        report.results.push(LocalResult::new(
            &id,
            LocalOutcome::Failed,
            format!(
                "A copy Scenery holds is still at {}; it was kept, with your backups.",
                tilde(home, &path)
            ),
        ));
    }
}

/// Restore one skill row. `Ok` carries the message of a `Restored` result.
fn restore_skill(ctx: &Ctx, row: &LocalItem, set_aside: &mut Vec<String>) -> Step<String> {
    let slug = row.slug.as_str();
    validate_single_component("skill name", slug).map_err(|e| ctx.m(e))?;
    validate_row(row, slug, ctx.root, ctx.home).map_err(|why| {
        format!(
            "the saved record for this skill is not usable ({}).",
            mask(ctx.home, &why)
        )
    })?;
    let rec = parse_record(row.prev_value.as_deref());
    if rec.as_ref().is_some_and(|r| r.op.is_some()) || row.state == "pending" {
        return Err(Stop::Fail(
            "an earlier interrupted command on this skill could not be finished.".into(),
        ));
    }
    let originals: Vec<PathBuf> = row.original_paths.iter().map(PathBuf::from).collect();
    if originals.is_empty() {
        return Err(Stop::Fail(
            "no original location is recorded for it.".into(),
        ));
    }
    let manage_record = match &rec {
        Some(r) => r.manage_record.clone(),
        None => row.prev_value.clone(),
    };
    let mut notes = keep_leftover_asides(ctx, slug, manage_record.as_deref(), set_aside)?;
    let choice = choice_in(manage_record.as_deref());
    let mut tree_originals = choice.tree_originals(&originals);
    if ctx.add_back && tree_originals.is_empty() && row.state == "removed" {
        tree_originals.push(canonical_path(ctx.home, slug));
    }
    let mut placed = match row.state.as_str() {
        "managed" | "disabled" | STATE_SYNCED => restore_live(
            ctx,
            row,
            slug,
            &tree_originals,
            &choice,
            set_aside,
            &mut notes,
        )?,
        "removed" => match rec.and_then(|r| r.removed_backup) {
            Some(b) => {
                let backup = Some(PathBuf::from(b))
                    .filter(|b| is_real_dir(b))
                    .ok_or_else(|| "the backup of the removed skill is missing.".to_string())?;
                restore_backup_to(ctx, slug, &backup, &tree_originals, set_aside, &mut notes)?
            }
            // A handed-over skill the user deleted: no tree was backed up at
            // removal (there was none), so each original comes back from its
            // own manage backup.
            None => restore_from_manage_backups(
                ctx,
                slug,
                manage_record.as_deref(),
                &tree_originals,
                set_aside,
                &mut notes,
            )?,
        },
        other => {
            return Err(Stop::Fail(format!(
                "its record is in an unknown state ({other})."
            )))
        }
    };
    placed.extend(restore_choice(ctx, slug, &choice, set_aside, &mut notes)?);
    let canonical = canonical_path(ctx.home, slug);
    let key = skey(&canonical);
    if marker_is_ours(ctx.conn, &key, row) {
        delete_marker_row(ctx.conn, &key).map_err(|e| ctx.m(e))?;
    }
    ctx.crash(RestoreStage::AfterMarker)?;
    if handed_over(row) {
        // The skill is back at its original paths: drop the paid side's copy
        // (install rows, versioned layout, name mappings, hand-over key and
        // kept sources) before the row goes, so a restore cut short or
        // failing on another item never leaves them without a record.
        super::synced::forget_paid_copy_in(ctx.conn, ctx.root, slug).map_err(|e| ctx.m(e))?;
    }
    local_state::delete(ctx.conn, &row.id).map_err(|e| ctx.m(e))?;
    Ok(restored_message(&placed, notes))
}

/// Remove the folders market installs created, deepest first, each only if
/// it is empty again.
fn remove_created_dirs(created: &[String]) {
    let mut dirs: Vec<&String> = created.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    dirs.dedup();
    for d in dirs {
        let _ = fs::remove_dir(d);
    }
}

/// Backups a market row names that hold something of the user's: the tree an
/// update replaced while it carried edits, or an uninstalled tree that
/// differed from what was installed. Each moves whole to
/// `~/Scenery-restored/<slug>-edits[-N]`; the rest are Scenery's own copies
/// and the purge deletes them. Returns the notes for the result.
fn keep_edited_backups(
    ctx: &Ctx,
    row: &LocalItem,
    prov: &MarketProvenance,
    set_aside: &mut Vec<String>,
) -> Step<Vec<String>> {
    keep_edited_backups_but(ctx, row, prov, None, set_aside)
}

/// [`keep_edited_backups`], leaving out the backup `skip` (the one an Add
/// back copies from).
fn keep_edited_backups_but(
    ctx: &Ctx,
    row: &LocalItem,
    prov: &MarketProvenance,
    skip: Option<&str>,
    set_aside: &mut Vec<String>,
) -> Step<Vec<String>> {
    let slug = row.slug.as_str();
    let backups_root = ctx.root.join("restore-backups");
    let mut notes = Vec::new();
    for b in backups_named_by(row).unwrap_or_default() {
        if skip == Some(b.as_str()) {
            continue;
        }
        let path = PathBuf::from(&b);
        if !is_real_dir(&path) || !inside(&backups_root, &path) {
            continue;
        }
        let pristine = if prov.update_backups.contains(&b) {
            !prov.edited_backups.contains(&b)
        } else {
            survey_full(&path).is_ok_and(|sv| is_installed_hash(prov, &sv.tree_hash))
        };
        if pristine {
            continue;
        }
        let dest =
            set_aside_dir(ctx.home, &format!("{slug}-edits"), &path).map_err(|e| ctx.m(e))?;
        let shown = ctx.t(&dest);
        set_aside.push(shown.clone());
        notes.push(format!("your edits are kept at {shown}"));
    }
    Ok(notes)
}

pub(super) fn is_installed_hash(prov: &MarketProvenance, hash: &str) -> bool {
    hash == prov.content_hash
        || prov
            .updating_to
            .as_ref()
            .is_some_and(|u| hash == u.content_hash)
}

/// Restore one skill installed from a linked repo: never copied back to an
/// original path (there is none), so it is removed. A tree that still equals
/// what was installed (every file, hidden ones included) is deleted; any
/// other tree is moved whole to `~/Scenery-restored/<slug>[-N]`. Backups the
/// row names that hold the user's edits go to `~/Scenery-restored/<slug>-edits`;
/// the rest are Scenery's own and the purge deletes them. Every step is
/// decided from the disk, so a run cut short is finished by the next one.
/// `Ok` carries the result of the item.
fn restore_market(
    ctx: &Ctx,
    row: &LocalItem,
    prov: &MarketProvenance,
    set_aside: &mut Vec<String>,
    created: &mut Vec<String>,
) -> Step<(LocalOutcome, String)> {
    let slug = row.slug.as_str();
    validate_single_component("skill name", slug).map_err(|e| ctx.m(e))?;
    let from = format!("Installed from {}", prov.repo);
    if row.kind == REMOVED_STASH_KIND {
        if !row.id.starts_with(&format!("removed:{slug}:")) {
            return Err(Stop::Fail("the record does not match this skill.".into()));
        }
        let kept = keep_edited_backups(ctx, row, prov, set_aside)?;
        local_state::delete(ctx.conn, &row.id).map_err(|e| ctx.m(e))?;
        return Ok((
            LocalOutcome::Removed,
            with_notes(format!("{from}; removed earlier."), &kept),
        ));
    }
    validate_row(row, slug, ctx.root, ctx.home).map_err(|why| {
        format!(
            "the saved record for this skill is not usable ({}).",
            mask(ctx.home, &why)
        )
    })?;
    if parse_record(row.prev_value.as_deref()).is_some_and(|r| r.op.is_some())
        || row.state == "pending"
    {
        return Err(Stop::Fail(
            "an earlier interrupted command on this skill could not be finished.".into(),
        ));
    }
    let canonical = canonical_path(ctx.home, slug);
    let key = skey(&canonical);
    let mut kept = keep_edited_backups(ctx, row, prov, set_aside)?;
    let message = match row.state.as_str() {
        "removed" => format!("{from}; removed earlier."),
        "managed" | "disabled" => {
            let managed = row.state == "managed";
            let claude_link = claude_link_path(ctx.home, slug);
            if points_at(&claude_link, &canonical) {
                fs::remove_file(&claude_link)
                    .map_err(|e| format!("could not remove the Claude Code link: {}.", ctx.m(e)))?;
            }
            let src = if managed {
                canonical.clone()
            } else {
                ctx.root.join("disabled").join(slug)
            };
            let ours =
                is_real_dir(&src) && (has_our_sidecar(&src) || marker_is_ours(ctx.conn, &key, row));
            if !is_real_dir(&src) {
                format!("{from}; removed.")
            } else if !ours {
                format!(
                    "{from}; {} is not Scenery's copy, so it was left as it is.",
                    ctx.t(&src)
                )
            } else {
                // Every file counts (hidden ones too): the same set that was
                // checked, hashed and installed.
                let unedited =
                    survey_full(&src).is_ok_and(|sv| is_installed_hash(prov, &sv.tree_hash));
                if unedited {
                    remove_tree(&src).map_err(|e| ctx.m(e))?;
                    format!("{from}; removed.")
                } else {
                    let dest = set_aside_dir(ctx.home, slug, &src).map_err(|e| ctx.m(e))?;
                    let shown = ctx.t(&dest);
                    set_aside.push(shown.clone());
                    format!("{from}; your edited copy is at {shown}.")
                }
            }
        }
        other => {
            return Err(Stop::Fail(format!(
                "its record is in an unknown state ({other})."
            )))
        }
    };
    if marker_is_ours(ctx.conn, &key, row) {
        delete_marker_row(ctx.conn, &key).map_err(|e| ctx.m(e))?;
    }
    ctx.crash(RestoreStage::AfterMarker)?;
    local_state::delete(ctx.conn, &row.id).map_err(|e| ctx.m(e))?;
    created.extend(info_of(row).map(|i| i.created_dirs).unwrap_or_default());
    Ok((
        LocalOutcome::Removed,
        with_notes(message, &std::mem::take(&mut kept)),
    ))
}

fn with_notes(mut message: String, notes: &[String]) -> String {
    for n in notes {
        message.push_str("; ");
        message.push_str(n);
    }
    message
}

/// Is the canonical marker row Scenery's for this row: free mode's, or, for a
/// skill handed over to sync, the `auto_managed` one hand-over wrote?
fn marker_is_ours(conn: &Connection, key: &str, row: &LocalItem) -> bool {
    let origin = marker_provenance(conn, key).origin;
    origin.as_deref() == Some(ORIGIN_LOCAL_MANAGED)
        || (handed_over(row) && origin.as_deref() == Some(ORIGIN_AUTO_MANAGED))
}

/// Is this a skill handed over to sync: state `synced`, or turned off by the
/// user afterwards (`disabled` with an own-skill record that says `synced`)?
fn handed_over(row: &LocalItem) -> bool {
    row.state == STATE_SYNCED
        || (row.state == "disabled"
            && parse_record(row.prev_value.as_deref())
                .and_then(|r| r.own)
                .is_some_and(|o| o.from == "synced"))
}

/// Does `dir` carry Scenery's sidecar for this row: free mode's, or, for a
/// skill handed over to sync, the `auto_managed` one? Read-only.
fn has_row_sidecar(dir: &Path, row: &LocalItem) -> bool {
    has_our_sidecar(dir)
        || (handed_over(row)
            && read_file_marker(dir)
                .ok()
                .flatten()
                .is_some_and(|m| m.origin.as_deref() == Some(ORIGIN_AUTO_MANAGED)))
}

fn restored_message(placed: &[String], notes: Vec<String>) -> String {
    let mut msg = if placed.is_empty() {
        "Restored.".to_string()
    } else {
        format!("Put back at {}.", placed.join(", "))
    };
    for n in notes {
        msg.push(' ');
        msg.push_str(&n);
    }
    msg
}

/// Put ONE archived (removed) row back the way whole-Mac restore does: its
/// removed tree's backup is copied to each of its original paths (a skill
/// installed from a linked repo: to `~/.agents/skills/<slug>`), and the row
/// goes. The caller holds the command lock, has finished or undone
/// interrupted work, and has checked that no path is taken. Never touches the
/// backup itself. `Ok` carries the message; anything set aside (a market
/// backup holding edits) is added to `set_aside`. A removed tree with no
/// original path of its own (a choice gave each path its own backup back)
/// goes to `~/.agents/skills/<slug>`. `carry_kept`: the content a choice kept
/// aside stays in its backups (the caller names it in the record it writes).
pub(super) fn restore_one_locked(
    state: &AppState,
    home: &Path,
    conn: &Connection,
    row: &LocalItem,
    set_aside: &mut Vec<String>,
    carry_kept: bool,
) -> Result<String, String> {
    let root = state.root_dir.as_std_path();
    let hooks = RestoreHooks::real();
    let ctx = Ctx {
        state,
        root,
        home,
        conn,
        hooks: &hooks,
        add_back: true,
        carry_kept,
    };
    let done = match market_of(row) {
        Some(prov) => restore_market_one(&ctx, row, &prov, set_aside),
        None if row.kind == REMOVED_STASH_KIND => restore_stashed(&ctx, row, set_aside),
        None => restore_skill(&ctx, row, set_aside),
    };
    let _ = remove_tree(&root.join(STAGING));
    match done {
        Ok(m) => Ok(m),
        Err(Stop::Fail(why)) => Err(why),
        Err(Stop::Crash) => Err("simulated crash".into()),
    }
}

/// [`restore_one_locked`] of a skill installed from a linked repo whose
/// removed tree held the user's edits: that tree goes to
/// `~/.agents/skills/<slug>` (it has no other original path); the row's other
/// backups are handled as whole restore handles them.
fn restore_market_one(
    ctx: &Ctx,
    row: &LocalItem,
    prov: &MarketProvenance,
    set_aside: &mut Vec<String>,
) -> Step<String> {
    let slug = row.slug.as_str();
    validate_single_component("skill name", slug).map_err(|e| ctx.m(e))?;
    let rec = parse_record(row.prev_value.as_deref())
        .filter(|r| r.op.is_none() && row.state == "removed")
        .ok_or_else(|| "it is not a settled removed record.".to_string())?;
    let backup = rec
        .removed_backup
        .clone()
        .filter(|b| inside(&ctx.root.join("restore-backups"), Path::new(b)))
        .ok_or_else(|| "its backup is not inside the backup folder.".to_string())?;
    if !is_real_dir(Path::new(&backup)) {
        return Err(Stop::Fail(
            "the backup of the removed skill is missing.".to_string(),
        ));
    }
    let mut notes = keep_edited_backups_but(ctx, row, prov, Some(&backup), set_aside)?;
    let canonical = canonical_path(ctx.home, slug);
    let placed = restore_from(
        ctx,
        slug,
        Path::new(&backup),
        std::slice::from_ref(&canonical),
        set_aside,
        &mut notes,
    )?;
    local_state::delete(ctx.conn, &row.id).map_err(|e| ctx.m(e))?;
    Ok(restored_message(&placed, notes))
}

/// Restore a removed skill kept aside under its own row (see the module
/// docs): its removed tree's backup goes to each of its own free original
/// paths, one copy under `~/Scenery-restored` if any is taken. Never touches
/// the backup, the name's marker row or its shared folder. `Ok` carries the
/// message of a `Restored` result.
fn restore_stashed(ctx: &Ctx, row: &LocalItem, set_aside: &mut Vec<String>) -> Step<String> {
    let slug = row.slug.as_str();
    validate_single_component("skill name", slug).map_err(|e| ctx.m(e))?;
    let unusable = |why: &str| {
        Stop::Fail(format!(
            "the saved record of this removed skill is not usable ({why})."
        ))
    };
    if !row.id.starts_with(&format!("removed:{slug}:")) {
        return Err(unusable("the record does not match this skill"));
    }
    if fs::symlink_metadata(ctx.root.join("restore-backups")).is_ok_and(|m| !m.file_type().is_dir())
    {
        return Err(unusable(
            "a Scenery data folder is a symlink or not a folder",
        ));
    }
    let originals: Vec<PathBuf> = row.original_paths.iter().map(PathBuf::from).collect();
    if originals.is_empty() {
        return Err(unusable("no original location is recorded"));
    }
    if originals
        .iter()
        .any(|o| !recorded_original_ok(ctx.home, slug, o))
    {
        return Err(unusable(
            "an original path is not a skill folder Scenery manages",
        ));
    }
    let rec = parse_record(row.prev_value.as_deref())
        .filter(|r| r.op.is_none() && row.state == "removed")
        .ok_or_else(|| unusable("it is not a settled removed record"))?;
    let backup = rec
        .removed_backup
        .as_deref()
        .map(PathBuf::from)
        .filter(|b| inside(&ctx.root.join("restore-backups"), b))
        .ok_or_else(|| unusable("its backup is not inside the backup folder"))?;
    if !is_real_dir(&backup) {
        return Err(Stop::Fail(
            "the backup of the removed skill is missing.".to_string(),
        ));
    }
    let mut notes = keep_leftover_asides(ctx, slug, rec.manage_record.as_deref(), set_aside)?;
    let choice = choice_in(rec.manage_record.as_deref());
    let mut tree_originals = choice.tree_originals(&originals);
    if ctx.add_back && tree_originals.is_empty() {
        tree_originals.push(canonical_path(ctx.home, slug));
    }
    let mut placed = restore_backup_to(ctx, slug, &backup, &tree_originals, set_aside, &mut notes)?;
    placed.extend(restore_choice(ctx, slug, &choice, set_aside, &mut notes)?);
    local_state::delete(ctx.conn, &row.id).map_err(|e| ctx.m(e))?;
    Ok(restored_message(&placed, notes))
}

/// What a choice between differing copies left for restore: the originals
/// that get their own backup back instead of the skill's tree, and the
/// replaced content kept under `~/Scenery-restored` (see `PendingInfo`).
#[derive(Default)]
struct ChoiceLeft {
    replaced: BTreeMap<String, String>,
    kept: Vec<String>,
}

impl ChoiceLeft {
    /// The originals that get the skill's own tree. Pure.
    fn tree_originals(&self, originals: &[PathBuf]) -> Vec<PathBuf> {
        originals
            .iter()
            .filter(|o| !self.replaced.contains_key(&skey(o)))
            .cloned()
            .collect()
    }
}

/// The choice a manage record carries (nothing when it has none or cannot be
/// read; the record was validated by [`keep_leftover_asides`]). Pure.
fn choice_in(record: Option<&str>) -> ChoiceLeft {
    record
        .and_then(|s| serde_json::from_str::<PendingInfo>(s).ok())
        .map(|i| ChoiceLeft {
            replaced: i.replaced,
            kept: i.kept,
        })
        .unwrap_or_default()
}

/// [`restore_from`], except that with no original path left for the tree (a
/// choice gave each one its own backup back) one copy is kept under
/// `~/Scenery-restored` instead. Never touches `backup`.
fn restore_backup_to(
    ctx: &Ctx,
    slug: &str,
    backup: &Path,
    originals: &[PathBuf],
    set_aside: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Step<Vec<String>> {
    if !originals.is_empty() {
        return restore_from(ctx, slug, backup, originals, set_aside, notes);
    }
    let dest = keep_backup_copy(ctx, slug, backup)?;
    let shown = ctx.t(&dest);
    set_aside.push(shown.clone());
    notes.push(format!("The copy you kept is at {shown}."));
    Ok(Vec::new())
}

/// A verified copy of the backup `b` (without Scenery's sidecar) under
/// `~/Scenery-restored/<slug>[-N]`, or the identical copy an earlier run cut
/// short already put there. Never touches `b`.
fn keep_backup_copy(ctx: &Ctx, slug: &str, b: &Path) -> Step<PathBuf> {
    if let Some(existing) = already_kept(ctx.home, slug, b) {
        return Ok(existing);
    }
    let staged = stage_copy(ctx, slug, b)?;
    let dest = set_aside_dir(ctx.home, slug, &staged).map_err(|e| ctx.m(e))?;
    if let Some(token) = staged.parent() {
        let _ = fs::remove_dir(token);
    }
    Ok(dest)
}

/// After the skill's tree is back: every original a choice replaced gets
/// its own backup back (one copy under `~/Scenery-restored` when the path
/// now holds something else), and every replaced content with no path of
/// its own is kept under `~/Scenery-restored`. Idempotent: an original that
/// already holds its backup counts as done, and a kept copy already there is
/// not made twice. Returns the originals that now hold their content.
fn restore_choice(
    ctx: &Ctx,
    slug: &str,
    choice: &ChoiceLeft,
    set_aside: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Step<Vec<String>> {
    let backups_root = ctx.root.join("restore-backups");
    let usable = |b: &str| {
        let p = PathBuf::from(b);
        (inside(&backups_root, &p) && is_real_dir(&p)).then_some(p)
    };
    let mut placed = Vec::new();
    for (orig, b) in &choice.replaced {
        let o = PathBuf::from(orig);
        let backup = usable(b).ok_or_else(|| format!("the backup of {} is missing.", ctx.t(&o)))?;
        let (done, free, taken) = classify(&backup, std::slice::from_ref(&o));
        if !done.is_empty() {
            if has_our_sidecar(&o) {
                fs::remove_file(o.join(SIDECAR)).map_err(|e| {
                    format!("could not remove Scenery's marker file: {}.", ctx.m(e))
                })?;
            }
            placed.push(ctx.t(&o));
        } else if !free.is_empty() {
            place_copy(ctx, slug, &backup, &o)?;
            placed.push(ctx.t(&o));
            ctx.crash(RestoreStage::AfterCopy)?;
        } else if !taken.is_empty() {
            if let Some(dest) = keep_copy(ctx, slug, &backup, true, &o)? {
                let shown = ctx.t(&dest);
                set_aside.push(shown.clone());
                notes.push(format!(
                    "{} now holds something else, so it was left as it is; the copy that was there is at {shown}.",
                    ctx.t(&o)
                ));
            }
            ctx.crash(RestoreStage::AfterAsideCopy)?;
        }
    }
    // Add back names these in the skill's new record instead.
    let kept: &[String] = if ctx.carry_kept { &[] } else { &choice.kept };
    for b in kept {
        // Gone: a run cut short already used it, or it was deleted.
        let Some(backup) = usable(b) else { continue };
        // Its content is already back at an original path.
        let back = choice
            .replaced
            .values()
            .any(|r| usable(r).is_some_and(|r| tree_equal(&backup, &r, Some(SIDECAR), true)));
        if back {
            continue;
        }
        let dest = keep_backup_copy(ctx, slug, &backup)?;
        let shown = ctx.t(&dest);
        set_aside.push(shown.clone());
        notes.push(format!("A copy you replaced is kept at {shown}."));
        ctx.crash(RestoreStage::AfterAsideCopy)?;
    }
    Ok(placed)
}

/// Copies a manage moved aside and could not delete (they differ from their
/// backup): kept under `~/Scenery-restored`. Those equal to their backup are
/// deleted (rule F).
fn keep_leftover_asides(
    ctx: &Ctx,
    slug: &str,
    record: Option<&str>,
    set_aside: &mut Vec<String>,
) -> Step<Vec<String>> {
    let mut notes = Vec::new();
    let Some(info) = record.and_then(|s| serde_json::from_str::<PendingInfo>(s).ok()) else {
        return Ok(notes);
    };
    validate_info(&info, slug, ctx.root, ctx.home).map_err(|why| {
        format!(
            "the saved record for this skill is not usable ({}).",
            mask(ctx.home, &why)
        )
    })?;
    for (orig, aside) in &info.asides {
        let a = Path::new(aside);
        if !exists_no_follow(a) {
            continue;
        }
        let same = info
            .backups
            .get(orig)
            .is_some_and(|b| tree_equal(a, Path::new(b), None, true));
        if same {
            drop_aside(a).map_err(|e| ctx.m(e))?;
        } else {
            let dest = set_aside_dir(ctx.home, slug, a).map_err(|e| ctx.m(e))?;
            set_aside.push(ctx.t(&dest));
            notes.push(format!(
                "An older copy of {} was kept at {}.",
                ctx.t(Path::new(orig)),
                ctx.t(&dest)
            ));
        }
    }
    Ok(notes)
}

/// A `managed` or `disabled` skill (steps 1 to 5 of the module docs).
/// `originals` are the original paths that get the tree (a choice gives the
/// others their own backup, see [`restore_choice`], run after this).
/// Returns the original paths that now hold the tree.
fn restore_live(
    ctx: &Ctx,
    row: &LocalItem,
    slug: &str,
    originals: &[PathBuf],
    choice: &ChoiceLeft,
    set_aside: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Step<Vec<String>> {
    let canonical = canonical_path(ctx.home, slug);
    // A skill handed over to sync is still in the shared folder.
    let managed = row.state != "disabled";

    // 1. The Claude Code link.
    let claude_link = claude_link_path(ctx.home, slug);
    if points_at(&claude_link, &canonical) {
        fs::remove_file(&claude_link)
            .map_err(|e| format!("could not remove the Claude Code link: {}.", ctx.m(e)))?;
    }
    ctx.crash(RestoreStage::AfterUnlink)?;

    let src = if managed {
        canonical.clone()
    } else {
        ctx.root.join("disabled").join(slug)
    };
    // The shared path is an original a choice gives its own backup back, and
    // it already holds that backup: an earlier run cut short moved the tree
    // away and put the backup there.
    let backup_back = choice
        .replaced
        .get(&skey(&src))
        .is_some_and(|b| is_real_dir(&src) && tree_equal(&src, Path::new(b), Some(SIDECAR), true));
    let ours = !backup_back
        && is_real_dir(&src)
        && (!managed
            || has_row_sidecar(&src, row)
            || marker_is_ours(ctx.conn, &skey(&canonical), row));
    if !ours {
        // Moved by an earlier run cut short, or gone: fill what is missing
        // from the backups.
        if managed
            && !backup_back
            && exists_no_follow(&canonical)
            && !originals.iter().any(|o| o == &canonical)
            && !choice.replaced.contains_key(&skey(&canonical))
        {
            notes.push(format!(
                "{} is not Scenery's copy, so it was left as it is.",
                ctx.t(&canonical)
            ));
        }
        return fill_from_backups(ctx, slug, originals);
    }

    // 2. The sidecar.
    if has_row_sidecar(&src, row) {
        fs::remove_file(src.join(SIDECAR))
            .map_err(|e| format!("could not remove Scenery's marker file: {}.", ctx.m(e)))?;
    }
    ctx.crash(RestoreStage::AfterSidecar)?;

    // 3 to 5.
    let in_place = originals.iter().any(|o| same_path(o, &src));
    let (done, free, taken) = classify(&src, originals);
    let mut placed: Vec<String> = done.iter().map(|o| ctx.t(o)).collect();
    let (move_to, copies) = match (in_place, free.split_first()) {
        (false, Some((first, rest))) => (Some(first.clone()), rest.to_vec()),
        _ => (None, free.clone()),
    };
    for o in &copies {
        place_copy(ctx, slug, &src, o)?;
        placed.push(ctx.t(o));
        ctx.crash(RestoreStage::AfterCopy)?;
    }
    let tree_stays = in_place || move_to.is_some();
    if !taken.is_empty() && tree_stays {
        if let Some(dest) = keep_copy(ctx, slug, &src, true, &taken[0])? {
            set_aside.push(ctx.t(&dest));
        }
        ctx.crash(RestoreStage::AfterAsideCopy)?;
    }
    if in_place {
        // The user's own sidecar of the original the tree already sits at.
        if let Some(o) = originals.iter().find(|o| same_path(o, &src)) {
            put_user_sidecar(ctx, &src, o)?;
        }
    } else {
        match &move_to {
            Some(o) => {
                if let Some(parent) = o.parent() {
                    fs::create_dir_all(parent).map_err(|e| ctx.m(e))?;
                }
                put_user_sidecar(ctx, &src, o)?;
                move_dir(&ctx.hooks.base, &src, o)
                    .map_err(|e| format!("could not move it to {}: {}.", ctx.t(o), ctx.m(e)))?;
                placed.push(ctx.t(o));
            }
            None => {
                // No original path takes the tree (each holds something else,
                // or a choice gives each its own backup back): keep it.
                let stand_in = taken.first().cloned().unwrap_or_else(|| src.clone());
                if let Some(dest) = keep_copy(ctx, slug, &src, false, &stand_in)? {
                    let shown = ctx.t(&dest);
                    if taken.is_empty() {
                        notes.push(format!("The copy you kept is at {shown}."));
                    }
                    set_aside.push(shown);
                }
            }
        }
        ctx.crash(RestoreStage::AfterMove)?;
    }
    if !taken.is_empty() {
        let kept = set_aside.last().cloned().unwrap_or_default();
        let names: Vec<String> = taken.iter().map(|o| ctx.t(o)).collect();
        notes.push(format!(
            "{} now holds something else, so it was left as it is; Scenery's copy is at {kept}.",
            names.join(" and ")
        ));
    }
    Ok(placed)
}

/// A removed skill with no backup of its removed tree: every original from
/// the manage backup its record names (never one outside the backup
/// folder).
fn restore_from_manage_backups(
    ctx: &Ctx,
    slug: &str,
    record: Option<&str>,
    originals: &[PathBuf],
    set_aside: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Step<Vec<String>> {
    let info = record
        .and_then(|s| serde_json::from_str::<PendingInfo>(s).ok())
        .ok_or_else(|| "no backup of it is recorded.".to_string())?;
    let backups_root = ctx.root.join("restore-backups");
    let mut placed = Vec::new();
    for o in originals {
        let backup = info
            .backups
            .get(&skey(o))
            .map(PathBuf::from)
            .filter(|b| inside(&backups_root, b) && is_real_dir(b))
            .ok_or_else(|| format!("the backup of {} is missing.", ctx.t(o)))?;
        placed.extend(restore_from(
            ctx,
            slug,
            &backup,
            std::slice::from_ref(o),
            set_aside,
            notes,
        )?);
    }
    Ok(placed)
}

/// A `removed` skill: copy `backup` to every free original path; one copy
/// under `~/Scenery-restored` if any is taken. Never touches `backup`.
fn restore_from(
    ctx: &Ctx,
    slug: &str,
    backup: &Path,
    originals: &[PathBuf],
    set_aside: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Step<Vec<String>> {
    let (done, free, taken) = classify(backup, originals);
    let mut placed: Vec<String> = done.iter().map(|o| ctx.t(o)).collect();
    for o in &free {
        place_copy(ctx, slug, backup, o)?;
        placed.push(ctx.t(o));
        ctx.crash(RestoreStage::AfterCopy)?;
    }
    if !taken.is_empty() {
        let kept = keep_copy(ctx, slug, backup, true, &taken[0])?;
        if let Some(dest) = &kept {
            set_aside.push(ctx.t(dest));
        }
        ctx.crash(RestoreStage::AfterAsideCopy)?;
        let names: Vec<String> = taken.iter().map(|o| ctx.t(o)).collect();
        notes.push(format!(
            "{} now holds something else, so it was left as it is; Scenery's copy is at {}.",
            names.join(" and "),
            set_aside.last().cloned().unwrap_or_default()
        ));
    }
    Ok(placed)
}

/// The tree is gone (moved by an earlier run cut short, or deleted): every
/// original that is missing is rebuilt from its newest manage backup.
fn fill_from_backups(ctx: &Ctx, slug: &str, originals: &[PathBuf]) -> Step<Vec<String>> {
    let missing: Vec<&PathBuf> = originals.iter().filter(|o| !exists_no_follow(o)).collect();
    if missing.is_empty() {
        return Ok(originals.iter().map(|o| ctx.t(o)).collect());
    }
    let entries = RestoreJournal::for_state(ctx.state)
        .read_all()
        .map_err(|e| format!("could not read the backup journal: {}.", ctx.m(e)))?;
    let backups_root = ctx.root.join("restore-backups");
    let mut placed = Vec::new();
    for o in missing {
        let key = skey(o);
        let backup = entries
            .iter()
            .rev()
            .filter(|e| e.target_path == key)
            .filter_map(|e| e.backup_path.as_deref().map(PathBuf::from))
            .find(|b| inside(&backups_root, b) && is_real_dir(b))
            .ok_or_else(|| {
                format!(
                    "its current copy is gone and no backup of {} was found.",
                    ctx.t(o)
                )
            })?;
        place_copy(ctx, slug, &backup, o)?;
        placed.push(ctx.t(o));
        ctx.crash(RestoreStage::AfterCopy)?;
    }
    Ok(placed)
}

/// Split the original paths: already holding `tree` (or being it), free, and
/// holding something else. Read-only.
pub(super) fn classify(
    tree: &Path,
    originals: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    let (mut done, mut free, mut taken) = (Vec::new(), Vec::new(), Vec::new());
    for o in originals {
        if same_path(o, tree) || (is_real_dir(o) && tree_equal(o, tree, Some(SIDECAR), true)) {
            done.push(o.clone());
        } else if !exists_no_follow(o) {
            free.push(o.clone());
        } else {
            taken.push(o.clone());
        }
    }
    (done, free, taken)
}

/// Build a verified copy of `from` (without Scenery's sidecar) in the staging
/// folder. Never touches `from`.
fn stage_copy(ctx: &Ctx, slug: &str, from: &Path) -> Step<PathBuf> {
    let token = ctx.root.join(STAGING).join(unique_token());
    fs::create_dir_all(&token).map_err(|e| ctx.m(e))?;
    let staged = token.join(slug);
    let copied = copy_tree(from, &staged)
        .context("could not copy it")
        .map_err(|e| ctx.m(e))?;
    if !copied.skipped_special.is_empty() {
        return Err(Stop::Fail(
            "a special file in it cannot be copied.".to_string(),
        ));
    }
    sync_dir_modes(from, &staged);
    if has_our_sidecar(&staged) {
        fs::remove_file(staged.join(SIDECAR)).map_err(|e| ctx.m(e))?;
    }
    if !tree_equal(&staged, from, Some(SIDECAR), true) {
        return Err(Stop::Fail(
            "the copy did not match (it changed while being copied).".to_string(),
        ));
    }
    Ok(staged)
}

/// Copy `from` to the free path `to` (claimed exclusively: nothing that
/// appears there meanwhile is replaced), with `to`'s own sidecar.
fn place_copy(ctx: &Ctx, slug: &str, from: &Path, to: &Path) -> Step {
    let staged = stage_for(ctx, slug, from, to)?;
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| ctx.m(e))?;
    }
    move_dir(&ctx.hooks.base, &staged, to)
        .map_err(|e| format!("could not put it at {}: {}.", ctx.t(to), ctx.m(e)))?;
    if let Some(token) = staged.parent() {
        let _ = fs::remove_dir(token);
    }
    Ok(())
}

/// Keep `tree` under `~/Scenery-restored`, standing in for the original
/// `stand_in`: a copy (`copy`) or the tree itself, with `stand_in`'s own
/// sidecar. When an identical copy is already there (an earlier run cut
/// short), nothing new is made and a moved tree, being Scenery's and present
/// there, is deleted. Returns the kept folder.
fn keep_copy(
    ctx: &Ctx,
    slug: &str,
    tree: &Path,
    copy: bool,
    stand_in: &Path,
) -> Step<Option<PathBuf>> {
    if let Some(existing) = already_kept(ctx.home, slug, tree) {
        if !copy {
            remove_tree(tree).map_err(|e| ctx.m(e))?;
        }
        return Ok(Some(existing));
    }
    let from = if copy {
        stage_for(ctx, slug, tree, stand_in)?
    } else {
        put_user_sidecar(ctx, tree, stand_in)?;
        tree.to_path_buf()
    };
    let dest = set_aside_dir(ctx.home, slug, &from).map_err(|e| ctx.m(e))?;
    Ok(Some(dest))
}

/// [`stage_copy`] of `from` that will stand for the original `orig`: any
/// sidecar `from` carries is dropped from the copy (it belongs to another
/// path) and `orig`'s own sidecar, if its backup has one, is put in.
fn stage_for(ctx: &Ctx, slug: &str, from: &Path, orig: &Path) -> Step<PathBuf> {
    let staged = stage_copy(ctx, slug, from)?;
    if exists_no_follow(&staged.join(SIDECAR)) {
        remove_tree(&staged.join(SIDECAR)).map_err(|e| ctx.m(e))?;
    }
    put_user_sidecar(ctx, &staged, orig)?;
    Ok(staged)
}

/// The user's own `.scenery-managed.json` of the original `orig`, as manage
/// backed it up: in the newest backup of `orig` that is not a backup of a
/// Scenery tree (one carrying Scenery's own sidecar). `None` when that
/// backup has none. Read-only.
fn user_sidecar(ctx: &Ctx, orig: &Path) -> Step<Option<PathBuf>> {
    let entries = RestoreJournal::for_state(ctx.state)
        .read_all()
        .map_err(|e| format!("could not read the backup journal: {}.", ctx.m(e)))?;
    let backups_root = ctx.root.join("restore-backups");
    let key = skey(orig);
    let backup = entries
        .iter()
        .rev()
        .filter(|e| e.target_path == key)
        .filter_map(|e| e.backup_path.as_deref().map(PathBuf::from))
        .find(|b| inside(&backups_root, b) && is_real_dir(b) && !has_our_sidecar(b));
    Ok(backup
        .map(|b| b.join(SIDECAR))
        .filter(|f| exists_no_follow(f)))
}

/// Put the user's own sidecar of `orig` (see [`user_sidecar`]) into `dir`,
/// unless `dir` already has one. A failure fails the item (its backup is
/// then kept).
fn put_user_sidecar(ctx: &Ctx, dir: &Path, orig: &Path) -> Step {
    let dest = dir.join(SIDECAR);
    if exists_no_follow(&dest) {
        return Ok(());
    }
    let Some(theirs) = user_sidecar(ctx, orig)? else {
        return Ok(());
    };
    let fail = |e: std::io::Error| {
        Stop::Fail(format!(
            "could not put back your own {SIDECAR} of {}: {}.",
            ctx.t(orig),
            ctx.m(e)
        ))
    };
    let meta = fs::symlink_metadata(&theirs).map_err(fail)?;
    if meta.file_type().is_symlink() {
        // The user's own sidecar file link, put back as the file link it was
        // (not a folder link, so not `scenery_core::links`).
        #[cfg(unix)]
        #[allow(clippy::disallowed_methods)]
        std::os::unix::fs::symlink(fs::read_link(&theirs).map_err(fail)?, &dest).map_err(fail)?;
    } else if meta.is_file() {
        fs::copy(&theirs, &dest).map_err(fail)?;
    } else {
        return Err(Stop::Fail(format!(
            "your own {SIDECAR} of {} is not a file, so it could not be put back.",
            ctx.t(orig)
        )));
    }
    Ok(())
}

/// A folder `~/Scenery-restored/<slug>[-N]` that already equals `tree`
/// (sidecar ignored). Read-only.
fn already_kept(home: &Path, slug: &str, tree: &Path) -> Option<PathBuf> {
    let base = home.join("Scenery-restored");
    if !is_real_dir(&base) {
        return None;
    }
    fs::read_dir(&base).ok()?.flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().to_string();
        let ours = name == slug
            || name
                .strip_prefix(&format!("{slug}-"))
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        let p = e.path();
        (ours && is_real_dir(&p) && tree_equal(&p, tree, Some(SIDECAR), true)).then_some(p)
    })
}
