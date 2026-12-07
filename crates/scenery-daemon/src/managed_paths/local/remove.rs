//! Remove a managed or turned-off skill (free mode).
//!
//! The current tree (`~/.agents/skills/<slug>` when `managed`,
//! `<data>/disabled/<slug>` when `disabled`) is backed up first, through the
//! same helper manage uses (restore-journal entry `FileDelete` / `Adopted`),
//! and deleted only while it still equals that backup (rule F). The backups
//! manage took of the originals are left as they are.
//!
//! 1. back up the tree, check the backup equals it (else `Changed`, nothing
//!    else done);
//! 2. in-flight record ([`OpRecord`] `op: remove`, `from_state`,
//!    `removed_backup`, `link_removed`), row still in its old state;
//! 3. remove the Claude link (`managed` only; only a symlink to the canonical
//!    path);
//! 4. check the tree still equals its backup, delete it (the commit point);
//! 5. delete the marker row (`managed` only; only a `local_managed` one);
//! 6. row `removed`, `original_paths` kept, `prev_value` names the backup of
//!    the removed tree (`removed_backup`) for restore.
//!
//! Recovery ([`recover_remove`]): tree gone -> steps 5 and 6 are finished;
//! tree equal to its backup (nothing deleted yet) -> the link is put back and
//! the row returns to its old state; tree a strict subset of its backup (a
//! deletion cut short; everything left is in the backup) -> the deletion is
//! finished; anything else (edited since the backup) -> kept, undone.

use super::compare::{is_subset, tree_equal};
use super::fsops::{back_up_local, remove_any, sync_dir_modes};
use super::ops::{is_real_dir, LinkStatus, Op, OpCtx, OpRecord, OpStage};
use super::paths::exists_no_follow;
use super::SYNCED_MSG;
use super::{LocalOutcome, LocalResult};
use scenery_core::local_state::STATE_SYNCED;
use scenery_core::restore_journal::RestoreJournal;
use std::path::{Path, PathBuf};

/// Remove a `managed` or `disabled` skill. See the module docs.
pub(super) fn remove(ctx: &OpCtx, manage_record: Option<String>) -> LocalResult {
    let from = ctx.row.state.clone();
    if from == STATE_SYNCED {
        return ctx.result(LocalOutcome::Refused, SYNCED_MSG);
    }
    let tree = match from.as_str() {
        "managed" => ctx.canonical.clone(),
        "disabled" => ctx.disabled.clone(),
        other => {
            return ctx.result(
                LocalOutcome::NotFound,
                format!("This skill is not managed (it is {other}); nothing was changed."),
            )
        }
    };
    if !is_real_dir(&tree) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "{} is missing or not a folder; nothing was changed.",
                ctx.t(&tree)
            ),
        );
    }
    if from == "managed" && !ctx.marker_is_ours() {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "{} is not recorded as Scenery's managed copy; nothing was changed.",
                ctx.t(&tree)
            ),
        );
    }

    // 1. Backup, checked against the tree.
    let journal = RestoreJournal::for_state(ctx.state);
    let backup = match back_up_local(&journal, &ctx.slug, &tree) {
        Ok(b) => b.into_std_path_buf(),
        Err(e) => {
            return ctx.result(
                LocalOutcome::Failed,
                format!(
                    "Could not back up {}: {}. Nothing was changed.",
                    ctx.t(&tree),
                    ctx.m(e)
                ),
            )
        }
    };
    sync_dir_modes(&tree, &backup);
    (ctx.hooks.after_backup)(&tree);
    if !tree_equal(&tree, &backup, None, true) {
        return ctx.result(
            LocalOutcome::Changed,
            format!(
                "{} changed while it was being backed up, so nothing was removed. Scan again and retry. (A backup taken just now is at {}.)",
                ctx.t(&tree),
                ctx.t(&backup)
            ),
        );
    }
    if ctx.crash(OpStage::AfterBackup) {
        return crashed(ctx);
    }

    // 2. The in-flight record.
    let mut rec = OpRecord::new(Op::Remove, manage_record);
    rec.from_state = Some(from.clone());
    rec.removed_backup = Some(backup.to_string_lossy().to_string());
    rec.link_removed = from == "managed" && ctx.link_status() == LinkStatus::Ours;
    if let Err(e) = ctx.write_intent(&from, &rec) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "Could not record the change: {}. Nothing was removed; a backup is at {}.",
                ctx.m(e),
                ctx.t(&backup)
            ),
        );
    }
    if ctx.crash(OpStage::AfterIntent) {
        return crashed(ctx);
    }

    // 3. The Claude Code link.
    if rec.link_removed {
        if let Err(e) = ctx.remove_our_link() {
            return after_failure(
                ctx,
                &rec,
                &tree,
                format!("the Claude Code link: {}", ctx.m(e)),
            );
        }
    }
    if ctx.crash(OpStage::AfterUnlink) {
        return crashed(ctx);
    }

    // 4. The tree, only while it equals its backup.
    if !tree_equal(&tree, &backup, None, true) {
        return match undo_remove(ctx, &rec) {
            Ok(()) => ctx.result(
                LocalOutcome::Changed,
                format!(
                    "{} changed while it was being removed, so nothing was removed. Scan again and retry.",
                    ctx.t(&tree)
                ),
            ),
            Err(e) => ctx.result(
                LocalOutcome::Failed,
                format!(
                    "{} changed while it was being removed, so nothing was removed, but putting the link back did not work ({e}). The next Scenery command will try again.",
                    ctx.t(&tree)
                ),
            ),
        };
    }
    if let Err(e) = remove_any(&tree) {
        return after_failure(
            ctx,
            &rec,
            &tree,
            format!("deleting {}: {}", ctx.t(&tree), ctx.m(e)),
        );
    }
    if ctx.crash(OpStage::AfterDelete) {
        return crashed(ctx);
    }

    // 5. The marker row.
    if from == "managed" {
        if let Err(e) = ctx.drop_our_marker() {
            return after_failure(ctx, &rec, &tree, ctx.m(e));
        }
    }
    if ctx.crash(OpStage::AfterMarker) {
        return crashed(ctx);
    }

    // 6. The `removed` row.
    match finish_remove(ctx, &rec) {
        Ok(()) => ctx.result(
            LocalOutcome::Removed,
            format!(
                "Removed. A backup of it is at {}; restore puts it back.",
                ctx.t(&backup)
            ),
        ),
        Err(e) => after_failure(ctx, &rec, &tree, e),
    }
}

/// Remove a `managed` or `disabled` skill whose folder is already gone (the
/// user deleted it, or the whole shared skills folder). There is nothing to
/// back up or delete: the marker row, a leftover link of ours and the row are
/// settled the way [`remove`] settles them, so the skill counts as removed.
pub(super) fn remove_missing(ctx: &OpCtx, manage_record: Option<String>) -> LocalResult {
    let from = ctx.row.state.clone();
    if from == STATE_SYNCED {
        return ctx.result(LocalOutcome::Refused, SYNCED_MSG);
    }
    let tree = match from.as_str() {
        "managed" => ctx.canonical.clone(),
        "disabled" => ctx.disabled.clone(),
        other => {
            return ctx.result(
                LocalOutcome::NotFound,
                format!("This skill is not managed (it is {other}); nothing was changed."),
            )
        }
    };
    if exists_no_follow(&tree) {
        return ctx.result(
            LocalOutcome::Failed,
            format!("{} is still there; nothing was changed.", ctx.t(&tree)),
        );
    }
    let mut rec = OpRecord::new(Op::Remove, manage_record);
    rec.from_state = Some(from.clone());
    rec.link_removed = from == "managed" && ctx.link_status() == LinkStatus::Ours;
    match finish_remove(ctx, &rec) {
        Ok(()) => ctx.result(
            LocalOutcome::Removed,
            "Removed. Its folder was already gone, so there was nothing to back up.",
        ),
        Err(e) => ctx.result(
            LocalOutcome::Failed,
            format!("Could not remove the record: {e}. The next Scenery command will try again."),
        ),
    }
}

fn crashed(ctx: &OpCtx) -> LocalResult {
    ctx.result(LocalOutcome::Failed, "simulated crash")
}

/// A failure after the record was written: run the same recovery a later
/// command would, and say how it ended.
fn after_failure(ctx: &OpCtx, rec: &OpRecord, tree: &Path, why: String) -> LocalResult {
    let backup = rec
        .removed_backup
        .as_deref()
        .map(|b| ctx.t(Path::new(b)))
        .unwrap_or_default();
    match recover_remove(ctx, rec) {
        Ok(LocalOutcome::Removed) => ctx.result(
            LocalOutcome::Removed,
            format!("Removed. A backup of it is at {backup}; restore puts it back."),
        ),
        Ok(_) => ctx.result(
            LocalOutcome::Failed,
            format!(
                "Could not remove {}: {why}. Nothing was removed; a backup is at {backup}.",
                ctx.t(tree)
            ),
        ),
        Err(e) => ctx.result(
            LocalOutcome::Failed,
            format!(
                "Could not remove {}: {why}. Finishing or undoing it did not work ({e}); a backup is at {backup} and the next Scenery command will try again.",
                ctx.t(tree)
            ),
        ),
    }
}

/// The tree of an in-flight remove (derived from `from_state`).
fn tree_of(ctx: &OpCtx, rec: &OpRecord) -> PathBuf {
    match rec.from_state.as_deref() {
        Some("disabled") => ctx.disabled.clone(),
        _ => ctx.canonical.clone(),
    }
}

/// Steps 5 and 6 (idempotent): the marker row and a leftover (dangling)
/// link of ours (`managed` only), the `removed` row.
fn finish_remove(ctx: &OpCtx, rec: &OpRecord) -> Result<(), String> {
    if rec.from_state.as_deref() == Some("managed") {
        ctx.drop_our_marker().map_err(|e| ctx.m(e))?;
        if rec.link_removed {
            ctx.remove_our_link().map_err(|e| ctx.m(e))?;
        }
    }
    ctx.write_settled("removed", rec).map_err(|e| ctx.m(e))
}

/// Undo a remove before its deletion: link back, row back to its old state.
fn undo_remove(ctx: &OpCtx, rec: &OpRecord) -> Result<(), String> {
    ctx.relink(rec)?;
    let from = rec.from_state.as_deref().unwrap_or("managed");
    ctx.write_settled(from, rec).map_err(|e| ctx.m(e))
}

/// Finish or undo an interrupted remove, by what is on disk (see the module
/// docs). Deletes the rest of a tree only when everything left is in its
/// backup. Returns the state reached.
pub(super) fn recover_remove(ctx: &OpCtx, rec: &OpRecord) -> Result<LocalOutcome, String> {
    let tree = tree_of(ctx, rec);
    let from = match rec.from_state.as_deref() {
        Some("disabled") => LocalOutcome::Disabled,
        _ => LocalOutcome::Managed,
    };
    let backup = rec.removed_backup.as_deref().map(Path::new);
    if !exists_no_follow(&tree) {
        return finish_remove(ctx, rec).map(|()| LocalOutcome::Removed);
    }
    let backed = backup.is_some_and(|b| is_real_dir(b) && is_real_dir(&tree));
    if backed && backup.is_some_and(|b| tree_equal(&tree, b, None, true)) {
        // Nothing deleted yet.
        undo_remove(ctx, rec).map(|()| from)
    } else if backed && backup.is_some_and(|b| is_subset(&tree, b)) {
        // A deletion cut short: everything left is in the backup.
        remove_any(&tree).map_err(|e| ctx.m(e))?;
        finish_remove(ctx, rec).map(|()| LocalOutcome::Removed)
    } else {
        // Edited since the backup (or no usable backup): keep it.
        undo_remove(ctx, rec).map(|()| from)
    }
}
