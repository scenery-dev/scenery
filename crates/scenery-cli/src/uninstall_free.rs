//! `scenery uninstall` in free mode: put back the original setup, then purge
//! the data dir. Stops no daemon, signs nothing out, leaves the keychain and
//! the AI-client configs alone.
//!
//! The free-mode route is taken only when the machine is in free mode (a
//! `state.db`, no agent, no session) AND the data dir holds nothing free mode
//! did not create ([`only_free_mode_data`]). A data dir left by a full runner
//! (for example after a full uninstall that partly failed and kept its
//! backups) always goes through the full uninstall, exactly as before.

use super::{confirm, dirs_home, purge_data_dir_keeping, RESTORE_DATA};
use anyhow::Result;
use camino::Utf8PathBuf;
use rusqlite::{Connection, OpenFlags};
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{JournalEntry, JournalSource, RestoreJournal},
    state::AppState,
};
use scenery_daemon::managed_paths::local::{restore_all, LocalOutcome, RestoreReport};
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
const FULL_RUNNER_TABLES: [&str; 10] = [
    "installed_skills",
    "mcp_installations",
    "tracked_skills",
    "tracked_neutralizations",
    "skill_local_state",
    "skill_local_names",
    "skill_link_copies",
    "adopt_pending_takeovers",
    "own_uninstall_outbox",
    "auto_manage_attempts",
];

/// The data dir and home when `scenery uninstall` takes the free-mode route
/// (see the module docs); `None` means the full uninstall runs. Read-only.
pub(super) fn route(system_plist: &Path) -> Option<(Utf8PathBuf, PathBuf)> {
    let home = dirs_home()?;
    let root = AppState::resolve_root_dir().ok()?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let presence = crate::install::presence::detect_in(
        root.as_std_path(),
        &home,
        system_plist,
        xdg.as_deref(),
    );
    (presence == crate::install::RunnerPresence::FreeMode
        && only_free_mode_data(root.as_std_path()))
    .then_some((root, home))
}

/// Does the data dir at `root` hold only what free mode creates? No row in a
/// full-runner table, no marker row of another origin, every restore-journal
/// entry owned by a `local_items` row, every backup tree named by a journal
/// entry, nothing in `merges/` or `skills/`. Anything unreadable is `false`.
/// Read-only.
pub(crate) fn only_free_mode_data(root: &Path) -> bool {
    let Ok(conn) = Connection::open_with_flags(
        root.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let has_rows = |sql: &str| -> bool {
        conn.query_row(sql, [], |r| r.get::<_, i64>(0))
            .map(|n| n != 0)
            .unwrap_or(true)
    };
    if FULL_RUNNER_TABLES
        .iter()
        .any(|t| has_rows(&format!("SELECT EXISTS(SELECT 1 FROM {t})")))
    {
        return false;
    }
    if has_rows(
        "SELECT EXISTS(SELECT 1 FROM managed_path_markers \
         WHERE origin IS NULL OR origin != 'local_managed')",
    ) {
        return false;
    }
    let Ok(rows) = local_state::list(&conn) else {
        return false;
    };
    let Some(entries) = journal_entries(root) else {
        return false;
    };
    entries.iter().all(|e| owner(e, &rows, root).is_some())
        && backups_named(root, &entries)
        && is_empty_or_missing(&root.join(MERGES))
        && is_empty_or_missing(&root.join("skills"))
}

fn journal_entries(root: &Path) -> Option<Vec<JournalEntry>> {
    let r = Utf8PathBuf::from_path_buf(root.to_path_buf()).ok()?;
    RestoreJournal::new(r).read_all().ok()
}

/// The `local_items` row a free-mode journal entry belongs to: an `Adopted`
/// backup of one of the row's original paths, its shared folder or its
/// turned-off copy. Pure.
fn owner<'a>(e: &JournalEntry, rows: &'a [LocalItem], root: &Path) -> Option<&'a str> {
    if e.source != JournalSource::Adopted {
        return None;
    }
    let slug = e.slug.as_deref()?;
    rows.iter()
        .find(|r| {
            r.kind == "skill"
                && r.slug == slug
                && (r.original_paths.contains(&e.target_path)
                    || r.canonical_path.as_deref() == Some(e.target_path.as_str())
                    || root.join("disabled").join(slug).to_string_lossy() == e.target_path)
        })
        .map(|r| r.id.as_str())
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
    let done = restore_free_mode(&state, home);
    print_result(&done);
    if done.failed {
        anyhow::bail!("some items could not be restored; Scenery's data was kept so you can retry");
    }
    Ok(())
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
/// undoes anything interrupted), then purge the data dir.
///
/// - Every item restored and every journal entry and backup tree consumed by
///   this run (owned by a row this run restored): all of it goes, except
///   `merges/`, which this route never deletes.
/// - Any item failed: the backups, the journal, the records and the trees
///   that may hold the only copy of the user's content are kept.
/// - Otherwise (a journal entry or backup tree this run did not consume):
///   the backups and the journal are kept.
pub(crate) fn restore_free_mode(state: &AppState, home: &Path) -> FreeModeRestore {
    let root = state.root_dir.as_std_path();
    let rows_before = list_rows(state);
    let entries = journal_entries(root);

    let report = restore_all(state, home);
    let failed = report
        .results
        .iter()
        .any(|r| r.result == LocalOutcome::Failed);
    let rows_after: Option<Vec<String>> =
        list_rows(state).map(|v| v.into_iter().map(|r| r.id).collect());
    let consumed = match (&rows_before, &entries, &rows_after) {
        (Some(before), Some(entries), Some(after)) => {
            entries
                .iter()
                .all(|e| owner(e, before, root).is_some_and(|id| !after.iter().any(|a| a == id)))
                && backups_named(root, entries)
        }
        _ => false,
    };

    let mut keep: Vec<&str> = if failed {
        FREE_MODE_RESTORE_DATA.to_vec()
    } else if !consumed {
        RESTORE_DATA.to_vec()
    } else {
        Vec::new()
    };
    if root.join(MERGES).exists() {
        keep.push(MERGES);
    }
    let purge_error = purge_data_dir_keeping(root, &keep)
        .err()
        .map(|e| mask_home(home, &format!("{e:#}")));
    FreeModeRestore {
        report,
        failed: failed || purge_error.is_some(),
        kept_at: (!keep.is_empty()).then(|| mask_home(home, &root.display().to_string())),
        purge_error,
    }
}

fn list_rows(state: &AppState) -> Option<Vec<LocalItem>> {
    let conn = Connection::open(state.db_path.as_std_path()).ok()?;
    local_state::list(&conn).ok()
}

fn mask_home(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        text.to_string()
    } else {
        text.replace(&h, "~")
    }
}

fn print_plan(root: &Path) {
    let rows = Connection::open_with_flags(
        root.join("state.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
    .and_then(|c| local_state::list(&c).ok())
    .unwrap_or_default();
    println!("Would restore {} item(s):", rows.len());
    for r in rows {
        println!("  • {} ({})", r.id, r.state);
    }
}

fn print_result(done: &FreeModeRestore) {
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

#[cfg(test)]
#[path = "uninstall_free_tests.rs"]
mod tests;
