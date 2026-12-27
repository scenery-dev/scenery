//! The manage plan ([`run`]: checks, plan, backups) and its execution
//! ([`execute`]: pending record, staged swap, marker row, asides, link,
//! `managed` row). The order of the steps is the order in the module docs of
//! [`super`]; each step below is one named function.

use super::super::conversion::{recover_interrupted, Conversion};
use super::super::links::{link_is_intact, LinkMode};
use super::super::marker::{
    db_ownership, delete_marker_row, insert_db_marker, is_already_marked, set_marker_provenance,
    write_file_marker_with, DbOwnership, ManagedPathMarker, Provenance, HASH_VERSION_TREE,
    ORIGIN_LOCAL_MANAGED,
};
use super::compare::{fp, tree_equal};
use super::fsops::{
    back_up_local, drop_aside, move_dir, remove_any, sync_dir_modes, SourceChangedDuringCopy,
};
use super::lock::try_lock_commands;
use super::ops::{parse_record, recover_ops, OpHooks};
use super::paths::{
    canonical_path, claude_link_path, exists_no_follow, in_managed_folder, mask, missing_ancestors,
    same_path, skey, tilde,
};
use super::record::{managed_record, persist, prior_item, row_id, PendingInfo};
use super::recover::{recover_pending_locked, undo, Rollback};
use super::{Hooks, LocalOutcome, LocalResult, SkillSource, Stage, REMOVED_STASH_KIND, SIDECAR};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{sha256_hex, RestoreJournal},
    safe_copy::{copy_tree, unique_token},
    safe_path::validate_single_component,
    skill_tree::survey,
    state::AppState,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use tracing::warn;

// ── Result helpers ──────────────────────────────────────────────────────────────

type Out = [Option<LocalResult>];

fn set(out: &mut Out, i: usize, sources: &[SkillSource], r: LocalOutcome, msg: impl Into<String>) {
    out[i] = Some(LocalResult::new(&sources[i].id, r, msg));
}

fn fill_unset(out: &mut Out, sources: &[SkillSource], r: LocalOutcome, msg: &str) {
    for i in 0..out.len() {
        if out[i].is_none() {
            set(out, i, sources, r.clone(), msg);
        }
    }
}

fn fill_idx(
    out: &mut Out,
    idx: &[usize],
    sources: &[SkillSource],
    r: LocalOutcome,
    msg: &str,
    candidates: Vec<String>,
) {
    for &i in idx {
        let mut res = LocalResult::new(&sources[i].id, r.clone(), msg);
        res.candidates = candidates.clone();
        out[i] = Some(res);
    }
}

// ── Entry ───────────────────────────────────────────────────────────────────────

/// [`super::manage_skill`] with injectable hooks (tests replace them).
pub(super) fn manage_skill_with(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
) -> Vec<LocalResult> {
    let mut out: Vec<Option<LocalResult>> = vec![None; sources.len()];
    run(state, home, slug, sources, keep, hooks, &mut out);
    out.into_iter()
        .enumerate()
        .map(|(i, r)| {
            r.unwrap_or_else(|| {
                LocalResult::new(
                    &sources[i].id,
                    LocalOutcome::Failed,
                    "Internal error: no result was produced. Nothing was changed.",
                )
            })
        })
        .collect()
}

/// Where the kept tree goes.
pub(super) enum Plan {
    /// The canonical copy is already Scenery's; only the other copies fold in.
    Existing,
    /// The canonical path holds one of the sources (the user's own copy).
    InPlace,
    /// Nothing at the canonical path yet.
    Create,
    /// The canonical copy is Scenery's and the user chose another copy's
    /// content for it: the canonical copy is backed up and replaced.
    Replace,
}

/// What [`choose_plan`] decided.
pub(super) struct Choice {
    plan: Plan,
    /// The source whose content wins (none: the canonical copy stays).
    winner: Option<usize>,
    /// Sources whose content differs from the copy kept: each is set aside
    /// so restore puts it back (see `PendingInfo::replaced`).
    losers: Vec<usize>,
}

/// Everything `execute` (and the in-process undo) needs.
pub(super) struct Ctx<'a> {
    pub(super) state: &'a AppState,
    pub(super) home: &'a Path,
    pub(super) slug: &'a str,
    pub(super) sources: &'a [SkillSource],
    pub(super) todo: &'a [usize],
    pub(super) winner: Option<usize>,
    pub(super) plan: &'a Plan,
    pub(super) canonical: &'a Path,
    pub(super) claude_link: &'a Path,
    /// The Claude path already resolves to the canonical directory.
    pub(super) link_already_ok: bool,
    pub(super) conn: &'a Connection,
    pub(super) backups: &'a [(PathBuf, camino::Utf8PathBuf)],
    pub(super) hooks: &'a Hooks,
    /// Sources set aside because they differ from the copy kept.
    pub(super) losers: &'a [usize],
    /// [`Plan::Replace`]: the managed copy's marker row before the run.
    pub(super) prior_marker: Option<super::record::PriorMarker>,
}

#[allow(clippy::too_many_arguments)]
fn run(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
    out: &mut Out,
) {
    if let Err(e) = validate_single_component("skill name", slug) {
        fill_unset(out, sources, LocalOutcome::Unsupported, &format!("{e}"));
        return;
    }
    // One `scenery local` at a time (the existing skill-removal file lock).
    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                "Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.",
            );
            return;
        }
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not take the Scenery lock: {}. Nothing was changed.",
                    mask(home, &format!("{e:#}"))
                ),
            );
            return;
        }
    };
    // Finish or undo anything a crash left half done.
    recover_interrupted(state);

    let canonical = canonical_path(home, slug);
    let claude_link = claude_link_path(home, slug);

    let Some(conn) = open_state(state, home, sources, out) else {
        return;
    };
    if !recover_earlier_attempts(state, home, slug, &conn, sources, out) {
        return;
    }
    if let Some(plugin) = super::ops::owning_plugin(&conn, home, slug) {
        for i in 0..out.len() {
            if out[i].is_none() {
                let msg = super::ops::refusal(&conn, &sources[i].id, slug, &plugin);
                set(out, i, sources, LocalOutcome::Unsupported, &msg);
            }
        }
        return;
    }

    let canon_is_dir = fs::symlink_metadata(&canonical)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let own = if canon_is_dir {
        db_ownership(&conn, "skill", &canonical)
    } else {
        DbOwnership::Untracked
    };
    // A copy a full runner took over (marker `auto_managed`) and left behind
    // after it went away, with no free-mode record: free mode takes it over
    // like any copy the user has, its current content being its original
    // (restore leaves it in place). Its marker row is put back on an undo.
    let leftover = matches!(own, DbOwnership::Verified | DbOwnership::EditedOwn)
        && is_runner_leftover(&conn, slug, &canonical);
    let own = if leftover {
        DbOwnership::Untracked
    } else {
        own
    };
    let ours = matches!(own, DbOwnership::Verified | DbOwnership::EditedOwn);

    // Free mode's own managed copy takes part in a choice with a differing
    // copy as one more source. When the caller did not list it, it stands
    // in under its inventory id; its result is not reported.
    let named = sources.iter().any(|s| same_path(&s.path, &canonical));
    if (ours || leftover) && !named {
        let mut ext: Vec<SkillSource> = sources
            .iter()
            .map(|s| SkillSource {
                id: s.id.clone(),
                path: s.path.clone(),
                expected_hash: s.expected_hash.clone(),
            })
            .collect();
        ext.push(SkillSource {
            id: row_id(slug),
            path: canonical.clone(),
            expected_hash: None,
        });
        let mut ext_out: Vec<Option<LocalResult>> = vec![None; ext.len()];
        let at = Paths {
            canonical: &canonical,
            claude_link: &claude_link,
            leftover,
        };
        plan_and_run(
            state,
            home,
            slug,
            &ext,
            keep,
            hooks,
            &mut ext_out,
            &conn,
            own,
            at,
        );
        for (i, r) in ext_out.into_iter().take(out.len()).enumerate() {
            out[i] = r;
        }
        return;
    }
    let at = Paths {
        canonical: &canonical,
        claude_link: &claude_link,
        leftover,
    };
    plan_and_run(state, home, slug, sources, keep, hooks, out, &conn, own, at);
}

/// The canonical and Claude Code paths of the slug.
#[derive(Clone, Copy)]
struct Paths<'a> {
    canonical: &'a Path,
    claude_link: &'a Path,
    /// The canonical copy is a full runner's leftover ([`is_runner_leftover`]).
    leftover: bool,
}

/// Is the copy at `canonical` one a full runner took over and left behind:
/// its marker row is `auto_managed` and free mode has no row for the name?
/// Read-only.
fn is_runner_leftover(conn: &Connection, slug: &str, canonical: &Path) -> bool {
    let origin = super::super::marker::marker_provenance(conn, &skey(canonical)).origin;
    origin.as_deref() == Some(super::super::marker::ORIGIN_AUTO_MANAGED)
        && matches!(local_state::get(conn, &row_id(slug)), Ok(None))
}

/// Is the managed copy one the user may replace by choosing another copy:
/// free mode's own (`local_managed` marker), its row `managed`, not installed
/// from a linked repo? Read-only.
fn choosable_managed(conn: &Connection, slug: &str, canonical: &Path) -> bool {
    let origin = super::super::marker::marker_provenance(conn, &skey(canonical)).origin;
    if origin.as_deref() != Some(ORIGIN_LOCAL_MANAGED) {
        return false;
    }
    match local_state::get(conn, &row_id(slug)) {
        Ok(Some(row)) => row.state == "managed" && super::record::market_of(&row).is_none(),
        _ => false,
    }
}

/// The marker row at `canonical`, for an undo to put back. Read-only.
fn read_prior_marker(conn: &Connection, canonical: &Path) -> Result<super::record::PriorMarker> {
    let key = skey(canonical);
    let row_key = crate::managed_paths::marker::marker_key(conn, &key)
        .context("could not read the ownership record of the shared copy")?;
    let (source_sha256, migrated_at, installation_id): (String, String, Option<String>) = conn
        .query_row(
            "SELECT source_sha256, migrated_at, installation_id FROM managed_path_markers WHERE path = ?1",
            [row_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .context("could not read the ownership record of the shared copy")?;
    let prov = super::super::marker::marker_provenance(conn, &key);
    Ok(super::record::PriorMarker {
        source_sha256,
        migrated_at,
        origin: prov.origin,
        tree_hash: prov.tree_hash,
        hash_version: prov.hash_version,
        installation_id,
        skill_id: prov.skill_id,
        skill_uuid: prov.skill_uuid,
    })
}

/// The rest of [`run`]: classify, check, choose, back up, execute, report.
#[allow(clippy::too_many_arguments)]
fn plan_and_run(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
    out: &mut Out,
    conn: &Connection,
    own: DbOwnership,
    at: Paths,
) {
    let Paths {
        canonical,
        claude_link,
        leftover,
    } = at;
    let (canonical, claude_link) = (canonical.to_path_buf(), claude_link.to_path_buf());
    let ours = matches!(own, DbOwnership::Verified | DbOwnership::EditedOwn);

    let live = classify_sources(home, slug, sources, ours, &canonical, out);
    if live.is_empty() {
        return;
    }
    let Some(hashes) = check_unchanged(home, sources, &live, out) else {
        return;
    };

    // Sources that are already the managed canonical copy are a no-op.
    let mut todo: Vec<usize> = Vec::new();
    for &i in &live {
        if ours && same_path(&sources[i].path, &canonical) {
            set(out, i, sources, LocalOutcome::Managed, "already managed");
        } else {
            todo.push(i);
        }
    }
    if todo.is_empty() {
        return;
    }

    // An edited catalog copy is the member's unpublished work: refuse like a
    // mismatch, never overwrite it.
    if matches!(own, DbOwnership::HashMismatch | DbOwnership::EditedCatalog) {
        fill_idx(
            out,
            &todo,
            sources,
            LocalOutcome::Unsupported,
            "This skill is tracked by another Scenery mode; left as it is.",
            vec![],
        );
        return;
    }

    let canon_src = ours
        .then(|| {
            live.iter()
                .copied()
                .find(|&i| same_path(&sources[i].path, &canonical))
        })
        .flatten()
        .filter(|_| choosable_managed(conn, slug, &canonical));
    let pick = Pick {
        ours,
        canon_src,
        keep,
    };
    let Some(Choice {
        plan,
        winner,
        losers,
    }) = choose_plan(home, sources, &todo, &pick, &canonical, &hashes, out)
    else {
        return;
    };
    let mut prior_marker = None;
    if leftover {
        // The runner's marker row goes back as it was if this run is undone.
        match read_prior_marker(conn, &canonical) {
            Ok(m) => prior_marker = Some(m),
            Err(e) => {
                fill_idx(
                    out,
                    &todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!("{}. Nothing was changed.", mask(home, &format!("{e:#}"))),
                    vec![],
                );
                return;
            }
        }
    }
    if let (Plan::Replace, Some(c)) = (&plan, canon_src) {
        // An undo puts the managed copy's marker row back as it is now.
        match read_prior_marker(conn, &canonical) {
            Ok(m) => prior_marker = Some(m),
            Err(e) => {
                let mut idx = todo.clone();
                idx.push(c);
                fill_idx(
                    out,
                    &idx,
                    sources,
                    LocalOutcome::Failed,
                    &format!("{}. Nothing was changed.", mask(home, &format!("{e:#}"))),
                    vec![],
                );
                return;
            }
        }
        // The shared copy is backed up and replaced like any other source.
        out[c] = None;
        todo.push(c);
    }
    let Some(link_already_ok) =
        check_claude_path(home, sources, &todo, &canonical, &claude_link, out)
    else {
        return;
    };

    // Which copies end up different from the one kept (reported per source).
    let reference = match winner {
        Some(w) => fp(&sources[w].path),
        None => fp(&canonical),
    };
    let replaced: Vec<bool> = todo
        .iter()
        .map(|&i| fp(&sources[i].path) != reference || fp(&sources[i].path).is_none())
        .collect();

    // A removed skill of this name keeps its record (and so its backup)
    // under its own row: restore still brings it back.
    if let Err(e) = stash_removed_row(conn, slug) {
        fill_idx(
            out,
            &todo,
            sources,
            LocalOutcome::Failed,
            &format!(
                "Could not keep the record of the removed {slug}: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ),
            vec![],
        );
        return;
    }
    if (hooks.crash)(Stage::AfterStash) {
        fill_idx(
            out,
            &todo,
            sources,
            LocalOutcome::Failed,
            "simulated crash",
            vec![],
        );
        return;
    }

    let Some(backups) = back_up_sources(state, home, slug, sources, &todo, out) else {
        return;
    };
    let kept = backup_locations(home, &backups);

    let ctx = Ctx {
        state,
        home,
        slug,
        sources,
        todo: &todo,
        winner,
        plan: &plan,
        canonical: &canonical,
        claude_link: &claude_link,
        link_already_ok,
        conn,
        backups: &backups,
        hooks,
        losers: &losers,
        prior_marker,
    };
    let mut info = PendingInfo::default();
    let mut notes: Vec<String> = Vec::new();
    let result = execute(&ctx, &mut info, &mut notes);
    report(&ctx, result, &mut info, &notes, &replaced, &kept, out);
    // The managed copy the user chose to keep, once the others are set aside.
    let done = todo.iter().all(|&i| {
        out[i]
            .as_ref()
            .is_some_and(|r| r.result == LocalOutcome::Managed)
    });
    if let (Plan::Existing, Some(c), false, true) = (&plan, canon_src, losers.is_empty(), done) {
        set(
            out,
            c,
            sources,
            LocalOutcome::Managed,
            "Kept. This copy stays in use.",
        );
    }
}

/// Open `state.db`; on failure every source is `Failed`.
fn open_state(
    state: &AppState,
    home: &Path,
    sources: &[SkillSource],
    out: &mut Out,
) -> Option<Connection> {
    match Connection::open(&state.db_path) {
        Ok(c) => Some(c),
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not open Scenery's state: {}. Nothing was changed.",
                    mask(home, &e.to_string())
                ),
            );
            None
        }
    }
}

/// Undo interrupted manages first; `false` (sources `Failed`) when this
/// slug's own earlier attempt could not be undone.
fn recover_earlier_attempts(
    state: &AppState,
    home: &Path,
    slug: &str,
    conn: &Connection,
    sources: &[SkillSource],
    out: &mut Out,
) -> bool {
    let mut recovered = recover_pending_locked(state.root_dir.as_std_path(), home, conn);
    recovered.extend(recover_ops(state, home, conn, &OpHooks::real()));
    if let Some(bad) = recovered
        .iter()
        .find(|r| r.result == LocalOutcome::Failed && r.id == row_id(slug))
    {
        fill_unset(
            out,
            sources,
            LocalOutcome::Failed,
            &format!(
                "An earlier interrupted attempt on this skill could not be fully undone: {} Nothing new was changed.",
                bad.message
            ),
        );
        return false;
    }
    // A turned-off skill (or one still mid-operation) owns this slug: its
    // only copy is in Scenery's data folder. Never replace its row.
    let row = local_state::get(conn, &row_id(slug));
    if matches!(&row, Ok(Some(r)) if r.state == local_state::STATE_SYNCED) {
        fill_unset(out, sources, LocalOutcome::Refused, super::SYNCED_MSG);
        return false;
    }
    let blocked = match row {
        Ok(Some(row)) => {
            row.state == "disabled"
                || parse_record(row.prev_value.as_deref()).is_some_and(|r| r.op.is_some())
        }
        // An unreadable row fails later, when manage reads it as the prior row.
        Ok(None) | Err(_) => false,
    };
    if blocked {
        fill_unset(
            out,
            sources,
            LocalOutcome::Refused,
            "This skill is turned off in Scenery. Turn it on (or remove it) first; nothing was changed.",
        );
        return false;
    }
    true
}

/// If the row of `slug` is `removed`, move it to a row of its own (kind
/// [`REMOVED_STASH_KIND`], id `removed:<slug>:<token>`) in one transaction,
/// so managing the name again never drops the removed skill's record or its
/// backup. Touches only `local_items`.
pub(super) fn stash_removed_row(conn: &Connection, slug: &str) -> Result<()> {
    let Some(row) = local_state::get(conn, &row_id(slug))? else {
        return Ok(());
    };
    if row.state != "removed" {
        return Ok(());
    }
    let stash = LocalItem {
        id: format!("removed:{slug}:{}", unique_token()),
        kind: REMOVED_STASH_KIND.to_string(),
        ..row.clone()
    };
    let tx = conn.unchecked_transaction()?;
    local_state::upsert(&tx, &stash)?;
    local_state::delete(&tx, &row.id)?;
    tx.commit()?;
    Ok(())
}

/// Classify each source; returns the ones that can be managed. A symlink is
/// checked before anything else (R2).
fn classify_sources(
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    ours: bool,
    canonical: &Path,
    out: &mut Out,
) -> Vec<usize> {
    let mut live: Vec<usize> = Vec::new();
    for (i, s) in sources.iter().enumerate() {
        match fs::symlink_metadata(&s.path) {
            Err(_) => set(
                out,
                i,
                sources,
                LocalOutcome::NotFound,
                "Not found; nothing was changed.",
            ),
            Ok(m) if m.file_type().is_symlink() => {
                if ours && link_is_intact(canonical, &s.path).unwrap_or(false) {
                    set(out, i, sources, LocalOutcome::Managed, "already managed");
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "linked from elsewhere; left as it is",
                    );
                }
            }
            Ok(m) if !m.is_dir() => set(
                out,
                i,
                sources,
                LocalOutcome::Unsupported,
                "Not a skill folder; left as it is.",
            ),
            Ok(_) if !in_managed_folder(home, slug, &s.path) => set(
                out,
                i,
                sources,
                LocalOutcome::Unsupported,
                "not in a skills folder Scenery manages; left as it is",
            ),
            Ok(_) => {
                let md = fs::symlink_metadata(s.path.join("SKILL.md"));
                if md.map(|m| m.is_file()).unwrap_or(false) {
                    live.push(i);
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "No SKILL.md in this folder; left as it is.",
                    );
                }
            }
        }
    }
    live
}

/// Every source must still be what the scan saw. Returns each live source's
/// tree hash, or `None` once results are set (`Changed` / `Refused` /
/// `Failed`).
fn check_unchanged(
    home: &Path,
    sources: &[SkillSource],
    live: &[usize],
    out: &mut Out,
) -> Option<BTreeMap<usize, String>> {
    let mut hashes: BTreeMap<usize, String> = BTreeMap::new();
    let mut changed: Vec<usize> = Vec::new();
    for &i in live {
        match survey(&sources[i].path) {
            Ok(sv) => {
                if sources[i]
                    .expected_hash
                    .as_deref()
                    .is_some_and(|h| h != sv.tree_hash)
                {
                    changed.push(i);
                }
                hashes.insert(i, sv.tree_hash);
            }
            Err(e) => {
                fill_unset(
                    out,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read {}: {}. Nothing was changed.",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                );
                return None;
            }
        }
    }
    if !changed.is_empty() {
        for &i in live {
            if changed.contains(&i) {
                set(
                    out,
                    i,
                    sources,
                    LocalOutcome::Changed,
                    "This skill changed after it was scanned. Nothing was touched; scan again.",
                );
            } else {
                set(
                    out,
                    i,
                    sources,
                    LocalOutcome::Refused,
                    "not managed because another copy of this skill changed; scan again",
                );
            }
        }
        fill_unset(
            out,
            sources,
            LocalOutcome::Refused,
            "not managed because another copy of this skill changed; scan again",
        );
        return None;
    }
    Some(hashes)
}

/// What the user asked to keep, and what the managed copy is.
struct Pick<'a> {
    /// The canonical copy is Scenery's.
    ours: bool,
    /// The source that is Scenery's managed copy, when the user may replace
    /// it by choosing another copy ([`choosable_managed`]).
    canon_src: Option<usize>,
    keep: Option<&'a str>,
}

/// Decide what wins and where it goes; `None` once results are set
/// (`Conflict` / `Failed`).
fn choose_plan(
    home: &Path,
    sources: &[SkillSource],
    todo: &[usize],
    pick: &Pick,
    canonical: &Path,
    hashes: &BTreeMap<usize, String>,
    out: &mut Out,
) -> Option<Choice> {
    let keep = pick.keep;
    let todo_ids: Vec<String> = todo.iter().map(|&i| sources[i].id.clone()).collect();
    let canonical_in_todo = todo.iter().any(|&i| same_path(&sources[i].path, canonical));
    if pick.ours {
        let canon_hash = match survey(canonical) {
            Ok(sv) => sv.tree_hash,
            Err(e) => {
                fill_idx(
                    out,
                    todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read the managed copy: {}. Nothing was changed.",
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return None;
            }
        };
        if todo.iter().all(|i| hashes[i] == canon_hash) {
            return Some(Choice {
                plan: Plan::Existing,
                winner: None,
                losers: Vec::new(),
            });
        }
        let Some(c) = pick.canon_src else {
            // Not a copy the user can replace (installed from a linked repo,
            // or not free mode's own): nothing to choose between.
            fill_idx(
                out,
                todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "{} is already managed and differs from this copy. Nothing was changed.",
                    tilde(home, canonical)
                ),
                todo_ids,
            );
            return None;
        };
        let differ_from = |h: &String| todo.iter().copied().filter(|i| &hashes[i] != h).collect();
        let kept_same = keep
            .and_then(|k| todo.iter().find(|&&i| sources[i].id == k))
            .is_some_and(|i| hashes[i] == canon_hash);
        if keep == Some(sources[c].id.as_str()) || kept_same {
            // The managed copy stays (or a copy with the same content was
            // chosen); every differing copy is set aside.
            return Some(Choice {
                plan: Plan::Existing,
                winner: None,
                losers: differ_from(&canon_hash),
            });
        }
        if let Some(w) = keep.and_then(|k| todo.iter().copied().find(|&i| sources[i].id == k)) {
            // Another copy's content becomes the managed copy's.
            return Some(Choice {
                plan: Plan::Replace,
                winner: Some(w),
                losers: differ_from(&hashes[&w]),
            });
        }
        let mut candidates = todo_ids;
        candidates.push(sources[c].id.clone());
        let mut idx = todo.to_vec();
        idx.push(c);
        fill_idx(
            out,
            &idx,
            sources,
            LocalOutcome::Conflict,
            &format!(
                "{} is already managed and differs from this copy. Choose which one to keep; nothing was changed.",
                tilde(home, canonical)
            ),
            candidates,
        );
        return None;
    }
    if exists_no_follow(canonical) && !canonical_in_todo {
        fill_idx(
            out,
            todo,
            sources,
            LocalOutcome::Conflict,
            &format!(
                "Something else is already at {}. Nothing was changed.",
                tilde(home, canonical)
            ),
            vec![],
        );
        return None;
    }
    let first = &hashes[&todo[0]];
    let differ = todo.iter().any(|i| &hashes[i] != first);
    let winner = if differ {
        match keep.and_then(|k| todo.iter().copied().find(|&i| sources[i].id == k)) {
            Some(i) => Some(i),
            None => {
                fill_idx(
                    out,
                    todo,
                    sources,
                    LocalOutcome::Conflict,
                    "These copies differ. Choose which one to keep; nothing was changed.",
                    todo_ids,
                );
                return None;
            }
        }
    } else {
        todo.iter()
            .copied()
            .find(|&i| same_path(&sources[i].path, canonical))
            .or(Some(todo[0]))
    };
    let plan = if canonical_in_todo {
        Plan::InPlace
    } else {
        Plan::Create
    };
    // The copies the user did not keep go back to their own paths on restore.
    let losers = match winner {
        Some(w) if differ => todo
            .iter()
            .copied()
            .filter(|i| hashes[i] != hashes[&w])
            .collect(),
        _ => Vec::new(),
    };
    Some(Choice {
        plan,
        winner,
        losers,
    })
}

/// The Claude Code path must be free, one of our sources, or already resolve
/// to the canonical directory. Returns whether it already resolves there
/// (`link_already_ok`), or `None` once results are set (`Conflict`).
fn check_claude_path(
    home: &Path,
    sources: &[SkillSource],
    todo: &[usize],
    canonical: &Path,
    claude_link: &Path,
    out: &mut Out,
) -> Option<bool> {
    let parents_same = match (
        claude_link
            .parent()
            .and_then(|p| scenery_core::path_key::canonical(p).ok()),
        canonical
            .parent()
            .and_then(|p| scenery_core::path_key::canonical(p).ok()),
    ) {
        (Some(a), Some(b)) => scenery_core::path_key::same_place(&a, &b),
        _ => false,
    };
    let mut link_already_ok = parents_same;
    if let Ok(m) = fs::symlink_metadata(claude_link) {
        let ok = if m.file_type().is_symlink() {
            let good = link_is_intact(canonical, claude_link).unwrap_or(false)
                || fs::read_link(claude_link)
                    .map(|t| t == canonical)
                    .unwrap_or(false);
            link_already_ok |= good;
            good
        } else {
            parents_same
                || todo
                    .iter()
                    .any(|&i| same_path(&sources[i].path, claude_link))
        };
        if !ok {
            fill_idx(
                out,
                todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "Something else is already at {}. Nothing was changed.",
                    tilde(home, claude_link)
                ),
                vec![],
            );
            return None;
        }
    }
    Some(link_already_ok)
}

/// Back every source up, recording each before the next step. `None` once
/// results are set (`Failed`, naming backups already taken).
fn back_up_sources(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    todo: &[usize],
    out: &mut Out,
) -> Option<Vec<(PathBuf, camino::Utf8PathBuf)>> {
    let journal = RestoreJournal::for_state(state);
    let mut backups: Vec<(PathBuf, camino::Utf8PathBuf)> = Vec::new();
    for &i in todo {
        let res = back_up_local(&journal, slug, &sources[i].path);
        match res {
            Ok(dest) => {
                // The backup records directory modes too.
                sync_dir_modes(&sources[i].path, dest.as_std_path());
                backups.push((sources[i].path.clone(), dest));
            }
            Err(e) => {
                let tail = if backups.is_empty() {
                    String::new()
                } else {
                    format!(
                        " Backups already taken are kept at {}.",
                        backup_locations(home, &backups)
                    )
                };
                fill_idx(
                    out,
                    todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not back up {}: {}. Nothing was changed.{tail}",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return None;
            }
        }
    }
    Some(backups)
}

/// One result per source from how `execute` ended (undoing on failure).
fn report(
    ctx: &Ctx,
    result: Result<(), Fail>,
    info: &mut PendingInfo,
    notes: &[String],
    replaced: &[bool],
    kept: &str,
    out: &mut Out,
) {
    let Ctx {
        home,
        slug,
        sources,
        todo,
        winner,
        canonical,
        backups,
        ..
    } = *ctx;
    match result {
        Ok(()) => {
            let extra = if notes.is_empty() {
                String::new()
            } else {
                format!(" {}", notes.join(" "))
            };
            for (n, &i) in todo.iter().enumerate() {
                let own_backup = tilde(home, backups[n].1.as_std_path());
                let msg = if matches!(ctx.plan, Plan::Replace)
                    && same_path(&sources[i].path, canonical)
                {
                    format!(
                        "Replaced by the copy you kept. The content it had is backed up at {own_backup}."
                    )
                } else if replaced[n] && winner != Some(i) {
                    format!(
                        "Replaced by the copy you kept ({}). This copy is backed up at {own_backup}.",
                        tilde(home, canonical)
                    )
                } else {
                    format!(
                        "Managed. The shared copy is now {}; Claude Code links to it. The original is backed up at {own_backup}.{extra}",
                        tilde(home, canonical)
                    )
                };
                set(out, i, sources, LocalOutcome::Managed, msg);
            }
        }
        Err(Fail::Crash) => {
            fill_idx(
                out,
                todo,
                sources,
                LocalOutcome::Failed,
                "simulated crash",
                vec![],
            );
        }
        Err(Fail::Changed(c)) => {
            info.changed.push(skey(&sources[c].path));
            let undone = undo(ctx, info);
            let msg = format!(
                "This skill changed while it was being managed. {}",
                finish_undo(undone, kept)
            );
            for &i in todo {
                if i == c {
                    set(out, i, sources, LocalOutcome::Changed, msg.clone());
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Refused,
                        "not managed because another copy of this skill changed; scan again",
                    );
                }
            }
        }
        Err(Fail::Other(reason)) => {
            let undone = undo(ctx, info);
            let msg = format!(
                "Could not manage {slug}: {}. {}",
                mask(home, &reason),
                finish_undo(undone, kept)
            );
            fill_idx(out, todo, sources, LocalOutcome::Failed, &msg, vec![]);
        }
    }
}

fn backup_locations(home: &Path, backups: &[(PathBuf, camino::Utf8PathBuf)]) -> String {
    backups
        .iter()
        .map(|(_, d)| tilde(home, d.as_std_path()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The user-facing sentence for how an undo ended. A complete undo deletes
/// the backups it no longer needs (each checked against the original put
/// back); `kept` names every backup of the attempt, for the case it did not
/// complete.
pub(super) fn finish_undo(rb: Rollback, kept: &str) -> String {
    let notes = if rb.notes.is_empty() {
        String::new()
    } else {
        format!(" {}", rb.notes.join(" "))
    };
    if rb.errs.is_empty() {
        let tail = if rb.kept_backups.is_empty() {
            String::new()
        } else {
            format!(" A backup is kept at {}.", rb.kept_backups.join(", "))
        };
        format!("Everything was put back as it was (checked against the backup).{tail}{notes}")
    } else {
        format!(
            "Putting things back did not fully work ({}). Your originals are safe in the backup at {kept}; the next Scenery command will try again.{notes}",
            rb.errs.join("; ")
        )
    }
}

// ── Execution ───────────────────────────────────────────────────────────────────

/// Why `execute` stopped; every variant but `Crash` is undone by
/// [`super::recover::undo`].
pub(super) enum Fail {
    /// This source (index into `sources`) changed after it was backed up.
    Changed(usize),
    /// A test pretended the process died: no undo.
    Crash,
    Other(String),
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Fail::Other(format!("{e:#}"))
    }
}

fn crash(ctx: &Ctx, st: Stage) -> Result<(), Fail> {
    if (ctx.hooks.crash)(st) {
        Err(Fail::Crash)
    } else {
        Ok(())
    }
}

fn execute(ctx: &Ctx, info: &mut PendingInfo, notes: &mut Vec<String>) -> Result<(), Fail> {
    let touched = !matches!(ctx.plan, Plan::Existing);
    let now = scenery_core::timefmt::now_rfc3339();
    let originals: Vec<String> = ctx
        .todo
        .iter()
        .map(|&i| skey(&ctx.sources[i].path))
        .collect();

    crash(ctx, Stage::AfterBackups)?;
    for &i in ctx.todo.iter() {
        (ctx.hooks.after_backups)(&ctx.sources[i].path);
    }

    write_pending_record(ctx, info, &originals, touched)?;
    crash(ctx, Stage::AfterPendingRow)?;

    // Build the new tree beside the canonical path and swap it in.
    if let (Some(w), true) = (ctx.winner, touched) {
        let (tree_hash, skill_sha) = build_and_swap(ctx, info, notes, &now, w)?;
        write_marker_row(ctx, &now, tree_hash, skill_sha)?;
        crash(ctx, Stage::AfterMarkerRow)?;
    }

    move_sources_aside(ctx, info, &originals)?;
    crash(ctx, Stage::AfterAsides)?;

    link_claude_code(ctx, info, &originals)?;
    crash(ctx, Stage::AfterLink)?;

    finish_managed(ctx, info, &originals, &now)
}

/// The pending record, before the first change to any original.
fn write_pending_record(
    ctx: &Ctx,
    info: &mut PendingInfo,
    originals: &[String],
    touched: bool,
) -> Result<(), Fail> {
    let Ctx {
        slug,
        sources,
        canonical,
        claude_link,
        conn,
        ..
    } = *ctx;
    let prior = prior_item(conn, slug)?;
    info.backups = ctx
        .backups
        .iter()
        .map(|(p, d)| (skey(p), d.to_string()))
        .collect();
    info.canonical_existed = exists_no_follow(canonical);
    info.canonical_touched = touched;
    info.prior = prior;
    info.prior_marker = ctx.prior_marker.clone();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if touched {
        dirs.extend(
            canonical
                .parent()
                .map(missing_ancestors)
                .unwrap_or_default(),
        );
    }
    if !ctx.link_already_ok {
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
    info.winner_backup = ctx
        .winner
        .and_then(|w| info.backups.get(&skey(&sources[w].path)).cloned());
    persist(conn, slug, canonical, originals, info)?;
    Ok(())
}

/// Build the winner's tree in a staging directory beside the canonical path
/// (checked against the winner's backup, plus the sidecar), swap it in under
/// the conversion protocol, check what the swap moved out, commit. Returns
/// the tree hash and the SKILL.md hash for the marker row.
fn build_and_swap(
    ctx: &Ctx,
    info: &PendingInfo,
    notes: &mut Vec<String>,
    now: &str,
    w: usize,
) -> Result<(Option<String>, String), Fail> {
    let Ctx {
        state,
        home,
        slug,
        sources,
        todo,
        canonical,
        hooks,
        ..
    } = *ctx;
    let mut tree_hash: Option<String> = None;
    let mut skill_sha = String::new();
    let src = &sources[w].path;
    if let Some(parent) = canonical.parent() {
        fs::create_dir_all(parent).context("could not create ~/.agents/skills")?;
    }
    let mut conv = Conversion::begin_with(state.root_dir.as_std_path(), slug, canonical, true)
        .context("could not start the conversion")?;

    let winner_backup = info.winner_backup.as_ref().map(PathBuf::from);
    let built = (|| -> Result<Option<bool>, Fail> {
        let stats = copy_tree(src, conv.staging())
            .with_context(|| format!("could not copy {}", tilde(home, src)))?;
        if !stats.skipped_special.is_empty() {
            return Err(Fail::Other(
                "the skill contains a special file (pipe, socket or device) that cannot be copied"
                    .into(),
            ));
        }
        // The staged tree must be exactly what was backed up; if the source
        // changed in between, stop.
        let staged_ok = winner_backup
            .as_deref()
            .is_some_and(|b| tree_equal(conv.staging(), b, None, false));
        if !staged_ok {
            return Ok(None);
        }
        // A sidecar the user's own copy carries is not Scenery's: the
        // backup keeps it, the real sidecar replaces it.
        let theirs = conv.staging().join(SIDECAR);
        let had_sidecar = exists_no_follow(&theirs);
        if had_sidecar {
            remove_any(&theirs).context("could not clear the skill's own marker file")?;
        }
        let sv = survey(conv.staging()).context("could not read the copied skill")?;
        let sha = sha256_hex(
            &fs::read(conv.staging().join("SKILL.md")).context("could not read SKILL.md")?,
        );
        let prov = Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
            tree_hash: Some(sv.tree_hash.clone()),
            hash_version: Some(HASH_VERSION_TREE),
            ..Default::default()
        };
        write_file_marker_with(conv.staging(), None, &sha, now, &prov)
            .context("could not write the marker file")?;
        sync_dir_modes(src, conv.staging());
        tree_hash = Some(sv.tree_hash);
        skill_sha = sha;
        Ok(Some(had_sidecar))
    })();
    match built {
        Ok(Some(true)) => notes.push(
            "A file named .scenery-managed.json that was in the skill was replaced by Scenery's own marker; the original file is in the backup."
                .into(),
        ),
        Ok(Some(false)) => {}
        Ok(None) => {
            conv.rollback();
            return Err(Fail::Changed(w));
        }
        Err(e) => {
            conv.rollback();
            return Err(e);
        }
    }

    (hooks.after_staging)(canonical);
    if let Err(e) = (hooks.before_swap)() {
        conv.rollback();
        return Err(e.into());
    }
    if let Err(e) = conv.swap_prebacked() {
        conv.rollback();
        return Err(e.into());
    }
    if crash(ctx, Stage::AfterSwap).is_err() {
        return Err(Fail::Crash); // `conv` is dropped: the intent stays
    }
    // What the swap moved out of the canonical path (`old`) is removed
    // by `finish`, so it must still equal its backup (rule F). If it
    // changed since, the rollback puts it back verbatim and removes the
    // staged copy.
    if let Some(c) = todo
        .iter()
        .copied()
        .find(|&i| same_path(&sources[i].path, canonical))
    {
        let same = exists_no_follow(conv.old())
            && info
                .backups
                .get(&skey(&sources[c].path))
                .map(Path::new)
                .is_some_and(|b| tree_equal(conv.old(), b, None, true));
        if !same {
            conv.rollback();
            return Err(Fail::Changed(c));
        }
    }
    if let Err(e) = (hooks.before_commit)().and_then(|()| conv.commit_checked()) {
        // Not recorded as committed: put everything back right now, or a
        // later recovery would remove the live canonical directory.
        conv.rollback();
        return Err(e.into());
    }
    crash(ctx, Stage::AfterCommitRecorded)?; // `conv` is dropped: intent is `Marked`
    conv.finish();
    crash(ctx, Stage::AfterCommit)?;
    Ok((tree_hash, skill_sha))
}

/// The marker row, after the commit.
fn write_marker_row(
    ctx: &Ctx,
    now: &str,
    tree_hash: Option<String>,
    skill_sha: String,
) -> Result<(), Fail> {
    let Ctx {
        slug,
        canonical,
        conn,
        ..
    } = *ctx;
    let key = skey(canonical);
    if is_already_marked(conn, &key).unwrap_or(false) {
        // A leftover row without ownership proof (legacy): replace it.
        delete_marker_row(conn, &key)?;
    }
    insert_db_marker(
        conn,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: slug.to_string(),
            installation_id: None,
            source_sha256: skill_sha,
            migrated_at: now.to_string(),
        },
    )?;
    set_marker_provenance(
        conn,
        &key,
        &Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
            tree_hash,
            hash_version: Some(HASH_VERSION_TREE),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// Move the other sources aside (each recorded first), checking each moved
/// tree against its backup.
fn move_sources_aside(ctx: &Ctx, info: &mut PendingInfo, originals: &[String]) -> Result<(), Fail> {
    let Ctx {
        state,
        home,
        slug,
        sources,
        todo,
        canonical,
        conn,
        hooks,
        ..
    } = *ctx;
    for &i in todo.iter() {
        let p = &sources[i].path;
        if same_path(p, canonical) {
            continue;
        }
        // Asides live in the data dir, never inside a skills folder.
        let token_dir = state
            .root_dir
            .as_std_path()
            .join("asides")
            .join(unique_token());
        let aside = token_dir.join(slug);
        info.asides.insert(skey(p), skey(&aside));
        persist(conn, slug, canonical, originals, info)?;
        crash(ctx, Stage::AfterAsideRecorded)?;
        fs::create_dir_all(&token_dir).context("could not create the aside folder")?;
        if let Err(e) = move_dir(hooks, p, &aside) {
            if e.downcast_ref::<SourceChangedDuringCopy>().is_some() {
                return Err(Fail::Changed(i));
            }
            return Err(e
                .context(format!("could not move {} aside", tilde(home, p)))
                .into());
        }
        // Close the window: what was moved must still be what was backed up.
        let same = info
            .backups
            .get(&skey(p))
            .map(Path::new)
            .is_some_and(|b| tree_equal(&aside, b, None, true));
        if !same {
            return Err(Fail::Changed(i));
        }
    }
    Ok(())
}

/// Make the Claude Code symlink (recorded first) unless the path already
/// resolves to the canonical directory. Anything but a real symlink fails.
fn link_claude_code(ctx: &Ctx, info: &mut PendingInfo, originals: &[String]) -> Result<(), Fail> {
    let Ctx {
        home,
        slug,
        canonical,
        claude_link,
        conn,
        hooks,
        ..
    } = *ctx;
    if !ctx.link_already_ok {
        if exists_no_follow(claude_link) {
            return Err(Fail::Other(format!(
                "something appeared at {} while managing",
                tilde(home, claude_link)
            )));
        }
        if let Some(parent) = claude_link.parent() {
            fs::create_dir_all(parent).context("could not create ~/.claude/skills")?;
        }
        // The path is free, so anything link_dir leaves there is its own work.
        info.link_created = true;
        persist(conn, slug, canonical, originals, info)?;
        crash(ctx, Stage::AfterLinkRecorded)?;
        let mode = (hooks.link)(canonical, claude_link);
        if !matches!(mode, Ok(LinkMode::Link)) {
            let _ = remove_any(claude_link);
            info.link_created = false;
        }
        match mode {
            Ok(LinkMode::Link) => {}
            Ok(LinkMode::Copy) => {
                return Err(Fail::Other(
                    "a symlink for Claude Code could not be made on this system".into(),
                ))
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Done: the row becomes `managed`. The aside record stays until the aside
/// copies are deleted (only those equal to their backup), so a crash here is
/// cleaned up later.
fn finish_managed(
    ctx: &Ctx,
    info: &mut PendingInfo,
    originals: &[String],
    now: &str,
) -> Result<(), Fail> {
    let Ctx {
        slug,
        canonical,
        conn,
        ..
    } = *ctx;
    let prior_paths: Vec<String> = info
        .prior
        .as_ref()
        .map(|p| p.original_paths.clone())
        .unwrap_or_default();
    let replacing = matches!(ctx.plan, Plan::Replace);
    let canon_key = skey(canonical);
    let mut original_paths = prior_paths.clone();
    for p in originals {
        // The managed copy replaced by another copy is no original of its own.
        if replacing && *p == canon_key {
            continue;
        }
        if !original_paths.contains(p) {
            original_paths.push(p.clone());
        }
    }
    let managed = |prev: Option<String>| LocalItem {
        id: row_id(slug),
        kind: "skill".into(),
        slug: slug.to_string(),
        state: "managed".into(),
        canonical_path: Some(skey(canonical)),
        original_paths: original_paths.clone(),
        prev_value: prev,
        changed_at: now.to_string(),
    };
    // The row names every backup of this skill's originals (the earlier
    // ones of a row managed before, then this run's) and any aside copies.
    let prior = info
        .prior
        .as_ref()
        .and_then(|p| p.prev_value.as_deref())
        .and_then(|v| serde_json::from_str::<PendingInfo>(v).ok());
    let mut backups = prior
        .as_ref()
        .map(|p| p.backups.clone())
        .unwrap_or_default();
    let mut replaced = prior
        .as_ref()
        .map(|p| p.replaced.clone())
        .unwrap_or_default();
    let mut kept = prior.as_ref().map(|p| p.kept.clone()).unwrap_or_default();
    let mut asides = prior.map(|p| p.asides).unwrap_or_default();
    // A copy the user did not keep goes back to its own path on restore. A
    // path whose pre-Scenery original is already recorded keeps that one;
    // the later copy's backup is kept beside instead.
    let loser_keys: Vec<String> = ctx
        .losers
        .iter()
        .map(|&i| skey(&ctx.sources[i].path))
        .collect();
    for k in &loser_keys {
        let Some(b) = info.backups.get(k) else {
            continue;
        };
        if prior_paths.contains(k) {
            kept.push(b.clone());
        } else {
            replaced.insert(k.clone(), b.clone());
        }
    }
    if replacing {
        // The content that was in use is kept, and every earlier original
        // goes back to what it held before Scenery.
        if let Some(b) = info.backups.get(&canon_key) {
            kept.push(b.clone());
        }
        for o in &prior_paths {
            if let Some(b) = backups.get(o) {
                replaced.entry(o.clone()).or_insert_with(|| b.clone());
            }
        }
        // The kept copy (or one equal to it) at a path whose pre-Scenery
        // original is recorded: that path gets its original back, so this
        // copy's backup is named here, never left unnamed.
        for o in originals {
            if *o == canon_key || !prior_paths.contains(o) || loser_keys.contains(o) {
                continue;
            }
            if let Some(b) = info.backups.get(o) {
                kept.push(b.clone());
            }
        }
    }
    for (k, v) in &info.backups {
        if replacing && *k == canon_key && !prior_paths.contains(k) {
            continue; // named in `kept`
        }
        // A path backed up again keeps its older (pre-Scenery) backup named;
        // the newer one equals the shared copy and is never purged unnamed.
        backups.entry(k.clone()).or_insert_with(|| v.clone());
    }
    asides.extend(info.asides.clone());
    let record = |asides: BTreeMap<String, String>| -> Result<String, Fail> {
        let mut rec = managed_record(backups.clone(), asides);
        rec.replaced = replaced.clone();
        rec.kept = kept.clone();
        Ok(serde_json::to_string(&rec).context("encode the managed record")?)
    };
    local_state::upsert(conn, &managed(Some(record(asides.clone())?)))?;
    crash(ctx, Stage::AfterManaged)?;

    // The aside copies are backed up and replaced; drop them, then the record.
    let mut left = false;
    for (orig, aside) in &info.asides {
        let equal = info
            .backups
            .get(orig)
            .map(Path::new)
            .is_some_and(|b| tree_equal(Path::new(aside), b, None, true));
        if !equal || drop_aside(Path::new(aside)).is_err() {
            warn!(
                "local manage: an aside copy was kept (changed since its backup, or not removable)"
            );
            left = true;
        }
    }
    if !left && !info.asides.is_empty() {
        info.asides.clear();
        let mut rest = asides;
        rest.retain(|_, a| exists_no_follow(Path::new(a)));
        local_state::upsert(conn, &managed(Some(record(rest)?)))?;
    }
    Ok(())
}
