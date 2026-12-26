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
//! `pusher::remove_skill_inner` (revoke, archive, purge, user uninstall) runs
//! its ordinary steps on the tree where it is PARKED (`<data>/disabled/<slug>`),
//! with the marker's provenance from the saved snapshot: edit backup (or the
//! whole-tree backup of a handed-over skill), delete, then [`finish_removal`]
//! closes the row. The tree is never moved back into `~/.agents/skills`
//! (Codex and Cursor read it directly), so a crash leaves it parked with its
//! row or backed up and gone. The discoveries tick calls
//! [`complete_removals_of_turned_off`] for any such skill whose install is
//! deactivated or missing (no event is resent), and turn on refuses it
//! (`installed_skills` deactivated, not active or missing).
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
    let key = crate::managed_paths::marker::marker_key(conn, path).ok()?;
    conn.query_row(
        "SELECT installation_id, source_sha256, migrated_at, origin, skill_id, skill_uuid, \
                tree_hash, hash_version \
         FROM managed_path_markers WHERE path = ?1 AND kind = 'skill'",
        [key],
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
/// check's own turn off) have none: `Ok(None)`. A database error is an `Err`,
/// never "not turned off". Read-only.
fn own_off_record(
    conn: &Connection,
    slug: &str,
) -> anyhow::Result<Option<(local_state::LocalItem, OpRecord, OwnRec)>> {
    let Some(row) = local_state::get(conn, &super::record::row_id(slug))? else {
        return Ok(None);
    };
    if row.kind != "skill" || row.state != "disabled" {
        return Ok(None);
    }
    let Some(rec) = super::ops::parse_record(row.prev_value.as_deref()) else {
        return Ok(None);
    };
    let Some(own) = rec.own.clone() else {
        return Ok(None);
    };
    Ok(Some((row, rec, own)))
}

/// What the removal routine needs about an own skill the user turned off:
/// where its tree is parked, what its marker said, and how to close its row.
pub struct OwnOff {
    /// The marker row's provenance as it was before turn off (baseline for the
    /// "unuploaded edits" backup test, registry ids).
    pub prov: Provenance,
    /// The marker row's installation id.
    pub installation_id: Option<String>,
    /// Handed over from free mode (the row ends `removed`, whole tree backed up).
    pub from_synced: bool,
    row: local_state::LocalItem,
    manage_record: Option<String>,
}

/// `Ok(Some)` when `slug` is an own skill the user turned off here; genuine
/// free-mode rows (and the check's own turn off) give `Ok(None)`; a database
/// error is an `Err` (the caller cannot tell, so it must fail safe).
/// Read-only.
pub fn turned_off_own(conn: &Connection, slug: &str) -> anyhow::Result<Option<OwnOff>> {
    let Some((row, rec, own)) = own_off_record(conn, slug)? else {
        return Ok(None);
    };
    let m = own.marker.clone().unwrap_or_default();
    Ok(Some(OwnOff {
        prov: Provenance {
            // No saved marker: still an own skill (that is how it was found),
            // with an unknown baseline, which counts as edited (backed up).
            origin: m
                .origin
                .or_else(|| Some(super::super::marker::ORIGIN_AUTO_MANAGED.to_string())),
            skill_id: m.skill_id,
            skill_uuid: m.skill_uuid,
            tree_hash: m.tree_hash,
            hash_version: m.hash_version,
        },
        installation_id: m.installation_id,
        from_synced: own.from == FROM_SYNCED,
        manage_record: rec.manage_record.clone(),
        row,
    }))
}

/// [`still_installed`] for a skill read with [`turned_off_own`] (the removal
/// routine calls it under the removal lock).
pub fn turned_off_still_installed(
    conn: &Connection,
    slug: &str,
    off: &OwnOff,
) -> rusqlite::Result<bool> {
    still_installed(conn, slug, off.prov.skill_id.as_deref())
}

/// Where the turned-off tree of `slug` is parked (outside every client folder).
pub fn parked_dir(root: &Path, slug: &str) -> std::path::PathBuf {
    root.join("disabled").join(slug)
}

/// The last step of an IT or user removal of a turned-off own skill, after the
/// parked tree is backed up and deleted: close the row. A handed-over skill's
/// row becomes `removed` (naming `backup`, or none if the tree was already
/// gone: restore then rebuilds it from the manage backups); an auto-managed
/// skill had no row, so it is deleted. The caller holds the removal lock.
pub fn finish_removal(
    conn: &Connection,
    root: &Path,
    off: OwnOff,
    backup: Option<&Path>,
) -> anyhow::Result<()> {
    if off.from_synced {
        let slug = off.row.slug.clone();
        super::synced::mark_removed(conn, off.row, backup, off.manage_record)?;
        super::handover::forget_handover(conn, root, &slug);
        Ok(())
    } else {
        local_state::delete(conn, &off.row.id)
    }
}

/// What the daemon pass warns about (each once per slug while it lasts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Warn {
    /// The skill's record or install could not be read; it was skipped.
    Unreadable,
    /// The removal did not finish; the parked copy is kept.
    NotFinished,
}

type Warned = std::sync::Mutex<Option<std::collections::HashSet<(String, Warn)>>>;
static WARNED: Warned = std::sync::Mutex::new(None);

fn warned() -> std::sync::MutexGuard<'static, Option<std::collections::HashSet<(String, Warn)>>> {
    WARNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Log `kind` for `slug` unless it was already logged and has not cleared
/// since. Returns whether it logged.
fn warn_once(slug: &str, kind: Warn, e: &dyn std::fmt::Display) -> bool {
    let fresh = warned()
        .get_or_insert_with(Default::default)
        .insert((slug.to_string(), kind));
    if fresh {
        match kind {
            Warn::Unreadable => tracing::warn!(
                slug,
                error = %e,
                "turned-off own skill: could not read its record or install; skipped"
            ),
            Warn::NotFinished => tracing::warn!(
                slug,
                error = %e,
                "turned-off own skill: removal not finished (the parked copy is kept); will retry"
            ),
        }
    }
    fresh
}

/// `slug` is past `kind`: a later failure of that kind logs again.
fn clear_warning(slug: &str, kind: Warn) {
    if let Some(set) = warned().as_mut() {
        set.remove(&(slug.to_string(), kind));
    }
}

/// Forget every slug that is no longer a turned-off own skill.
fn keep_warnings_for(slugs: &std::collections::HashSet<String>) {
    if let Some(set) = warned().as_mut() {
        set.retain(|(s, _)| slugs.contains(s));
    }
}

/// The daemon's discoveries tick calls this: finish the removal of every
/// turned-off own skill whose install IT removed (deactivated, not active or
/// missing) but whose teardown did not complete (a crash, or an error that
/// only gets logged; the server does not resend the event). It acts on the
/// daemon's own initiative, so it uses the USER-removal safety, not the
/// kill switch: if the backup of the parked tree fails nothing is deleted
/// (the tree stays parked, `enable` keeps refusing). The reads here only pick
/// candidates: the removal itself
/// ([`ManagedPathsPusher::complete_turned_off_removal`](super::super::pusher::ManagedPathsPusher::complete_turned_off_removal))
/// reads both conditions again under the removal lock and skips the skill
/// unless it is STILL turned off and its install is DEFINITELY not active (a
/// turn on, or IT re-activating it, in between wins); it only ever removes
/// the parked tree. Any read error skips the skill. Each problem is logged
/// once per slug until it clears. Returns how many it completed.
///
/// Like a revoke, it does not run the own-uninstall bookkeeping or queue a
/// backend archive: the server already deactivated or purged this install.
pub fn complete_removals_of_turned_off(state: &scenery_core::state::AppState) -> usize {
    let Ok(conn) = Connection::open(&state.db_path) else {
        return 0;
    };
    let rows: Vec<_> = local_state::list(&conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.kind == "skill" && r.state == "disabled")
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut due: Vec<String> = Vec::new();
    for r in rows {
        let own = match own_off_record(&conn, &r.slug) {
            Ok(Some((_, _, own))) => own,
            Ok(None) => continue,
            Err(e) => {
                seen.insert(r.slug.clone());
                warn_once(&r.slug, Warn::Unreadable, &format!("{e:#}"));
                continue;
            }
        };
        seen.insert(r.slug.clone());
        let skill_id = own.marker.as_ref().and_then(|m| m.skill_id.as_deref());
        match still_installed(&conn, &r.slug, skill_id) {
            Ok(false) => {
                clear_warning(&r.slug, Warn::Unreadable);
                due.push(r.slug);
            }
            Ok(true) => {
                clear_warning(&r.slug, Warn::Unreadable);
                clear_warning(&r.slug, Warn::NotFinished);
            }
            Err(e) => {
                warn_once(&r.slug, Warn::Unreadable, &e);
            }
        }
    }
    drop(conn);
    let pusher = super::super::pusher::ManagedPathsPusher::new(state);
    let mut done = 0;
    for slug in due {
        match pusher.complete_turned_off_removal(&slug) {
            Ok(removed) => {
                done += usize::from(removed);
                clear_warning(&slug, Warn::NotFinished);
            }
            Err(e) => {
                warn_once(&slug, Warn::NotFinished, &format!("{e:#}"));
            }
        }
    }
    keep_warnings_for(&seen);
    done
}

/// Does the registry still stand behind this skill on this Mac? `Ok(false)`
/// only when every `installed_skills` row for it is deactivated or not
/// `active`, or when there is none (purged): a query that returns no row.
/// ANY other database error is an `Err` (never "not installed"). The ids are
/// the folder name, the marker's registry id and any registry id mapped to the
/// folder name.
pub fn still_installed(
    conn: &Connection,
    slug: &str,
    skill_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let mut ids = vec![slug.to_string()];
    ids.extend(skill_id.map(str::to_string));
    let mapped: Vec<String> = conn
        .prepare("SELECT registry_id FROM skill_local_names WHERE local_slug = ?1")?
        .query_map([slug], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.extend(mapped);
    for id in ids {
        match conn.query_row(
            "SELECT 1 FROM installed_skills WHERE skill_id = ?1 \
             AND current_status = 'active' AND COALESCE(deactivated, 0) = 0",
            [id],
            |_| Ok(()),
        ) {
            Ok(()) => return Ok(true),
            Err(rusqlite::Error::QueryReturnedNoRows) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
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

/// The message [`may_remove`] answers with when the skill may be removed.
pub(super) const MAY_REMOVE: &str = "This is your own skill; it may be removed.";

/// The message [`may_remove`] answers with when the skill is an active
/// catalog install this device may uninstall (see `device_remove.rs`).
pub(super) const MAY_REMOVE_CATALOG: &str = "This is a catalog skill; it may be removed.";

/// The registry id on the skill marker row of folder `slug`, if any.
pub(super) fn skill_marker_id(conn: &Connection, slug: &str) -> Option<String> {
    conn.query_row(
        "SELECT skill_id FROM managed_path_markers WHERE kind = 'skill' AND slug = ?1 \
         AND skill_id IS NOT NULL LIMIT 1",
        [slug],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

/// May `scenery local remove` take this skill off the Mac under a full
/// runner? A live skill whose sync view says `own` (auto-managed, or handed
/// over and `synced`), or an own skill the user turned off here (its
/// `disabled` row carries the own record): yes, `Removed` with [`MAY_REMOVE`]
/// (the caller then runs the user uninstall, see `own_remove.rs`). An active
/// catalog install that IT did not block: `Removed` with
/// [`MAY_REMOVE_CATALOG`] (the per-device uninstall, `device_remove.rs`).
/// Changes nothing. Anything else is the final answer: `Refused` (blocked,
/// or not installed through Scenery), `Failed` when the record cannot be read.
pub(super) fn may_remove(ctx: &OpCtx, _carried: Option<String>) -> LocalResult {
    let unreadable = |e: String| {
        ctx.result(
            LocalOutcome::Failed,
            format!("Could not read this skill's record: {e}. Nothing was changed."),
        )
    };
    match ctx.row.state.as_str() {
        "own" | STATE_SYNCED => {
            match sync_view::for_item(ctx.conn, "skill", &ctx.slug, &ctx.canonical) {
                Ok(v) if v.own => ctx.result(LocalOutcome::Removed, MAY_REMOVE),
                Ok(v) => may_remove_catalog(ctx, &v),
                Err(e) => unreadable(ctx.m(e)),
            }
        }
        "disabled" => match turned_off_own(ctx.conn, &ctx.slug) {
            Ok(Some(_)) => ctx.result(LocalOutcome::Removed, MAY_REMOVE),
            Ok(None) => refused(ctx),
            Err(e) => unreadable(ctx.m(e)),
        },
        _ => refused(ctx),
    }
}

/// A skill that is not the user's own: an active catalog install may be
/// removed unless IT blocked it.
fn may_remove_catalog(ctx: &OpCtx, v: &sync_view::SyncView) -> LocalResult {
    let marker = skill_marker_id(ctx.conn, &ctx.slug);
    let rid = super::device_remove::catalog_registry_id(
        ctx.conn,
        ctx.state,
        &ctx.slug,
        v.skill_id.as_deref().or(marker.as_deref()),
    );
    let revoked = rid.as_deref().is_some_and(|r| {
        scenery_core::revocation::is_revoked(ctx.state, "skill", r, None).unwrap_or(false)
    });
    if v.state == "blocked" || revoked {
        return ctx.result(LocalOutcome::Refused, super::device_remove::BLOCKED);
    }
    match rid {
        Some(_) => ctx.result(LocalOutcome::Removed, MAY_REMOVE_CATALOG),
        None => ctx.result(LocalOutcome::Refused, super::device_remove::NOT_INSTALLED),
    }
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
    // archived or purged while it was off must not come back. A database
    // error refuses too (fail closed), with its own message.
    let skill_id = own.marker.as_ref().and_then(|m| m.skill_id.as_deref());
    match still_installed(ctx.conn, &ctx.slug, skill_id) {
        Ok(true) => {}
        Ok(false) => {
            return ctx.result(
                LocalOutcome::Refused,
                "This skill was removed by your IT team, so it can't be turned on here.",
            )
        }
        Err(e) => {
            tracing::warn!(slug = %ctx.slug, error = %e, "turn on: could not read the skill's install");
            return ctx.result(
                LocalOutcome::Refused,
                "Could not read this skill's install; try again. Nothing was changed.",
            );
        }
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

#[cfg(test)]
mod warn_tests {
    use super::{clear_warning, keep_warnings_for, warn_once, Warn};

    #[test]
    fn warn_once_keys_by_slug_and_kind_and_warns_again_after_recovery() {
        let slug = "warn-once-test-slug";
        let e = "boom";
        assert!(warn_once(slug, Warn::Unreadable, &e));
        assert!(
            !warn_once(slug, Warn::Unreadable, &e),
            "second time is silent"
        );
        // Another kind on the same slug still logs.
        assert!(warn_once(slug, Warn::NotFinished, &e));
        assert!(!warn_once(slug, Warn::NotFinished, &e));
        // It recovered: the next failure logs again.
        clear_warning(slug, Warn::Unreadable);
        assert!(warn_once(slug, Warn::Unreadable, &e));
        assert!(
            !warn_once(slug, Warn::NotFinished, &e),
            "the other kind is kept"
        );
        // No longer in the failing state at all: everything is forgotten.
        keep_warnings_for(&Default::default());
        assert!(warn_once(slug, Warn::NotFinished, &e));
        assert!(warn_once(slug, Warn::Unreadable, &e));
        keep_warnings_for(&Default::default());
    }
}
