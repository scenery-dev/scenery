//! `sync choose --use`: the swap, every crash point and its recovery, and the
//! upload the next drift cycle makes of the new content. A fake `$HOME`, the
//! real pusher, drift scanner and marker code, and a mock registry.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::*;
use crate::managed_paths::{drift::DriftScanner, pusher::ManagedPathsPusher, ENV_MUTEX};
use mockito::{Server, ServerGuard};
use rusqlite::Connection;
use scenery_core::state::AppState;
use std::sync::Arc;

struct Fx {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    server: ServerGuard,
    home_override: Option<scenery_core::home::HomeOverride>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

const STORED_OWN: &str = r#"{"outcome":"stored","skill_id":"adam~mine","authorship":"own","branch_state":"own","version":"0.1.0+abc","version_id":"vid-1","head_version":"0.1.0","conflict":false,"update_available":false,"scan":{"verdict":"clean"}}"#;

impl Fx {
    async fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        let root = Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let server = Server::new_async().await;
        scenery_core::auth::save_tokens(&state, &server.url(), "tok", "refresh").unwrap();
        state.set_sync_state("device_id", "dev-1").unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            server,
            home_override,
            _lock: lock,
        }
    }

    fn root(&self) -> PathBuf {
        self.state.root_dir.as_std_path().to_path_buf()
    }

    /// The user's own synced skill `mine` (pushed the way the reconciler
    /// does, with its marker and Claude Code link), then a differing folder
    /// the user put where the link was, held for `slug_collision`.
    fn pair(&self) -> (PathBuf, PathBuf) {
        let c = self.home.join(".agents/skills/mine");
        self.state
            .record_pending_auto_managed_takeover("mine", &c.to_string_lossy(), "adam~mine", "u-1")
            .unwrap();
        ManagedPathsPusher::new(&self.state)
            .push_skill(
                "mine",
                Some("inst-1"),
                b"---\nname: mine\ndescription: d\n---\nsynced",
                &[("prompts/p.md".to_string(), b"synced prompt".to_vec())],
            )
            .unwrap();
        let s = self.home.join(".claude/skills/mine");
        if fs::symlink_metadata(&s).is_ok() {
            fs::remove_file(&s).unwrap();
        }
        fs::create_dir_all(s.join("scripts")).unwrap();
        fs::write(
            s.join("SKILL.md"),
            "---\nname: mine\ndescription: d\n---\nstray",
        )
        .unwrap();
        fs::write(s.join("notes.md"), "only in the stray").unwrap();
        let run = s.join("scripts/run.sh");
        fs::write(&run, "#!/bin/sh\necho stray\n").unwrap();
        fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        self.conn()
            .execute(
                "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
                 VALUES ('mine', ?1, 'held', 'slug_collision', 'now')",
                [s.to_string_lossy()],
            )
            .unwrap();
        (c, s)
    }

    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }

    fn req<'a>(&'a self, c: &'a Path, s: &'a Path, root: &'a Path) -> UseRequest<'a> {
        UseRequest {
            root,
            home: &self.home,
            slug: "mine",
            canonical: c,
            stray: s,
        }
    }

    fn held(&self) -> i64 {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM auto_manage_attempts WHERE status = 'held'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
}

/// [`recover`] takes the removal lock without waiting and does nothing while
/// someone holds it. In a test process another test's `fork` (any
/// `Command::spawn`) briefly holds a copy of every open descriptor, this lock's
/// included, so the lock can look taken for a moment after its owner closed it.
/// This waits for the lock, then recovers: the same work, not a timing guess.
fn settle(root: &Path, home: &Path) -> Vec<String> {
    let _lock = crate::managed_paths::marker::lock_skill_removal(&db_path(root)).unwrap();
    recover_locked(root, home)
}

impl Drop for Fx {
    fn drop(&mut self) {
        std::env::remove_var("SCENERY_LOCAL_EDIT_SETTLE_SECS");
        drop(self.home_override.take());
    }
}

/// Every entry under `p`: relative path, kind, exec bit, content.
fn tree(p: &Path) -> Vec<(String, char, bool, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, char, bool, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let m = fs::symlink_metadata(&p).unwrap();
            let x = m.permissions().mode() & 0o111 != 0;
            if m.file_type().is_symlink() {
                let t = fs::read_link(&p).unwrap().to_string_lossy().into_owned();
                out.push((rel, 'l', x, t.into_bytes()));
            } else if m.is_dir() {
                out.push((rel, 'd', x, Vec::new()));
                walk(base, &p, out);
            } else {
                out.push((rel, 'f', x, fs::read(&p).unwrap()));
            }
        }
    }
    let mut v = Vec::new();
    walk(p, p, &mut v);
    v.sort();
    v
}

fn without_sidecar(t: Vec<(String, char, bool, Vec<u8>)>) -> Vec<(String, char, bool, Vec<u8>)> {
    t.into_iter()
        .filter(|e| e.0 != MANAGED_MARKER_FILENAME)
        .collect()
}

fn backups(f: &Fx) -> (Option<PathBuf>, Option<PathBuf>) {
    let j = RestoreJournal::new(f.state.root_dir.clone())
        .read_all()
        .unwrap();
    let pick = |src: JournalSource| {
        j.iter()
            .rfind(|e| {
                e.source == src && e.detail.get("reason").and_then(|v| v.as_str()) == Some(REASON)
            })
            .and_then(|e| e.backup_path.clone())
            .map(PathBuf::from)
    };
    (pick(JournalSource::Managed), pick(JournalSource::Adopted))
}

#[tokio::test]
async fn use_makes_the_stray_the_synced_content_and_keeps_both_backups() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let (c_before, s_before) = (tree(&c), tree(&s));
    let root = f.root();

    let out = use_stray(&f.req(&c, &s, &root), &UseHooks::default()).unwrap();

    assert_eq!(
        without_sidecar(tree(&c)),
        s_before,
        "the stray's files, exec bits kept"
    );
    assert!(
        c.join(MANAGED_MARKER_FILENAME).is_file(),
        "still Scenery's copy"
    );
    assert!(fs::symlink_metadata(&s).unwrap().file_type().is_symlink());
    assert!(scenery_core::path_key::same_place(
        &scenery_core::path_key::canonical(&s).unwrap(),
        &scenery_core::path_key::canonical(&c).unwrap()
    ));
    assert_eq!(out.relink, Relink::Made);
    assert!(out.stray_removed && !out.had_unsynced_edits);
    assert_eq!(tree(out.backup_canonical.as_std_path()), c_before);
    assert_eq!(tree(out.backup_stray.as_std_path()), s_before);
    assert_eq!(f.held(), 0);
    assert!(!root.join(DIR).exists(), "no swap record left");
}

/// A crash after each step, then recovery: either the old state (the synced
/// copy as it was, the stray intact) or the new state complete. Both backups
/// exist and hold the two original trees either way.
#[tokio::test]
async fn every_crash_point_recovers_to_the_old_or_the_new_state() {
    let steps = [
        (Step::AfterBackups, false),
        (Step::AfterIntent, false),
        (Step::AfterStage, false),
        (Step::AfterMoveOld, false),
        (Step::AfterSwap, true),
        (Step::AfterCommit, true),
        (Step::InStrayRemoval, true),
        (Step::AfterStrayRemoved, true),
        (Step::AfterRelink, true),
    ];
    for (step, forward) in steps {
        let f = Fx::new().await;
        let (c, s) = f.pair();
        let (c_before, s_before) = (tree(&c), tree(&s));
        let root = f.root();
        let hooks = UseHooks {
            crash_at: Some(step),
            before_relink: None,
            ..Default::default()
        };
        assert!(
            use_stray(&f.req(&c, &s, &root), &hooks).is_err(),
            "{step:?}"
        );

        let notes = settle(&root, &f.home);
        if step != Step::AfterBackups {
            assert_eq!(notes.len(), 1, "{step:?}: {notes:?}");
        }
        if forward {
            assert_eq!(without_sidecar(tree(&c)), s_before, "{step:?}");
            assert!(c.join(MANAGED_MARKER_FILENAME).is_file(), "{step:?}");
            assert!(
                fs::symlink_metadata(&s).unwrap().file_type().is_symlink(),
                "{step:?}"
            );
            assert_eq!(f.held(), 0, "{step:?}");
        } else {
            assert_eq!(tree(&c), c_before, "{step:?}");
            assert_eq!(tree(&s), s_before, "{step:?}");
            assert_eq!(f.held(), 1, "{step:?}");
        }
        let (bc, bs) = backups(&f);
        assert_eq!(tree(&bc.unwrap()), c_before, "{step:?}");
        assert_eq!(tree(&bs.unwrap()), s_before, "{step:?}");
        assert!(!root.join(DIR).exists(), "{step:?}");
        // A second recovery changes nothing.
        assert!(settle(&root, &f.home).is_empty(), "{step:?}");
    }
}

/// A crash between the two renames leaves no synced folder: the next drift
/// cycle settles the swap first, so the skill is never reported deleted.
#[tokio::test]
async fn a_drift_cycle_settles_a_swap_cut_off_between_the_renames() {
    let mut f = Fx::new().await;
    let (c, s) = f.pair();
    let c_before = tree(&c);
    let root = f.root();
    let hooks = UseHooks {
        crash_at: Some(Step::AfterMoveOld),
        before_relink: None,
        ..Default::default()
    };
    assert!(use_stray(&f.req(&c, &s, &root), &hooks).is_err());
    assert!(!c.exists());
    f.server
        .mock("POST", "/portal/managed-paths/drift")
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    DriftScanner::new(Arc::clone(&f.state), f.server.url())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();
    assert_eq!(tree(&c), c_before);
    assert!(!root.join(DIR).exists());
}

/// Something at Claude Code's path before the link is made is left alone.
#[tokio::test]
async fn the_link_never_goes_over_something_at_the_path() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let root = f.root();
    fn folder(p: &Path) {
        fs::create_dir_all(p).unwrap();
        fs::write(p.join("x.txt"), "someone else's").unwrap();
    }
    let hooks = UseHooks {
        crash_at: None,
        before_relink: Some(folder),
        ..Default::default()
    };
    let out = use_stray(&f.req(&c, &s, &root), &hooks).unwrap();
    assert!(matches!(out.relink, Relink::Blocked(_)), "{:?}", out.relink);
    assert_eq!(fs::read(s.join("x.txt")).unwrap(), b"someone else's");
}

/// The stray changed after its backup was verified (a late edit): the swap
/// still lands but the stray stays where it is, unchanged.
#[tokio::test]
async fn a_stray_changed_after_the_commit_is_left_in_place() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let root = f.root();
    let hooks = UseHooks {
        crash_at: Some(Step::AfterCommit),
        before_relink: None,
        ..Default::default()
    };
    assert!(use_stray(&f.req(&c, &s, &root), &hooks).is_err());
    fs::write(s.join("late.md"), "a late edit").unwrap();
    settle(&root, &f.home);
    assert_eq!(fs::read(s.join("late.md")).unwrap(), b"a late edit");
    assert!(!fs::symlink_metadata(&s).unwrap().file_type().is_symlink());
    assert_eq!(f.held(), 1, "still held: it differs from the synced copy");
}

/// After `--use` the marker baseline is untouched, so one drift cycle uploads
/// the new content once as a local version, then it is the baseline.
#[tokio::test]
async fn the_next_drift_cycle_uploads_the_used_copy_exactly_once() {
    let mut f = Fx::new().await;
    let (c, s) = f.pair();
    f.conn()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, installed_at, install_path) \
             VALUES ('adam~mine', '0.1.0', 'now', 'p')",
            [],
        )
        .ok();
    let stray_hash = scenery_core::skill_tree::survey(&s).unwrap().tree_hash;
    let root = f.root();
    use_stray(&f.req(&c, &s, &root), &UseHooks::default()).unwrap();

    f.server
        .mock("POST", "/portal/managed-paths/drift")
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    f.server
        .mock(
            "PATCH",
            mockito::Matcher::Regex("^/api/installations/".into()),
        )
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    let up = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .match_body(mockito::Matcher::Regex(stray_hash.clone()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    let scanner = DriftScanner::new(Arc::clone(&f.state), f.server.url()).unwrap();
    scanner.run_cycle().await.unwrap();
    scanner.run_cycle().await.unwrap();
    up.assert_async().await;
    let prov = super::super::marker::marker_provenance(&f.conn(), &c.to_string_lossy());
    assert_eq!(prov.tree_hash.as_deref(), Some(stray_hash.as_str()));
}

/// The user chose this content; it is not an edit still being typed.
#[tokio::test]
async fn a_used_copy_uploads_on_the_next_scan_without_the_typing_wait() {
    let mut f = Fx::new().await;
    let (c, s) = f.pair();
    f.conn()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, installed_at, install_path) \
             VALUES ('adam~mine', '0.1.0', 'now', 'p')",
            [],
        )
        .ok();
    let stray_hash = scenery_core::skill_tree::survey(&s).unwrap().tree_hash;
    let root = f.root();
    use_stray(&f.req(&c, &s, &root), &UseHooks::default()).unwrap();
    // Freshly written files would otherwise wait out the settle window.
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "3600");

    f.server
        .mock("POST", "/portal/managed-paths/drift")
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    f.server
        .mock(
            "PATCH",
            mockito::Matcher::Regex("^/api/installations/".into()),
        )
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    let up = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .match_body(mockito::Matcher::Regex(stray_hash.clone()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    let scanner = DriftScanner::new(Arc::clone(&f.state), f.server.url()).unwrap();
    scanner.run_cycle().await.unwrap();
    up.assert_async().await;
    let prov = super::super::marker::marker_provenance(&f.conn(), &c.to_string_lossy());
    assert_eq!(prov.tree_hash.as_deref(), Some(stray_hash.as_str()));
}

fn crash(step: Step) -> UseHooks {
    UseHooks {
        crash_at: Some(step),
        ..Default::default()
    }
}

fn sync_use_entries(f: &Fx) -> usize {
    RestoreJournal::new(f.state.root_dir.clone())
        .read_all()
        .unwrap()
        .iter()
        .filter(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some(REASON))
        .count()
}

static SYNCED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Both backups and the staged tree are flushed to the drive before the
/// synced path is touched (the swap is stopped right after it).
#[tokio::test]
async fn backups_and_the_staged_tree_are_flushed_before_the_swap() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let root = f.root();
    SYNCED.lock().unwrap().clear();
    let hooks = UseHooks {
        crash_at: Some(Step::AfterStage),
        synced: Some(|p| SYNCED.lock().unwrap().push(p.to_path_buf())),
        ..Default::default()
    };
    assert!(use_stray(&f.req(&c, &s, &root), &hooks).is_err());
    let flushed = SYNCED.lock().unwrap().clone();
    let (bc, bs) = backups(&f);
    assert_eq!(
        flushed,
        vec![bc.unwrap(), bs.unwrap(), root.join(DIR).join("mine/new")]
    );
    settle(&root, &f.home);
}

/// A crash inside the staged copy (a partial `new`) rolls back.
#[tokio::test]
async fn a_partial_staged_tree_is_rolled_back() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let (c_before, s_before) = (tree(&c), tree(&s));
    let root = f.root();
    assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterIntent)).is_err());
    let new = root.join(DIR).join("mine/new");
    fs::create_dir_all(new.join("scripts")).unwrap();
    fs::write(new.join("SKILL.md"), "half").unwrap();
    assert_eq!(settle(&root, &f.home).len(), 1);
    assert_eq!((tree(&c), tree(&s)), (c_before, s_before));
    assert!(!root.join(DIR).exists());
}

/// A crash inside the stray's deletion (some files already gone from the
/// parked tree) finishes forward; the stray's content is in its backup.
#[tokio::test]
async fn a_crash_inside_the_stray_removal_finishes_forward() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let s_before = tree(&s);
    let root = f.root();
    assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::InStrayRemoval)).is_err());
    let parked = root.join(DIR).join("mine/stray");
    assert!(!s.exists() && parked.is_dir());
    fs::remove_file(parked.join("notes.md")).unwrap();
    assert_eq!(settle(&root, &f.home).len(), 1);
    assert_eq!(without_sidecar(tree(&c)), s_before);
    assert!(fs::symlink_metadata(&s).unwrap().file_type().is_symlink());
    assert_eq!(tree(&backups(&f).1.unwrap()), s_before);
    assert!(!root.join(DIR).exists());
}

/// Recovery itself interrupted, then run again: the same end state.
#[tokio::test]
async fn an_interrupted_recovery_is_finished_by_the_next_one() {
    // Forward.
    {
        let f = Fx::new().await;
        let (c, s) = f.pair();
        let s_before = tree(&s);
        let root = f.root();
        assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterSwap)).is_err());
        let first = recover_with(&root, &f.home, &crash(Step::InStrayRemoval));
        assert!(first[0].contains("could not settle"), "{first:?}");
        assert_eq!(settle(&root, &f.home).len(), 1);
        assert_eq!(without_sidecar(tree(&c)), s_before);
        assert!(fs::symlink_metadata(&s).unwrap().file_type().is_symlink());
        assert!(!root.join(DIR).exists());
    }
    // Back.
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let (c_before, s_before) = (tree(&c), tree(&s));
    let root = f.root();
    assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterMoveOld)).is_err());
    let first = recover_with(&root, &f.home, &crash(Step::RollbackAfterRestore));
    assert!(first[0].contains("could not settle"), "{first:?}");
    assert_eq!(settle(&root, &f.home).len(), 1);
    assert_eq!((tree(&c), tree(&s)), (c_before, s_before));
    assert!(!root.join(DIR).exists());
}

/// The synced path filled again while its tree was set aside: what is there
/// stays, the set-aside tree is kept in a verified backup (the first one when
/// it is unchanged, a new `replaced` one when it changed), the swap is
/// dropped and the next recovery has nothing to do.
#[tokio::test]
async fn a_synced_path_filled_again_before_the_commit_is_kept() {
    for changed in [false, true] {
        let f = Fx::new().await;
        let (c, s) = f.pair();
        let (c_before, s_before) = (tree(&c), tree(&s));
        let root = f.root();
        assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterMoveOld)).is_err());
        let old = root.join(DIR).join("mine/old");
        if changed {
            fs::write(old.join("late.md"), "a late edit").unwrap();
        }
        let old_tree = tree(&old);
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("SKILL.md"), "someone else wrote this").unwrap();
        let entries = sync_use_entries(&f);

        let notes = settle(&root, &f.home);
        assert!(notes[0].contains("filled again"), "{notes:?}");
        assert_eq!(
            fs::read(c.join("SKILL.md")).unwrap(),
            b"someone else wrote this"
        );
        assert_eq!(tree(&s), s_before);
        assert!(!root.join(DIR).exists());
        assert!(settle(&root, &f.home).is_empty());
        let (bc, _) = backups(&f);
        if changed {
            assert_eq!(sync_use_entries(&f), entries + 1);
            assert_eq!(tree(&bc.unwrap()), old_tree);
        } else {
            assert_eq!(sync_use_entries(&f), entries);
            assert_eq!(tree(&bc.unwrap()), c_before);
        }
    }
}

/// While a swap is in flight the pusher does not write the skill.
#[tokio::test]
async fn the_pusher_waits_for_an_unfinished_swap() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let root = f.root();
    assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterMoveOld)).is_err());
    let push = ManagedPathsPusher::new(&f.state).push_skill(
        "mine",
        Some("inst-1"),
        b"---\nname: mine\ndescription: d\n---\nregistry",
        &[],
    );
    assert!(push.is_err());
    assert!(!c.exists(), "nothing was written at the synced path");
    settle(&root, &f.home);
}

/// A missing or unreadable record: a folder holding a tree is kept whole and
/// reported (and `--use` refuses); one holding no tree is removed.
#[tokio::test]
async fn an_unreadable_record_never_costs_a_tree() {
    let f = Fx::new().await;
    let (c, s) = f.pair();
    let root = f.root();
    assert!(use_stray(&f.req(&c, &s, &root), &crash(Step::AfterMoveOld)).is_err());
    let wd = root.join(DIR).join("mine");
    fs::write(wd.join("intent.json"), "{ not json").unwrap();
    let old_tree = tree(&wd.join("old"));
    let notes = settle(&root, &f.home);
    assert!(notes[0].contains("missing or unreadable"), "{notes:?}");
    assert_eq!(tree(&wd.join("old")), old_tree);
    assert!(in_flight(&root, "mine"));
    let again = use_stray(&f.req(&c, &s, &root), &UseHooks::default());
    assert!(format!("{:#}", again.unwrap_err()).contains("could not be finished"));

    // No tree in it: removed.
    scenery_core::fs_retry::remove_dir_all(&wd).unwrap();
    fs::create_dir_all(&wd).unwrap();
    fs::write(wd.join("intent.json.tmp"), "{").unwrap();
    assert!(settle(&root, &f.home).is_empty());
    assert!(!root.join(DIR).exists());
}

/// A backup that does not verify before the intent: the backups and entries
/// made are removed while the trees are untouched, kept when a tree changed.
#[tokio::test]
async fn a_failed_backup_check_undoes_what_it_made() {
    fn corrupt(backup: &Path) {
        fs::write(backup.join("SKILL.md"), "not what was copied").unwrap();
    }
    fn edit_stray(backup: &Path) {
        if !backup.to_string_lossy().contains("/adopted/") {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        fs::write(home.join(".claude/skills/mine/late.md"), "edited meanwhile").unwrap();
    }
    for (label, h) in [("corrupt", corrupt as fn(&Path)), ("edited", edit_stray)] {
        let f = Fx::new().await;
        let (c, s) = f.pair();
        let c_before = tree(&c);
        let root = f.root();
        let hooks = UseHooks {
            after_backup: Some(h),
            ..Default::default()
        };
        assert!(use_stray(&f.req(&c, &s, &root), &hooks).is_err(), "{label}");
        assert_eq!(tree(&c), c_before, "{label}");
        assert!(!root.join(DIR).exists(), "{label}");
        let backups_left = fs::read_dir(root.join("restore-backups"))
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.path().join("sync-use").exists() || e.path().join("adopted/mine").exists()
                    })
                    .count()
            })
            .unwrap_or(0);
        if label == "corrupt" {
            assert_eq!(sync_use_entries(&f), 0, "{label}");
            assert_eq!(backups_left, 0, "{label}");
        } else {
            // The stray changed after its backup: that backup and entry stay.
            assert_eq!(sync_use_entries(&f), 1, "{label}");
            assert_eq!(backups_left, 1, "{label}");
        }
    }
}

/// Own skill with an edit not uploaded yet, `--use`, the drift upload of the
/// used copy, then `skill uninstall`: the replaced content (with the edit) is
/// still journaled with its backup, byte for byte.
#[tokio::test]
async fn skill_uninstall_keeps_the_content_use_replaced() {
    let mut f = Fx::new().await;
    let (c, s) = f.pair();
    fs::write(c.join("unsynced.md"), "my edit, never uploaded").unwrap();
    let edited = tree(&c);
    let root = f.root();
    let out = use_stray(&f.req(&c, &s, &root), &UseHooks::default()).unwrap();
    assert!(out.had_unsynced_edits);
    f.server
        .mock("POST", "/portal/managed-paths/drift")
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    f.server
        .mock(
            "PATCH",
            mockito::Matcher::Regex("^/api/installations/".into()),
        )
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    f.server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    DriftScanner::new(Arc::clone(&f.state), f.server.url())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();

    let (_, own) =
        super::super::own_uninstall::uninstall_projection_detailed(&f.state, "mine").unwrap();
    assert!(own.is_some());
    assert!(!c.exists());
    let journal = RestoreJournal::new(f.state.root_dir.clone())
        .read_all()
        .unwrap();
    let kept: Vec<_> = journal
        .iter()
        .filter(|e| e.detail.get("role").and_then(|v| v.as_str()) == Some(ROLE_REPLACED))
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        tree(Path::new(kept[0].backup_path.as_deref().unwrap())),
        edited
    );
}
