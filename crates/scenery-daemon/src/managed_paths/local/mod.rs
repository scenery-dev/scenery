//! Free mode (`scenery local`): manage a user's own skill with no daemon and
//! no backend.
//!
//! Managing a skill leaves exactly this behind:
//!
//! - one real copy at `~/.agents/skills/<slug>` (read natively by Cursor,
//!   Codex and Gemini CLI), byte for byte the winning source plus ONE added
//!   file, the `.scenery-managed.json` sidecar;
//! - a symlink at `~/.claude/skills/<slug>` for Claude Code;
//! - a `managed_path_markers` row (origin `local_managed`) saying Scenery owns
//!   the canonical copy;
//! - a full backup of every original under `restore-backups/` with a
//!   restore-journal entry, taken BEFORE anything is written or moved;
//! - a `local_items` row (`skill:shared:<slug>`, state `managed`).
//!
//! # Order of work (see [`manage_skill`])
//!
//! lock, recover interrupted conversions and interrupted manages, classify
//! and hash the sources, back every source up, write a `pending` `local_items`
//! row that records everything recovery needs, build the new tree in a
//! staging directory beside the canonical path (copy plus sidecar), swap it in
//! under the conversion protocol ([`super::conversion`]), commit, write the
//! marker row, move the other sources aside, link Claude Code, turn the
//! `pending` row into `managed`, delete the aside copies.
//!
//! The marker row is written AFTER the conversion commits, as the pusher does:
//! a crash before the commit rolls the canonical path back, and a row written
//! earlier would then vouch for a directory Scenery never converted.
//!
//! # Crash and failure safety
//!
//! The `pending` row (`prev_value` holds a [`record::PendingInfo`]) is updated right
//! after each step, and before the aside moves and the link, so it may lag the
//! disk by one step. Both the in-process undo and [`recover_pending`] run the
//! same [`recover::rollback_info`], which decides what to undo by looking at the disk,
//! and never deletes a directory it cannot show this run created. A rollback
//! is only reported as complete when every original path again holds a tree
//! identical to its backup; only then are this attempt's backups and journal
//! entries deleted, each after checking its original again. A backup that
//! cannot be shown redundant is kept (entry marked `rolled_back`) and the
//! `Failed` message names it. Every backup free mode takes is tagged
//! `detail.origin = "local_managed"` in the journal, and a `managed` row's
//! `prev_value` names the backups of its originals.
//!
//! A `removed` row is never overwritten: managing its name again first moves
//! it to a row of its own ([`REMOVED_STASH_KIND`]), which restore handles.
//!
//! # Locking
//!
//! `manage_skill` holds the existing `skill-removal.lock` file lock
//! ([`super::marker::try_lock_skill_removal`]) for the whole run, so two
//! `scenery local` processes cannot convert at once. A second one gets
//! `Failed` ("another Scenery command is running") instead of waiting.
//!
//! `SCENERY_DISABLE_FILESYSTEM_RECONCILER` is deliberately ignored: this code
//! never calls the pusher.
//!
//! # Layout
//!
//! `handover` (a signed-in daemon takes each `managed` skill over as the
//! user's own private skill, state `synced`; turn off and remove then refuse
//! it, restore still puts it back), `manage` (plan and execution), `recover`
//! (undo and recovery), `record`
//! (the `local_items` row), `fsops` (moves, set-aside, asides), `compare`
//! (tree comparisons), `paths` (containment and path builders), `lock` (the
//! command lock). Shared helpers are `pub(super)` and state what they never
//! delete.

mod archive;
mod claude_plugin_remove;
pub use claude_plugin_remove::{REMOVED_PLUGIN_KIND, REMOVED_PLUGIN_PREFIX};
mod compare;
mod device_remove;
pub use device_remove::{governed_mcp_slug, remove_governed_mcp};
mod device_remove_plugin;
pub use device_remove_plugin::{governed_plugin_slug, remove_governed_plugin};
pub(crate) mod fsops;
mod handover;
pub(crate) mod json_edit;
// Used by the config engine (Task 3 of part 3); until then only its tests call it.
mod lock;
mod manage;
mod market_install;
mod market_plugin;
mod ops;
mod own_remove;
mod own_toggle;
pub use own_toggle::{
    complete_removals_of_turned_off, finish_removal, parked_dir, still_installed, turned_off_own,
    turned_off_still_installed, OwnOff,
};
pub(crate) use synced::back_up_whole_tree;
mod paths;
mod plugins;
mod record;
mod recover;
mod remove;
mod report;
mod restore;
mod synced;
mod toggle;
// Used by the config engine (Task 3 of part 3); until then only its tests call it.
#[allow(dead_code)]
pub(crate) mod toml_block;

use super::{conversion::recover_interrupted, links::link_dir, links::LinkMode};
use anyhow::Result;
pub use archive::{archive_items, restore_one, ArchiveItem};
pub use handover::{
    has_handover_work, is_handover_version, run_handover_tick, HandoverSummary,
    HANDOVER_VERSION_KEY_PREFIX,
};
use lock::try_lock_commands;
use manage::manage_skill_with;
pub use market_install::{
    install_market_skill, market_installs, settled_view, tree_is_as_installed,
    uninstall_market_skill, update_market_skill, valid_name, MarketInstall, MarketInstallRequest,
};
pub use market_plugin::{
    install_market_plugin, live_config, live_trees, market_marketplaces,
    market_owned_config_entries, market_owned_paths, market_plugin_installs, market_plugin_row_ids,
    missing_clients, missing_clients_with, plan_inputs, plan_store_root, plugin_owns,
    set_market_plugin_enabled, uninstall_market_plugin, update_market_plugin, LiveConfig, LivePart,
    LiveTrees, MarketPluginInstall, OwnedEntry, PartState, PlanInputs, PluginRequest,
};
use paths::mask;
pub use record::MarketProvenance;
use recover::recover_pending_locked;
pub use report::{tracked_free_mode_skills, TrackedFreeSkill};
use rusqlite::Connection;
use scenery_core::fs_retry;
use scenery_core::state::AppState;
use serde::Serialize;
#[cfg(all(test, unix))]
use std::fs;
use std::{
    io,
    path::{Path, PathBuf},
};
pub use synced::{forget_paid_copy, orphaned_handovers};
pub(crate) use synced::{
    is_synced, note_deleted_synced, project_synced_version, retire_synced, SyncedInstall,
};

// Names the tests reach through `use super::*`.
#[cfg(all(test, unix))]
use {
    super::{conversion::remove_tree, conversion::Conversion, marker::try_lock_skill_removal},
    compare::{is_subset, tree_equal},
    fsops::{move_dir, restore_from_backup, set_aside_dir},
    manage::finish_undo,
    record::{persist, PendingInfo},
    recover::rollback_info,
    scenery_core::{
        local_state, restore_journal::RestoreJournal, safe_copy::copy_tree, skill_tree::survey,
    },
};

/// What happened to one item. Later free-mode commands use the variants this
/// task does not itself produce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalOutcome {
    Managed,
    Disabled,
    Enabled,
    Removed,
    Off,
    On,
    Restored,
    /// `sync choose`: the copy the user kept.
    Kept,
    /// `sync choose`: a copy set aside in the restore backups.
    SetAside,
    /// `sync choose --use`: the held copy whose content the skill now has.
    Used,
    /// `sync choose --use`: the synced copy whose content was replaced (and
    /// backed up first).
    Replaced,
    /// `sync compare`: the copies were compared (nothing changed).
    Compared,
    Changed,
    Conflict,
    /// `restore-one`: a tool of that name (or something at its path) exists
    /// again; nothing was changed.
    NameTaken,
    Refused,
    Protected,
    PaidOnly,
    Unsupported,
    NotFound,
    Failed,
}

/// One result line per item the caller asked about.
#[derive(Debug, Clone, Serialize)]
pub struct LocalResult {
    pub id: String,
    pub result: LocalOutcome,
    pub message: String,
    /// Source ids to choose between, for `Conflict`.
    pub candidates: Vec<String>,
}

impl LocalResult {
    pub fn new(id: &str, result: LocalOutcome, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            result,
            message: message.into(),
            candidates: Vec::new(),
        }
    }
}

/// One copy of a skill found on this machine.
pub struct SkillSource {
    pub id: String,
    pub path: PathBuf,
    /// The tree hash the scan saw; a mismatch means the skill changed since.
    pub expected_hash: Option<String>,
}

/// What a command holds once it has the free-mode command lock and has
/// finished or undone interrupted work. Built only after
/// `try_lock_commands` and recovery, so a `*_locked` function never takes the
/// lock itself.
pub(super) struct Locked<'a> {
    pub state: &'a AppState,
    pub home: &'a Path,
    pub conn: &'a Connection,
}

/// What turn off and remove answer for a skill handed over to sync.
const SYNCED_MSG: &str = "This skill syncs with your organization now; manage it in Scenery.";

/// Name of the sidecar Scenery writes into a managed skill.
const SIDECAR: &str = ".scenery-managed.json";

/// `local_items.kind` of a removed skill's record kept aside when the same
/// name is managed again (id `removed:<slug>:<token>`). Restore puts it back;
/// the inventory never lists it.
pub const REMOVED_STASH_KIND: &str = "removed_skill";

/// Was this restore-journal entry written by free mode? Free mode tags every
/// backup it takes (`detail.origin = "local_managed"`); anything else in the
/// journal belongs to the full runner. Pure.
pub fn is_local_entry(e: &scenery_core::restore_journal::JournalEntry) -> bool {
    e.detail.get("origin").and_then(|v| v.as_str()) == Some(super::marker::ORIGIN_LOCAL_MANAGED)
}

/// The backup folders a `local_items` row names (its manage backups and, for
/// a removed skill, the backup of the removed tree): the backups restoring
/// this row uses. `None` when the row's record cannot be read, so nothing may
/// be assumed about it. Pure.
pub fn backups_named_by(row: &scenery_core::local_state::LocalItem) -> Option<Vec<String>> {
    record::backups_named_by(row)
}

/// Delete one free-mode backup a restore has used, with its free-mode
/// journal entries (never another entry). Refuses anything outside
/// `restore-backups/`.
pub fn drop_used_backup(state: &AppState, backup: &Path) -> Result<()> {
    fsops::drop_backup(
        &scenery_core::restore_journal::RestoreJournal::for_state(state),
        backup,
    )
}

/// Manage the copies of skill `slug` in `sources`. See the module docs.
///
/// All `sources` share one slug. `keep` names the source whose content wins
/// when they differ. One result per source, in input order. Never panics and
/// never touches anything outside `home` and the state directory. A source
/// must be a real directory named `slug` directly inside `~/.agents/skills`
/// or a client skills folder; anything else is `Unsupported`.
///
/// What the copy does not preserve: hard links become independent files, and
/// extended attributes are kept on macOS but may be lost on Linux. Symlinks
/// inside the tree stay symlinks, file and directory modes are kept, and
/// nothing is filtered out.
pub fn manage_skill(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
) -> Vec<LocalResult> {
    manage_skill_with(state, home, slug, sources, keep, &Hooks::real())
}

/// Undo every free-mode manage that a crash or failure left `pending`: put
/// the originals back, remove what the interrupted run created, delete the
/// `pending` row. One result per pending row (`Restored`, or `Failed` with
/// the row kept so the next call retries). Takes the same lock as
/// [`manage_skill`], which calls this first.
pub fn recover_pending(state: &AppState, home: &Path) -> Vec<LocalResult> {
    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        _ => {
            return vec![LocalResult::new(
                "skill:*",
                LocalOutcome::Failed,
                "Another Scenery command is running; try again in a moment.",
            )]
        }
    };
    recover_interrupted(state);
    match Connection::open(&state.db_path) {
        Ok(conn) => recover_pending_locked(state.root_dir.as_std_path(), home, &conn),
        Err(e) => vec![LocalResult::new(
            "skill:*",
            LocalOutcome::Failed,
            format!(
                "Could not open Scenery's state: {}",
                mask(home, &e.to_string())
            ),
        )],
    }
}

/// Turn off a managed skill (`skill:shared:<slug>` in state `managed`): its
/// one real copy moves to Scenery's data folder, so no AI client sees it,
/// and the Claude Code link and the marker row go. Nothing is deleted. Any
/// other id or state is `NotFound`. See `toggle.rs`.
pub fn disable_skill(state: &AppState, home: &Path, id: &str) -> LocalResult {
    ops::run_command(state, home, id, &ops::OpHooks::real(), toggle::disable)
}

/// Turn off one of the user's OWN skills (a skill whose sync view says
/// `own`: auto-managed, or handed over from free mode) while a full runner
/// manages this Mac. Anything else is `Refused` and nothing changes. See
/// `own_toggle.rs`.
pub fn disable_own_skill(state: &AppState, home: &Path, id: &str) -> LocalResult {
    ops::run_command_own(state, home, id, &ops::OpHooks::real(), own_toggle::disable)
}

/// Remove a skill from this Mac while a full runner manages it (the Mac app's
/// Teams Remove). The user's OWN skills (the same rule as
/// [`disable_own_skill`], plus an own skill the user turned off here) go
/// through the user uninstall of `scenery skill uninstall` (gone from every AI
/// client on this Mac, a backup of edits never uploaded, the backend archive
/// queued in the uninstall outbox; see `own_remove.rs`). An active catalog
/// install goes through the per-device catalog uninstall (the
/// `deactivated` PATCH queued in `device_uninstall_outbox`; see
/// `device_remove.rs`). A blocked skill and anything else is `Refused` and
/// nothing changes.
pub fn remove_skill_under_runner(state: &AppState, home: &Path, id: &str) -> LocalResult {
    let r = ops::run_command_own(
        state,
        home,
        id,
        &ops::OpHooks::real(),
        own_toggle::may_remove,
    );
    let slug = id.strip_prefix("skill:shared:").unwrap_or_default();
    if r.result != LocalOutcome::Removed {
        return r;
    }
    if r.message == own_toggle::MAY_REMOVE {
        return own_remove::remove(state, home, id, slug);
    }
    if r.message != own_toggle::MAY_REMOVE_CATALOG {
        return r;
    }
    let registry_id = rusqlite::Connection::open(&state.db_path)
        .ok()
        .and_then(|c| {
            let marker = own_toggle::skill_marker_id(&c, slug);
            device_remove::catalog_registry_id(&c, state, slug, marker.as_deref())
        });
    match registry_id {
        Some(rid) => device_remove::remove_catalog_skill(state, home, id, slug, &rid),
        None => LocalResult::new(id, LocalOutcome::Refused, device_remove::NOT_INSTALLED),
    }
}

/// Turn a turned-off skill (state `disabled`) back on: the copy moves back
/// to `~/.agents/skills/<slug>`, the marker row is written again and Claude
/// Code is linked. `Conflict` (nothing touched) if something now sits at
/// either path. See `toggle.rs`.
pub fn enable_skill(state: &AppState, home: &Path, id: &str) -> LocalResult {
    ops::run_command(state, home, id, &ops::OpHooks::real(), toggle::enable)
}

/// `enable_skill` without `recover_interrupted` (conversion intents belong to
/// the daemon). For `scenery local enable` while a full runner is present:
/// the daemon may be converting another skill right now, and rolling that
/// back would break it. Free mode's own interrupted conversions are still
/// recovered (none can be in flight: they run under the command lock).
pub fn enable_skill_under_runner(state: &AppState, home: &Path, id: &str) -> LocalResult {
    ops::run_command_under_runner(state, home, id, &ops::OpHooks::real(), toggle::enable)
}

/// Remove a `managed` or `disabled` skill: the current tree is backed up
/// (restore-journal entry), then deleted while it still equals the backup,
/// with its link and marker row; the row becomes `removed` and names the
/// backup. See `remove.rs`.
pub fn remove_skill(state: &AppState, home: &Path, id: &str) -> LocalResult {
    ops::run_command(state, home, id, &ops::OpHooks::real(), remove::remove)
}

/// Skills handed over to sync (`synced` rows) whose `~/.agents/skills/<slug>`
/// folder is gone (the user deleted it): nothing is reinstalled over the
/// name, and `scenery doctor` lists them. Read-only.
pub fn synced_folders_missing(state: &AppState, home: &Path) -> Vec<String> {
    synced::synced_folders_missing(state, home)
}

/// [`synced_folders_missing`] on a read-only connection the caller holds
/// (so it reads the same snapshot as the caller's other queries).
pub fn synced_folders_missing_in(conn: &rusqlite::Connection, home: &Path) -> Vec<String> {
    synced::synced_folders_missing_in(conn, home)
}

/// What [`restore_all`] did: one result per item, and where content that
/// could not go back to its original path was kept instead.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RestoreReport {
    pub results: Vec<LocalResult>,
    /// `~`-masked folders under `~/Scenery-restored` that hold Scenery's copy
    /// of a skill whose original path now holds something else.
    pub set_aside: Vec<String>,
}

/// Put back everything free mode changed: every managed, turned-off and
/// removed skill goes back to its original paths with its current content
/// (the backups are only the fallback), turned-off plugins are turned on
/// again, and the rows, marker rows and sidecars go. Never overwrites what
/// now sits at an original path. See `restore.rs`.
pub fn restore_all(state: &AppState, home: &Path) -> RestoreReport {
    restore::restore_all_with(state, home, &restore::RestoreHooks::real())
}

/// Turn a Claude Code plugin off (`enabled == false`) or back on. The id is
/// `plugin:claude-code:<name>@<marketplace>`; the official marketplace is
/// `Protected`, other clients `Unsupported`. Edits one key of
/// `~/.claude/settings.json`. See `plugins.rs`.
pub fn set_plugin_enabled(state: &AppState, home: &Path, id: &str, enabled: bool) -> LocalResult {
    plugins::set_enabled(state, home, id, enabled, false)
}

/// `set_plugin_enabled` without `recover_interrupted` (conversion intents
/// belong to the daemon), for `scenery local` while a full runner is present.
pub fn set_plugin_enabled_under_runner(
    state: &AppState,
    home: &Path,
    id: &str,
    enabled: bool,
) -> LocalResult {
    plugins::set_enabled(state, home, id, enabled, true)
}

/// What [`set_plugin_enabled`] would answer without changing anything, from
/// the files alone: no state is opened and nothing is written. Use it when
/// Scenery has no `state.db` yet. `Some` is the final result (refused, failed
/// or a no-op); `None` means a real change will be attempted and state is
/// needed. Shares its checks with `set_plugin_enabled`.
pub fn plugin_preflight(home: &Path, id: &str, enabled: bool) -> Option<LocalResult> {
    plugins::preflight(home, id, enabled)
}

/// Remove a plugin the user installed with Claude Code itself
/// (`plugin:claude-code:<name>@<marketplace>`, user scope only), free mode
/// only: its cache folder, `installed_plugins.json` entry and
/// `enabledPlugins` value are kept in the Archive first, then taken out of
/// Claude Code. `restore-one` adds it back. See `claude_plugin_remove.rs`.
pub fn remove_claude_plugin(state: &AppState, home: &Path, id: &str) -> LocalResult {
    claude_plugin_remove::remove(state, home, id)
}

/// What [`remove_claude_plugin`] would answer without a change, from the
/// files alone (no state is opened, nothing is written). `None` means a
/// removal will be attempted and state is needed.
pub fn claude_plugin_remove_preflight(home: &Path, id: &str) -> Option<LocalResult> {
    claude_plugin_remove::preflight(home, id)
}

// ── Injection points (tests only replace these)─────────────────────────────────

type RenameFn = fn(&Path, &Path) -> io::Result<()>;
type RemoveFn = fn(&Path) -> io::Result<()>;
type LinkFn = fn(&Path, &Path) -> Result<LinkMode>;
type StepFn = fn() -> Result<()>;
type CrashFn = fn(Stage) -> bool;

/// Points at which a test can simulate the process dying (no undo runs).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// A `removed` row of the same name was kept aside under its own id.
    AfterStash,
    AfterBackups,
    AfterPendingRow,
    AfterSwap,
    /// Committed on disk (`Marked`), the old directory not yet removed.
    AfterCommitRecorded,
    AfterCommit,
    AfterMarkerRow,
    /// An aside is recorded in the row but not moved yet.
    AfterAsideRecorded,
    AfterAsides,
    /// `link_created` is recorded but no link exists yet.
    AfterLinkRecorded,
    AfterLink,
    /// The row says `managed`; the aside copies are still there.
    AfterManaged,
}

struct Hooks {
    /// Moves a source directory aside.
    rename: RenameFn,
    /// Removes the old directory after a cross-device copy.
    remove_dir: RemoveFn,
    /// Makes the Claude Code link.
    link: LinkFn,
    /// Runs just before the staged tree is swapped in.
    before_swap: StepFn,
    /// Runs where the conversion is committed.
    before_commit: StepFn,
    /// `true` = pretend the process died here.
    crash: CrashFn,
    /// Runs for each source right after all backups exist (tests edit a
    /// source here to simulate a change after the backup).
    after_backups: fn(&Path),
    /// Runs with the canonical path after the staged tree was checked and
    /// before it is swapped in (tests edit the original here).
    after_staging: fn(&Path),
    /// Runs with the source after a cross-device copy and before the copy is
    /// compared with it (tests edit the source here).
    after_copy: fn(&Path),
}

impl Hooks {
    fn real() -> Self {
        Self {
            rename: |from, to| fs_retry::rename(from, to),
            remove_dir: |p| fs_retry::remove_dir_all(p),
            link: |canonical, link| link_dir(canonical, link, false),
            before_swap: || Ok(()),
            before_commit: || Ok(()),
            crash: |_| false,
            after_backups: |_| {},
            after_staging: |_| {},
            after_copy: |_| {},
        }
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod json_edit_tests;

#[cfg(test)]
mod toml_block_tests;

// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
mod ops_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod device_remove_plugin_tests;
// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod device_remove_tests;
// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
mod own_toggle_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod plugins_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod restore_tests;

// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
mod choose_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod market_install_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod market_plugin_tests;
