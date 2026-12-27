//! `scenery uninstall` and `scenery local restore` in free mode: put back the
//! original setup, then remove what free mode made. Stops no daemon, signs
//! nothing out, leaves the keychain and the AI-client configs alone.
//!
//! Routing ([`route`]):
//!
//! - free mode (a `state.db`, no agent, no session) and a data dir holding
//!   nothing free mode did not create ([`only_free_mode_data`]): the
//!   free-mode route alone, which purges the data dir;
//! - any free-mode item present otherwise (a `local_items` row, or a tree in
//!   `disabled/` or `asides/`), whatever the presence: the free-mode restore
//!   runs first and, only if every item came back, the full uninstall runs
//!   after it;
//! - nothing of free mode's: the full uninstall, exactly as before.
//!
//! The free-mode restore deletes only what it used: a backup goes only when a
//! row this run restored named that exact backup. Full-runner data (journal
//! entries free mode did not write, their backups, `merges/`, full-runner
//! tables) is never touched by it.

use super::{confirm, dirs_home, purge_data_dir_keeping, RESTORE_DATA};
use anyhow::Result;
use camino::Utf8PathBuf;
use rusqlite::{Connection, OpenFlags};
use scenery_core::fs_retry;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{JournalEntry, RestoreJournal},
    state::AppState,
};
use scenery_daemon::managed_paths::local::{
    backups_named_by, drop_used_backup, forget_paid_copy, is_local_entry, orphaned_handovers,
    restore_all, LocalOutcome, RestoreReport,
};
use scenery_daemon::market::store::market_dir;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What free mode keeps when a restore failed: the backups and journal, the
/// records a re-run acts from, and the trees that may hold the only copy of
/// the user's content (turned-off skills, aside copies).
pub(super) const FREE_MODE_RESTORE_DATA: [&str; 8] = [
    "restore-backups",
    "restore-journal.json",
    "restore-journal.json.lock",
    "state.db",
    "state.db-wal",
    "state.db-shm",
    "disabled",
    "asides",
];

/// Never deleted by the free-mode route.
const MERGES: &str = "merges";

/// Tables only the full runner writes. Any row in one of them means the
/// data dir is not free mode's alone.
const FULL_RUNNER_TABLES: [&str; 12] = [
    "installed_skills",
    "mcp_installations",
    "tracked_skills",
    "tracked_neutralizations",
    "skill_local_state",
    "skill_local_names",
    "skill_link_copies",
    "adopt_pending_takeovers",
    "own_uninstall_outbox",
    "device_uninstall_outbox",
    "install_generations",
    "auto_manage_attempts",
];

/// How `scenery uninstall` proceeds (see the module docs).
pub(super) enum Route {
    /// Free mode only: restore and purge, nothing else.
    FreeOnly(Utf8PathBuf, PathBuf),
    /// Restore the free-mode items first, then the full uninstall.
    FreeFirst(Utf8PathBuf, PathBuf),
    /// The full uninstall alone.
    Full,
}

/// Decide the route. Read-only.
pub(super) fn route(system_plist: &Path) -> Route {
    let (Some(home), Ok(root)) = (dirs_home(), AppState::resolve_root_dir()) else {
        return Route::Full;
    };
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let presence = crate::install::presence::detect_in(
        root.as_std_path(),
        &home,
        system_plist,
        xdg.as_deref(),
    );
    if presence == crate::install::RunnerPresence::FreeMode
        && only_free_mode_data(root.as_std_path())
    {
        Route::FreeOnly(root, home)
    } else if has_free_items(root.as_std_path()) {
        Route::FreeFirst(root, home)
    } else {
        Route::Full
    }
}

/// Does the data dir at `root` hold any free-mode item: a `local_items` row
/// or a tree under `disabled/` or `asides/`? Read-only.
pub(crate) fn has_free_items(root: &Path) -> bool {
    let rows = Connection::open_with_flags(
        root.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
    .and_then(|c| {
        c.query_row("SELECT EXISTS(SELECT 1 FROM local_items)", [], |r| {
            r.get::<_, i64>(0)
        })
        .ok()
    })
    .is_some_and(|n| n != 0);
    rows || !is_empty_or_missing(&market_dir(root))
        || !is_empty_or_missing(&root.join("disabled"))
        || !is_empty_or_missing(&root.join("asides"))
}

/// Delete the linked repositories and their downloaded copies
/// (`<root>/market`). `Ok(true)` when something was there.
///
/// Takes `market.lock` first (restore holds no other lock here, so the order
/// with `market add`, which holds this one and then the commands lock, cannot
/// deadlock): a `market add` or `refresh` in flight makes this fail with
/// `WouldBlock` instead of being deleted under, and one that starts later
/// just finds nothing linked.
pub(crate) fn forget_market(root: &Path) -> std::io::Result<bool> {
    let dir = market_dir(root);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_dir() => {
            let _held = match scenery_daemon::market::store::try_lock(root) {
                Ok(Some(l)) => l,
                Ok(None) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "a repository command is running right now; try again in a moment",
                    ))
                }
                Err(e) => return Err(std::io::Error::other(format!("{e:#}"))),
            };
            fs_retry::remove_dir_all(&dir)?;
            Ok(true)
        }
        Ok(_) => {
            // A link is removed as a link (on Windows a junction or folder
            // symlink is not a file to `remove_file`), never followed.
            if scenery_core::links::is_link(&dir) {
                scenery_core::links::remove_link(&dir)?;
            } else {
                std::fs::remove_file(&dir)?;
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Does the data dir at `root` hold only what free mode creates? No row in a
/// full-runner table, no marker row of another origin, every restore-journal
/// entry written by free mode, every backup tree named by a journal entry,
/// nothing in `merges/` or `skills/`. Anything unreadable is `false`.
/// Read-only.
pub(crate) fn only_free_mode_data(root: &Path) -> bool {
    let Ok(conn) = Connection::open_with_flags(
        root.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    if !db_is_free_modes(&conn) || local_state::list(&conn).is_err() {
        return false;
    }
    let Some(entries) = journal_entries(root) else {
        return false;
    };
    entries.iter().all(is_local_entry)
        && backups_named(root, &entries)
        && is_empty_or_missing(&root.join(MERGES))
        && is_empty_or_missing(&root.join("skills"))
}

/// No row in a full-runner table and no marker row of another origin.
fn db_is_free_modes(conn: &Connection) -> bool {
    let has_rows = |sql: &str| -> bool {
        conn.query_row(sql, [], |r| r.get::<_, i64>(0))
            .map(|n| n != 0)
            .unwrap_or(true)
    };
    !FULL_RUNNER_TABLES
        .iter()
        .any(|t| has_rows(&format!("SELECT EXISTS(SELECT 1 FROM {t})")))
        && !has_rows(
            "SELECT EXISTS(SELECT 1 FROM managed_path_markers \
             WHERE origin IS NULL OR origin != 'local_managed')",
        )
}

fn journal_entries(root: &Path) -> Option<Vec<JournalEntry>> {
    let r = Utf8PathBuf::from_path_buf(root.to_path_buf()).ok()?;
    RestoreJournal::new(r).read_all().ok()
}

/// Every folder directly under `restore-backups/` holds the backup of at
/// least one of `entries`. Read-only.
fn backups_named(root: &Path, entries: &[JournalEntry]) -> bool {
    let Ok(rd) = std::fs::read_dir(root.join("restore-backups")) else {
        return !root.join("restore-backups").exists();
    };
    rd.flatten().all(|d| {
        let p = d.path();
        entries
            .iter()
            .filter_map(|e| e.backup_path.as_deref())
            .any(|b| Path::new(b).starts_with(&p))
    })
}

fn is_empty_or_missing(p: &Path) -> bool {
    std::fs::read_dir(p)
        .map(|mut rd| rd.next().is_none())
        .unwrap_or(!p.exists())
}

/// `scenery uninstall` on the free-mode route. Exits non-zero if anything
/// was not restored.
pub(super) fn run_free_mode(
    opts: &super::UninstallOpts,
    root: Utf8PathBuf,
    home: &Path,
) -> Result<()> {
    println!("Scenery runs in free mode here: uninstall puts back your original setup.");
    if opts.dry_run {
        print_plan(root.as_std_path());
        println!("\n(dry run — no changes made)");
        return Ok(());
    }
    if !opts.yes && !confirm("Restore your original setup and remove Scenery's data?")? {
        println!("Aborted. Nothing changed.");
        return Ok(());
    }
    let state = AppState::bootstrap_in(root)?;
    let done = restore_free_mode(&state, home, true);
    print_items(&done);
    print_outcome(&done);
    if done.failed {
        anyhow::bail!("some items could not be restored; Scenery's data was kept so you can retry");
    }
    Ok(())
}

/// The first step of `scenery uninstall` when free-mode items sit beside
/// other data ([`Route::FreeFirst`]): restore them, delete only the backups
/// that restore used, and leave the rest of the data dir to the full
/// uninstall. `Err` (nothing else may run) if any item was not restored.
///
/// Runs after the daemons were stopped, so no daemon can re-manage or hand
/// over a skill mid-restore. Each skill handed over to sync drops its paid
/// side's copy as part of its own restore (see `local::restore`); any
/// hand-over a cut-short earlier run left without its record is forgotten
/// here too, whether or not this run restored everything. `Ok` carries the
/// warnings for the report.
pub(super) fn restore_before_full(root: Utf8PathBuf, home: &Path) -> Result<Vec<String>> {
    #[cfg(test)]
    super::test_steps::push("free_restore");
    println!("Putting back what Scenery's free mode changed first.");
    let state = AppState::bootstrap_in(root)?;
    let done = restore_free_mode(&state, home, false);
    print_items(&done);
    let mut warnings = Vec::new();
    for slug in orphaned_handovers(&state) {
        if let Err(e) = forget_paid_copy(&state, &slug) {
            warnings.push(mask_home(
                home,
                &format!("could not forget Scenery's synced copy of '{slug}': {e:#}"),
            ));
        }
    }
    if done.failed {
        if let Some(e) = &done.purge_error {
            println!("  Could not remove Scenery's data: {e}");
        }
        for w in &warnings {
            println!("  {w}");
        }
        anyhow::bail!(
            "Scenery's background service was stopped, but some free-mode items could not be \
             restored, so the uninstall stopped here and nothing else was changed; Scenery's \
             data, with your backups, is kept. Run `scenery uninstall` again to finish"
        );
    }
    Ok(warnings)
}

/// What [`restore_free_mode`] did.
pub(crate) struct FreeModeRestore {
    pub report: RestoreReport,
    /// Any item failed: the data needed to retry was kept.
    pub failed: bool,
    /// `~`-masked data dir, when part of it was kept.
    pub kept_at: Option<String>,
    /// The purge itself failed.
    pub purge_error: Option<String>,
}

/// Restore every free-mode item (`restore_all`, which first finishes or
/// undoes anything interrupted), then delete what it used.
///
/// - Any item failed: nothing is deleted, except that on a data dir holding
///   only free mode's data (`purge_all`) everything but the records, the
///   backups and the trees that may hold the user's content goes.
/// - Every item restored: each backup named by a row this run restored is
///   deleted with its journal entries. When `purge_all` and the data dir
///   holds only free mode's data, the rest of the data dir goes too (all of
///   it once every journal entry and backup was used; otherwise the backups
///   and the journal it did not use are kept). Without `purge_all`, or with
///   data free mode did not make, nothing else is touched.
///
/// `merges/` is never deleted. `purge_all` is false when the full uninstall
/// runs next.
pub(crate) fn restore_free_mode(state: &AppState, home: &Path, purge_all: bool) -> FreeModeRestore {
    let root = state.root_dir.as_std_path();
    let free_only = purge_all && only_free_mode_data(root);
    let rows_before = list_rows(state);

    let report = restore_all(state, home);
    let after_ids: Option<HashSet<String>> =
        list_rows(state).map(|v| v.into_iter().map(|r| r.id).collect());
    let failed = report
        .results
        .iter()
        .any(|r| r.result == LocalOutcome::Failed);
    let mut purge_error: Option<String> = None;
    let mut note_err = |e: anyhow::Error| {
        purge_error.get_or_insert_with(|| mask_home(home, &format!("{e:#}")));
    };

    if failed {
        if free_only {
            let mut keep = FREE_MODE_RESTORE_DATA.to_vec();
            if root.join(MERGES).exists() {
                keep.push(MERGES);
            }
            // A plugin copy of the user's that could not be set aside lives in
            // the linked-repositories folder: it stays with it.
            // The same when a plugin row is left (or the rows cannot be
            // read): its parked copies and Scenery's copy of the plugin are
            // all the user has of an edit made while it was turned off.
            let plugin_left = list_rows(state)
                .map(|v| v.iter().any(|r| r.kind == "market_plugin"))
                .unwrap_or(true);
            if has_kept_plugin_copy(root) || plugin_left {
                keep.push("market");
            }
            if let Err(e) = purge_data_dir_keeping(root, &keep) {
                note_err(e);
            }
        }
        return FreeModeRestore {
            report,
            failed: true,
            kept_at: Some(mask_home(home, &root.display().to_string())),
            purge_error,
        };
    }

    // Every item is back: the linked repositories and snapshots go too.
    if let Err(e) = forget_market(root) {
        note_err(e.into());
    }

    // The exact backups the rows this run restored named.
    let after: HashSet<String> = after_ids.unwrap_or_default();
    let used: HashSet<String> = rows_before
        .unwrap_or_default()
        .iter()
        .filter(|r| !after.contains(&r.id))
        .filter_map(backups_named_by)
        .flatten()
        .collect();
    let entries = journal_entries(root);
    let all_used = entries.as_ref().is_some_and(|es| {
        es.iter()
            .all(|e| e.backup_path.as_ref().is_some_and(|b| used.contains(b)))
            && backups_named(root, es)
    }) && after.is_empty();

    if free_only && all_used {
        let keep: Vec<&str> = if root.join(MERGES).exists() {
            vec![MERGES]
        } else {
            Vec::new()
        };
        if let Err(e) = purge_data_dir_keeping(root, &keep) {
            note_err(e);
        }
        // Kept: `merges/`, or whatever a failed purge left behind.
        return FreeModeRestore {
            report,
            failed: purge_error.is_some(),
            kept_at: root
                .exists()
                .then(|| mask_home(home, &root.display().to_string())),
            purge_error,
        };
    }

    let mut used: Vec<&String> = used.iter().collect();
    used.sort();
    for b in used {
        let p = Path::new(b);
        if std::fs::symlink_metadata(p).is_ok() {
            if let Err(e) = drop_used_backup(state, p) {
                note_err(e);
            }
        }
    }
    for d in ["disabled", "asides", "restore-staging"] {
        let _ = std::fs::remove_dir(root.join(d)); // only if empty
    }
    if purge_all && !free_only && db_is_empty_free_mode(state) {
        // Free mode's own (now empty) state; the full runner's data stays.
        for f in ["state.db", "state.db-wal", "state.db-shm"] {
            match std::fs::remove_file(root.join(f)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => note_err(e.into()),
            }
        }
    }
    if free_only {
        let mut keep = RESTORE_DATA.to_vec();
        if root.join(MERGES).exists() {
            keep.push(MERGES);
        }
        if let Err(e) = purge_data_dir_keeping(root, &keep) {
            note_err(e);
        }
    }
    FreeModeRestore {
        report,
        failed: purge_error.is_some(),
        kept_at: root
            .exists()
            .then(|| mask_home(home, &root.display().to_string())),
        purge_error,
    }
}

/// Does `<root>/market/plugin-tmp` hold a folder marked as the user's changes
/// (`.scenery-keep`)? Read-only.
fn has_kept_plugin_copy(root: &Path) -> bool {
    std::fs::read_dir(market_dir(root).join("plugin-tmp"))
        .map(|rd| {
            rd.flatten()
                .any(|e| e.path().join(".scenery-keep").exists())
        })
        .unwrap_or(false)
}

/// `state.db` holds nothing at all of the full runner's and no free-mode
/// row or marker row is left. Read-only.
fn db_is_empty_free_mode(state: &AppState) -> bool {
    let Ok(conn) = Connection::open_with_flags(
        state.db_path.as_std_path(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let empty = |t: &str| {
        conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {t})"), [], |r| {
            r.get::<_, i64>(0)
        })
        .is_ok_and(|n| n == 0)
    };
    db_is_free_modes(&conn) && empty("local_items") && empty("managed_path_markers")
}

fn list_rows(state: &AppState) -> Option<Vec<LocalItem>> {
    let conn = Connection::open(state.db_path.as_std_path()).ok()?;
    local_state::list(&conn).ok()
}

pub(crate) fn mask_home(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        text.to_string()
    } else {
        text.replace(&h, "~")
    }
}

/// The free-mode items a restore would act on. Read-only.
pub(super) fn print_plan(root: &Path) {
    let rows = Connection::open_with_flags(
        root.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
    .and_then(|c| local_state::list(&c).ok())
    .unwrap_or_default();
    println!("Would restore {} free-mode item(s):", rows.len());
    for r in rows {
        println!("  • {} ({})", r.id, r.state);
    }
}

fn print_items(done: &FreeModeRestore) {
    if done.report.results.is_empty() {
        println!("Nothing to restore.");
    }
    for r in &done.report.results {
        let tag = match r.result {
            LocalOutcome::Restored => "restored",
            LocalOutcome::Failed => "FAILED",
            _ => "done",
        };
        println!("  {tag:<9} {}  {}", r.id, r.message);
    }
    for p in &done.report.set_aside {
        println!("  Kept Scenery's copy at {p} (the original path holds something else).");
    }
}

fn print_outcome(done: &FreeModeRestore) {
    if let Some(e) = &done.purge_error {
        println!("  Could not remove Scenery's data: {e}");
    }
    match (&done.kept_at, done.failed) {
        (Some(at), true) => println!(
            "Some items were not restored. Scenery's data, with your backups, is kept at {at}; run `scenery uninstall` again to retry."
        ),
        (Some(at), false) => println!("Done. Backups Scenery did not use here are kept at {at}."),
        (None, _) => println!("Done. Scenery's data was removed."),
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "uninstall_free_tests.rs"]
mod tests;
