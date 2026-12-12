//! Turn a managed skill off and on again (free mode).
//!
//! Turning off moves the one real copy from `~/.agents/skills/<slug>` to
//! `<data>/disabled/<slug>` (so no client sees it), removes Scenery's Claude
//! Code symlink and the marker row. Turning on moves it back, writes a fresh
//! marker row and links Claude Code again. Nothing is deleted: the content
//! only moves, through [`move_dir`] (exclusive destination claim; on a
//! cross-device move, a verified copy before the source is removed).
//!
//! # Turn off (state `managed` -> `disabled`)
//!
//! 1. in-flight record ([`OpRecord`] `op: disable`, `link_removed`);
//! 2. remove the Claude link, only if it is a symlink to the canonical path;
//! 3. move the tree to `<data>/disabled/<slug>` (the commit point);
//! 4. delete the marker row (only a `local_managed` one);
//! 5. row `disabled`.
//!
//! Recovery ([`recover_disable`]): if the move did not happen (or a
//! cross-device copy was cut short, the partial copy being a subset of the
//! live tree), the copy is dropped, the link is put back and the row is
//! `managed` again; once the move happened (or a cross-device removal was cut
//! short, what is left being a subset of the complete copy), steps 4 and 5
//! are finished.
//!
//! # Turn on (state `disabled` -> `managed`)
//!
//! 1. in-flight record (`op: enable`);
//! 2. move the tree back to the canonical path;
//! 3. marker row (`local_managed`, fresh tree hash);
//! 4. `link_created` recorded, then the Claude link (a real symlink only);
//! 5. row `managed`.
//!
//! Recovery ([`recover_enable`]) always undoes an interrupted turn on: it
//! removes the link it made, moves the tree back to `<data>/disabled/<slug>`
//! and deletes the marker row, so the skill is `disabled` again (finishing
//! would need a link that might not be makeable). The user turns it on again.

use super::super::marker::{
    insert_db_marker, is_already_marked, set_marker_provenance, ManagedPathMarker, Provenance,
    HASH_VERSION_TREE, ORIGIN_LOCAL_MANAGED,
};
use super::compare::{has_our_sidecar, is_subset};
use super::fsops::{move_dir, remove_any, SourceChangedDuringCopy};
use super::ops::{is_empty_dir, is_real_dir, LinkStatus, Op, OpCtx, OpRecord, OpStage};
use super::paths::{exists_no_follow, skey};
use super::SYNCED_MSG;
use super::{LocalOutcome, LocalResult};
use anyhow::Context;
use scenery_core::local_state::STATE_SYNCED;
use scenery_core::{restore_journal::sha256_hex, skill_tree::survey};
use std::fs;

/// Turn off a `managed` skill. See the module docs.
pub(super) fn disable(ctx: &OpCtx, manage_record: Option<String>) -> LocalResult {
    if ctx.row.state == STATE_SYNCED {
        return ctx.result(LocalOutcome::Refused, SYNCED_MSG);
    }
    if ctx.row.state != "managed" {
        return ctx.result(
            LocalOutcome::NotFound,
            format!(
                "This skill is not turned on (it is {}); nothing was changed.",
                ctx.row.state
            ),
        );
    }
    if !is_real_dir(&ctx.canonical) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "{} is missing or not a folder; nothing was changed.",
                ctx.t(&ctx.canonical)
            ),
        );
    }
    if !ctx.marker_is_ours() {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "{} is not recorded as Scenery's managed copy; nothing was changed.",
                ctx.t(&ctx.canonical)
            ),
        );
    }
    if exists_no_follow(&ctx.disabled) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "A turned-off copy already exists at {}; nothing was changed.",
                ctx.t(&ctx.disabled)
            ),
        );
    }
    let mut rec = OpRecord::new(Op::Disable, manage_record);
    rec.link_removed = ctx.link_status() == LinkStatus::Ours;
    if let Err(e) = ctx.write_intent("managed", &rec) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "Could not record the change: {}. Nothing was changed.",
                ctx.m(e)
            ),
        );
    }
    if ctx.crash(OpStage::AfterIntent) {
        return crashed(ctx);
    }
    if rec.link_removed {
        if let Err(e) = ctx.remove_our_link() {
            let e = e.context("could not remove the Claude Code link");
            return undone(ctx, &rec, "Could not turn it off", e);
        }
    }
    if ctx.crash(OpStage::AfterUnlink) {
        return crashed(ctx);
    }
    let moved = fs::create_dir_all(ctx.root.join("disabled"))
        .context("could not create Scenery's turned-off folder")
        .and_then(|()| move_dir(&ctx.hooks.base, &ctx.canonical, &ctx.disabled));
    if let Err(e) = moved {
        return undone(ctx, &rec, "Could not turn it off", e);
    }
    if ctx.crash(OpStage::AfterMove) {
        return crashed(ctx);
    }
    if let Err(e) = ctx.drop_our_marker() {
        return undone(ctx, &rec, "Could not turn it off", e);
    }
    if ctx.crash(OpStage::AfterMarker) {
        return crashed(ctx);
    }
    match finish_disable(ctx, &rec) {
        Ok(()) => ctx.result(
            LocalOutcome::Disabled,
            format!(
                "Turned off. No AI client sees it now; the files are kept at {} and come back with turn on.",
                ctx.t(&ctx.disabled)
            ),
        ),
        Err(e) => undone(ctx, &rec, "Could not turn it off", anyhow::anyhow!(e)),
    }
}

/// Turn on a `disabled` skill. See the module docs.
pub(super) fn enable(ctx: &OpCtx, manage_record: Option<String>) -> LocalResult {
    if ctx.row.state != "disabled" {
        return ctx.result(
            LocalOutcome::NotFound,
            format!(
                "This skill is not turned off (it is {}); nothing was changed.",
                ctx.row.state
            ),
        );
    }
    // An own skill the user turned off under a runner has its own record.
    if let Some((old, own)) = super::ops::parse_record(ctx.row.prev_value.as_deref())
        .and_then(|r| r.own.clone().map(|o| (r, o)))
    {
        return super::own_toggle::enable(ctx, &old, &own);
    }
    if !is_real_dir(&ctx.disabled) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "The turned-off copy at {} is missing; nothing was changed.",
                ctx.t(&ctx.disabled)
            ),
        );
    }
    if exists_no_follow(&ctx.canonical)
        || is_already_marked(ctx.conn, &skey(&ctx.canonical)).unwrap_or(true)
    {
        return ctx.result(
            LocalOutcome::Conflict,
            format!(
                "Something else is now at {}. Nothing was changed; move it away and turn this skill on again.",
                ctx.t(&ctx.canonical)
            ),
        );
    }
    // A plugin's own skill never gets a Claude Code link.
    let link = if super::record::market_of(&ctx.row).is_some_and(|m| m.part_of.is_some()) {
        LinkStatus::Covered
    } else {
        ctx.link_status()
    };
    if link == LinkStatus::Taken {
        return ctx.result(
            LocalOutcome::Conflict,
            format!(
                "Something else is now at {}. Nothing was changed; move it away and turn this skill on again.",
                ctx.t(&ctx.claude_link)
            ),
        );
    }
    let mut rec = OpRecord::new(Op::Enable, manage_record);
    if let Err(e) = ctx.write_intent("disabled", &rec) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "Could not record the change: {}. Nothing was changed.",
                ctx.m(e)
            ),
        );
    }
    if ctx.crash(OpStage::AfterIntent) {
        return crashed(ctx);
    }
    let moved = ctx
        .canonical
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .context("could not create ~/.agents/skills")
        .and_then(|()| move_dir(&ctx.hooks.base, &ctx.disabled, &ctx.canonical));
    if let Err(e) = moved {
        return undone(ctx, &rec, "Could not turn it on", e);
    }
    if ctx.crash(OpStage::AfterMove) {
        return crashed(ctx);
    }
    if let Err(e) = write_marker(ctx) {
        return undone(ctx, &rec, "Could not turn it on", e);
    }
    if ctx.crash(OpStage::AfterMarker) {
        return crashed(ctx);
    }
    if link == LinkStatus::Free {
        rec.link_created = true;
        if let Err(e) = ctx.write_intent("disabled", &rec) {
            return undone(ctx, &rec, "Could not turn it on", e);
        }
        if ctx.crash(OpStage::AfterLinkRecorded) {
            return crashed(ctx);
        }
        if let Err(e) = ctx.make_link() {
            return undone(ctx, &rec, "Could not turn it on", anyhow::anyhow!(e));
        }
        if ctx.crash(OpStage::AfterLink) {
            return crashed(ctx);
        }
    }
    match ctx.write_settled("managed", &rec) {
        Ok(()) => ctx.result(
            LocalOutcome::Enabled,
            format!(
                "Turned on. The shared copy is back at {}; Claude Code links to it.",
                ctx.t(&ctx.canonical)
            ),
        ),
        Err(e) => undone(ctx, &rec, "Could not turn it on", e),
    }
}

/// The result of a simulated crash (tests only): nothing is undone.
fn crashed(ctx: &OpCtx) -> LocalResult {
    ctx.result(LocalOutcome::Failed, "simulated crash")
}

/// A failure during turn off / turn on: run the same recovery a later
/// command would, and say how it ended. A copy that changed while it was
/// being moved across disks is `Changed`.
pub(super) fn undone(ctx: &OpCtx, rec: &OpRecord, what: &str, e: anyhow::Error) -> LocalResult {
    let changed = e.downcast_ref::<SourceChangedDuringCopy>().is_some();
    let why = ctx.m(&e);
    let rec_op = rec.op;
    let after = match rec_op {
        Some(Op::Enable) => recover_enable(ctx, rec),
        _ => recover_disable(ctx, rec),
    };
    match after {
        Ok(state) => {
            let now = match state {
                LocalOutcome::Disabled => "turned off",
                _ => "turned on",
            };
            ctx.result(
                if changed {
                    LocalOutcome::Changed
                } else if (rec_op == Some(Op::Disable) && state == LocalOutcome::Disabled)
                    || (rec_op == Some(Op::Enable) && state == LocalOutcome::Managed)
                {
                    state
                } else {
                    LocalOutcome::Failed
                },
                format!("{what}: {why}. The skill is {now}, with its files intact."),
            )
        }
        Err(e2) => ctx.result(
            LocalOutcome::Failed,
            format!(
                "{what}: {why}. Putting things back did not fully work ({e2}); your files are intact and the next Scenery command will try again."
            ),
        ),
    }
}

/// Steps 4 and 5 of turn off (idempotent): the marker row, a leftover
/// (dangling) link of ours, the `disabled` row.
fn finish_disable(ctx: &OpCtx, rec: &OpRecord) -> Result<(), String> {
    if let Some(own) = &rec.own {
        return super::own_toggle::finish_disable(ctx, rec, own);
    }
    ctx.drop_our_marker().map_err(|e| ctx.m(e))?;
    if rec.link_removed {
        ctx.remove_our_link().map_err(|e| ctx.m(e))?;
    }
    ctx.write_settled("disabled", rec).map_err(|e| ctx.m(e))
}

/// Undo turn off before its move: the tree is whole at the canonical path.
fn undo_disable(ctx: &OpCtx, rec: &OpRecord) -> Result<(), String> {
    if let Some(own) = &rec.own {
        return super::own_toggle::undo_disable(ctx, rec, own);
    }
    ctx.relink(rec)?;
    ctx.write_settled("managed", rec).map_err(|e| ctx.m(e))
}

/// Finish or undo an interrupted turn off, by what is on disk (see the
/// module docs). Deletes only a partial copy that is a subset of the other
/// side. Returns the state reached.
pub(super) fn recover_disable(ctx: &OpCtx, rec: &OpRecord) -> Result<LocalOutcome, String> {
    let (c, d) = (&ctx.canonical, &ctx.disabled);
    match (exists_no_follow(c), exists_no_follow(d)) {
        (true, false) => undo_disable(ctx, rec).map(|()| LocalOutcome::Managed),
        (false, true) => finish_disable(ctx, rec).map(|()| LocalOutcome::Disabled),
        (true, true) => {
            if is_empty_dir(d) {
                // A move that claimed the destination and stopped.
                fs::remove_dir(d).map_err(|e| ctx.m(e))?;
                undo_disable(ctx, rec).map(|()| LocalOutcome::Managed)
            } else if is_real_dir(c) && is_real_dir(d) && is_subset(d, c) {
                // A cross-device copy cut short: the live tree is whole.
                remove_any(d).map_err(|e| ctx.m(e))?;
                undo_disable(ctx, rec).map(|()| LocalOutcome::Managed)
            } else if is_real_dir(c) && is_real_dir(d) && is_subset(c, d) {
                // A cross-device removal cut short: the copy is complete.
                remove_any(c).map_err(|e| ctx.m(e))?;
                finish_disable(ctx, rec).map(|()| LocalOutcome::Disabled)
            } else {
                Err(format!(
                    "{} and {} both hold different files; both were left as they are",
                    ctx.t(c),
                    ctx.t(d)
                ))
            }
        }
        (false, false) => Err(format!(
            "the skill's folder is in neither {} nor {}",
            ctx.t(c),
            ctx.t(d)
        )),
    }
}

/// Undo an interrupted turn on, by what is on disk: remove the link it
/// made (only a symlink to the canonical path), move the tree back to
/// `<data>/disabled/<slug>`, delete the marker row, row `disabled`. Moves a
/// tree only if it carries Scenery's sidecar or marker row; deletes only a
/// partial copy that is a subset of the other side. Returns the state
/// reached.
pub(super) fn recover_enable(ctx: &OpCtx, rec: &OpRecord) -> Result<LocalOutcome, String> {
    let (c, d) = (&ctx.canonical, &ctx.disabled);
    if let Some(own) = &rec.own {
        super::own_toggle::remove_links(ctx, own)?;
    } else if rec.link_created {
        ctx.remove_our_link().map_err(|e| ctx.m(e))?;
    }
    let ours = |p: &std::path::Path| {
        has_our_sidecar(p)
            || ctx.marker_is_ours()
            || (rec.own.is_some() && p.join(super::SIDECAR).is_file())
    };
    match (exists_no_follow(c), exists_no_follow(d)) {
        (false, true) => {}
        (true, false) => {
            if !(is_real_dir(c) && ours(c)) {
                return Err(format!(
                    "{} is not Scenery's copy, so it was left as it is",
                    ctx.t(c)
                ));
            }
            fs::create_dir_all(ctx.root.join("disabled")).map_err(|e| ctx.m(e))?;
            move_dir(&ctx.hooks.base, c, d).map_err(|e| ctx.m(e))?;
        }
        (true, true) => {
            if is_empty_dir(c) {
                fs::remove_dir(c).map_err(|e| ctx.m(e))?;
            } else if is_real_dir(c) && is_real_dir(d) && is_subset(c, d) {
                // A cross-device copy cut short: the turned-off tree is whole.
                remove_any(c).map_err(|e| ctx.m(e))?;
            } else if is_real_dir(c) && is_real_dir(d) && is_subset(d, c) && ours(c) {
                // A cross-device removal cut short: the new copy is complete.
                remove_any(d).map_err(|e| ctx.m(e))?;
                move_dir(&ctx.hooks.base, c, d).map_err(|e| ctx.m(e))?;
            } else {
                return Err(format!(
                    "{} and {} both hold different files; both were left as they are",
                    ctx.t(c),
                    ctx.t(d)
                ));
            }
        }
        (false, false) => {
            return Err(format!(
                "the skill's folder is in neither {} nor {}",
                ctx.t(c),
                ctx.t(d)
            ))
        }
    }
    if rec.own.is_some() {
        super::super::marker::delete_marker_row(ctx.conn, &skey(&ctx.canonical))
            .map_err(|e| ctx.m(e))?;
    } else {
        ctx.drop_our_marker().map_err(|e| ctx.m(e))?;
    }
    ctx.write_settled("disabled", rec).map_err(|e| ctx.m(e))?;
    Ok(LocalOutcome::Disabled)
}

/// The marker row of the canonical copy (`local_managed`, fresh tree hash,
/// SKILL.md hash), as manage writes it.
fn write_marker(ctx: &OpCtx) -> anyhow::Result<()> {
    let key = skey(&ctx.canonical);
    let sv = survey(&ctx.canonical).context("could not read the skill")?;
    let sha =
        sha256_hex(&fs::read(ctx.canonical.join("SKILL.md")).context("could not read SKILL.md")?);
    insert_db_marker(
        ctx.conn,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: ctx.slug.clone(),
            installation_id: None,
            source_sha256: sha,
            migrated_at: scenery_core::timefmt::now_rfc3339(),
        },
    )?;
    set_marker_provenance(
        ctx.conn,
        &key,
        &Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
            tree_hash: Some(sv.tree_hash),
            hash_version: Some(HASH_VERSION_TREE),
            ..Default::default()
        },
    )
}
