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

/// Restores the home when dropped (also on a panic).
type HomeGuard = scenery_core::home::HomeOverride;

/// A fake HOME with a bootstrapped `state.db` (no session, no agent).
fn fake_home(label: &str) -> (PathBuf, AppState, HomeGuard) {
    let home = temp_dir(label);
    let guard = HomeGuard::set(&home);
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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    scenery_core::fs_retry::remove_dir_all(&root.join("merges")).unwrap();

    fs::create_dir_all(root.join("restore-backups/orphan")).unwrap();
    assert!(!only_free_mode_data(&root), "a backup no entry names");
    scenery_core::fs_retry::remove_dir_all(&root.join("restore-backups/orphan")).unwrap();

    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO tracked_skills (path, slug, reason) VALUES ('/x', 'x', 'dev')",
        [],
    )
    .unwrap();
    assert!(!only_free_mode_data(&root), "a tracked skill row");
    drop(conn);
    let _ = scenery_core::fs_retry::remove_dir_all(&home);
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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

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
    let _ = scenery_core::fs_retry::remove_dir_all(&home);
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

// ── Task 4: the order of the steps, and handed-over skills ───────────────────

use super::super::test_steps;

/// Clears the stop-failure switch when dropped (also on a panic).
struct StopFailsGuard;

impl Drop for StopFailsGuard {
    fn drop(&mut self) {
        test_steps::set_stop_fails(false);
    }
}

/// (relative path -> kind, mode, bytes or link target, mtime) under `root`.
fn tree_snapshot(root: &Path) -> std::collections::BTreeMap<String, String> {
    use std::os::unix::fs::MetadataExt;
    fn walk(base: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            let what = if m.file_type().is_symlink() {
                format!("link {:?}", fs::read_link(&p).unwrap())
            } else if m.is_dir() {
                walk(base, &p, out);
                "dir".to_string()
            } else {
                format!("file {:?} {}", fs::read(&p).unwrap(), m.mtime_nsec())
            };
            out.insert(rel, format!("{what} {:o}", m.mode()));
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// `b` managed in free mode plus a full-runner row: the FreeFirst route.
fn free_first_fixture(label: &str) -> (PathBuf, AppState, HomeGuard) {
    let (home, state, guard) = fake_home(label);
    manage_b(&home, &state);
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
    (home, state, guard)
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn free_restore_runs_after_daemons_stop() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, _state, _home_guard) = free_first_fixture("order");
    test_steps::take();

    let result = uninstall(&home, true).await;
    let steps = test_steps::take();
    let b_real = fs::symlink_metadata(home.join(".claude/skills/b")).is_ok_and(|m| m.is_dir());
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    result.expect("the uninstall succeeds");
    assert_eq!(steps, vec!["stop_daemons", "free_restore"]);
    assert!(b_real);
}

/// A daemon that cannot be stopped: nothing is restored and nothing is
/// deleted, and the error says so.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_daemon_that_cannot_be_stopped_stops_the_uninstall_before_any_restore() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = free_first_fixture("stop-fails");
    let root = state.root_dir.as_std_path().to_path_buf();
    let config_path = home.join(".claude.json");
    let config = r#"{"mcpServers":{"scenery":{"command":"scenery"}}}"#;
    fs::write(&config_path, config).unwrap();
    let before = tree_snapshot(&home);
    test_steps::take();
    test_steps::set_stop_fails(true);
    let _reset = StopFailsGuard;

    let result = uninstall(&home, true).await;
    let steps = test_steps::take();
    let mut after = tree_snapshot(&home);
    // The plan's report folder is the only thing written before the stop.
    after.retain(|k, _| !k.starts_with("report"));
    let mut before = before;
    before.retain(|k, _| !k.starts_with("report"));
    let rows_left = local_state::list(&Connection::open(root.join("state.db")).unwrap())
        .unwrap()
        .len();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    let err = format!("{:#}", result.unwrap_err());
    assert!(
        err.contains("No skill, backup or client config was restored or deleted"),
        "{err}"
    );
    assert!(
        err.contains("failed to remove the background service")
            && err.contains("Done: stopped the brew services daemon"),
        "says which agents were and were not stopped: {err}"
    );
    assert_eq!(steps, vec!["stop_daemons"], "the free restore never ran");
    assert_eq!(after, before, "nothing was changed");
    assert_eq!(rows_left, 1, "the free-mode record is kept");
}

/// A free restore that fails after the daemons were stopped stops the
/// uninstall with everything kept and says so; once the cause is gone, a
/// second `scenery uninstall` finishes the job.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_second_uninstall_finishes_after_a_failed_free_restore() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = free_first_fixture("second-run");
    let root = state.root_dir.as_std_path().to_path_buf();
    fs::create_dir_all(root.join("disabled/z")).unwrap();
    fs::write(root.join("disabled/z/SKILL.md"), "only copy").unwrap();

    let first = uninstall(&home, true).await;
    let stray_after_first = fs::read(root.join("disabled/z/SKILL.md")).ok();
    let backups_after_first = root.join("restore-backups").exists();
    let journal_after_first = root.join("restore-journal.json").exists();
    // The user moves the stray copy away, then runs uninstall again.
    scenery_core::fs_retry::rename(&root.join("disabled/z"), &home.join("z-kept")).unwrap();
    let second = uninstall(&home, true).await;
    let b_real = fs::symlink_metadata(home.join(".claude/skills/b")).is_ok_and(|m| m.is_dir());
    let notes = fs::read_to_string(home.join(".claude/skills/b/notes.md")).ok();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    let err = format!("{:#}", first.unwrap_err());
    assert!(
        err.contains("background service was stopped") && err.contains("again"),
        "{err}"
    );
    assert_eq!(stray_after_first.as_deref(), Some(&b"only copy"[..]));
    assert!(backups_after_first, "the backups are kept");
    assert!(journal_after_first, "the journal is kept");
    second.expect("the second uninstall finishes");
    assert!(b_real);
    assert_eq!(notes.as_deref(), Some("edited"));
}

use scenery_daemon::managed_paths::local::HANDOVER_VERSION_KEY_PREFIX;

/// Manage `~/.claude/skills/<slug>` in free mode, then hand it over to sync
/// (what the daemon's hand-over commit writes, plus the paid side's install
/// row, versioned layout, name mapping and kept source), then edit it.
/// Returns the edited `SKILL.md` body.
fn handed_over(home: &Path, state: &AppState, slug: &str) -> String {
    use scenery_daemon::managed_paths::marker::{
        set_marker_provenance, write_file_marker_with, Provenance, HASH_VERSION_TREE,
        ORIGIN_AUTO_MANAGED,
    };
    let root = state.root_dir.as_std_path();
    let claude = home.join(".claude/skills").join(slug);
    fs::create_dir_all(&claude).unwrap();
    fs::write(
        claude.join("SKILL.md"),
        format!("---\nname: {slug}\ndescription: d\n---\nmine\n"),
    )
    .unwrap();
    let r = manage_skill(
        state,
        home,
        slug,
        &[SkillSource {
            id: format!("skill:claude-code:{slug}"),
            path: claude.clone(),
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    let canonical = home.join(".agents/skills").join(slug);
    let key = canonical.to_string_lossy().to_string();
    let registry_id = format!("adam~{slug}");
    let prov = Provenance {
        origin: Some(ORIGIN_AUTO_MANAGED.into()),
        skill_id: Some(registry_id.clone()),
        skill_uuid: None,
        tree_hash: Some("h".into()),
        hash_version: Some(HASH_VERSION_TREE),
    };
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    set_marker_provenance(&conn, &key, &prov).unwrap();
    let mut row = local_state::get(&conn, &format!("skill:shared:{slug}"))
        .unwrap()
        .unwrap();
    row.state = local_state::STATE_SYNCED.into();
    local_state::upsert(&conn, &row).unwrap();
    conn.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, '1.0.0\th')",
        [format!("{HANDOVER_VERSION_KEY_PREFIX}{slug}")],
    )
    .unwrap();
    write_file_marker_with(&canonical, None, "sha", "2026-12-01T00:00:00Z", &prov).unwrap();
    let layout = root.join("skills").join(slug);
    fs::create_dir_all(layout.join("versions/1.0.0")).unwrap();
    fs::write(layout.join("versions/1.0.0/SKILL.md"), "COMPILED body").unwrap();
    conn.execute(
        "INSERT INTO installed_skills (skill_id, active_version, install_root) \
         VALUES (?1, '1.0.0', ?2)",
        [slug.to_string(), layout.to_string_lossy().to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO skill_local_names (registry_id, local_slug) VALUES (?1, ?2)",
        [registry_id, slug.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO auth_tokens (registry_url, access_token, refresh_token) \
         VALUES ('https://app.scenery.invalid', 'x', 'y')",
        [],
    )
    .unwrap();
    drop(conn);
    fs::create_dir_all(root.join("handover-sources").join(slug)).unwrap();
    fs::write(
        root.join("handover-sources")
            .join(slug)
            .join("1.0.0.tar.gz"),
        "gz",
    )
    .unwrap();
    let edited = format!("---\nname: {slug}\ndescription: d\n---\nmine, edited\n");
    fs::write(canonical.join("SKILL.md"), &edited).unwrap();
    fs::write(canonical.join("notes.md"), format!("edited {slug}")).unwrap();
    edited
}

/// What the paid side still holds for `slug`: (install rows, name mappings,
/// hand-over keys, versioned layout present, kept sources present).
fn paid_leftovers(state: &AppState, slug: &str) -> (i64, i64, i64, bool, bool) {
    let root = state.root_dir.as_std_path();
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [slug], |r| r.get(0)).unwrap() };
    (
        count("SELECT COUNT(*) FROM installed_skills WHERE skill_id = ?1"),
        count("SELECT COUNT(*) FROM skill_local_names WHERE local_slug = ?1"),
        count(&format!(
            "SELECT COUNT(*) FROM sync_state WHERE key = '{HANDOVER_VERSION_KEY_PREFIX}' || ?1"
        )),
        root.join("skills").join(slug).exists(),
        root.join("handover-sources").join(slug).exists(),
    )
}

const NO_LEFTOVERS: (i64, i64, i64, bool, bool) = (0, 0, 0, false, false);

/// A skill managed from `~/.claude/skills/a`, handed over to sync, then
/// edited: `scenery uninstall --local-only` restores the edited tree exactly
/// once at the original path and cleans the paid-side leftovers without
/// touching it.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn full_uninstall_after_handover_restores_originals() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("handed-over");
    let root = state.root_dir.as_std_path().to_path_buf();
    let edited = handed_over(&home, &state, "a");
    let claude = home.join(".claude/skills/a");
    let canonical = home.join(".agents/skills/a");
    assert!(matches!(
        route(&no_system_plist(&home)),
        Route::FreeFirst(..)
    ));

    let result = uninstall(&home, true).await;

    let a_real = fs::symlink_metadata(&claude).is_ok_and(|m| m.is_dir());
    let skill_md = fs::read_to_string(claude.join("SKILL.md")).ok();
    let notes = copies_of(&home, &root, "edited a");
    let sidecar = claude.join(".scenery-managed.json").exists();
    let shared = fs::symlink_metadata(&canonical).is_ok();
    let leftovers = paid_leftovers(&state, "a");
    let free_rows = local_state::list(&Connection::open(state.db_path.as_std_path()).unwrap())
        .unwrap()
        .len();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    result.expect("the uninstall succeeds");
    assert!(a_real, "~/.claude/skills/a is a real folder again");
    assert_eq!(
        skill_md.as_deref(),
        Some(edited.as_str()),
        "the edited bytes"
    );
    assert_eq!(
        notes,
        vec![claude.join("notes.md")],
        "edited content exactly once"
    );
    assert!(!sidecar, "no .scenery-managed.json left");
    assert!(!shared, "~/.agents/skills/a is gone");
    assert_eq!(free_rows, 0);
    assert_eq!(leftovers, NO_LEFTOVERS, "no paid-side leftovers");
}

/// A handed-over own skill (no `ArtifactPush` journal entry: free mode's
/// backups are its restore source) beside a differing folder the user put
/// where Claude Code's link was. `sync choose` keeps the synced copy, sets the
/// folder aside and puts the link back; then the full `scenery uninstall`
/// (free restore, replay, sweep). The skill's own content is back at its
/// original path, the set-aside folder is not lost, and nothing of Scenery's
/// is left.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn full_uninstall_after_choosing_a_handed_over_copy_over_a_stray() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("handed-over-mixed");
    let root = state.root_dir.as_std_path().to_path_buf();
    let edited = handed_over(&home, &state, "a");
    let claude = home.join(".claude/skills/a");
    let canonical = home.join(".agents/skills/a");
    // The user replaces Claude Code's link with a differing folder of their
    // own; the daemon holds it.
    fs::remove_file(&claude).unwrap();
    fs::create_dir_all(&claude).unwrap();
    fs::write(
        claude.join("SKILL.md"),
        "---\nname: a\ndescription: d\n---\nstray\n",
    )
    .unwrap();
    fs::write(claude.join("stray.md"), "the stray").unwrap();
    Connection::open(state.db_path.as_std_path())
        .unwrap()
        .execute(
            "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
             VALUES ('a', ?1, 'held', 'slug_collision', 'now')",
            [claude.to_string_lossy()],
        )
        .unwrap();
    let env = crate::sync_choose::ChooseEnv {
        status: crate::status::StatusEnv {
            euid: 501,
            home: home.clone(),
            endpoint: Some(
                scenery_ipc::Endpoint::from_override(state.root_dir.join("agent.sock").as_str())
                    .unwrap(),
            ),
            root: state.root_dir.clone(),
            system_plist: no_system_plist(&home),
            managed_prefs_plist: home.join("no-managed-prefs.plist"),
            xdg_config_home: None,
            policy_registry: None,
        },
        use_hooks: Default::default(),
        settle: true,
        after_backup: None,
        before_relink: None,
    };
    let chosen = crate::sync_choose::choose(&env, "skill:shared:a");
    let linked = fs::symlink_metadata(&claude).is_ok_and(|m| m.file_type().is_symlink());

    let result = uninstall(&home, true).await;

    let a_real = fs::symlink_metadata(&claude).is_ok_and(|m| m.is_dir());
    let skill_md = fs::read_to_string(claude.join("SKILL.md")).ok();
    let notes = copies_of(&home, &root, "edited a");
    let stray = copies_of(&home, &root, "the stray");
    let shared = fs::symlink_metadata(&canonical).is_ok();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    assert_eq!(chosen.exit, 0, "{:?}", chosen.report.results);
    assert!(
        linked,
        "the link to the kept copy is back before the uninstall"
    );
    result.expect("the uninstall succeeds");
    assert!(a_real, "~/.claude/skills/a is a real folder again");
    assert_eq!(
        skill_md.as_deref(),
        Some(edited.as_str()),
        "the skill's own content"
    );
    assert_eq!(
        notes,
        vec![claude.join("notes.md")],
        "edited content exactly once, at its path"
    );
    assert_eq!(
        stray.len(),
        1,
        "the set-aside folder is kept once: {stray:?}"
    );
    assert!(
        !stray[0].starts_with(&claude),
        "and not over the skill: {stray:?}"
    );
    assert!(!shared, "~/.agents/skills/a is gone");
}

/// Fix round 1, I1: two handed-over skills, the second cannot be restored.
/// After the first run the first skill's files are back and its paid-side
/// copy is gone; the second keeps everything. Once the cause is cleared, a
/// second run finishes and nothing of either is left.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_failed_restore_still_forgets_the_handed_over_skills_it_restored() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("handed-over-two");
    let root = state.root_dir.as_std_path().to_path_buf();
    let edited_a = handed_over(&home, &state, "a");
    let edited_c = handed_over(&home, &state, "c");
    // `c`'s record names an unusable original: its restore fails.
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    let mut c = local_state::get(&conn, "skill:shared:c").unwrap().unwrap();
    let good_paths = c.original_paths.clone();
    c.original_paths = vec![home.join("code/c").to_string_lossy().to_string()];
    local_state::upsert(&conn, &c).unwrap();
    drop(conn);

    let first = uninstall(&home, true).await;
    let a_after_first = fs::read_to_string(home.join(".claude/skills/a/SKILL.md")).ok();
    let a_left_first = paid_leftovers(&state, "a");
    let c_left_first = paid_leftovers(&state, "c");
    let c_tree_first = fs::read_to_string(home.join(".agents/skills/c/SKILL.md")).ok();

    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    let mut c = local_state::get(&conn, "skill:shared:c").unwrap().unwrap();
    c.original_paths = good_paths;
    local_state::upsert(&conn, &c).unwrap();
    drop(conn);
    let second = uninstall(&home, true).await;
    let a_after = fs::read_to_string(home.join(".claude/skills/a/SKILL.md")).ok();
    let c_after = fs::read_to_string(home.join(".claude/skills/c/SKILL.md")).ok();
    let c_real = fs::symlink_metadata(home.join(".claude/skills/c")).is_ok_and(|m| m.is_dir());
    let notes_a = copies_of(&home, &root, "edited a");
    let notes_c = copies_of(&home, &root, "edited c");
    let shared = home
        .join(".agents/skills")
        .read_dir()
        .map(|d| d.count())
        .unwrap_or(0);
    let a_left = paid_leftovers(&state, "a");
    let c_left = paid_leftovers(&state, "c");
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    assert!(first.is_err(), "the first run stops on c");
    assert_eq!(a_after_first.as_deref(), Some(edited_a.as_str()));
    assert_eq!(
        a_left_first, NO_LEFTOVERS,
        "a's paid copy is gone after run 1"
    );
    assert_eq!(c_left_first, (1, 1, 1, true, true), "c keeps everything");
    assert_eq!(c_tree_first.as_deref(), Some(edited_c.as_str()));

    second.expect("the second run finishes");
    assert_eq!(a_after.as_deref(), Some(edited_a.as_str()));
    assert_eq!(c_after.as_deref(), Some(edited_c.as_str()));
    assert!(c_real);
    assert_eq!(notes_a, vec![home.join(".claude/skills/a/notes.md")]);
    assert_eq!(notes_c, vec![home.join(".claude/skills/c/notes.md")]);
    assert_eq!(shared, 0, "nothing left under ~/.agents/skills");
    assert_eq!(a_left, NO_LEFTOVERS);
    assert_eq!(c_left, NO_LEFTOVERS);
}

/// A hand-over key left with no `synced` row (a restore cut short after the
/// row went) is forgotten by the next uninstall.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_orphaned_hand_over_is_forgotten_by_the_next_uninstall() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("orphaned-handover");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    let layout = root.join("skills/z");
    fs::create_dir_all(layout.join("versions/1.0.0")).unwrap();
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    conn.execute(
        "INSERT INTO installed_skills (skill_id, active_version, install_root) \
         VALUES ('z', '1.0.0', ?1)",
        [layout.to_string_lossy().to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, '1.0.0\th')",
        [format!("{HANDOVER_VERSION_KEY_PREFIX}z")],
    )
    .unwrap();
    drop(conn);

    let result = uninstall(&home, true).await;
    let left = paid_leftovers(&state, "z");
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    result.expect("the uninstall succeeds");
    assert_eq!(left, NO_LEFTOVERS);
}

#[test]
fn market_dir_alone_counts_as_free_items() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-market-only");
    let root = state.root_dir.as_std_path().to_path_buf();
    assert!(!has_free_items(&root));
    fs::create_dir_all(root.join("market")).unwrap();
    assert!(!has_free_items(&root), "an empty market folder is nothing");
    fs::write(root.join("market/sources.json"), "{}").unwrap();
    let found = has_free_items(&root);
    let _ = scenery_core::fs_retry::remove_dir_all(&home);
    assert!(found);
}

#[test]
fn restore_free_mode_deletes_market_dir() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-market-dir");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    fs::create_dir_all(root.join("market/snapshots")).unwrap();
    fs::write(root.join("market/sources.json"), "{}").unwrap();

    let done = restore_free_mode(&state, &home, false);

    let market = root.join("market").exists();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);
    assert!(!done.failed, "{:?}", done.purge_error);
    assert!(!market, "linked repositories and snapshots are deleted");
}

#[test]
fn a_failed_restore_keeps_the_market_dir() {
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("free-mode-market-failed");
    manage_b(&home, &state);
    let root = state.root_dir.as_std_path().to_path_buf();
    fs::create_dir_all(root.join("market")).unwrap();
    fs::write(root.join("market/sources.json"), "{}").unwrap();
    fs::create_dir_all(root.join("disabled/z")).unwrap();
    fs::write(root.join("disabled/z/SKILL.md"), "only copy").unwrap();

    let done = restore_free_mode(&state, &home, false);

    let market = root.join("market/sources.json").exists();
    let _ = scenery_core::fs_retry::remove_dir_all(&home);
    assert!(done.failed);
    assert!(market, "nothing is deleted when an item failed");
}

#[test]
fn forgetting_the_market_waits_for_a_running_market_command() {
    // A `market add` in flight holds market.lock; restore must not delete the
    // folder under it (the add would then recreate it after restore reported
    // success).
    let dir = temp_dir("forget-market-locked");
    let root = dir.join("data");
    fs::create_dir_all(root.join("market")).unwrap();
    fs::write(root.join("market/sources.json"), "{}").unwrap();
    let held = scenery_daemon::market::store::try_lock(&root)
        .unwrap()
        .unwrap();
    let err = forget_market(&root).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");
    assert!(root.join("market/sources.json").exists());
    drop(held);
    assert!(forget_market(&root).unwrap());
    assert!(!root.join("market").exists());
    // Nothing there: nothing is created to take a lock.
    assert!(!forget_market(&root).unwrap());
    assert!(!root.join("market").exists());
}

/// A handed-over skill whose `sync choose --use` was cut off between the two
/// renames (no folder at `~/.agents/skills/a`): the uninstall settles the
/// swap BEFORE the free-mode restore, so the restore meets the whole tree and
/// puts the user's edited skill back at its original path.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_interrupted_use_is_settled_before_the_free_restore() {
    use scenery_daemon::managed_paths::sync_use::{self, Step, UseHooks, UseRequest};
    let _lock = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (home, state, _home_guard) = fake_home("use-cut");
    let root = state.root_dir.as_std_path().to_path_buf();
    let edited = handed_over(&home, &state, "a");
    let canonical = home.join(".agents/skills/a");
    let stray = home.join(".pi/agent/skills/a");
    fs::create_dir_all(&stray).unwrap();
    fs::write(
        stray.join("SKILL.md"),
        "---\nname: a\ndescription: d\n---\nstray\n",
    )
    .unwrap();
    let hooks = UseHooks {
        crash_at: Some(Step::AfterMoveOld),
        ..Default::default()
    };
    let req = UseRequest {
        root: &root,
        home: &home,
        slug: "a",
        canonical: &canonical,
        stray: &stray,
    };
    assert!(sync_use::use_stray(&req, &hooks).is_err());
    assert!(!canonical.exists());
    test_steps::take();

    let result = uninstall(&home, true).await;
    let steps = test_steps::take();
    let claude = home.join(".claude/skills/a");
    let skill_md = fs::read_to_string(claude.join("SKILL.md")).ok();
    let stray_md = fs::read_to_string(stray.join("SKILL.md")).ok();
    let in_flight = sync_use::in_flight(&root, "a");
    let _ = scenery_core::fs_retry::remove_dir_all(&home);

    result.expect("the uninstall succeeds");
    assert_eq!(
        steps,
        vec!["stop_daemons", "settle_sync_use", "free_restore"]
    );
    assert_eq!(
        skill_md.as_deref(),
        Some(edited.as_str()),
        "the edited bytes"
    );
    assert_eq!(
        stray_md.as_deref(),
        Some("---\nname: a\ndescription: d\n---\nstray\n")
    );
    assert!(!in_flight);
}
