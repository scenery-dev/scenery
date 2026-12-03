//! Tests for `scenery uninstall` in free mode. Every test runs with `HOME`
//! pointed at a throwaway folder and the pkg plist path pointed at a path of
//! its own, so nothing depends on (or touches) this machine's real setup.
#![allow(clippy::unwrap_used)]

use super::super::tests::{temp_dir, HOME_MUTEX};
use super::super::{purge_data_dir_keeping, run_with_system_plist, UninstallOpts};
use super::*;
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_daemon::managed_paths::local::{manage_skill, SkillSource};
use std::fs;

/// Restores `HOME` when dropped (also on a panic).
struct HomeGuard(Option<std::ffi::OsString>);

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

/// A fake HOME with a bootstrapped `state.db` (no session, no agent).
fn fake_home(label: &str) -> (PathBuf, AppState, HomeGuard) {
    let guard = HomeGuard(std::env::var_os("HOME"));
    let home = temp_dir(label);
    std::env::set_var("HOME", &home);
    let state = AppState::bootstrap().unwrap();
    assert!(state.root_dir.as_std_path().starts_with(&home));
    (home, state, guard)
}

/// Manage `~/.claude/skills/b` in free mode, then edit the shared copy.
fn manage_b(home: &Path, state: &AppState) {
    let claude = home.join(".claude/skills/b");
    fs::create_dir_all(&claude).unwrap();
    fs::write(claude.join("SKILL.md"), "bee").unwrap();
    let r = manage_skill(
        state,
        home,
        "b",
        &[SkillSource {
            id: "skill:claude-code:b".into(),
            path: claude,
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    fs::write(home.join(".agents/skills/b/notes.md"), "edited").unwrap();
}

/// A full-runner style adopted backup of `target` (which is left missing),
/// with its journal entry. Returns the backup folder.
fn foreign_backup(state: &AppState, slug: &str, target: &Path, body: &str) -> PathBuf {
    let journal = RestoreJournal::for_state(state);
    let dest = journal.new_backup_dest("adopted", slug);
    fs::create_dir_all(dest.as_std_path()).unwrap();
    fs::write(dest.as_std_path().join("SKILL.md"), body).unwrap();
    journal
        .append(
            JournalEntry::new(
                JournalOp::FileDelete,
                JournalSource::Adopted,
                target.to_string_lossy().to_string(),
            )
            .with_slug(slug)
            .with_backup_path(dest.to_string()),
        )
        .unwrap();
    dest.into_std_path_buf()
}

/// A pkg plist path that does not exist (the machine has no system agent).
fn no_system_plist(home: &Path) -> PathBuf {
    home.join("no-such-system-plist")
}

async fn uninstall(home: &Path, local_only: bool) -> Result<()> {
    fs::create_dir_all(home.join("report")).unwrap();
    run_with_system_plist(
        UninstallOpts {
            yes: true,
            local_only,
            report_dir: Some(home.join("report")),
            registry_url: "https://app.scenery.invalid".into(),
            ..Default::default()
        },
        &no_system_plist(home),
    )
    .await
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn uninstall_in_free_mode_restores_and_purges() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-restore");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    let config_path = home.join(".claude.json");
    let config = r#"{"mcpServers":{"scenery":{"command":"scenery"}}}"#;
    fs::write(&config_path, config).unwrap();
    assert!(matches!(
        route(&no_system_plist(&home)),
        Route::FreeOnly(..)
    ));

    let result = uninstall(&home, false).await;

    let skill = home.join(".claude/skills/b");
    let is_dir = fs::symlink_metadata(&skill).is_ok_and(|m| m.file_type().is_dir());
    let notes = fs::read_to_string(skill.join("notes.md")).ok();
    let sidecar = skill.join(".scenery-managed.json").exists();
    let shared = fs::symlink_metadata(home.join(".agents/skills/b")).is_ok();
    let root_left = root.exists();
    let config_after = fs::read_to_string(&config_path).unwrap();
    let _ = fs::remove_dir_all(&home);

    result.expect("free-mode uninstall should succeed");
    assert!(is_dir, "the skill is a real folder again");
    assert_eq!(notes.as_deref(), Some("edited"));
    assert!(!sidecar);
    assert!(!shared);
    assert!(!root_left, "the data dir is purged, backups included");
    assert_eq!(config_after, config, "client configs are not touched");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn failed_restore_keeps_backups() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-failed");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    // An unusable record: restore must fail and keep everything needed.
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    let mut item = local_state::get(&conn, "skill:shared:b").unwrap().unwrap();
    item.original_paths = vec![home.join("code/b").to_string_lossy().to_string()];
    local_state::upsert(&conn, &item).unwrap();
    drop(conn);
    // The unusable path is not a free-mode original, so the journal entry
    // for `~/.claude/skills/b` no longer belongs to the row: the data dir is
    // no longer free mode's alone and the full path would run. Call the
    // free-mode restore directly to check what it keeps.
    let done = restore_free_mode(&state, &home, true);

    let backups = fs::read_dir(root.join("restore-backups"))
        .map(|rd| rd.count())
        .unwrap_or(0);
    let db_kept = root.join("state.db").exists();
    let journal_kept = root.join("restore-journal.json").exists();
    let shared_kept = home.join(".agents/skills/b/notes.md").exists();
    let _ = fs::remove_dir_all(&home);

    assert!(done.failed, "a failed restore is reported");
    assert!(done.kept_at.is_some());
    assert!(backups > 0, "restore backups are kept");
    assert!(db_kept, "the records are kept so a re-run can finish");
    assert!(journal_kept);
    assert!(shared_kept, "the skill is left as it is");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_failed_free_mode_uninstall_exits_non_zero_and_keeps_everything() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-failed-run");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    // A turned-off copy with no row: restore fails and keeps the data dir.
    fs::create_dir_all(root.join("disabled/z")).unwrap();
    fs::write(root.join("disabled/z/SKILL.md"), "only copy").unwrap();
    assert!(matches!(
        route(&no_system_plist(&home)),
        Route::FreeOnly(..)
    ));

    let result = uninstall(&home, false).await;

    let stray = fs::read(root.join("disabled/z/SKILL.md")).ok();
    let db_kept = root.join("state.db").exists();
    let backups_kept = root.join("restore-backups").exists();
    let _ = fs::remove_dir_all(&home);

    assert!(result.is_err(), "a failed restore exits non-zero");
    assert_eq!(stray.as_deref(), Some(&b"only copy"[..]));
    assert!(db_kept);
    assert!(backups_kept);
}

/// C1: a second `scenery uninstall` after a full uninstall that partly
/// failed (agent gone, tokens gone, backups kept) must take the full path,
/// which restores from the kept backups, never purge them unused.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_partly_failed_full_uninstall_is_retried_on_the_full_path() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-after-full");
    let root = state.root_dir.as_std_path().to_path_buf();
    let target = home.join(".claude/skills/x");
    let backup = foreign_backup(&state, "x", &target, "the user's x");
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin) \
         VALUES (?1, 'skill', 'x', 'deadbeef', '2026-11-01T00:00:00Z', 'auto_managed')",
        [target.to_string_lossy().to_string()],
    )
    .unwrap();
    drop(conn);
    assert!(
        local_state::list(&Connection::open(state.db_path.as_std_path()).unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(!only_free_mode_data(&root));
    assert!(matches!(route(&no_system_plist(&home)), Route::Full));

    let result = uninstall(&home, true).await;

    let restored = fs::read_to_string(target.join("SKILL.md")).ok();
    let root_left = root.exists();
    let backup_left = backup.exists();
    let _ = fs::remove_dir_all(&home);

    result.expect("the full path restores the kept backup");
    assert_eq!(
        restored.as_deref(),
        Some("the user's x"),
        "the full path restored from the kept backup"
    );
    assert!(root_left, "the data dir is not free-mode purged");
    assert!(backup_left, "no --purge: the backup stays");
}

/// The plugin `demo@acme`, turned on, in a fixture HOME.
fn plugin_setup(home: &Path) {
    let claude = home.join(".claude");
    fs::create_dir_all(claude.join("plugins")).unwrap();
    fs::write(
        claude.join("plugins/installed_plugins.json"),
        r#"{"version":2,"plugins":{"demo@acme":[{"scope":"user"}]}}"#,
    )
    .unwrap();
    fs::write(
        claude.join("settings.json"),
        "{\n  \"enabledPlugins\": {\n    \"demo@acme\": true\n  }\n}\n",
    )
    .unwrap();
}

/// Every `notes.md` under `home` holding `text`, outside Scenery's data dir.
fn copies_of(home: &Path, root: &Path, text: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, root: &Path, text: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.starts_with(root) {
                continue;
            }
            let m = fs::symlink_metadata(&p).unwrap();
            if m.is_dir() {
                walk(&p, root, text, out);
            } else if m.is_file() && fs::read_to_string(&p).is_ok_and(|t| t == text) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(home, root, text, &mut out);
    out
}

/// Final review C2 (c): free-mode items plus full-runner leftovers. The
/// free-mode restore runs first (managed + edited, turned off, plugin off),
/// then the full path; the user's edited content exists exactly once, at its
/// original path, and the full path never deletes it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn mixed_uninstall_restores_free_items_first_then_runs_the_full_path() {
    use scenery_daemon::managed_paths::local::{disable_skill, set_plugin_enabled};
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-first");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();

    let d = home.join(".claude/skills/d");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("SKILL.md"), "dee").unwrap();
    let r = manage_skill(
        &state,
        &home,
        "d",
        &[SkillSource {
            id: "skill:claude-code:d".into(),
            path: d.clone(),
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    let r = disable_skill(&state, &home, "skill:shared:d");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    plugin_setup(&home);
    let r = set_plugin_enabled(&state, &home, "plugin:claude-code:demo@acme", false);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);

    // Full-runner leftovers: a kept backup with its journal entry, and a
    // full-runner table row.
    let y = home.join(".claude/skills/y");
    let foreign = foreign_backup(&state, "y", &y, "the user's y");
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO tracked_skills (path, slug, reason) VALUES ('/nowhere/t', 't', 'dev')",
        [],
    )
    .unwrap();
    drop(conn);
    assert!(matches!(
        route(&no_system_plist(&home)),
        Route::FreeFirst(..)
    ));

    let result = uninstall(&home, true).await;

    let b = home.join(".claude/skills/b");
    let b_real = fs::symlink_metadata(&b).is_ok_and(|m| m.file_type().is_dir());
    let edited = copies_of(&home, &root, "edited");
    let sidecar = b.join(".scenery-managed.json").exists();
    let shared_b = fs::symlink_metadata(home.join(".agents/skills/b")).is_ok();
    let d_body = fs::read_to_string(d.join("SKILL.md")).ok();
    let d_real = fs::symlink_metadata(&d).is_ok_and(|m| m.file_type().is_dir());
    let disabled_left = root.join("disabled/d").exists();
    let settings = fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    let y_body = fs::read_to_string(y.join("SKILL.md")).ok();
    let foreign_left = foreign.exists();
    let _ = fs::remove_dir_all(&home);

    result.expect("the uninstall succeeds");
    assert!(b_real, "b is a real folder at its original path again");
    assert_eq!(
        edited,
        vec![b.join("notes.md")],
        "edited content exactly once"
    );
    assert!(!sidecar);
    assert!(!shared_b);
    assert!(
        d_real && d_body.as_deref() == Some("dee"),
        "the turned-off skill is back"
    );
    assert!(!disabled_left);
    assert!(
        settings.contains("\"demo@acme\": true"),
        "the plugin is on again: {settings}"
    );
    assert_eq!(
        y_body.as_deref(),
        Some("the user's y"),
        "the full path ran and restored the full-runner backup"
    );
    assert!(foreign_left, "no --purge: the full-runner backup stays");
}

/// (c): a free-mode item that cannot be restored stops the uninstall before
/// the full path: nothing else is changed and everything is kept.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_failed_free_restore_stops_before_the_full_path() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-first-failed");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    fs::create_dir_all(root.join("disabled/z")).unwrap();
    fs::write(root.join("disabled/z/SKILL.md"), "only copy").unwrap();
    let y = home.join(".claude/skills/y");
    foreign_backup(&state, "y", &y, "the user's y");
    let config_path = home.join(".claude.json");
    let config = r#"{"mcpServers":{"scenery":{"command":"scenery"}}}"#;
    fs::write(&config_path, config).unwrap();
    assert!(matches!(
        route(&no_system_plist(&home)),
        Route::FreeFirst(..)
    ));

    let result = uninstall(&home, true).await;

    let stray = fs::read(root.join("disabled/z/SKILL.md")).ok();
    let y_restored = y.exists();
    let config_after = fs::read_to_string(&config_path).unwrap();
    let journal_left = root.join("restore-journal.json").exists();
    let _ = fs::remove_dir_all(&home);

    assert!(result.is_err(), "a failed free-mode restore exits non-zero");
    assert_eq!(stray.as_deref(), Some(&b"only copy"[..]));
    assert!(!y_restored, "the full path did not run");
    assert_eq!(config_after, config, "the full path did not run");
    assert!(journal_left);
}

#[test]
fn only_free_mode_data_rejects_full_runner_leftovers() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-leftovers");
    let root = state.root_dir.as_std_path().to_path_buf();
    assert!(
        only_free_mode_data(&root),
        "a fresh data dir is free mode's"
    );
    manage_b(&home, &state);
    assert!(only_free_mode_data(&root), "a managed skill is free mode's");

    fs::create_dir_all(root.join("merges/b")).unwrap();
    assert!(
        !only_free_mode_data(&root),
        "merges/ belongs to the full runner"
    );
    fs::remove_dir_all(root.join("merges")).unwrap();

    fs::create_dir_all(root.join("restore-backups/orphan")).unwrap();
    assert!(!only_free_mode_data(&root), "a backup no entry names");
    fs::remove_dir_all(root.join("restore-backups/orphan")).unwrap();

    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO tracked_skills (path, slug, reason) VALUES ('/x', 'x', 'dev')",
        [],
    )
    .unwrap();
    assert!(!only_free_mode_data(&root), "a tracked skill row");
    drop(conn);
    let _ = fs::remove_dir_all(&home);
}

/// Belt and braces: called directly with a journal entry no row owns, the
/// free-mode restore keeps the backups and the journal even when every item
/// was restored, and never deletes `merges/`.
#[test]
fn free_mode_purge_keeps_backups_it_did_not_consume_and_merges() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-unconsumed");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    let foreign = foreign_backup(&state, "y", &home.join(".claude/skills/y"), "y");
    fs::create_dir_all(root.join("merges/b")).unwrap();
    fs::write(root.join("merges/b/SKILL.md"), "merge").unwrap();

    let done = restore_free_mode(&state, &home, true);

    let foreign_left = foreign.exists();
    let journal_left = root.join("restore-journal.json").exists();
    let merges_left = root.join("merges/b/SKILL.md").exists();
    let db_left = root.join("state.db").exists();
    let notes = fs::read_to_string(home.join(".claude/skills/b/notes.md")).ok();
    let _ = fs::remove_dir_all(&home);

    assert!(!done.failed, "{:?}", done.report.results);
    assert_eq!(notes.as_deref(), Some("edited"));
    assert!(foreign_left, "a backup this run did not use is kept");
    assert!(journal_left);
    assert!(merges_left, "merges/ is never deleted on this route");
    assert!(!db_left, "the rest is purged");
}

#[test]
fn a_system_agent_with_free_rows_restores_them_first() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-system-agent");
    manage_b(&home, &state);
    let plist = home.join("system.plist");
    fs::write(&plist, "<plist/>").unwrap();
    let routed = route(&plist);
    let free = route(&no_system_plist(&home));
    let _ = fs::remove_dir_all(&home);
    // Free-mode rows are restored first in every presence state.
    assert!(matches!(routed, Route::FreeFirst(..)));
    assert!(matches!(free, Route::FreeOnly(..)));
}

#[test]
fn free_mode_purge_keeps_trees_holding_user_content() {
    let root = temp_dir("free-purge");
    for d in [
        "restore-backups/x",
        "disabled/a",
        "asides/t/a",
        "skills",
        "cache",
    ] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("state.db"), "db").unwrap();
    fs::write(root.join("restore-journal.json"), "[]").unwrap();
    purge_data_dir_keeping(&root, &FREE_MODE_RESTORE_DATA).unwrap();
    for k in [
        "restore-backups/x",
        "disabled/a",
        "asides/t/a",
        "state.db",
        "restore-journal.json",
    ] {
        assert!(root.join(k).exists(), "{k} kept");
    }
    assert!(!root.join("skills").exists());
    assert!(!root.join("cache").exists());
    purge_data_dir_keeping(&root, &[]).unwrap();
    assert!(!root.exists());
}
