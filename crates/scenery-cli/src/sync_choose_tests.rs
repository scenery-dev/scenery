#![allow(clippy::unwrap_used)]

use super::*;
use camino::Utf8PathBuf;
use rusqlite::Connection;
use scenery_core::restore_journal::RestoreJournal;
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::inventory::skill_item_id;
use scenery_daemon::managed_paths::local::LocalOutcome;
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
        fail_after_backup: false,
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

fn tree(p: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = fs::read_dir(p)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect();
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

    let second = choose(&f.env, &shared_id);

    assert_eq!(second.exit, 2, "{:?}", second.report.results);
    assert!(!second.moved);
    assert!(!claude.exists());
    assert_eq!(tree(&shared), after_first);
    assert_eq!(journal(&f).len(), journal_len);
}

#[test]
fn choose_refuses_an_id_that_is_not_held() {
    let f = fx(true);
    let (claude, shared, _c, _s) = pair(&f);
    let lone = skill(home(&f), ".agents/skills", "solo", "alone");
    let lone_id = skill_item_id("shared", "solo");

    let c = choose(&f.env, &lone_id);
    assert_eq!(c.exit, 2);
    assert!(!c.moved);
    let nowhere = choose(&f.env, "skill:shared:nothing-here");
    assert_eq!(nowhere.exit, 2);

    assert!(claude.exists() && shared.exists() && lone.exists());
    assert!(journal(&f).is_empty());
}

#[test]
fn choose_refuses_in_free_mode() {
    let f = fx(false);
    let (claude, shared, _c, shared_id) = pair(&f);

    let c = choose(&f.env, &shared_id);

    assert_eq!(c.exit, 2);
    assert_eq!(c.report.presence, "free_mode");
    assert_eq!(outcome(&c, &shared_id), LocalOutcome::Refused);
    assert!(claude.exists() && shared.exists());
    assert!(journal(&f).is_empty());
}

#[test]
fn choose_refuses_when_the_sign_in_is_unreadable() {
    let f = fx(true);
    let (claude, shared, _c, shared_id) = pair(&f);
    crate::doctor::TEST_SIGN_IN_ACCESS.lock().unwrap().push((
        "https://r.example".to_string(),
        scenery_core::auth::KeychainAccess::Refused,
    ));

    let c = choose(&f.env, &shared_id);

    crate::doctor::TEST_SIGN_IN_ACCESS.lock().unwrap().clear();
    assert_eq!(c.exit, 2);
    assert!(claude.exists() && shared.exists());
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
    f.env.fail_after_backup = true;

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
    f.env.fail_after_backup = false;
    let again = choose(&f.env, &shared_id);
    assert_eq!(again.exit, 0);
    assert!(!claude.exists());
}
