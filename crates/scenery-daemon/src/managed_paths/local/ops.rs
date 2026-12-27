//! Shared plumbing of the commands that act on an already managed skill
//! (turn off, turn on, remove): the command wrapper (lock, recovery, row
//! lookup and validation), the [`OpRecord`] kept in the `local_items` row's
//! `prev_value`, the Claude Code link helpers, and [`recover_ops`], which
//! finishes or undoes an interrupted turn off / turn on / remove.
//!
//! # The record
//!
//! An operation in flight keeps the row in the state it started from
//! (`managed` or `disabled`; no new public state) and writes an
//! [`OpRecord`] with `op` set into `prev_value` before its first change. The
//! settled states keep an [`OpRecord`] without `op` (`disabled`, `removed`)
//! or, for `managed`, exactly what `prev_value` held before (`None`, or the
//! aside record a manage may leave, see [`super::recover`]). That earlier
//! record travels along in `manage_record` so it is never lost. An
//! [`OpRecord`] always has `"schema": 1` and no `backups` field, so it never
//! parses as a manage [`super::record::PendingInfo`]: `recover_pending`
//! leaves these rows alone, and [`recover_ops`] leaves manage records alone.
//!
//! # Rule D
//!
//! Every path read from the row is re-validated before anything is moved or
//! deleted ([`validate_row`]); the turned-off location is always derived
//! (`<data>/disabled/<slug>`), never read from the row.

use super::super::conversion::{recover_free_mode_conversions, recover_interrupted};
use super::super::links::{link_is_intact, LinkMode};
use super::super::marker::{delete_marker_row, marker_provenance, ORIGIN_LOCAL_MANAGED};
use super::fsops::remove_any;
use super::lock::try_lock_commands;
use super::paths::{
    canonical_path, claude_link_path, exists_no_follow, inside, mask, recorded_original_ok, skey,
    tilde,
};
use super::record::{market_of, row_id};
use super::recover::recover_pending_locked;
use super::{remove, toggle, Hooks, LocalOutcome, LocalResult, Locked};
use anyhow::Result;
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem},
    safe_path::validate_single_component,
    state::AppState,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Version of the [`OpRecord`] JSON.
const SCHEMA: u32 = 1;

/// The operation an in-flight [`OpRecord`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Op {
    Disable,
    Enable,
    Remove,
}

/// What a `local_items` skill row records about turn off / turn on / remove.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct OpRecord {
    /// Always [`SCHEMA`]; required, so a manage record never parses as this.
    pub(super) schema: u32,
    /// Set while an operation is in flight; `None` once settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) op: Option<Op>,
    /// Remove only: the state the row had before (`managed` or `disabled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) from_state: Option<String>,
    /// This operation removes (or removed) Scenery's Claude Code symlink.
    #[serde(default)]
    pub(super) link_removed: bool,
    /// This operation creates (or created) the Claude Code symlink.
    #[serde(default)]
    pub(super) link_created: bool,
    /// Remove: the backup of the tree that was (or is being) deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) removed_backup: Option<String>,
    /// The row's earlier `prev_value` (a manage aside record), kept verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) manage_record: Option<String>,
    /// Who turned the skill off: `"user"` when they asked for it. The check's
    /// own turn off leaves it out (`sync attention` reads this key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) by: Option<String>,
    /// An own skill's turn off (see `own_toggle.rs`): what turn on puts back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) own: Option<super::own_toggle::OwnRec>,
}

impl OpRecord {
    pub(super) fn new(op: Op, manage_record: Option<String>) -> Self {
        Self {
            schema: SCHEMA,
            op: Some(op),
            manage_record,
            ..Default::default()
        }
    }
}

/// Parse an [`OpRecord`]; `None` for anything else (a manage record). Pure.
pub(super) fn parse_record(prev: Option<&str>) -> Option<OpRecord> {
    prev.and_then(|s| serde_json::from_str::<OpRecord>(s).ok())
        .filter(|r| r.schema == SCHEMA)
}

/// Points at which a test can simulate the process dying (no undo runs).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpStage {
    /// Remove: the backup exists and was checked; the row is not written yet.
    AfterBackup,
    /// The in-flight record is written; nothing else changed.
    AfterIntent,
    /// The Claude Code link is removed.
    AfterUnlink,
    /// The tree was moved (disable, enable).
    AfterMove,
    /// The tree was deleted (remove).
    AfterDelete,
    /// The marker row was deleted (disable, remove) or written (enable).
    AfterMarker,
    /// Enable: `link_created` is recorded, no link yet.
    AfterLinkRecorded,
    /// Enable: the link exists.
    AfterLink,
}

/// Injection points for the operations (tests only replace these).
pub(super) struct OpHooks {
    /// Moves (`rename`, `remove_dir`) and the link (`link`).
    pub(super) base: Hooks,
    /// `true` = pretend the process died here.
    pub(super) crash: fn(OpStage) -> bool,
    /// Remove: runs with the tree right after its backup was taken.
    pub(super) after_backup: fn(&Path),
}

impl OpHooks {
    pub(super) fn real() -> Self {
        Self {
            base: Hooks::real(),
            crash: |_| false,
            after_backup: |_| {},
        }
    }
}

/// Everything an operation needs about one skill.
pub(super) struct OpCtx<'a> {
    pub(super) state: &'a AppState,
    pub(super) root: &'a Path,
    pub(super) home: &'a Path,
    pub(super) id: String,
    pub(super) slug: String,
    /// `~/.agents/skills/<slug>` (derived).
    pub(super) canonical: PathBuf,
    /// `~/.claude/skills/<slug>` (derived).
    pub(super) claude_link: PathBuf,
    /// `<data>/disabled/<slug>` (derived, never read from the row).
    pub(super) disabled: PathBuf,
    pub(super) conn: &'a Connection,
    pub(super) row: LocalItem,
    pub(super) hooks: &'a OpHooks,
}

impl OpCtx<'_> {
    /// `true` = a test pretends the process died at `st`.
    pub(super) fn crash(&self, st: OpStage) -> bool {
        (self.hooks.crash)(st)
    }

    pub(super) fn result(&self, r: LocalOutcome, msg: impl Into<String>) -> LocalResult {
        LocalResult::new(&self.id, r, msg)
    }

    /// `~`-masked display of `p`.
    pub(super) fn t(&self, p: &Path) -> String {
        tilde(self.home, p)
    }

    /// Error text with the home path masked.
    pub(super) fn m(&self, e: impl std::fmt::Display) -> String {
        mask(self.home, &format!("{e:#}"))
    }

    /// Rewrite this skill's row with `state` and `prev`. Touches only the row.
    pub(super) fn write_row(&self, state: &str, prev: Option<String>) -> Result<()> {
        local_state::upsert(
            self.conn,
            &LocalItem {
                state: state.to_string(),
                prev_value: prev,
                changed_at: scenery_core::timefmt::now_rfc3339(),
                ..self.row.clone()
            },
        )
    }

    /// Write the in-flight record, keeping the row in `state`.
    pub(super) fn write_intent(&self, state: &str, rec: &OpRecord) -> Result<()> {
        self.write_row(state, Some(serde_json::to_string(rec)?))
    }

    /// Write the settled row for `state`, carrying `rec.manage_record` (and,
    /// for `removed`, `rec.removed_backup`).
    pub(super) fn write_settled(&self, state: &str, rec: &OpRecord) -> Result<()> {
        let prev = match state {
            "managed" => rec.manage_record.clone(),
            _ => Some(serde_json::to_string(&OpRecord {
                schema: SCHEMA,
                removed_backup: if state == "removed" {
                    rec.removed_backup.clone()
                } else {
                    None
                },
                manage_record: rec.manage_record.clone(),
                by: (state == "disabled").then(|| rec.by.clone()).flatten(),
                own: (state == "disabled").then(|| rec.own.clone()).flatten(),
                ..Default::default()
            })?),
        };
        self.write_row(state, prev)
    }

    /// Is the canonical directory's marker row Scenery's free-mode one?
    pub(super) fn marker_is_ours(&self) -> bool {
        marker_provenance(self.conn, &skey(&self.canonical))
            .origin
            .as_deref()
            == Some(ORIGIN_LOCAL_MANAGED)
    }

    /// Delete the canonical directory's marker row, only if it is ours.
    pub(super) fn drop_our_marker(&self) -> Result<()> {
        if self.marker_is_ours() {
            delete_marker_row(self.conn, &skey(&self.canonical))?;
        }
        Ok(())
    }

    /// What is at the Claude Code path.
    pub(super) fn link_status(&self) -> LinkStatus {
        link_status(&self.canonical, &self.claude_link)
    }

    /// Remove the Claude Code path only if it is a symlink to the canonical
    /// path (dangling or not). Never removes a real directory or a link to
    /// anything else.
    pub(super) fn remove_our_link(&self) -> Result<()> {
        if points_at(&self.claude_link, &self.canonical) {
            fs::remove_file(&self.claude_link)?;
        }
        Ok(())
    }

    /// Make Scenery's Claude Code symlink at a free path. Anything but a real
    /// symlink is removed again (the path was free, so it is this call's own
    /// work) and is an error.
    pub(super) fn make_link(&self) -> Result<(), String> {
        if let Some(parent) = self.claude_link.parent() {
            fs::create_dir_all(parent).map_err(|e| self.m(e))?;
        }
        match (self.hooks.base.link)(&self.canonical, &self.claude_link) {
            Ok(LinkMode::Link) => Ok(()),
            other => {
                if exists_no_follow(&self.claude_link) {
                    let _ = remove_any(&self.claude_link);
                }
                Err(match other {
                    Err(e) => self.m(e),
                    _ => "a symlink for Claude Code could not be made on this system".into(),
                })
            }
        }
    }

    /// Put Scenery's link back after an undo, if this operation removed it
    /// and the path is still free. Something else now at the path is left
    /// as it is.
    pub(super) fn relink(&self, rec: &OpRecord) -> Result<(), String> {
        if !rec.link_removed {
            return Ok(());
        }
        match self.link_status() {
            LinkStatus::Free => self.make_link(),
            _ => Ok(()),
        }
    }
}

/// What sits at the Claude Code path of a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkStatus {
    /// Nothing: a link would be made there.
    Free,
    /// A symlink to the canonical path (Scenery's link).
    Ours,
    /// `~/.claude/skills` is `~/.agents/skills` (a folder link): no link needed.
    Covered,
    /// Something else (a real directory, a file, another link).
    Taken,
}

/// Read-only.
pub(super) fn link_status(canonical: &Path, claude_link: &Path) -> LinkStatus {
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
    if parents_same {
        LinkStatus::Covered
    } else if !exists_no_follow(claude_link) {
        LinkStatus::Free
    } else if points_at(claude_link, canonical) {
        LinkStatus::Ours
    } else {
        LinkStatus::Taken
    }
}

/// Is `link` a symlink that resolves (or, dangling, points) to `canonical`?
/// Read-only.
pub(super) fn points_at(link: &Path, canonical: &Path) -> bool {
    let Ok(m) = fs::symlink_metadata(link) else {
        return false;
    };
    if !m.file_type().is_symlink() {
        return false;
    }
    if link_is_intact(canonical, link).unwrap_or(false) {
        return true;
    }
    let Ok(target) = fs::read_link(link) else {
        return false;
    };
    let abs = if target.is_absolute() {
        target
    } else {
        link.parent().unwrap_or(Path::new("/")).join(target)
    };
    lexical(&abs) == lexical(canonical)
}

/// `p` with `.` and `..` resolved lexically. Pure.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A real directory (not a symlink) is at `p`. Read-only.
pub(super) fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
}

/// An empty real directory is at `p`. Read-only.
pub(super) fn is_empty_dir(p: &Path) -> bool {
    is_real_dir(p)
        && fs::read_dir(p)
            .map(|mut r| r.next().is_none())
            .unwrap_or(false)
}

/// The slug of a `skill:shared:<slug>` id; `None` for anything else.
/// Pure.
fn slug_of(id: &str) -> Option<String> {
    let slug = id.strip_prefix("skill:shared:")?;
    validate_single_component("skill name", slug).ok()?;
    Some(slug.to_string())
}

/// Re-check everything the row names (rule D). Read-only: an `Err` means
/// nothing may be done from this row.
pub(super) fn validate_row(
    row: &LocalItem,
    slug: &str,
    root: &Path,
    home: &Path,
) -> Result<(), String> {
    if row.kind != "skill" || row.slug != slug || row.id != row_id(slug) {
        return Err("the record does not match this skill".into());
    }
    let canonical = canonical_path(home, slug);
    if row.canonical_path.as_deref() != Some(skey(&canonical).as_str()) {
        return Err("the recorded shared folder is not ~/.agents/skills/<name>".into());
    }
    for o in &row.original_paths {
        if !recorded_original_ok(home, slug, Path::new(o)) {
            return Err(format!(
                "{} is not a skill folder Scenery manages",
                tilde(home, Path::new(o))
            ));
        }
    }
    let backups_root = root.join("restore-backups");
    for d in [root.join("disabled"), backups_root.clone()] {
        if fs::symlink_metadata(&d)
            .map(|m| !m.file_type().is_dir())
            .unwrap_or(false)
        {
            return Err("a Scenery data folder is a symlink or not a folder".into());
        }
    }
    if let Some(rec) = parse_record(row.prev_value.as_deref()) {
        if let Some(b) = &rec.removed_backup {
            if !inside(&backups_root, Path::new(b)) {
                return Err("a backup path is outside the backup folder".into());
            }
        }
        if let Some(f) = &rec.from_state {
            if f != "managed" && f != "disabled" {
                return Err("the record names an unknown state".into());
            }
        }
        if rec.op == Some(Op::Remove) && rec.removed_backup.is_none() {
            return Err("the record names no backup".into());
        }
    }
    Ok(())
}

/// The operation to run once the command is ready: the context and the
/// row's earlier `prev_value` to carry along.
pub(super) type Act = fn(&OpCtx, Option<String>) -> LocalResult;

/// Run one operation on `id`: take the command lock, run
/// `recover_interrupted`, `recover_pending` and [`recover_ops`], load and
/// validate the row, then `act`. Ids that are not a `skill:shared:<slug>`
/// row are `NotFound` (plugins and MCP are routed elsewhere).
pub(super) fn run_command(
    state: &AppState,
    home: &Path,
    id: &str,
    hooks: &OpHooks,
    act: Act,
) -> LocalResult {
    run_command_with(state, home, id, hooks, act, false, false)
}

/// [`run_command`] while a full runner is present: only free mode's own
/// interrupted conversions are recovered, never the daemon's.
pub(super) fn run_command_under_runner(
    state: &AppState,
    home: &Path,
    id: &str,
    hooks: &OpHooks,
    act: Act,
) -> LocalResult {
    run_command_with(state, home, id, hooks, act, true, false)
}

/// [`run_command_under_runner`] for turning an OWN skill off: a skill with
/// no `local_items` row (taken over by auto-manage) is acted on too, from a
/// row made up for the call (`state: "own"`, not stored until `act` writes it).
pub(super) fn run_command_own(
    state: &AppState,
    home: &Path,
    id: &str,
    hooks: &OpHooks,
    act: Act,
) -> LocalResult {
    run_command_with(state, home, id, hooks, act, true, true)
}

fn run_command_with(
    state: &AppState,
    home: &Path,
    id: &str,
    hooks: &OpHooks,
    act: Act,
    under_runner: bool,
    own_ok: bool,
) -> LocalResult {
    let not_found = || {
        LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery is not managing a skill with this id; nothing was changed.",
        )
    };
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, m);
    let Some(slug) = slug_of(id) else {
        return not_found();
    };
    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => {
            return fail("Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.".into())
        }
        Err(e) => {
            return fail(format!(
                "Could not take the Scenery lock: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ))
        }
    };
    if under_runner {
        recover_free_mode_conversions(state);
    } else {
        recover_interrupted(state);
    }
    let root = state.root_dir.as_std_path();
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            return fail(format!(
                "Could not open Scenery's state: {}. Nothing was changed.",
                mask(home, &e.to_string())
            ))
        }
    };
    let earlier = recover_pending_locked(root, home, &conn)
        .into_iter()
        .chain(recover_ops(state, home, &conn, &OpHooks::real()));
    for r in earlier {
        if r.id == id && r.result == LocalOutcome::Failed {
            return fail(format!(
                "An earlier interrupted command on this skill could not be finished: {} Nothing new was changed.",
                r.message
            ));
        }
    }
    if let Some(plugin) = owning_plugin(&conn, home, &slug) {
        return LocalResult::new(
            id,
            LocalOutcome::Unsupported,
            refusal(&conn, id, &slug, &plugin),
        );
    }
    run_on_row(
        &Locked {
            state,
            home,
            conn: &conn,
        },
        id,
        &slug,
        hooks,
        act,
        false,
        own_ok,
    )
}

/// The message a plugin's own skill answers to a direct turn off, turn on or
/// remove. `row_id` is the plugin's `market_plugin` row id
/// (`plugin:shared:<name>@<marketplace>`).
pub(super) fn part_message(row_id: &str) -> String {
    let name = row_id
        .strip_prefix("plugin:shared:")
        .and_then(|r| r.split('@').next())
        .unwrap_or(row_id);
    format!("This skill belongs to the plugin {name}; turn the plugin off or remove it instead.")
}

/// The plugin a folder in `~/.agents/skills` belongs to when a `market_plugin`
/// record (any state, a `pending` one too) owns that exact path (a Codex
/// command's skill folder), else `None`. Read-only.
pub(super) fn owning_plugin(conn: &Connection, home: &Path, slug: &str) -> Option<String> {
    let path = canonical_path(home, slug);
    let owner = super::market_owned_paths(conn, home)
        .into_iter()
        .find(|(p, _)| *p == path)
        .map(|(_, name)| name)?;
    // A plugin's own part skill has its own row and its own refusal (the
    // `part_of` check). Only a live row that names THIS plugin counts: a
    // leftover `removed` row, or another plugin's part row, does not un-hide a
    // folder the owner holds.
    let own_part = local_state::get(conn, &format!("skill:shared:{slug}"))
        .ok()
        .flatten()
        .filter(|r| r.kind == "skill" && r.state != "removed")
        .and_then(|r| market_of(&r).and_then(|m| m.part_of))
        .is_some_and(|row_id| {
            row_id
                .strip_prefix("plugin:shared:")
                .and_then(|r| r.split('@').next())
                == Some(owner.as_str())
        });
    (!own_part).then_some(owner)
}

/// The refusal for an id whose folder a plugin owns. "Part of the plugin"
/// only for the plugin's own item (`skill:shared:<slug>` with no row of the
/// user's); otherwise the name is what clashes. Nothing was changed.
pub(super) fn refusal(conn: &Connection, id: &str, slug: &str, plugin: &str) -> String {
    let users_row = local_state::get(conn, &format!("skill:shared:{slug}"))
        .ok()
        .flatten()
        .is_some_and(|r| r.kind == "skill" && r.state != "removed");
    if id == format!("skill:shared:{slug}") && !users_row {
        format!(
            "This is part of the {plugin} plugin. Manage the plugin instead. Nothing was changed."
        )
    } else {
        format!(
            "The name {slug} is in use by the {plugin} plugin. Turn the plugin off or remove it first, or rename your skill, then try again. Nothing was changed."
        )
    }
}

/// Run one operation on `id` for a caller that already holds the command lock
/// and has recovered interrupted work: the plugin install, which turns its
/// own part skills off and on (`part_ok`).
pub(super) fn run_command_locked(ctx: &Locked, id: &str, act: Act) -> LocalResult {
    let Some(slug) = slug_of(id) else {
        return LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery is not managing a skill with this id; nothing was changed.",
        );
    };
    run_on_row(ctx, id, &slug, &OpHooks::real(), act, true, false)
}

fn run_on_row(
    ctx: &Locked,
    id: &str,
    slug: &str,
    hooks: &OpHooks,
    act: Act,
    part_ok: bool,
    own_ok: bool,
) -> LocalResult {
    let (state, home, conn) = (ctx.state, ctx.home, ctx.conn);
    let root = state.root_dir.as_std_path();
    let not_found = || {
        LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery is not managing a skill with this id; nothing was changed.",
        )
    };
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, m);
    let row = match local_state::get(conn, id) {
        Ok(Some(r)) if r.kind == "skill" => r,
        // An own skill taken over by auto-manage has no row yet.
        Ok(None) if own_ok => {
            let canonical = canonical_path(home, slug);
            LocalItem {
                id: id.to_string(),
                kind: "skill".into(),
                slug: slug.to_string(),
                state: "own".into(),
                canonical_path: Some(skey(&canonical)),
                original_paths: vec![skey(&canonical)],
                prev_value: None,
                changed_at: scenery_core::timefmt::now_rfc3339(),
            }
        }
        Ok(_) => return not_found(),
        Err(e) => {
            return fail(format!(
                "The saved record for this skill is not usable ({}), so nothing was changed.",
                mask(home, &format!("{e:#}"))
            ))
        }
    };
    if let Err(why) = validate_row(&row, slug, root, home) {
        return fail(format!(
            "The saved record for this skill is not usable ({}), so nothing was changed.",
            mask(home, &why)
        ));
    }
    if !part_ok {
        if let Some(plugin) = market_of(&row).and_then(|m| m.part_of) {
            return LocalResult::new(id, LocalOutcome::Unsupported, part_message(&plugin));
        }
    }
    let carried = match parse_record(row.prev_value.as_deref()) {
        Some(r) if r.op.is_some() => return fail(
            "An earlier interrupted command on this skill is still pending; nothing was changed."
                .into(),
        ),
        Some(r) => r.manage_record,
        None => row.prev_value.clone(),
    };
    let ctx = OpCtx {
        state,
        root,
        home,
        id: id.to_string(),
        canonical: canonical_path(home, slug),
        claude_link: claude_link_path(home, slug),
        disabled: root.join("disabled").join(slug),
        slug: slug.to_string(),
        conn,
        row,
        hooks,
    };
    act(&ctx, carried)
}

/// Finish or undo every turn off / turn on / remove a crash or failure left
/// in flight (a skill row whose `prev_value` is an [`OpRecord`] with `op`).
/// The caller holds the command lock. A row that does not validate (rule D)
/// is left alone and reported `Failed`. One result per row acted on; the
/// outcome is the state the skill is in afterwards (`Managed`, `Disabled` or
/// `Removed`), or `Failed` with the record kept for the next command.
pub(super) fn recover_ops(
    state: &AppState,
    home: &Path,
    conn: &Connection,
    hooks: &OpHooks,
) -> Vec<LocalResult> {
    let Ok(rows) = local_state::list(conn) else {
        return Vec::new();
    };
    let root = state.root_dir.as_std_path();
    let mut out = Vec::new();
    for row in rows.into_iter().filter(|r| r.kind == "skill") {
        let Some(rec) = parse_record(row.prev_value.as_deref()) else {
            continue;
        };
        let Some(op) = rec.op else {
            continue;
        };
        let id = row.id.clone();
        let valid = validate_single_component("skill name", &row.slug)
            .map_err(|e| e.to_string())
            .and_then(|()| validate_row(&row, &row.slug, root, home));
        if let Err(why) = valid {
            out.push(LocalResult::new(
                &id,
                LocalOutcome::Failed,
                format!(
                    "The saved record of an interrupted command is not usable ({}), so nothing was changed.",
                    mask(home, &why)
                ),
            ));
            continue;
        }
        let slug = row.slug.clone();
        let ctx = OpCtx {
            state,
            root,
            home,
            id: id.clone(),
            canonical: canonical_path(home, &slug),
            claude_link: claude_link_path(home, &slug),
            disabled: root.join("disabled").join(&slug),
            slug,
            conn,
            row,
            hooks,
        };
        let done = match op {
            Op::Disable => toggle::recover_disable(&ctx, &rec),
            Op::Enable => toggle::recover_enable(&ctx, &rec),
            Op::Remove => remove::recover_remove(&ctx, &rec),
        };
        out.push(match done {
            Ok(reached) => ctx.result(
                reached,
                "An interrupted command on this skill was completed or undone.",
            ),
            Err(e) => ctx.result(
                LocalOutcome::Failed,
                format!(
                    "An interrupted command on this skill could not be finished ({e}); the next Scenery command will try again."
                ),
            ),
        });
    }
    out
}
