//! Turn one of the user's OWN skills off and on again while a full runner
//! manages the Mac (`scenery local disable|enable`, from the Mac app).
//!
//! An own skill is one whose sync view says `own` (see
//! [`super::super::sync_view::for_item`]): taken over by auto-manage (marker
//! origin `auto_managed`, no `local_items` row) or handed over from free mode
//! (`local_items` state `synced`). A catalog skill, or a free-mode skill that
//! was not handed over, is `Refused` and nothing changes.
//!
//! # What keeps it off
//!
//! Turning off ends in a `local_items` row in state `disabled`. Every paid
//! write of that skill name (`pusher::refuse_free_mode`, which uses
//! [`marker::free_mode_owns_slug`]: any `local_items` skill row other than
//! `removed` or `synced`) is refused, so neither the reconciler's push nor the
//! heal pass links it back, and the discovery report lists it as tracked
//! `turned_off` (`report.rs`). The row is written FIRST (before anything
//! moves). A push that passed that check just before the row was written may
//! still land; turn off removes the links once more after the move, and
//! turn on refuses a canonical path that is taken.
//!
//! # IT removal while off
//!
//! `pusher::remove_skill_inner` (revoke, archive, purge, user uninstall)
//! calls [`release_for_removal`] for such a skill: the tree comes back to
//! `~/.agents/skills/<slug>` with its marker (and `synced` row) but no links,
//! and the ordinary removal then backs it up and deletes it. Turn on also
//! checks `installed_skills` (deactivated, not active or missing = refused).
//!
//! # Turn off
//!
//! 1. the row becomes `disabled`, with an in-flight [`OpRecord`] that holds
//!    everything turn on needs: where the skill came from (`synced` or
//!    `auto_managed`), a full copy of its marker row, the links it removes,
//!    the row's earlier `prev_value`, and `"by": "user"` (the check's own
//!    turn off writes no `by`, so it stays in the attention list);
//! 2. the Claude Code and Antigravity symlinks to the canonical copy go;
//! 3. the canonical tree moves, whole (sidecar included), to
//!    `<data>/disabled/<slug>` (the commit point);
//! 4. the marker row is deleted (nothing then reads the missing folder as a
//!    deletion);
//! 5. the in-flight mark is dropped from the row.
//!
//! Nothing is deleted. Recovery is in `toggle.rs` (`recover_disable` and
//! `recover_enable`, which look at `rec.own`): it finishes or undoes by what is
//! on disk, exactly as for free mode.
//!
//! # Turn on
//!
//! The tree moves back, the marker row is written again from the saved copy,
//! the recorded links are made again, and the row goes back to what it was:
//! `synced` with its earlier `prev_value`, or (an auto-managed skill had no
//! row) no row at all.

use super::super::marker::{
    delete_marker_row, insert_db_marker, set_marker_provenance, ManagedPathMarker, Provenance,
};
use super::super::sync_view;
use super::fsops::{move_dir, remove_any};
use super::ops::{is_real_dir, points_at, Op, OpCtx, OpRecord, OpStage};
use super::paths::{exists_no_follow, skey};
use super::{LocalOutcome, LocalResult};
use anyhow::Context;
use rusqlite::Connection;
use scenery_core::local_state::{self, STATE_SYNCED};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

/// `"by"` value of a turn off the user asked for.
pub(super) const BY_USER: &str = "user";

/// `own.from` of a skill taken over by auto-manage (no `local_items` row).
const FROM_AUTO: &str = "auto_managed";
/// `own.from` of a skill handed over from free mode.
const FROM_SYNCED: &str = "synced";

/// What an own skill's turn off must put back (kept in the row's `prev_value`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OwnRec {
    /// `synced` or `auto_managed`.
    pub(super) from: String,
    /// A copy of the canonical folder's marker row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) marker: Option<MarkerSnap>,
    /// Absolute paths of the symlinks to the canonical copy this removes.
    #[serde(default)]
    pub(super) links: Vec<String>,
}

/// Every column of a skill's `managed_path_markers` row but the path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MarkerSnap {
    pub(super) installation_id: Option<String>,
    pub(super) source_sha256: String,
    pub(super) migrated_at: String,
    pub(super) origin: Option<String>,
    pub(super) skill_id: Option<String>,
    pub(super) skill_uuid: Option<String>,
    pub(super) tree_hash: Option<String>,
    pub(super) hash_version: Option<u32>,
}

fn read_marker(conn: &Connection, path: &str) -> Option<MarkerSnap> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT installation_id, source_sha256, migrated_at, origin, skill_id, skill_uuid, \
                tree_hash, hash_version \
         FROM managed_path_markers WHERE path = ?1 AND kind = 'skill'",
        [path],
        |r| {
            Ok(MarkerSnap {
                installation_id: r.get(0)?,
                source_sha256: r.get(1)?,
                migrated_at: r.get(2)?,
                origin: r.get(3)?,
                skill_id: r.get(4)?,
                skill_uuid: r.get(5)?,
                tree_hash: r.get(6)?,
                hash_version: r.get::<_, Option<i64>>(7)?.map(|v| v as u32),
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// Write the marker row back, exactly as it was. Leaves a row that is there.
pub(super) fn restore_marker(ctx: &OpCtx, snap: &MarkerSnap) -> anyhow::Result<()> {
    restore_marker_row(ctx.conn, &ctx.canonical, &ctx.slug, snap)
}

fn restore_marker_row(
    conn: &Connection,
    canonical: &Path,
    slug: &str,
    snap: &MarkerSnap,
) -> anyhow::Result<()> {
    let key = skey(canonical);
    insert_db_marker(
        conn,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: slug.to_string(),
            installation_id: snap.installation_id.clone(),
            source_sha256: snap.source_sha256.clone(),
            migrated_at: snap.migrated_at.clone(),
        },
    )?;
    set_marker_provenance(
        conn,
        &key,
        &Provenance {
            origin: snap.origin.clone(),
            skill_id: snap.skill_id.clone(),
            skill_uuid: snap.skill_uuid.clone(),
            tree_hash: snap.tree_hash.clone(),
            hash_version: snap.hash_version,
        },
    )
}

/// The own-skill record of `slug`'s row when the user turned it off here
/// (row `disabled` whose record has `own`). Genuine free-mode rows (and the
/// check's own turn off) have none. Read-only.
fn own_off_record(
    conn: &Connection,
    slug: &str,
) -> Option<(local_state::LocalItem, OpRecord, OwnRec)> {
    let row = local_state::get(conn, &super::record::row_id(slug))
        .ok()
        .flatten()?;
    if row.kind != "skill" || row.state != "disabled" {
        return None;
    }
    let rec = super::ops::parse_record(row.prev_value.as_deref())?;
    let own = rec.own.clone()?;
    Some((row, rec, own))
}

/// Is `slug` an own skill the user turned off here (see [`own_off_record`])?
pub fn is_turned_off_own(conn: &Connection, slug: &str) -> bool {
    own_off_record(conn, slug).is_some()
}

/// An IT removal (revoke, archive, purge) of an own skill that is turned off:
/// put it back where the removal routine expects a live own skill (tree at
/// `~/.agents/skills/<slug>`, its marker row, and for a handed-over skill its
/// `synced` row), with NO client link, so the existing removal (edit backup,
/// journal, `retire_synced`, delete) runs on it unchanged. The caller holds
/// the command lock. Idempotent: a retry after a crash finds the tree already
/// back. `Ok(false)` when this is not such a skill.
pub fn release_for_removal(conn: &Connection, root: &Path, slug: &str) -> anyhow::Result<bool> {
    let Some((row, rec, own)) = own_off_record(conn, slug) else {
        return Ok(false);
    };
    anyhow::ensure!(
        scenery_core::safe_path::validate_single_component("skill name", slug).is_ok(),
        "not a plain skill name"
    );
    let home = dirs::home_dir().context("no home directory")?;
    let canonical = super::paths::canonical_path(&home, slug);
    let disabled = root.join("disabled").join(slug);
    if is_real_dir(&disabled) {
        anyhow::ensure!(
            !exists_no_follow(&canonical),
            "something else is at {}; the turned-off copy was left where it is",
            canonical.display()
        );
        if let Some(parent) = canonical.parent() {
            fs::create_dir_all(parent)?;
        }
        move_dir(&super::Hooks::real(), &disabled, &canonical)?;
    }
    if let Some(snap) = &own.marker {
        if is_real_dir(&canonical) {
            restore_marker_row(conn, &canonical, slug, snap)?;
        }
    }
    if own.from == FROM_SYNCED {
        local_state::upsert(
            conn,
            &local_state::LocalItem {
                state: STATE_SYNCED.into(),
                prev_value: rec.manage_record.clone(),
                changed_at: scenery_core::timefmt::now_rfc3339(),
                ..row
            },
        )?;
    } else {
        local_state::delete(conn, &row.id)?;
    }
    Ok(true)
}

/// Does the registry still stand behind this skill on this Mac? False when
/// every `installed_skills` row for it is deactivated or not `active`, or
/// when there is none (purged). The ids are the folder name, the marker's
/// registry id and any registry id mapped to the folder name.
fn still_installed(conn: &Connection, slug: &str, own: &OwnRec) -> bool {
    let mut ids = vec![slug.to_string()];
    ids.extend(own.marker.as_ref().and_then(|m| m.skill_id.clone()));
    if let Ok(mut st) =
        conn.prepare("SELECT registry_id FROM skill_local_names WHERE local_slug = ?1")
    {
        if let Ok(rows) = st.query_map([slug], |r| r.get::<_, String>(0)) {
            ids.extend(rows.flatten());
        }
    }
    ids.into_iter().any(|id| {
        conn.query_row(
            "SELECT 1 FROM installed_skills WHERE skill_id = ?1 \
             AND current_status = 'active' AND COALESCE(deactivated, 0) = 0",
            [id],
            |_| Ok(()),
        )
        .is_ok()
    })
}

/// Where this skill may be linked for a client: Claude Code, and Antigravity
/// when it is installed.
fn link_candidates(ctx: &OpCtx) -> Vec<std::path::PathBuf> {
    let mut v = vec![ctx.claude_link.clone()];
    if let Some(dir) = super::super::pusher::antigravity_skills_link_dir() {
        v.push(dir.join(&ctx.slug));
    }
    v
}

/// Remove the recorded links that still point at the canonical path (a
/// dangling one too). Never a real folder, never a link to anything else.
pub(super) fn remove_links(ctx: &OpCtx, own: &OwnRec) -> Result<(), String> {
    for l in &own.links {
        let l = Path::new(l);
        if points_at(l, &ctx.canonical) {
            fs::remove_file(l).map_err(|e| ctx.m(e))?;
        }
    }
    Ok(())
}

/// Make each recorded link whose path is free again. A path that holds
/// something else is left as it is.
pub(super) fn relink_all(ctx: &OpCtx, own: &OwnRec) -> Result<(), String> {
    for l in &own.links {
        let l = Path::new(l);
        if exists_no_follow(l) {
            continue;
        }
        make_link_at(ctx, l)?;
    }
    Ok(())
}

fn make_link_at(ctx: &OpCtx, link: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| ctx.m(e))?;
    }
    match (ctx.hooks.base.link)(&ctx.canonical, link) {
        Ok(super::super::links::LinkMode::Symlink) => Ok(()),
        other => {
            if exists_no_follow(link) {
                let _ = remove_any(link);
            }
            Err(match other {
                Err(e) => ctx.m(e),
                _ => "a symlink could not be made on this system".into(),
            })
        }
    }
}

/// The row after a turn on (or an undone turn off): `synced` with its
/// earlier record, or no row for an auto-managed skill.
pub(super) fn settle_row(ctx: &OpCtx, rec: &OpRecord, own: &OwnRec) -> Result<(), String> {
    if own.from == FROM_SYNCED {
        ctx.write_row(STATE_SYNCED, rec.manage_record.clone())
            .map_err(|e| ctx.m(e))
    } else {
        local_state::delete(ctx.conn, &ctx.id).map_err(|e| ctx.m(e))
    }
}

/// Undo a turn off whose move did not happen: marker row, links and row as
/// they were. The tree is whole at the canonical path.
pub(super) fn undo_disable(ctx: &OpCtx, rec: &OpRecord, own: &OwnRec) -> Result<(), String> {
    if let Some(snap) = &own.marker {
        restore_marker(ctx, snap).map_err(|e| ctx.m(e))?;
    }
    relink_all(ctx, own)?;
    settle_row(ctx, rec, own)
}

/// Finish a turn off whose move happened (idempotent).
pub(super) fn finish_disable(ctx: &OpCtx, rec: &OpRecord, own: &OwnRec) -> Result<(), String> {
    delete_marker_row(ctx.conn, &skey(&ctx.canonical)).map_err(|e| ctx.m(e))?;
    remove_links(ctx, own)?;
    ctx.write_settled("disabled", rec).map_err(|e| ctx.m(e))
}

fn crashed(ctx: &OpCtx) -> LocalResult {
    ctx.result(LocalOutcome::Failed, "simulated crash")
}

fn refused(ctx: &OpCtx) -> LocalResult {
    ctx.result(
        LocalOutcome::Refused,
        "Scenery is already managing this Mac",
    )
}

/// Turn off an own skill. See the module docs.
pub(super) fn disable(ctx: &OpCtx, manage_record: Option<String>) -> LocalResult {
    let from = match ctx.row.state.as_str() {
        "own" => FROM_AUTO,
        STATE_SYNCED => FROM_SYNCED,
        "disabled" => {
            return ctx.result(
                LocalOutcome::NotFound,
                "This skill is not turned on (it is disabled); nothing was changed.",
            )
        }
        _ => return refused(ctx),
    };
    // Eligibility is the sync view's `own`, nothing else.
    match sync_view::for_item(ctx.conn, "skill", &ctx.slug, &ctx.canonical) {
        Ok(v) if v.own => {}
        Ok(_) => return refused(ctx),
        Err(e) => {
            return ctx.result(
                LocalOutcome::Failed,
                format!(
                    "Could not read this skill's record: {}. Nothing was changed.",
                    ctx.m(e)
                ),
            )
        }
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
    if exists_no_follow(&ctx.disabled) {
        return ctx.result(
            LocalOutcome::Failed,
            format!(
                "A turned-off copy already exists at {}; nothing was changed.",
                ctx.t(&ctx.disabled)
            ),
        );
    }
    let mut links = Vec::new();
    for l in link_candidates(ctx) {
        if points_at(&l, &ctx.canonical) {
            links.push(l.to_string_lossy().to_string());
        } else if exists_no_follow(&l)
            && super::super::marker::db_owns_link_copy(ctx.conn, &ctx.canonical, &l)
        {
            return ctx.result(
                LocalOutcome::Failed,
                format!(
                    "{} holds a copy of this skill, not a link, so it cannot be turned off safely yet; nothing was changed.",
                    ctx.t(&l)
                ),
            );
        }
    }
    let own = OwnRec {
        from: from.into(),
        marker: read_marker(ctx.conn, &skey(&ctx.canonical)),
        links,
    };
    let mut rec = OpRecord::new(Op::Disable, manage_record);
    rec.by = Some(BY_USER.into());
    rec.link_removed = !own.links.is_empty();
    rec.own = Some(own.clone());
    // The row first: from here on no paid write of this name is allowed.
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
    if let Err(e) = remove_links(ctx, &own) {
        return super::toggle::undone(ctx, &rec, "Could not turn it off", anyhow::anyhow!(e));
    }
    if ctx.crash(OpStage::AfterUnlink) {
        return crashed(ctx);
    }
    let moved = fs::create_dir_all(ctx.root.join("disabled"))
        .context("could not create Scenery's turned-off folder")
        .and_then(|()| move_dir(&ctx.hooks.base, &ctx.canonical, &ctx.disabled));
    if let Err(e) = moved {
        return super::toggle::undone(ctx, &rec, "Could not turn it off", e);
    }
    if ctx.crash(OpStage::AfterMove) {
        return crashed(ctx);
    }
    if let Err(e) = delete_marker_row(ctx.conn, &skey(&ctx.canonical)) {
        return super::toggle::undone(ctx, &rec, "Could not turn it off", e);
    }
    if ctx.crash(OpStage::AfterMarker) {
        return crashed(ctx);
    }
    match ctx.write_settled("disabled", &rec) {
        Ok(()) => ctx.result(
            LocalOutcome::Disabled,
            format!(
                "Turned off. No AI client sees it now; the files are kept at {} and come back with turn on.",
                ctx.t(&ctx.disabled)
            ),
        ),
        Err(e) => super::toggle::undone(ctx, &rec, "Could not turn it off", e),
    }
}

/// Turn on an own skill that was turned off here (`old` is its settled
/// record). See the module docs.
pub(super) fn enable(ctx: &OpCtx, old: &OpRecord, own: &OwnRec) -> LocalResult {
    // IT's word outranks the user's switch: a skill that was revoked,
    // archived or purged while it was off must not come back.
    if !still_installed(ctx.conn, &ctx.slug, own) {
        return ctx.result(
            LocalOutcome::Refused,
            "This skill was removed by your IT team, so it can't be turned on here.",
        );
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
    let marked: bool =
        super::super::marker::is_already_marked(ctx.conn, &skey(&ctx.canonical)).unwrap_or(true);
    if exists_no_follow(&ctx.canonical) || marked {
        return ctx.result(
            LocalOutcome::Conflict,
            format!(
                "Something else is now at {}. Nothing was changed; move it away and turn this skill on again.",
                ctx.t(&ctx.canonical)
            ),
        );
    }
    for l in &own.links {
        let l = Path::new(l);
        if exists_no_follow(l) && !points_at(l, &ctx.canonical) {
            return ctx.result(
                LocalOutcome::Conflict,
                format!(
                    "Something else is now at {}. Nothing was changed; move it away and turn this skill on again.",
                    ctx.t(l)
                ),
            );
        }
    }
    let mut rec = OpRecord::new(Op::Enable, old.manage_record.clone());
    rec.by = old.by.clone();
    rec.own = Some(own.clone());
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
        return super::toggle::undone(ctx, &rec, "Could not turn it on", e);
    }
    if ctx.crash(OpStage::AfterMove) {
        return crashed(ctx);
    }
    if let Some(snap) = &own.marker {
        if let Err(e) = restore_marker(ctx, snap) {
            return super::toggle::undone(ctx, &rec, "Could not turn it on", e);
        }
    }
    if ctx.crash(OpStage::AfterMarker) {
        return crashed(ctx);
    }
    rec.link_created = true;
    if let Err(e) = ctx.write_intent("disabled", &rec) {
        return super::toggle::undone(ctx, &rec, "Could not turn it on", e);
    }
    if ctx.crash(OpStage::AfterLinkRecorded) {
        return crashed(ctx);
    }
    if let Err(e) = relink_all(ctx, own) {
        return super::toggle::undone(ctx, &rec, "Could not turn it on", anyhow::anyhow!(e));
    }
    if ctx.crash(OpStage::AfterLink) {
        return crashed(ctx);
    }
    match settle_row(ctx, &rec, own) {
        Ok(()) => ctx.result(
            LocalOutcome::Enabled,
            format!(
                "Turned on. The skill is back at {}; its clients link to it again.",
                ctx.t(&ctx.canonical)
            ),
        ),
        Err(e) => super::toggle::undone(ctx, &rec, "Could not turn it on", anyhow::anyhow!(e)),
    }
}
