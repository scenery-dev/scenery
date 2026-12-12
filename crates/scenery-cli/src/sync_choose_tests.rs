#![allow(clippy::unwrap_used)]

use super::*;
use camino::Utf8PathBuf;
use rusqlite::Connection;
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::safe_copy::{copy_tree, tree_fingerprint};
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::inventory::skill_item_id;
use scenery_daemon::managed_paths::local::LocalOutcome;
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use std::fs;
use std::path::{Path, PathBuf};

struct Fx {
    _t: tempfile::TempDir,
    env: ChooseEnv,
    _home: HomeGuard,
}

struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
    prev_extra: Option<std::ffi::OsString>,
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        if let Some(v) = &self.prev_extra {
            std::env::set_var("SCENERY_EXTRA_SKILL_ROOTS", v);
        }
    }
}

/// A fixture home. `full_runner`: an `auth_tokens` row, so presence reads
/// `full_runner` and the sign-in reads `ok` (tests never touch a keychain).
fn fx(full_runner: bool) -> Fx {
    let lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let t = tempfile::Builder::new()
        .prefix("ch")
        .tempdir_in("/tmp")
        .unwrap();
    let home = t.path().join("h");
    fs::create_dir_all(&home).unwrap();
    let guard = HomeGuard {
        _lock: lock,
        prev_home: std::env::var_os("HOME"),
        prev_extra: std::env::var_os("SCENERY_EXTRA_SKILL_ROOTS"),
    };
    std::env::set_var("HOME", &home);
    std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
    let root = Utf8PathBuf::from_path_buf(home.join("data")).unwrap();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    if full_runner {
        let c = Connection::open(state.db_path.as_std_path()).unwrap();
        c.execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) \
             VALUES ('https://r.example', '', '')",
            [],
        )
        .unwrap();
    }
    let env = ChooseEnv {
        status: StatusEnv {
            euid: 501,
            home,
            socket: root.join("agent.sock").into_std_path_buf(),
            root,
            system_plist: t.path().join("no-system-plist"),
            managed_prefs_plist: t.path().join("no-managed-prefs.plist"),
            xdg_config_home: None,
        },
        after_backup: None,
    };
    Fx {
        _t: t,
        env,
        _home: guard,
    }
}

fn home(f: &Fx) -> &Path {
    &f.env.status.home
}

fn db(f: &Fx) -> Connection {
    Connection::open(f.env.status.root.join("state.db").as_std_path()).unwrap()
}

fn skill(home: &Path, root: &str, slug: &str, body: &str) -> PathBuf {
    let d = home.join(root).join(slug);
    fs::create_dir_all(&d).unwrap();
    fs::write(
        d.join("SKILL.md"),
        format!("---\nname: {slug}\ndescription: test\n---\n{body}\n"),
    )
    .unwrap();
    fs::write(d.join("extra.txt"), body).unwrap();
    // A nested folder with an executable file.
    fs::create_dir_all(d.join("scripts/deep")).unwrap();
    let run = d.join("scripts/deep/run.sh");
    fs::write(&run, format!("#!/bin/sh\necho {body}\n")).unwrap();
    fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    d
}

fn hold(f: &Fx, slug: &str, path: &Path) {
    db(f)
        .execute(
            "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
             VALUES (?1, ?2, 'held', 'slug_collision', 'now')",
            rusqlite::params![slug, path.to_string_lossy()],
        )
        .unwrap();
}

/// `notes` in Claude Code and in the shared folder, differing, both held.
fn pair(f: &Fx) -> (PathBuf, PathBuf, String, String) {
    let claude = skill(home(f), ".claude/skills", "notes", "claude copy");
    let shared = skill(home(f), ".agents/skills", "notes", "shared copy");
    hold(f, "notes", &claude);
    hold(f, "notes", &shared);
    (
        claude,
        shared,
        skill_item_id("claude-code", "notes"),
        skill_item_id("shared", "notes"),
    )
}

/// Every entry under `p`, recursively: relative path, kind, exec bit and
/// content (a link's target for a link).
fn tree(p: &Path) -> Vec<(String, String, bool, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, String, bool, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let m = fs::symlink_metadata(e.path()).unwrap();
            let exec = m.permissions().mode() & 0o111 != 0;
            if m.file_type().is_symlink() {
                let t = fs::read_link(e.path()).unwrap();
                out.push((
                    rel,
                    "l".into(),
                    exec,
                    t.to_string_lossy().into_owned().into_bytes(),
                ));
            } else if m.is_dir() {
                out.push((rel, "d".into(), exec, Vec::new()));
                walk(base, &e.path(), out);
            } else {
                out.push((rel, "f".into(), exec, fs::read(e.path()).unwrap()));
            }
        }
    }
    let mut v = Vec::new();
    walk(p, p, &mut v);
    v.sort();
    v
}

fn outcome(c: &Chosen, id: &str) -> LocalOutcome {
    c.report
        .results
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no result for {id}: {:?}", c.report.results))
        .result
        .clone()
}

fn journal(f: &Fx) -> Vec<scenery_core::restore_journal::JournalEntry> {
    RestoreJournal::new(f.env.status.root.clone())
        .read_all()
        .unwrap()
}

#[test]
fn choose_keeps_one_and_sets_the_other_aside() {
    let f = fx(true);
    let (claude, shared, claude_id, shared_id) = pair(&f);
    let kept_before = tree(&shared);
    let aside_before = tree(&claude);

    let c = choose(&f.env, &shared_id);

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert_eq!(outcome(&c, &shared_id), LocalOutcome::Kept);
    assert_eq!(outcome(&c, &claude_id), LocalOutcome::SetAside);
    assert!(c.moved);
    // The kept copy is not touched at all.
    assert_eq!(tree(&shared), kept_before);
    // The other copy is gone from its client folder and in the backups.
    assert!(!claude.exists());
    let entries = journal(&f);
    assert_eq!(entries.len(), 1);
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(tree(&backup), aside_before);
    assert!(backup.starts_with(f.env.status.root.join("restore-backups")));
    // The report lists the masked backup location.
    assert_eq!(c.report.set_aside.len(), 1);
    assert!(
        c.report.set_aside[0].starts_with("~/"),
        "{:?}",
        c.report.set_aside
    );
    assert!(!c.report.set_aside[0].contains(home(&f).to_str().unwrap()));
    // The entry is the full runner's own (never free mode's).
    assert!(entries[0].detail.get("origin").is_none());
    // No local_items row is written.
    let n: i64 = db(&f)
        .query_row("SELECT COUNT(*) FROM local_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn choose_twice_is_a_no_op() {
    let f = fx(true);
    let (claude, shared, _claude_id, shared_id) = pair(&f);
    let first = choose(&f.env, &shared_id);
    assert_eq!(first.exit, 0);
    let after_first = tree(&shared);
    let journal_len = journal(&f).len();
    let backups = tree(f.env.status.root.join("restore-backups").as_std_path());

    let second = choose(&f.env, &shared_id);

    assert_eq!(second.exit, 2, "{:?}", second.report.results);
    assert!(!second.moved);
    assert!(!claude.exists());
    assert_eq!(tree(&shared), after_first);
    assert_eq!(journal(&f).len(), journal_len);
    assert_eq!(
        tree(f.env.status.root.join("restore-backups").as_std_path()),
        backups
    );
}

#[test]
fn choose_refuses_an_id_that_is_not_held() {
    let f = fx(true);
    let (claude, shared, _c, _s) = pair(&f);
    let lone = skill(home(&f), ".agents/skills", "solo", "alone");
    let lone_id = skill_item_id("shared", "solo");
    let before = (tree(&claude), tree(&shared), tree(&lone));

    let c = choose(&f.env, &lone_id);
    assert_eq!(c.exit, 2);
    assert!(!c.moved);
    let nowhere = choose(&f.env, "skill:shared:nothing-here");
    assert_eq!(nowhere.exit, 2);

    assert_eq!((tree(&claude), tree(&shared), tree(&lone)), before);
    assert!(journal(&f).is_empty());
}

#[test]
fn choose_refuses_in_free_mode() {
    let f = fx(false);
    let (claude, shared, _c, shared_id) = pair(&f);
    let before = (tree(&claude), tree(&shared));

    let c = choose(&f.env, &shared_id);

    assert_eq!(c.exit, 2);
    assert_eq!(c.report.presence, "free_mode");
    assert_eq!(outcome(&c, &shared_id), LocalOutcome::Refused);
    assert_eq!((tree(&claude), tree(&shared)), before);
    assert!(journal(&f).is_empty());
}

#[test]
fn choose_refuses_when_the_sign_in_is_unreadable() {
    let f = fx(true);
    let (claude, shared, _c, shared_id) = pair(&f);
    let before = (tree(&claude), tree(&shared));
    crate::doctor::TEST_SIGN_IN_ACCESS.lock().unwrap().push((
        "https://r.example".to_string(),
        scenery_core::auth::KeychainAccess::Refused,
    ));

    let c = choose(&f.env, &shared_id);

    crate::doctor::TEST_SIGN_IN_ACCESS.lock().unwrap().clear();
    assert_eq!(c.exit, 2);
    assert_eq!((tree(&claude), tree(&shared)), before);
    assert!(journal(&f).is_empty());
}

#[test]
fn restore_returns_the_set_aside_copy() {
    let f = fx(true);
    let (claude, shared, _claude_id, shared_id) = pair(&f);
    let aside_before = tree(&claude);
    let kept_before = tree(&shared);
    assert_eq!(choose(&f.env, &shared_id).exit, 0);
    assert!(!claude.exists());

    // The real full-runner restore replay (what `uninstall --yes` runs).
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::restore_from_journal_in(
        &journal(&f),
        &mut report,
        &f.env.status.home.join("report"),
    );

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(tree(&claude), aside_before);
    assert_eq!(tree(&shared), kept_before);
}

#[test]
fn interrupted_choose_is_recorded_for_restore() {
    let mut f = fx(true);
    let (claude, shared, _claude_id, shared_id) = pair(&f);
    let aside_before = tree(&claude);
    f.env.after_backup = Some(|_| anyhow::bail!("simulated crash after the backup"));

    let c = choose(&f.env, &shared_id);

    // Failure between the backup and the removal: the record already exists
    // and nothing was removed.
    assert_eq!(c.exit, 1);
    let entries = journal(&f);
    assert_eq!(entries.len(), 1);
    assert_eq!(PathBuf::from(&entries[0].target_path), claude);
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(tree(&backup), aside_before);
    assert_eq!(tree(&claude), aside_before);
    assert!(shared.exists());
    assert!(c.report.set_aside.is_empty());
    // A rerun without the failure finishes the job.
    f.env.after_backup = None;
    let again = choose(&f.env, &shared_id);
    assert_eq!(again.exit, 0);
    assert!(!claude.exists());
}

// ── Concurrency: the backup is checked before anything is removed ────────────

#[test]
fn choose_refuses_a_copy_changed_after_the_backup() {
    let mut f = fx(true);
    let (claude, shared, claude_id, shared_id) = pair(&f);
    let shared_before = tree(&shared);
    // The user edits the copy that is about to be set aside, after its backup
    // was taken and before it is removed.
    f.env.after_backup = Some(|p| {
        fs::write(p.join("late.txt"), "a late edit")?;
        Ok(())
    });

    let c = choose(&f.env, &shared_id);

    assert_eq!(c.exit, 1, "{:?}", c.report.results);
    assert_eq!(outcome(&c, &claude_id), LocalOutcome::Failed);
    assert!(!c.moved);
    assert!(c.report.set_aside.is_empty());
    // Nothing was removed: the late edit is still there.
    assert_eq!(fs::read(claude.join("late.txt")).unwrap(), b"a late edit");
    assert_eq!(tree(&shared), shared_before);
    // The backup (and its record) is left in place.
    let entries = journal(&f);
    assert_eq!(entries.len(), 1);
    assert!(PathBuf::from(entries[0].backup_path.clone().unwrap()).exists());
}

// ── Only the client skill folders ────────────────────────────────────────────

#[test]
fn choose_refuses_a_copy_outside_the_client_skill_folders() {
    let f = fx(true);
    let extra = home(&f).join("elsewhere");
    std::env::set_var("SCENERY_EXTRA_SKILL_ROOTS", &extra);
    // Cleared on drop, so a failing assertion cannot leak it into other tests.
    struct ClearExtraRoots;
    impl Drop for ClearExtraRoots {
        fn drop(&mut self) {
            std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
        }
    }
    let _clear = ClearExtraRoots;
    let outside = skill(home(&f), "elsewhere", "notes", "outside copy");
    let shared = skill(home(&f), ".agents/skills", "notes", "shared copy");
    hold(&f, "notes", &outside);
    hold(&f, "notes", &shared);
    let before = (tree(&outside), tree(&shared));

    let c = choose(&f.env, &skill_item_id("shared", "notes"));

    assert_eq!(c.exit, 2, "{:?}", c.report.results);
    assert!(c
        .report
        .results
        .iter()
        .any(|r| r.result == LocalOutcome::Refused));
    assert!(!c.moved);
    assert_eq!((tree(&outside), tree(&shared)), before);
    assert!(journal(&f).is_empty());
}

#[test]
fn a_linked_copy_is_unlinked_and_its_target_is_untouched() {
    let f = fx(true);
    let shared = skill(home(&f), ".agents/skills", "notes", "shared copy");
    let dev = skill(home(&f), "dev", "notes", "dev copy");
    let link = home(&f).join(".claude/skills/notes");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&dev, &link).unwrap();
    hold(&f, "notes", &link);
    hold(&f, "notes", &shared);
    let dev_before = tree(&dev);

    let c = choose(&f.env, &skill_item_id("shared", "notes"));

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert!(fs::symlink_metadata(&link).is_err());
    assert_eq!(tree(&dev), dev_before);
}

// ── As root ──────────────────────────────────────────────────────────────────

#[test]
fn root_gets_the_same_json_status_prints() {
    let mut f = fx(true);
    f.env.status.euid = 0;
    let mut out = Vec::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let code = rt
        .block_on(run_in(&f.env, "skill:shared:notes", true, &mut out))
        .unwrap();
    assert_eq!(code, 2);
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "sync_choose");
    assert_eq!(v["error"], "run_as_root");
}

// ── Restore after the next tick ──────────────────────────────────────────────

/// What the daemon does to the kept copy on the next tick: back it up (the
/// `adopted` entry), make it Scenery's copy at the canonical folder (marker
/// included), journal the push (`origin: auto_managed`, tree fingerprint), and
/// link the Claude Code folder to it. `edited`: the user then edits the
/// managed copy.
fn simulate_tick(f: &Fx, kept: &Path, edited: bool) {
    let h = home(f);
    let canonical = h.join(".agents/skills/notes");
    let claude = h.join(".claude/skills/notes");
    let j = RestoreJournal::new(f.env.status.root.clone());
    let kept_backup =
        scenery_daemon::managed_paths::takeover::back_up_before_delete(&j, "notes", kept).unwrap();
    if kept != canonical {
        copy_tree(kept, &canonical).unwrap();
        fs::remove_dir_all(kept).unwrap();
    }
    // The marker production writes (a parseable one, so the sweep sees it).
    scenery_daemon::managed_paths::marker::write_file_marker(
        &canonical,
        None,
        "deadbeef",
        "2026-12-11T00:00:00Z",
    )
    .unwrap();
    let hash = tree_fingerprint(&canonical, &[MANAGED_MARKER_FILENAME]).unwrap();
    j.append(
        JournalEntry::new(
            JournalOp::ArtifactPush,
            JournalSource::Managed,
            canonical.to_string_lossy(),
        )
        .with_slug("notes")
        .with_client("all")
        .with_detail(serde_json::json!({
            "installation_id": null,
            "tree_sha256": hash,
            "origin": "auto_managed",
            "skill_id": "sk-notes",
            "adopted_backup": kept_backup.to_string(),
        })),
    )
    .unwrap();
    if fs::symlink_metadata(&claude).is_err() {
        fs::create_dir_all(claude.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&canonical, &claude).unwrap();
    }
    if edited {
        fs::write(canonical.join("mine.txt"), "my own edit").unwrap();
        fs::write(
            canonical.join("SKILL.md"),
            "---\nname: notes\ndescription: test\n---\nedited\n",
        )
        .unwrap();
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Choose (`keep_shared`: keep the shared copy, else the Claude Code one),
/// run the tick, edit or not, then the real full-runner restore replay; both
/// originals must be back at their own paths, byte for byte.
fn restore_after_tick(keep_shared: bool, edited: bool) {
    let f = fx(true);
    let (claude, shared, claude_id, shared_id) = pair(&f);
    let claude_original = tree(&claude);
    let shared_original = tree(&shared);
    let keep = if keep_shared { &shared_id } else { &claude_id };
    let c = choose(&f.env, keep);
    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    simulate_tick(&f, if keep_shared { &shared } else { &claude }, edited);

    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::restore_from_journal_in(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    // Each original is back at its own path, exactly as it was.
    assert_eq!(tree(&claude), claude_original, "claude copy");
    assert_eq!(tree(&shared), shared_original, "shared copy");
    // Nothing else was left in the client folders (no moved-aside links).
    assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
    assert_eq!(names(&home(&f).join(".agents/skills")), vec!["notes"]);
    // The set-aside original is never parked in the report folder only.
    assert!(
        !report_dir.join("originals").exists(),
        "{:?}",
        report.kept_own
    );
    if edited {
        // The user's edits are kept where restore puts such edits, and are
        // not labelled as the set-aside copy.
        let kept = report_dir.join("edited/notes");
        assert_eq!(fs::read(kept.join("mine.txt")).unwrap(), b"my own edit");
        assert_eq!(names(&report_dir.join("edited")), vec!["notes"]);
    } else {
        assert!(!report_dir.join("edited").exists());
    }
}

#[test]
fn restore_after_the_tick_keep_shared_unedited() {
    restore_after_tick(true, false);
}

#[test]
fn restore_after_the_tick_keep_shared_edited() {
    restore_after_tick(true, true);
}

#[test]
fn restore_after_the_tick_keep_claude_unedited() {
    restore_after_tick(false, false);
}

#[test]
fn restore_after_the_tick_keep_claude_edited() {
    restore_after_tick(false, true);
}

/// The DB marker row production writes beside the sidecar (origin
/// `auto_managed`), which is what makes the skill the user's own.
fn mark_own(f: &Fx, canonical: &Path) {
    use scenery_daemon::managed_paths::marker::{
        insert_db_marker, set_marker_provenance, ManagedPathMarker, Provenance,
    };
    let key = canonical.to_string_lossy().to_string();
    let c = db(f);
    insert_db_marker(
        &c,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: "notes".into(),
            installation_id: None,
            source_sha256: "deadbeef".into(),
            migrated_at: "2026-12-11T00:00:00Z".into(),
        },
    )
    .unwrap();
    set_marker_provenance(
        &c,
        &key,
        &Provenance {
            origin: Some("auto_managed".into()),
            skill_id: Some("sk-notes".into()),
            ..Default::default()
        },
    )
    .unwrap();
}

/// Turn the own skill off, then run what `uninstall --yes` runs: free mode's
/// restore (a `disabled` row is free-mode data), then the replay and sweep.
/// Both originals must be back at their own paths, byte for byte.
fn restore_after_turn_off(edited: bool) {
    let f = fx(true);
    let (claude, shared, claude_id, _shared_id) = pair(&f);
    let claude_original = tree(&claude);
    let shared_original = tree(&shared);
    assert_eq!(choose(&f.env, &claude_id).exit, 0);
    simulate_tick(&f, &claude, edited);
    let canonical = home(&f).join(".agents/skills/notes");
    mark_own(&f, &canonical);
    let state = AppState::bootstrap_in(f.env.status.root.clone()).unwrap();
    let off = scenery_daemon::managed_paths::local::disable_own_skill(
        &state,
        home(&f),
        "skill:shared:notes",
    );
    assert_eq!(off.result, LocalOutcome::Disabled, "{}", off.message);
    assert!(!canonical.exists());
    assert!(fs::symlink_metadata(home(&f).join(".claude/skills/notes")).is_err());

    let free = scenery_daemon::managed_paths::local::restore_all(&state, home(&f));
    assert!(
        free.results
            .iter()
            .all(|r| r.result != LocalOutcome::Failed),
        "{:?}",
        free.results
    );
    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(tree(&claude), claude_original, "claude copy");
    assert_eq!(tree(&shared), shared_original, "shared copy");
    assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
    assert_eq!(names(&home(&f).join(".agents/skills")), vec!["notes"]);
    assert!(!f.env.status.root.join("disabled/notes").exists());
    let rows: i64 = db(&f)
        .query_row("SELECT COUNT(*) FROM local_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    if edited {
        assert_eq!(
            fs::read(report_dir.join("edited/notes/mine.txt")).unwrap(),
            b"my own edit"
        );
    } else {
        assert!(!report_dir.join("edited").exists());
    }
}

/// An own skill that came from auto-manage (no `choose`, no `local_items` row
/// before the turn-off), turned off, then the full `uninstall` order: free
/// restore, journal replay, sweep. It must end at its ORIGINAL pre-Scenery
/// path with its original bytes and leave nothing behind.
#[test]
fn uninstall_returns_a_turned_off_auto_managed_skill_to_its_original_path() {
    let f = fx(true);
    let original_dir = skill(home(&f), ".claude/skills", "notes", "auto managed");
    let original = tree(&original_dir);
    simulate_tick(&f, &original_dir, false);
    let canonical = home(&f).join(".agents/skills/notes");
    mark_own(&f, &canonical);
    let rows: i64 = db(&f)
        .query_row("SELECT COUNT(*) FROM local_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0, "no row before the turn-off");
    let state = AppState::bootstrap_in(f.env.status.root.clone()).unwrap();
    let off = scenery_daemon::managed_paths::local::disable_own_skill(
        &state,
        home(&f),
        "skill:shared:notes",
    );
    assert_eq!(off.result, LocalOutcome::Disabled, "{}", off.message);
    assert!(!canonical.exists());

    let free = scenery_daemon::managed_paths::local::restore_all(&state, home(&f));
    assert!(
        free.results
            .iter()
            .all(|r| r.result != LocalOutcome::Failed),
        "{:?}",
        free.results
    );
    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(
        tree(&original_dir),
        original,
        "original path, original bytes"
    );
    assert!(!fs::symlink_metadata(&original_dir)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
    let shared_root = home(&f).join(".agents/skills");
    assert!(
        !shared_root.exists() || names(&shared_root).is_empty(),
        "no stray copy in the shared folder"
    );
    assert!(
        !f.env.status.root.join("disabled").exists()
            || names(f.env.status.root.join("disabled").as_std_path()).is_empty(),
        "nothing left in <data>/disabled"
    );
    assert!(!report_dir.join("edited").exists());
}

#[test]
fn restore_returns_a_turned_off_skill() {
    restore_after_turn_off(false);
}

#[test]
fn restore_returns_a_turned_off_skill_with_the_users_edits() {
    restore_after_turn_off(true);
}

#[test]
fn choosing_a_different_copy_after_an_interrupted_run_still_restores_both() {
    let mut f = fx(true);
    let (claude, shared, claude_id, shared_id) = pair(&f);
    let claude_original = tree(&claude);
    let shared_original = tree(&shared);
    // First run: keep shared, interrupted after the Claude copy's backup.
    f.env.after_backup = Some(|_| anyhow::bail!("simulated crash after the backup"));
    assert_eq!(choose(&f.env, &shared_id).exit, 1);
    f.env.after_backup = None;
    // Second run: the user changes their mind and keeps the Claude copy.
    assert_eq!(choose(&f.env, &claude_id).exit, 0);
    assert!(!shared.exists() && claude.exists());

    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::restore_from_journal_in(&journal(&f), &mut report, &home(&f).join("report"));

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(tree(&claude), claude_original);
    assert_eq!(tree(&shared), shared_original);
    assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
}

#[test]
fn a_folder_the_user_made_at_the_path_is_not_called_an_edit_of_the_managed_copy() {
    let f = fx(true);
    let (_claude, _shared, claude_id, _s) = pair(&f);
    assert_eq!(choose(&f.env, &claude_id).exit, 0);
    simulate_tick(&f, &home(&f).join(".claude/skills/notes"), false);
    let canonical = home(&f).join(".agents/skills/notes");
    // The user replaces the managed copy with a folder of their own.
    fs::remove_dir_all(&canonical).unwrap();
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("mine.txt"), "made by me").unwrap();

    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::restore_from_journal_in(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(
        fs::read(report_dir.join("edited/notes/mine.txt")).unwrap(),
        b"made by me"
    );
    let item = report
        .preserved
        .iter()
        .find(|p| p.current_copy_at.contains("edited/notes"))
        .unwrap();
    assert!(
        item.reason.contains("found at that path"),
        "{}",
        item.reason
    );
    assert!(!item.reason.contains("managed copy"), "{}", item.reason);
}

// ── Edits that could not be saved are never removed, whole uninstall order ───

struct HookGuard;
impl Drop for HookGuard {
    fn drop(&mut self) {
        crate::uninstall::tests_after_save::set(None);
    }
}

/// A fixture where the user chose to keep the Claude copy, the tick ran and
/// they then edited the managed copy. Returns the canonical path.
fn edited_managed_copy(f: &Fx) -> PathBuf {
    let (_claude, _shared, claude_id, _s) = pair(f);
    assert_eq!(choose(&f.env, &claude_id).exit, 0);
    simulate_tick(f, &home(f).join(".claude/skills/notes"), true);
    home(f).join(".agents/skills/notes")
}

fn journal_file(f: &Fx) -> PathBuf {
    f.env
        .status
        .root
        .join("restore-journal.json")
        .into_std_path_buf()
}

/// After a first run that could not save the edits: they are byte for byte
/// where they were, the run failed, and the journal is kept; a second run
/// with the problem gone saves them, restores both originals and completes.
fn assert_unsaved_then_second_run(
    f: &Fx,
    canonical: &Path,
    edited_before: &[(String, String, bool, Vec<u8>)],
    first: &crate::uninstall::RestoreReport,
) {
    assert!(!first.failed.is_empty(), "{:?}", first.warnings);
    assert_eq!(tree(canonical), edited_before);
    assert!(!crate::uninstall::journal_would_be_cleared(first));
    assert!(journal_file(f).exists());

    let report_dir = home(f).join("report-ok");
    let mut second = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(f), &mut second, &report_dir);
    assert!(second.failed.is_empty(), "{:?}", second.failed);
    assert!(crate::uninstall::journal_would_be_cleared(&second));
    assert_eq!(
        fs::read(report_dir.join("edited/notes/mine.txt")).unwrap(),
        b"my own edit"
    );
    let kept = second
        .preserved
        .iter()
        .find(|p| p.current_copy_at.contains("edited/notes"))
        .unwrap();
    assert!(
        kept.reason.contains("edited the managed copy"),
        "{}",
        kept.reason
    );
    // Both originals are back and nothing else is left in the client folders.
    assert!(canonical.join("scripts/deep/run.sh").exists());
    assert!(!canonical.join(MANAGED_MARKER_FILENAME).exists());
    assert_eq!(names(&home(f).join(".agents/skills")), vec!["notes"]);
}

#[test]
fn an_unwritable_report_folder_never_costs_the_edits_in_the_full_order() {
    let f = fx(true);
    let canonical = edited_managed_copy(&f);
    let edited_before = tree(&canonical);
    // The report folder cannot be created: a file sits where its parent goes.
    fs::write(home(&f).join("blocked"), "a file").unwrap();

    let mut first = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut first, &home(&f).join("blocked/report"));

    assert_unsaved_then_second_run(&f, &canonical, &edited_before, &first);
}

#[test]
fn a_saved_copy_that_does_not_match_never_costs_the_edits_in_the_full_order() {
    let f = fx(true);
    let canonical = edited_managed_copy(&f);
    let edited_before = tree(&canonical);
    crate::uninstall::tests_after_save::set(Some(|saved| {
        fs::write(saved.join("garbage.txt"), "not in the original").unwrap();
    }));
    let _guard = HookGuard;

    let mut first = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut first, &home(&f).join("report"));

    // The bad copy was removed again; the edits are untouched.
    assert!(!home(&f).join("report/edited/notes").exists());
    crate::uninstall::tests_after_save::set(None);
    assert_unsaved_then_second_run(&f, &canonical, &edited_before, &first);
}

#[test]
fn an_unwritable_report_folder_never_costs_the_edits_of_an_own_skill() {
    // The pre-existing path (`save_edited_canonical_of_own_skill`): an own
    // skill taken over from the Claude folder, edited at the canonical path.
    let f = fx(true);
    let claude = skill(home(&f), ".claude/skills", "notes", "claude copy");
    let canonical = home(&f).join(".agents/skills/notes");
    simulate_tick(&f, &claude, true);
    let edited_before = tree(&canonical);
    fs::write(home(&f).join("blocked"), "a file").unwrap();

    let mut first = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut first, &home(&f).join("blocked/report"));

    assert!(!first.failed.is_empty(), "{:?}", first.warnings);
    // Byte for byte, except the sidecar: this older path's ordinary restore
    // of the Claude link (`restore_dir` moving a symlink aside) strips the
    // sidecar of the copy it points at, as it always did.
    let without_marker = |t: Vec<(String, String, bool, Vec<u8>)>| -> Vec<_> {
        t.into_iter()
            .filter(|e| e.0 != MANAGED_MARKER_FILENAME)
            .collect()
    };
    assert_eq!(
        without_marker(tree(&canonical)),
        without_marker(edited_before)
    );
    assert!(!crate::uninstall::journal_would_be_cleared(&first));
    assert!(journal_file(&f).exists());
    // Second run, folder writable: edits saved, the original is back.
    let report_dir = home(&f).join("report-ok");
    let mut second = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut second, &report_dir);
    assert!(second.failed.is_empty(), "{:?}", second.failed);
    assert_eq!(
        fs::read(report_dir.join("edited/notes/mine.txt")).unwrap(),
        b"my own edit"
    );
}

#[test]
fn an_unmarked_folder_keeps_every_file_including_a_sidecar_named_one() {
    let f = fx(true);
    let (_claude, _shared, claude_id, _s) = pair(&f);
    assert_eq!(choose(&f.env, &claude_id).exit, 0);
    simulate_tick(&f, &home(&f).join(".claude/skills/notes"), false);
    let canonical = home(&f).join(".agents/skills/notes");
    // The user's own folder: not Scenery's marker, just a file with that name.
    fs::remove_dir_all(&canonical).unwrap();
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join(MANAGED_MARKER_FILENAME), "my own notes").unwrap();
    fs::write(canonical.join("mine.txt"), "made by me").unwrap();
    let before = tree(&canonical);

    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(tree(&report_dir.join("edited/notes")), before);
}

// ── A managed copy plus a differing stray copy ───────────────────────────────

/// The DB marker row of the user's own skill at `canonical`, with the tree
/// baseline drift compares against (so the copy reads as fully synced).
fn mark_own_synced(f: &Fx, canonical: &Path) {
    use scenery_daemon::managed_paths::marker::{set_marker_provenance, Provenance};
    mark_own(f, canonical);
    let tree_hash = scenery_core::skill_tree::survey(canonical)
        .unwrap()
        .tree_hash;
    set_marker_provenance(
        &db(f),
        &canonical.to_string_lossy(),
        &Provenance {
            origin: Some("auto_managed".into()),
            skill_id: Some("sk-notes".into()),
            tree_hash: Some(tree_hash),
            hash_version: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
}

struct Mixed {
    /// Where the original lived before Scenery (`~/.claude/skills/notes` or
    /// the canonical folder).
    original_at: PathBuf,
    original: Vec<(String, String, bool, Vec<u8>)>,
    canonical: PathBuf,
    stray: PathBuf,
    stray_tree: Vec<(String, String, bool, Vec<u8>)>,
    canonical_id: String,
    stray_id: String,
}

/// The real case: Scenery took a skill over (backup, the canonical copy with
/// its marker, the push entry, a Claude Code link) and it is the user's own
/// synced skill. Then the user replaced the Claude Code link with a folder of
/// their own that differs, which the daemon holds for `slug_collision`.
fn mixed(f: &Fx, original_at_claude: bool) -> Mixed {
    let h = home(f).to_path_buf();
    let original_at = if original_at_claude {
        skill(&h, ".claude/skills", "notes", "original copy")
    } else {
        skill(&h, ".agents/skills", "notes", "original copy")
    };
    let original = tree(&original_at);
    simulate_tick(f, &original_at, false);
    let canonical = h.join(".agents/skills/notes");
    mark_own_synced(f, &canonical);
    let stray = h.join(".claude/skills/notes");
    if fs::symlink_metadata(&stray).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::remove_file(&stray).unwrap();
    }
    skill(&h, ".claude/skills", "notes", "stray copy");
    hold(f, "notes", &stray);
    Mixed {
        original_at,
        original,
        stray_tree: tree(&stray),
        canonical,
        stray,
        canonical_id: skill_item_id("shared", "notes"),
        stray_id: skill_item_id("claude-code", "notes"),
    }
}

/// The tree without Scenery's sidecar.
fn content(p: &Path) -> Vec<(String, String, bool, Vec<u8>)> {
    tree(p)
        .into_iter()
        .filter(|e| e.0 != MANAGED_MARKER_FILENAME)
        .collect()
}

#[test]
fn mixed_keep_the_managed_copy_sets_the_stray_aside() {
    let f = fx(true);
    let m = mixed(&f, true);
    let canonical_before = tree(&m.canonical);

    let c = choose(&f.env, &m.canonical_id);

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert_eq!(outcome(&c, &m.canonical_id), LocalOutcome::Kept);
    assert_eq!(outcome(&c, &m.stray_id), LocalOutcome::SetAside);
    assert!(c.moved);
    assert_eq!(
        tree(&m.canonical),
        canonical_before,
        "managed copy untouched"
    );
    assert!(!m.stray.exists());
    let aside = journal(&f)
        .into_iter()
        .rfind(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some("sync_choose"))
        .unwrap();
    assert_eq!(PathBuf::from(&aside.target_path), m.stray);
    assert_eq!(
        tree(Path::new(aside.backup_path.as_deref().unwrap())),
        m.stray_tree
    );
}

#[test]
fn mixed_keep_the_stray_copy_moves_its_content_into_the_managed_copy() {
    let f = fx(true);
    let m = mixed(&f, true);
    let marker_before = fs::read(m.canonical.join(MANAGED_MARKER_FILENAME)).unwrap();
    let managed_before = tree(&m.canonical);
    let state = std::sync::Arc::new(AppState::bootstrap_in(f.env.status.root.clone()).unwrap());
    let drift = scenery_daemon::managed_paths::drift::DriftScanner::new(
        state.clone(),
        "https://r.example".into(),
    )
    .unwrap();
    let status_of = |d: &scenery_daemon::managed_paths::drift::DriftScanner| {
        d.scan_once()
            .unwrap()
            .into_iter()
            .find(|o| Path::new(&o.path) == m.canonical)
            .unwrap()
            .status
    };
    assert_eq!(
        status_of(&drift),
        scenery_daemon::managed_paths::drift::DriftStatus::Clean
    );

    let c = choose(&f.env, &m.stray_id);

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert_eq!(outcome(&c, &m.stray_id), LocalOutcome::Kept);
    assert_eq!(outcome(&c, &m.canonical_id), LocalOutcome::SetAside);
    assert!(c.moved);
    // The managed copy now holds the stray's content; its sidecar survives.
    assert_eq!(content(&m.canonical), m.stray_tree);
    assert_eq!(
        fs::read(m.canonical.join(MANAGED_MARKER_FILENAME)).unwrap(),
        marker_before
    );
    // The stray folder is set aside, recorded for Restore.
    assert!(!m.stray.exists());
    let entries = journal(&f);
    let aside = entries
        .iter()
        .rfind(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some("sync_choose"))
        .unwrap();
    assert_eq!(PathBuf::from(&aside.target_path), m.stray);
    assert_eq!(
        tree(Path::new(aside.backup_path.as_deref().unwrap())),
        m.stray_tree
    );
    // The managed copy's earlier content is in the runner's own backup record
    // (`managed`, so Restore never puts it over newer work).
    let replaced = entries
        .iter()
        .find(|e| {
            e.detail.get("reason").and_then(|v| v.as_str()) == Some("replaced_by_chosen_copy")
        })
        .unwrap();
    assert_eq!(replaced.source, JournalSource::Managed);
    assert_eq!(PathBuf::from(&replaced.target_path), m.canonical);
    assert_eq!(
        tree(Path::new(replaced.backup_path.as_deref().unwrap())),
        managed_before
    );
    // No staging or old folder is left in the shared folder.
    assert_eq!(names(&home(&f).join(".agents/skills")), vec!["notes"]);
    // The daemon now reads it as an edit of the user's own skill: its drift
    // pass uploads it as a new private version.
    assert_eq!(
        status_of(&drift),
        scenery_daemon::managed_paths::drift::DriftStatus::EditedOwn
    );
    assert_eq!(c.report.set_aside.len(), 2, "{:?}", c.report.set_aside);
    assert!(c.report.set_aside.iter().all(|p| p.starts_with("~/")));
}

/// Everything about the pair as it is on disk and in the journal.
fn untouched(
    f: &Fx,
    m: &Mixed,
) -> (
    Vec<(String, String, bool, Vec<u8>)>,
    Vec<(String, String, bool, Vec<u8>)>,
    usize,
) {
    (tree(&m.canonical), tree(&m.stray), journal(f).len())
}

#[test]
fn mixed_keep_the_stray_refuses_when_the_managed_copy_has_unsynced_edits() {
    let f = fx(true);
    let m = mixed(&f, true);
    fs::write(m.canonical.join("mine.txt"), "not uploaded yet").unwrap();
    let before = untouched(&f, &m);
    let c = choose(&f.env, &m.stray_id);
    assert_eq!(c.exit, 2, "{:?}", c.report.results);
    assert!(!c.moved);
    assert_eq!(untouched(&f, &m), before);
}

#[test]
fn mixed_keep_the_stray_refuses_a_link_in_either_copy() {
    for in_stray in [true, false] {
        let f = fx(true);
        let m = mixed(&f, true);
        let dir = if in_stray { &m.stray } else { &m.canonical };
        std::os::unix::fs::symlink("/etc/hosts", dir.join("hosts")).unwrap();
        if !in_stray {
            mark_own_synced(&f, &m.canonical); // a synced link, so only the link refuses
        }
        let before = untouched(&f, &m);
        let c = choose(&f.env, &m.stray_id);
        assert_eq!(c.exit, 2, "in_stray={in_stray}: {:?}", c.report.results);
        assert_eq!(untouched(&f, &m), before);
    }
}

#[test]
fn mixed_keep_the_stray_refuses_when_the_managed_copy_is_not_the_users_own() {
    let f = fx(true);
    let m = mixed(&f, true);
    db(&f)
        .execute(
            "UPDATE managed_path_markers SET origin = NULL WHERE path = ?1",
            [m.canonical.to_string_lossy()],
        )
        .unwrap();
    let before = untouched(&f, &m);
    let c = choose(&f.env, &m.stray_id);
    assert_eq!(c.exit, 2, "{:?}", c.report.results);
    assert_eq!(untouched(&f, &m), before);
}

#[test]
fn mixed_keep_the_stray_refuses_when_the_managed_copy_is_turned_off() {
    let f = fx(true);
    let m = mixed(&f, true);
    let state = AppState::bootstrap_in(f.env.status.root.clone()).unwrap();
    let off = scenery_daemon::managed_paths::local::disable_own_skill(
        &state,
        home(&f),
        "skill:shared:notes",
    );
    assert_eq!(off.result, LocalOutcome::Disabled, "{}", off.message);
    let stray_before = tree(&m.stray);
    let c = choose(&f.env, &m.stray_id);
    assert_eq!(c.exit, 2, "{:?}", c.report.results);
    assert_eq!(tree(&m.stray), stray_before);
    assert!(!m.canonical.exists(), "still parked");
}

#[test]
fn mixed_keep_the_stray_interrupted_after_the_backup_changes_nothing_else() {
    let mut f = fx(true);
    let m = mixed(&f, true);
    let canonical_before = tree(&m.canonical);
    f.env.after_backup = Some(|p| {
        if p.to_string_lossy().contains(".agents") {
            anyhow::bail!("simulated crash after the managed copy's backup")
        }
        Ok(())
    });
    let c = choose(&f.env, &m.stray_id);
    assert_eq!(c.exit, 1, "{:?}", c.report.results);
    assert_eq!(tree(&m.canonical), canonical_before);
    assert_eq!(tree(&m.stray), m.stray_tree);
    // The backup record exists; a second run finishes the job.
    f.env.after_backup = None;
    let again = choose(&f.env, &m.stray_id);
    assert_eq!(again.exit, 0, "{:?}", again.report.results);
    assert_eq!(content(&m.canonical), m.stray_tree);
    assert!(!m.stray.exists());
}

/// Choose (either direction), the user later edits the managed copy or not,
/// then what `uninstall --yes` runs (replay + sweep, real marker). The
/// original is back at its own path byte for byte, nothing of Scenery's is
/// left in the client folders, and nothing the user wrote is lost.
fn mixed_restore(original_at_claude: bool, keep_stray: bool, edited: bool) {
    let f = fx(true);
    let m = mixed(&f, original_at_claude);
    let keep = if keep_stray {
        &m.stray_id
    } else {
        &m.canonical_id
    };
    let c = choose(&f.env, keep);
    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    if edited {
        fs::write(m.canonical.join("mine.txt"), "my own edit").unwrap();
    }

    let report_dir = home(&f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(&f), &mut report, &report_dir);

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(tree(&m.original_at), m.original, "the original is back");
    if original_at_claude {
        assert!(names(&home(&f).join(".agents/skills")).is_empty());
        assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
    } else {
        // The stray the user made later goes back to its own path too.
        assert_eq!(tree(&m.stray), m.stray_tree);
    }
    // Nothing the user wrote is lost: the stray's content and the edit are
    // at their path or in the report folder.
    let mut kept: Vec<Vec<(String, String, bool, Vec<u8>)>> = Vec::new();
    if let Ok(rd) = fs::read_dir(report_dir.join("edited")) {
        for e in rd {
            kept.push(content(&e.unwrap().path()));
        }
    }
    if m.stray.exists() && !m.stray.is_symlink() {
        kept.push(tree(&m.stray));
    }
    let stray_extra = kept.iter().any(|t| {
        t.iter()
            .any(|e| e.0 == "extra.txt" && e.3 == b"stray copy".to_vec())
    });
    assert!(stray_extra, "the stray's content is kept: {kept:?}");
    if edited {
        let edit = kept.iter().any(|t| {
            t.iter()
                .any(|e| e.0 == "mine.txt" && e.3 == b"my own edit".to_vec())
        });
        assert!(edit, "the edit is kept: {kept:?}");
    }
}

#[test]
fn mixed_restore_keep_managed_unedited() {
    mixed_restore(true, false, false);
}

#[test]
fn mixed_restore_keep_managed_edited() {
    mixed_restore(true, false, true);
}

#[test]
fn mixed_restore_keep_stray_unedited() {
    mixed_restore(true, true, false);
}

#[test]
fn mixed_restore_keep_stray_edited() {
    mixed_restore(true, true, true);
}

#[test]
fn mixed_restore_original_at_canonical_keep_managed_edited() {
    mixed_restore(false, false, true);
}

#[test]
fn mixed_restore_original_at_canonical_keep_stray_unedited() {
    mixed_restore(false, true, false);
}

#[test]
fn mixed_restore_original_at_canonical_keep_stray_edited() {
    mixed_restore(false, true, true);
}
