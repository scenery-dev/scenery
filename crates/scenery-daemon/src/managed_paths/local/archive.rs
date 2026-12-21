//! The local Archive: skills removed from this Mac that can be added back
//! (`scenery local archive` and `scenery local restore-one`).
//!
//! # What is listed
//!
//! A `removed` skill row (`skill:shared:<slug>`) or a stashed one (kind
//! [`REMOVED_STASH_KIND`], `removed:<slug>:<token>`), settled (no operation in
//! flight), whose `removed_backup` is a real folder inside `restore-backups/`.
//! A row whose backup was deleted is not listed. A skill installed from a
//! linked repo is listed only when its removed tree held the user's edits
//! (its full-tree hash differs from what was installed); an unedited one is
//! added again from the Marketplace, and a plugin's part skill never.
//!
//! Own skills a full runner removed (`restore-backups/<ts>/removed-own/<slug>`)
//! are not listed: their journal entry (`reason: teardown_of_own_skill`) is
//! written the same way for the user's Remove and for an IT revoke, purge or
//! deactivate, so a backup cannot be told to be the user's removal without
//! guessing. They are added again from the portal.
//!
//! # Add back ([`restore_one`])
//!
//! Two steps, each an existing one:
//!
//! 1. under the command lock, after the usual recovery: the per-item part of
//!    whole-Mac restore ([`super::restore::restore_one_locked`]) puts the
//!    removed tree back at each of its original paths (a market skill: at
//!    `~/.agents/skills/<slug>`) and deletes the row; then every backup the
//!    row named is dropped with its journal entries, exactly the backups
//!    whole-Mac restore would have purged after restoring that row;
//! 2. free mode: [`super::manage_skill`] manages the restored folders, the
//!    same way `scenery local manage` does (new backups of the originals, one
//!    copy in `~/.agents/skills/<slug>`, the Claude Code link, the marker row,
//!    a `managed` row whose original paths are the restored folders). With a
//!    full runner nothing more is done: the runner's discovery finds the
//!    folder at its path and takes it over as the user's own skill.
//!
//! Whole-Mac restore afterwards sees one `managed` row whose original paths
//! are the skill's original paths, so the skill goes back there once, with
//! its current content; the removed row and its backups are gone, so nothing
//! restores it a second time.
//!
//! Nothing is ever written over: if `~/.agents/skills/<slug>`, the Claude
//! Code path, an original path (holding anything but this skill's content),
//! a marker row or a live row of the name exists, or a plugin owns the name,
//! the answer is `NameTaken` and nothing changes.
//!
//! Crash safety: step 1 is whole-Mac restore's own per-item code, decided
//! from the disk (an original that already holds the content counts as
//! done), so a run cut short is finished by running Add back again (or by
//! whole-Mac restore). A crash between the two steps leaves the skill at its
//! original path, unmanaged, nothing lost; the next Refresh manages it.

use super::super::conversion::{recover_free_mode_conversions, recover_interrupted};
use super::super::marker::is_already_marked;
use super::lock::try_lock_commands;
use super::ops::{is_real_dir, owning_plugin, parse_record, recover_ops, OpHooks};
use super::paths::{canonical_path, claude_link_path, exists_no_follow, inside, mask, skey, tilde};
use super::record::{backups_named_by, info_of, market_of, row_id, PendingInfo};
use super::recover::recover_pending_locked;
use super::restore::{classify, is_installed_hash, restore_one_locked};
use super::{LocalOutcome, LocalResult, SkillSource, REMOVED_STASH_KIND};
use anyhow::Result;
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem},
    safe_path::validate_single_component,
    skill_tree::survey_full,
    state::AppState,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use time::format_description::well_known::Rfc3339;

/// One tool in the Archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveItem {
    /// The `local_items` row id: `skill:shared:<slug>`,
    /// `removed:<slug>:<token>` or `removed-plugin:<name>@<marketplace>:<token>`.
    /// What `restore-one` takes.
    pub id: String,
    /// `skill`, or `plugin` for a Claude Code plugin removed in free mode.
    pub kind: String,
    pub name: String,
    /// When it was removed (RFC 3339), or `None` when the record does not say.
    pub removed_at: Option<String>,
    /// The `~`-masked backup folder it is added back from.
    pub backup: String,
}

/// Everything in the Archive, newest removal first. Read-only: reads the rows
/// on `conn` (which may be a read-only connection) and looks at the backup
/// folders; writes nothing.
pub fn archive_items(conn: &Connection, root: &Path, home: &Path) -> Result<Vec<ArchiveItem>> {
    let mut items = Vec::new();
    for row in local_state::list(conn)? {
        if let Some((name, backup)) = super::claude_plugin_remove::archived(&row, root) {
            items.push(ArchiveItem {
                id: row.id.clone(),
                kind: "plugin".into(),
                removed_at: removed_at(&row),
                name,
                backup: tilde(home, &backup),
            });
            continue;
        }
        let Some(backup) = archived_backup(&row, root) else {
            continue;
        };
        items.push(ArchiveItem {
            id: row.id.clone(),
            kind: "skill".into(),
            name: row.slug.clone(),
            removed_at: removed_at(&row),
            backup: tilde(home, &backup),
        });
    }
    items.sort_by(|a, b| b.removed_at.cmp(&a.removed_at).then(a.id.cmp(&b.id)));
    Ok(items)
}

/// When the row was removed (RFC 3339), when the record says.
fn removed_at(row: &LocalItem) -> Option<String> {
    time::OffsetDateTime::parse(&row.changed_at, &Rfc3339)
        .ok()
        .map(|_| row.changed_at.clone())
}

/// The backup an archived row is added back from, or `None` when the row is
/// not in the Archive (see the module docs). Read-only.
fn archived_backup(row: &LocalItem, root: &Path) -> Option<PathBuf> {
    let slug = row.slug.as_str();
    validate_single_component("skill name", slug).ok()?;
    let shape = match row.kind.as_str() {
        "skill" => row.id == row_id(slug),
        k if k == REMOVED_STASH_KIND => row.id.starts_with(&format!("removed:{slug}:")),
        _ => false,
    };
    if !shape || row.state != "removed" {
        return None;
    }
    let rec = parse_record(row.prev_value.as_deref()).filter(|r| r.op.is_none())?;
    let backups_root = root.join("restore-backups");
    let backup = PathBuf::from(rec.removed_backup?);
    if !is_real_dir(&backups_root) || !inside(&backups_root, &backup) || !is_real_dir(&backup) {
        return None;
    }
    match market_of(row) {
        Some(prov) => {
            if prov.part_of.is_some() {
                return None;
            }
            // Only a removed tree that held the user's edits; one that cannot
            // be read is offered (it may hold them).
            let pristine =
                survey_full(&backup).is_ok_and(|sv| is_installed_hash(&prov, &sv.tree_hash));
            (!pristine).then_some(backup)
        }
        None => (!row.original_paths.is_empty()).then_some(backup),
    }
}

/// Where Add back puts the tree: the row's original paths, or for a skill
/// installed from a linked repo `~/.agents/skills/<slug>`. Pure.
fn targets(row: &LocalItem, home: &Path) -> Vec<PathBuf> {
    if market_of(row).is_some() {
        vec![canonical_path(home, &row.slug)]
    } else {
        row.original_paths.iter().map(PathBuf::from).collect()
    }
}

/// Why the name is in use, or `None` when Add back may go ahead. Read-only.
fn name_taken(conn: &Connection, home: &Path, row: &LocalItem, backup: &Path) -> Option<String> {
    let slug = row.slug.as_str();
    let canonical = canonical_path(home, slug);
    let link = claude_link_path(home, slug);
    let taken = |p: &Path| {
        format!(
            "{} is in use. Nothing was changed; move it away or remove that skill first, then add {slug} back.",
            tilde(home, p)
        )
    };
    let live = local_state::get(conn, &row_id(slug))
        .ok()
        .flatten()
        .is_some_and(|r| r.state != "removed");
    if live {
        return Some(format!(
            "Scenery manages another skill named {slug} now. Nothing was changed; remove that one first, then add this one back."
        ));
    }
    if let Some(plugin) = owning_plugin(conn, home, slug) {
        return Some(format!(
            "The name {slug} is in use by the {plugin} plugin. Nothing was changed."
        ));
    }
    if is_already_marked(conn, &skey(&canonical)).unwrap_or(true) {
        return Some(taken(&canonical));
    }
    let targets = targets(row, home);
    let (_, _, held) = classify(backup, &targets);
    if let Some(p) = held.first() {
        return Some(taken(p));
    }
    for p in [&canonical, &link] {
        if exists_no_follow(p) && !targets.iter().any(|t| t == p) {
            return Some(taken(p));
        }
    }
    None
}

/// Add one archived tool back (see the module docs). `under_runner`: a full
/// runner manages this Mac, so its own conversions are left alone and the
/// tree is only put back at its path.
pub fn restore_one(state: &AppState, home: &Path, id: &str, under_runner: bool) -> LocalResult {
    if id.starts_with(super::REMOVED_PLUGIN_PREFIX) {
        return super::claude_plugin_remove::restore_one(state, home, id, under_runner);
    }
    let placed = match put_back(state, home, id, under_runner) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let shown: Vec<String> = placed.paths.iter().map(|p| tilde(home, p)).collect();
    let mut notes = String::new();
    for s in &placed.set_aside {
        notes.push_str(&format!(
            " Your edits from an earlier version are kept at {s}."
        ));
    }
    if under_runner {
        return LocalResult::new(
            id,
            LocalOutcome::Restored,
            format!(
                "Put back at {}. Scenery picks it up on its next sync.{notes}",
                shown.join(", ")
            ),
        );
    }
    let sources: Vec<SkillSource> = placed
        .paths
        .iter()
        .enumerate()
        .map(|(i, p)| SkillSource {
            id: format!("{id}#{i}"),
            path: p.clone(),
            expected_hash: None,
        })
        .collect();
    // The removed tree (the content in use when it was removed) is the copy
    // kept, whatever the order of the paths: the others hold what a choice
    // gave back to their own paths, or a sidecar of the user's.
    let keep = sources
        .iter()
        .find(|s| s.path == placed.tree)
        .or(sources.first())
        .map(|s| s.id.clone());
    let results = super::manage_skill(state, home, &placed.slug, &sources, keep.as_deref());
    let managed = !results.is_empty() && results.iter().all(|r| r.result == LocalOutcome::Managed);
    if managed && (placed.tree_not_original || !placed.kept.is_empty()) {
        if let Err(e) = carry_into_record(state, home, &placed) {
            // Nothing is lost: the backups stay, unnamed (restore keeps them).
            tracing::warn!(error = %e, "restore-one: the kept copies could not be named in the record");
        }
    }
    match results.iter().find(|r| r.result != LocalOutcome::Managed) {
        None if !results.is_empty() => LocalResult::new(
            id,
            LocalOutcome::Restored,
            format!("Added back. It is in every AI client on this Mac again.{notes}"),
        ),
        other => LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!(
                "It is back at {}, but Scenery could not manage it: {} Nothing was lost; refresh to try again.",
                shown.join(", "),
                other.map(|r| r.message.as_str()).unwrap_or("no result.")
            ),
        ),
    }
}

/// What step 1 put where.
struct Placed {
    slug: String,
    paths: Vec<PathBuf>,
    set_aside: Vec<String>,
    /// Where the removed tree went (the copy managed again).
    tree: PathBuf,
    /// The tree had no original path of its own and went to
    /// `~/.agents/skills/<slug>`: that path is no original of the new record.
    tree_not_original: bool,
    /// Backups of content a choice kept aside, carried into the new record.
    kept: Vec<String>,
}

/// After step 2: the new `managed` record names what the removed record kept
/// aside, and (when the tree had no original path) `~/.agents/skills/<slug>`
/// is no original: its backup is kept aside instead, as before the removal.
fn carry_into_record(state: &AppState, home: &Path, placed: &Placed) -> Result<()> {
    let _lock = try_lock_commands(state)?
        .ok_or_else(|| anyhow::anyhow!("another Scenery command is running"))?;
    let conn = Connection::open(&state.db_path)?;
    let slug = placed.slug.as_str();
    let Some(mut row) = local_state::get(&conn, &row_id(slug))? else {
        anyhow::bail!("the record is gone");
    };
    if row.state != "managed" {
        anyhow::bail!("the record is not managed");
    }
    let mut info: PendingInfo = serde_json::from_str(row.prev_value.as_deref().unwrap_or("{}"))?;
    if placed.tree_not_original {
        let key = skey(&canonical_path(home, slug));
        row.original_paths.retain(|p| *p != key);
        info.replaced.remove(&key);
        if let Some(b) = info.backups.remove(&key) {
            info.kept.push(b);
        }
    }
    for b in &placed.kept {
        if !info.kept.contains(b) {
            info.kept.push(b.clone());
        }
    }
    row.prev_value = Some(serde_json::to_string(&info)?);
    local_state::upsert(&conn, &row)?;
    Ok(())
}

/// Step 1, under the command lock. `Err` is the final result.
fn put_back(
    state: &AppState,
    home: &Path,
    id: &str,
    under_runner: bool,
) -> std::result::Result<Placed, LocalResult> {
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, mask(home, &m));
    let not_found = || {
        LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "This is not in the Archive (its backup may have been deleted); nothing was changed.",
        )
    };
    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => return Err(fail("Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.".into())),
        Err(e) => return Err(fail(format!("Could not take the Scenery lock: {e:#}. Nothing was changed."))),
    };
    if under_runner {
        recover_free_mode_conversions(state);
    } else {
        recover_interrupted(state);
    }
    let root = state.root_dir.as_std_path();
    let conn = Connection::open(&state.db_path).map_err(|e| {
        fail(format!(
            "Could not open Scenery's state: {e}. Nothing was changed."
        ))
    })?;
    let earlier = recover_pending_locked(root, home, &conn)
        .into_iter()
        .chain(recover_ops(state, home, &conn, &OpHooks::real()));
    for r in earlier {
        if r.id == id && r.result == LocalOutcome::Failed {
            return Err(fail(format!(
                "An earlier interrupted command on this skill could not be finished: {} Nothing new was changed.",
                r.message
            )));
        }
    }
    let row = match local_state::get(&conn, id) {
        Ok(Some(r)) => r,
        Ok(None) => return Err(not_found()),
        Err(e) => {
            return Err(fail(format!(
                "Could not read Scenery's records: {e:#}. Nothing was changed."
            )))
        }
    };
    let Some(backup) = archived_backup(&row, root) else {
        return Err(not_found());
    };
    if under_runner && market_of(&row).is_some() {
        return Err(LocalResult::new(
            id,
            LocalOutcome::Refused,
            "This skill came from a linked repository, which Scenery manages only without a runner. Nothing was changed.",
        ));
    }
    if let Some(why) = name_taken(&conn, home, &row, &backup) {
        return Err(LocalResult::new(id, LocalOutcome::NameTaken, why));
    }
    // What a choice left: paths that get their own backup back, and content
    // kept aside (free mode carries it into the new record).
    let choice = info_of(&row).unwrap_or_default();
    let kept: Vec<String> = if under_runner {
        Vec::new()
    } else {
        choice.kept.clone()
    };
    let mut tree_paths: Vec<PathBuf> = targets(&row, home)
        .into_iter()
        .filter(|p| !choice.replaced.contains_key(&skey(p)))
        .collect();
    let tree_not_original = tree_paths.is_empty();
    if tree_not_original {
        tree_paths.push(canonical_path(home, &row.slug));
    }
    let named: Vec<String> = backups_named_by(&row)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| !kept.contains(b))
        .collect();
    let mut set_aside = Vec::new();
    if let Err(why) = restore_one_locked(state, home, &conn, &row, &mut set_aside, !under_runner) {
        return Err(fail(format!(
            "Not added back: {why} It is still in the Archive; nothing was lost."
        )));
    }
    // The backups whole-Mac restore would purge after restoring this row: the
    // removed tree's and the originals' (their content is back in place).
    for b in &named {
        if let Err(e) = super::drop_used_backup(state, Path::new(b)) {
            tracing::warn!(error = %e, "restore-one: a used backup could not be deleted");
        }
    }
    let mut paths: Vec<PathBuf> = targets(&row, home);
    if tree_not_original {
        paths.push(tree_paths[0].clone());
    }
    paths.retain(|p| is_real_dir(p));
    Ok(Placed {
        slug: row.slug.clone(),
        paths,
        set_aside,
        tree: tree_paths[0].clone(),
        tree_not_original,
        kept,
    })
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "archive_tests.rs"]
mod tests;
