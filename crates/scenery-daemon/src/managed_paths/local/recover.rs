//! Undo and recovery of a free-mode manage. The in-process undo and
//! [`super::recover_pending`] run the same [`rollback_info`], which decides
//! from the disk and never deletes or replaces what the run did not create
//! (rules A, B, F, G); leftover asides of finished manages are cleaned up
//! here too (rule C).

use super::super::conversion::remove_tree;
use super::super::links::link_is_intact;
use super::super::marker::{
    delete_marker_row, insert_db_marker, marker_provenance, set_marker_provenance,
    ManagedPathMarker, Provenance, ORIGIN_LOCAL_MANAGED,
};
use super::compare::{entry_names, fp, has_our_sidecar, is_subset, tree_equal};
use super::fsops::{drop_aside, drop_backup, move_dir, restore_from_backup, set_aside_dir};
use super::manage::Ctx;
use super::paths::{canonical_path, claude_link_path, exists_no_follow, mask, skey, tilde};
use super::record::{
    backups_named_by, managed_record, restore_prior_row, validate_info, PendingInfo, PriorMarker,
};
use super::{is_local_entry, Hooks, LocalOutcome, LocalResult, SIDECAR};
use rusqlite::Connection;
use scenery_core::local_state::STATE_SYNCED;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::RestoreJournal,
    safe_path::validate_single_component,
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// What a rollback did.
#[derive(Default)]
pub(super) struct Rollback {
    /// What could not be undone.
    pub(super) errs: Vec<String>,
    /// Things worth telling the user (content kept beside, left as it is).
    pub(super) notes: Vec<String>,
    /// `~`-masked backups of this attempt that were kept (not shown
    /// redundant); the others were deleted with their journal entries.
    pub(super) kept_backups: Vec<String>,
}

/// In-process undo after a failure: the same code recovery runs. Same safety
/// contract as [`rollback_info`].
pub(super) fn undo(ctx: &Ctx, info: &PendingInfo) -> Rollback {
    rollback_info(
        ctx.state.root_dir.as_std_path(),
        info,
        ctx.slug,
        ctx.canonical,
        ctx.claude_link,
        ctx.conn,
        ctx.home,
    )
}

/// Undo every `pending` skill row and clean up the leftover asides of
/// `managed` rows. The caller holds the command lock. A row whose record
/// does not validate (rule D) is left alone and reported `Failed`; nothing
/// is deleted that [`rollback_info`] / [`clean_leftover_asides`] would not.
pub(super) fn recover_pending_locked(
    root: &Path,
    home: &Path,
    conn: &Connection,
) -> Vec<LocalResult> {
    let rows = match local_state::list(conn) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let backups_hint = tilde(home, &root.join("restore-backups"));
    let mut results = Vec::new();
    for row in rows.into_iter().filter(|r| r.kind == "skill") {
        let pending = row.state == "pending";
        // A skill handed over to sync keeps its manage record: same cleanup.
        let leftover =
            (row.state == "managed" || row.state == STATE_SYNCED) && row.prev_value.is_some();
        if !pending && !leftover {
            continue;
        }
        let fail = |msg: String| LocalResult::new(&row.id, LocalOutcome::Failed, msg);
        let info: PendingInfo = match row
            .prev_value
            .as_deref()
            .map(serde_json::from_str::<PendingInfo>)
        {
            Some(Ok(i)) if leftover && i.asides.is_empty() => continue, // nothing left aside
            Some(Ok(i)) => i,
            None if pending => PendingInfo::default(),
            _ if leftover => continue, // not an aside record
            _ => {
                results.push(fail(format!(
                    "The saved recovery record is not usable, so nothing was changed. Your originals are in the backups under {backups_hint}."
                )));
                continue;
            }
        };
        let unusable = validate_info(&info, &row.slug, root, home)
            .err()
            .or_else(|| {
                validate_single_component("skill name", &row.slug)
                    .err()
                    .map(|e| e.to_string())
            });
        if let Some(why) = unusable {
            results.push(fail(format!(
                "The saved recovery record is not usable ({}), so nothing was changed. Your originals are in the backups under {backups_hint}.",
                mask(home, &why)
            )));
            continue;
        }
        if leftover {
            results.extend(clean_leftover_asides(home, conn, &row, &info));
            continue;
        }
        let canonical = canonical_path(home, &row.slug);
        let claude_link = claude_link_path(home, &row.slug);
        let rb = rollback_info(root, &info, &row.slug, &canonical, &claude_link, conn, home);
        if rb.errs.is_empty() {
            let extra = if rb.notes.is_empty() {
                String::new()
            } else {
                format!(" {}", rb.notes.join(" "))
            };
            results.push(LocalResult::new(
                &row.id,
                LocalOutcome::Restored,
                format!(
                    "An interrupted attempt to manage this skill was undone; your original is back.{extra}"
                ),
            ));
        } else {
            results.push(fail(format!(
                "Could not fully undo an interrupted attempt ({}). Your originals are in the backups.",
                rb.errs.join("; ")
            )));
        }
    }
    sweep_orphan_backups(root, conn);
    results
}

/// The restore journal of the data dir `root`.
fn journal_at(root: &Path) -> Option<RestoreJournal> {
    camino::Utf8PathBuf::from_path_buf(root.to_path_buf())
        .ok()
        .map(RestoreJournal::new)
}

/// Same full-fidelity content (names, types, bytes, link targets)? Both
/// must be readable. Read-only.
fn same_content(a: &Path, b: &Path) -> bool {
    fp(a).is_some_and(|x| fp(b).is_some_and(|y| x == y))
}

/// Free-mode backups no row names (a manage cut short between its backups
/// and its record, or between undoing itself and deleting them): each is
/// deleted only while its original path holds exactly its content, so
/// nothing is lost. Anything else is kept. Does nothing when a row's record
/// cannot be read.
fn sweep_orphan_backups(root: &Path, conn: &Connection) {
    let Ok(rows) = local_state::list(conn) else {
        return;
    };
    let mut named: HashSet<String> = HashSet::new();
    for r in &rows {
        match backups_named_by(r) {
            Some(v) => named.extend(v),
            None => return,
        }
    }
    let Some(journal) = journal_at(root) else {
        return;
    };
    let Ok(entries) = journal.read_all() else {
        return;
    };
    for e in entries.iter().filter(|e| is_local_entry(e)) {
        let Some(b) = e.backup_path.as_deref() else {
            continue;
        };
        if named.contains(b) {
            continue;
        }
        if same_content(Path::new(&e.target_path), Path::new(b)) {
            let _ = drop_backup(&journal, Path::new(b));
        }
    }
}

/// After a successful undo: this attempt's backups go, each only while its
/// original path holds exactly what it backed up (rule R10). A backup that
/// cannot be shown redundant is kept and its entry marked `rolled_back`,
/// still tagged as free mode's. Returns the backups kept.
fn drop_attempt_backups(root: &Path, info: &PendingInfo) -> Vec<String> {
    let Some(journal) = journal_at(root) else {
        return info.backups.values().cloned().collect();
    };
    let mut kept = Vec::new();
    for (orig, backup) in &info.backups {
        let b = Path::new(backup);
        let dropped = same_content(Path::new(orig), b) && drop_backup(&journal, b).is_ok();
        if !dropped {
            kept.push(backup.clone());
            let _ = journal.update_where(|e| {
                let ours = is_local_entry(e) && e.backup_path.as_deref() == Some(backup.as_str());
                if !ours || e.detail.get("rolled_back").is_some() {
                    return false;
                }
                if let Some(obj) = e.detail.as_object_mut() {
                    obj.insert("rolled_back".into(), serde_json::Value::Bool(true));
                }
                true
            });
        }
    }
    kept
}

/// Aside copies of a finished manage (a validated `managed` row): delete
/// those that still equal their backup (rule F), keep and report the rest,
/// and clear the record once none is left. Never deletes an aside that
/// differs from its backup.
pub(super) fn clean_leftover_asides(
    home: &Path,
    conn: &Connection,
    row: &LocalItem,
    info: &PendingInfo,
) -> Option<LocalResult> {
    let mut kept: Vec<String> = Vec::new();
    for (orig, aside) in &info.asides {
        let a = Path::new(aside);
        if !exists_no_follow(a) {
            continue;
        }
        let same = info
            .backups
            .get(orig)
            .map(Path::new)
            .is_some_and(|b| tree_equal(a, b, None, true));
        if !same || drop_aside(a).is_err() {
            kept.push(tilde(home, a));
        }
    }
    if kept.is_empty() {
        let mut rec = managed_record(info.backups.clone(), Default::default());
        rec.replaced = info.replaced.clone();
        rec.kept = info.kept.clone();
        let record = serde_json::to_string(&rec).ok();
        let mut cleared = LocalItem {
            prev_value: record,
            ..row.clone()
        };
        cleared.changed_at = scenery_core::timefmt::now_rfc3339();
        let _ = local_state::upsert(conn, &cleared);
        None
    } else {
        Some(LocalResult::new(
            &row.id,
            LocalOutcome::Managed,
            format!(
                "A leftover copy was kept because it could not be removed or differs from its backup: {}.",
                kept.join(", ")
            ),
        ))
    }
}

/// Put a moved-aside original back, looking at the disk: the move may not have
/// started, may be done, or (cross-device) may have stopped half way.
///
/// An aside is only ever MOVED, never deleted, unless it equals its backup (or
/// is a partial copy of it). Content at `orig` that is not provably part of the
/// backup is never deleted or replaced (rule A): it stays, and the aside goes
/// to `~/Scenery-restored/<slug>` (rule G). Returns where the aside went when
/// that was not `orig`.
fn put_back(
    root: &Path,
    home: &Path,
    slug: &str,
    orig: &Path,
    aside: &Path,
    backup: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let real = Hooks::real();
    let aside_equals_backup = backup.is_some_and(|b| tree_equal(aside, b, None, true));
    let orig_is_dir = fs::symlink_metadata(orig)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false);
    match (exists_no_follow(orig), exists_no_follow(aside)) {
        (true, false) => match backup {
            // A move that claimed `orig` and stopped before filling it
            // leaves an empty folder there (it holds nothing to lose).
            Some(b) if orig_is_dir && entry_names(orig, None).is_some_and(|v| v.is_empty()) => {
                fs::remove_dir(orig).map_err(|e| e.to_string())?;
                restore_from_backup(root, b, orig)
                    .map(|()| None)
                    .map_err(|e| format!("{e:#}"))
            }
            _ => Ok(None),
        },
        (false, true) => {
            move_dir(&real, aside, orig).map_err(|e| format!("{e:#}"))?;
            Ok(None)
        }
        (false, false) => match backup {
            Some(b) => restore_from_backup(root, b, orig)
                .map(|()| None)
                .map_err(|e| format!("{e:#}")),
            None => Err("original and its aside copy are both missing".into()),
        },
        (true, true) => {
            let Some(b) = backup else {
                return Err(
                    "both the original and its aside copy exist and no backup is recorded".into(),
                );
            };
            if orig_is_dir && tree_equal(orig, b, None, false) {
                // The move never started, or its copy was not finished: the
                // original is whole. The aside goes only if it is the same or
                // a partial copy; newer content in it is kept.
                if aside_equals_backup || is_subset(aside, b) {
                    drop_aside(aside).map_err(|e| e.to_string())?;
                    Ok(None)
                } else {
                    set_aside_dir(home, slug, aside)
                        .map(Some)
                        .map_err(|e| format!("{e:#}"))
                }
            } else if orig_is_dir && is_subset(orig, b) {
                // A removal that stopped half way: everything left is in the
                // backup, so the complete aside copy replaces it.
                remove_tree(orig).map_err(|e| e.to_string())?;
                move_dir(&real, aside, orig).map_err(|e| format!("{e:#}"))?;
                Ok(None)
            } else {
                // New content nobody backed up: keep it exactly as it is.
                set_aside_dir(home, slug, aside)
                    .map(Some)
                    .map_err(|e| format!("{e:#}"))
            }
        }
    }
}

/// Undo what `info` says a run did, deciding by what is on disk. Never
/// deletes or replaces a directory it cannot show this run created and that
/// still equals what the run built (rules A and B): anything else is kept and
/// reported. When `errs` is empty the `pending` row is deleted (or the row
/// that was there before is put back).
pub(super) fn rollback_info(
    root: &Path,
    info: &PendingInfo,
    slug: &str,
    canonical: &Path,
    claude_link: &Path,
    conn: &Connection,
    home: &Path,
) -> Rollback {
    let mut rb = Rollback::default();
    let mut settled: Vec<String> = Vec::new();

    remove_our_link(info, canonical, claude_link, home, &mut rb);
    put_asides_back(root, info, slug, home, &mut rb, &mut settled);
    if info.canonical_touched {
        undo_canonical(
            root,
            info,
            slug,
            canonical,
            conn,
            home,
            &mut rb,
            &mut settled,
        );
    }
    remove_created_dirs(info);
    check_originals(info, home, &settled, &mut rb);

    if rb.errs.is_empty() {
        if let Err(e) = restore_prior_row(conn, slug, info.prior.as_ref()) {
            rb.errs.push(format!(
                "the free-mode record: {}",
                mask(home, &format!("{e:#}"))
            ));
        } else {
            rb.kept_backups = drop_attempt_backups(root, info)
                .iter()
                .map(|b| tilde(home, Path::new(b)))
                .collect();
        }
    }
    rb
}

/// Remove the Claude Code link, only if this run made it (`link_created`) and
/// it still is a symlink to the canonical directory.
fn remove_our_link(
    info: &PendingInfo,
    canonical: &Path,
    claude_link: &Path,
    home: &Path,
    rb: &mut Rollback,
) {
    // The link, only if this run made it and it still is that symlink.
    if info.link_created {
        if let Ok(m) = fs::symlink_metadata(claude_link) {
            let ours = m.file_type().is_symlink()
                && (link_is_intact(canonical, claude_link).unwrap_or(false)
                    || fs::read_link(claude_link)
                        .map(|t| t == canonical)
                        .unwrap_or(false));
            if ours {
                if let Err(e) = fs::remove_file(claude_link) {
                    rb.errs.push(format!(
                        "the Claude Code link: {}",
                        mask(home, &e.to_string())
                    ));
                }
            }
        }
    }
}

/// Move every recorded aside back to its original path ([`put_back`]).
fn put_asides_back(
    root: &Path,
    info: &PendingInfo,
    slug: &str,
    home: &Path,
    rb: &mut Rollback,
    settled: &mut Vec<String>,
) {
    // Asides back to where they were.
    for (orig, aside) in &info.asides {
        let backup = info.backups.get(orig).map(PathBuf::from);
        // An aside that differs from its backup holds edits made since; once
        // moved back verbatim it is user content, not a failed restore.
        let aside_edited = exists_no_follow(Path::new(aside))
            && !backup
                .as_deref()
                .is_some_and(|b| tree_equal(Path::new(aside), b, None, true));
        match put_back(
            root,
            home,
            slug,
            Path::new(orig),
            Path::new(aside),
            backup.as_deref(),
        ) {
            Ok(None) => {
                if let Some(dir) = Path::new(aside).parent() {
                    let _ = fs::remove_dir(dir); // the token folder, if empty
                }
                if aside_edited && exists_no_follow(Path::new(orig)) {
                    settled.push(orig.clone());
                    rb.notes.push(format!(
                        "{} had been edited since it was backed up; it was put back with those edits.",
                        tilde(home, Path::new(orig))
                    ));
                }
            }
            Ok(Some(dest)) => {
                settled.push(orig.clone());
                rb.notes.push(format!(
                    "{} now holds something new, so it was left as it is; your original was kept at {}.",
                    tilde(home, Path::new(orig)),
                    tilde(home, &dest)
                ));
            }
            Err(e) => rb.errs.push(format!(
                "moving {} back: {}",
                tilde(home, Path::new(orig)),
                mask(home, &e)
            )),
        }
    }
}

/// The canonical directory and its marker row: a tree is removed only when it
/// carries our sidecar and still equals the winner's backup (rule B); an
/// edited one goes to `~/Scenery-restored` (rule G); anything else is kept.
#[allow(clippy::too_many_arguments)]
fn undo_canonical(
    root: &Path,
    info: &PendingInfo,
    slug: &str,
    canonical: &Path,
    conn: &Connection,
    home: &Path,
    rb: &mut Rollback,
    settled: &mut Vec<String>,
) {
    let canon_key = skey(canonical);
    let canon_backup = info.backups.get(&canon_key).map(PathBuf::from);
    let winner_backup = info.winner_backup.as_ref().map(PathBuf::from);
    let mut need_restore = info.canonical_existed;
    if info.changed.contains(&canon_key) && exists_no_follow(canonical) {
        // The user's own copy changed while it was being managed; the
        // conversion rollback already put it back with its edits.
        need_restore = false;
    } else if exists_no_follow(canonical) {
        let untouched = canon_backup
            .as_deref()
            .is_some_and(|b| fp(canonical).is_some() && fp(canonical) == fp(b));
        if untouched {
            need_restore = false;
        } else if !has_our_sidecar(canonical) {
            // Not something this run wrote (or someone replaced it): keep it.
            need_restore = false;
            settled.push(canon_key.clone());
            rb.notes.push(format!(
                "{} is not Scenery's new copy, so it was left as it is.",
                tilde(home, canonical)
            ));
        } else if winner_backup
            .as_deref()
            .is_some_and(|w| tree_equal(canonical, w, Some(SIDECAR), true))
            || built_market_tree(info, canonical)
        {
            if let Err(e) = remove_tree(canonical) {
                rb.errs.push(format!(
                    "restoring {}: {}",
                    tilde(home, canonical),
                    mask(home, &e.to_string())
                ));
                need_restore = false;
            }
        } else {
            // Edited since Scenery built it: keep the edits.
            match set_aside_dir(home, slug, canonical) {
                Ok(dest) => rb.notes.push(format!(
                    "{} was edited after Scenery copied it, so your edited version was kept at {}.",
                    tilde(home, canonical),
                    tilde(home, &dest)
                )),
                Err(e) => {
                    need_restore = false;
                    rb.errs.push(format!(
                        "keeping the edited copy of {}: {}",
                        tilde(home, canonical),
                        mask(home, &format!("{e:#}"))
                    ));
                }
            }
        }
    }
    if need_restore && !exists_no_follow(canonical) {
        match &canon_backup {
            Some(b) => {
                if let Err(e) = restore_from_backup(root, b, canonical) {
                    rb.errs.push(format!(
                        "restoring {}: {}",
                        tilde(home, canonical),
                        mask(home, &format!("{e:#}"))
                    ));
                }
            }
            None => rb.errs.push(format!(
                "restoring {}: no backup of the original copy is recorded",
                tilde(home, canonical)
            )),
        }
    }
    let key = skey(canonical);
    // A run that replaced a managed copy's content: the copy is back, so its
    // own ownership row goes back exactly as it was before the run.
    if let Some(prior) = &info.prior_marker {
        if let Err(e) = put_prior_marker(conn, slug, &key, prior) {
            rb.errs.push(format!(
                "the ownership record: {}",
                mask(home, &format!("{e:#}"))
            ));
        }
        return;
    }
    // The ownership row, only if it is the one this run wrote.
    if marker_provenance(conn, &key).origin.as_deref() == Some(ORIGIN_LOCAL_MANAGED) {
        if let Err(e) = delete_marker_row(conn, &key) {
            rb.errs.push(format!(
                "the ownership record: {}",
                mask(home, &format!("{e:#}"))
            ));
        }
    }
}

/// Write the marker row `prior` back at `key` (replacing whatever row a run
/// wrote there), in one transaction.
fn put_prior_marker(
    conn: &Connection,
    slug: &str,
    key: &str,
    prior: &PriorMarker,
) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    delete_marker_row(&tx, key)?;
    insert_db_marker(
        &tx,
        &ManagedPathMarker {
            path: key.to_string(),
            kind: "skill".into(),
            slug: slug.to_string(),
            installation_id: prior.installation_id.clone(),
            source_sha256: prior.source_sha256.clone(),
            migrated_at: prior.migrated_at.clone(),
        },
    )?;
    set_marker_provenance(
        &tx,
        key,
        &Provenance {
            origin: prior.origin.clone(),
            tree_hash: prior.tree_hash.clone(),
            hash_version: prior.hash_version,
            skill_id: prior.skill_id.clone(),
            skill_uuid: prior.skill_uuid.clone(),
        },
    )?;
    tx.commit()?;
    Ok(())
}

/// A market install built this tree: it still hashes to what was installed
/// (the sidecar is not part of the hash).
fn built_market_tree(info: &PendingInfo, canonical: &Path) -> bool {
    info.market.as_ref().is_some_and(|m| {
        scenery_core::skill_tree::survey(canonical)
            .map(|sv| sv.tree_hash == m.content_hash)
            .unwrap_or(false)
    })
}

/// Directories this run created, if they are empty again (never anything
/// else: `remove_dir` only removes an empty directory).
fn remove_created_dirs(info: &PendingInfo) {
    for d in info.created_dirs.iter().rev() {
        let _ = fs::remove_dir(d);
    }
}

/// The honest check: every original holds a tree identical to its backup,
/// unless it was deliberately left alone above.
fn check_originals(info: &PendingInfo, home: &Path, settled: &[String], rb: &mut Rollback) {
    for (orig, backup) in &info.backups {
        if settled.contains(orig) || info.changed.contains(orig) {
            continue;
        }
        if fp(Path::new(orig)).is_none() || fp(Path::new(orig)) != fp(Path::new(backup)) {
            rb.errs.push(format!(
                "{} was not confirmed identical to its backup",
                tilde(home, Path::new(orig))
            ));
        }
    }
}
