#![allow(clippy::unwrap_used)]
use super::*;
use crate::home::{HomeOverride, TEST_ENV_LOCK};
use std::fs;

/// A fake home (data folder included) for one test, holding the crate's
/// environment lock. `with_db` bootstraps `state.db` in its data folder.
pub(crate) struct Env {
    pub home: tempfile::TempDir,
    _over: HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    pub(crate) fn new(with_db: bool) -> Self {
        let lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let over = HomeOverride::set(home.path());
        if with_db {
            crate::state::AppState::bootstrap().unwrap();
        }
        Env {
            home,
            _over: over,
            _lock: lock,
        }
    }

    pub(crate) fn state_db(&self) -> std::path::PathBuf {
        crate::state::AppState::resolve_root_dir()
            .unwrap()
            .join("state.db")
            .into_std_path_buf()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Let go of the cached read connection so the temp home can go.
        before_change(self.home.path());
    }
}

#[test]
fn reading_creates_no_state_db() {
    let env = Env::new(false);
    let db = env.state_db();
    assert!(!db.exists());
    let dir = env.home.path().join("skill");
    fs::create_dir_all(&dir).unwrap();
    let f = dir.join("run.sh");
    fs::write(&f, "#!/bin/sh\n").unwrap();
    let meta = fs::symlink_metadata(&f).unwrap();
    let _ = is_executable(&f, &meta);
    assert!(recorded_under(&dir).unwrap().is_empty());
    moved(&dir, &env.home.path().join("other"));
    copied(&dir, &env.home.path().join("copy"));
    removed(&dir);
    // A bit that needs no row writes nothing either.
    #[cfg(windows)]
    set_executable(&f, true).unwrap();
    assert!(!db.exists(), "a read created {}", db.display());
    let parent = db.parent().unwrap();
    for suffix in ["-journal", "-wal", "-shm"] {
        assert!(!parent.join(format!("state.db{suffix}")).exists());
    }
}

/// A pass surveys every skill tree, and each survey reads the recorded bits:
/// they share the one connection, and `state.db` is looked for on disk only
/// when no connection to it is held.
#[cfg(windows)]
#[test]
fn a_pass_of_surveys_shares_one_connection_and_opens_no_file_per_tree() {
    let env = Env::new(true);
    let mut dirs = Vec::new();
    for i in 0..25 {
        let dir = env.home.path().join(format!("skill-{i}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "x").unwrap();
        fs::write(dir.join("run"), "echo hi\n").unwrap();
        dirs.push(dir);
    }
    set_executable(&dirs[3].join("run"), true).unwrap();
    // The first read opens the connection.
    let _ = recorded_under(&dirs[0]).unwrap();
    let before = db_checks();
    for dir in &dirs {
        let rec = recorded_under(dir).unwrap();
        assert_eq!(rec.is_empty(), dir != &dirs[3], "{}", dir.display());
    }
    assert_eq!(db_checks(), before, "a survey looked for state.db again");
    // A write made meanwhile (the row follows a rename) is seen by the next
    // read on the same connection.
    let moved_to = env.home.path().join("moved");
    crate::fs_retry::rename(&dirs[3], &moved_to).unwrap();
    assert_eq!(
        recorded_under(&moved_to).unwrap().get(Path::new("run")),
        Some(true)
    );
}

#[test]
fn shebang_rule() {
    assert!(shebang(b"#!/bin/sh\n"));
    assert!(shebang(b"#!"));
    assert!(!shebang(b"#"));
    assert!(!shebang(b""));
    assert!(!shebang(b"echo hi"));
}

#[cfg(unix)]
#[test]
fn unix_set_executable_is_the_chmod_rule() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("run");
    fs::write(&f, "echo").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o640)).unwrap();
    set_executable(&f, true).unwrap();
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o777,
        0o750
    );
    let meta = fs::metadata(&f).unwrap();
    assert!(is_executable(&f, &meta));
    set_executable(&f, false).unwrap();
    assert_eq!(
        fs::metadata(&f).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[cfg(windows)]
#[test]
fn a_windows_authored_script_counts_by_shebang() {
    let env = Env::new(true);
    let dir = env.home.path().join("skill");
    fs::create_dir_all(&dir).unwrap();
    let script = dir.join("run.sh");
    let plain = dir.join("run.cmd");
    fs::write(&script, "#!/bin/sh\necho hi\n").unwrap();
    fs::write(&plain, "echo").unwrap();
    assert!(is_executable(
        &script,
        &fs::symlink_metadata(&script).unwrap()
    ));
    assert!(!is_executable(
        &plain,
        &fs::symlink_metadata(&plain).unwrap()
    ));
    assert!(recorded_under(&dir).unwrap().is_empty(), "no rows");
    // Setting what the rule already says writes no row.
    set_executable(&script, true).unwrap();
    set_executable(&plain, false).unwrap();
    assert!(recorded_under(&dir).unwrap().is_empty(), "still no rows");
}

#[cfg(windows)]
#[test]
fn the_bit_follows_a_scenery_rename_and_copy() {
    let env = Env::new(true);
    let a = env.home.path().join("a");
    let b = env.home.path().join("b");
    let c = env.home.path().join("c");
    fs::create_dir_all(&a).unwrap();
    fs::write(a.join("run"), "echo hi\n").unwrap();
    set_executable(&a.join("run"), true).unwrap();
    assert_eq!(recorded_row(&a.join("run")), Some(true));

    crate::fs_retry::rename(&a, &b).unwrap();
    let run_b = b.join("run");
    assert!(is_executable(
        &run_b,
        &fs::symlink_metadata(&run_b).unwrap()
    ));
    assert_eq!(recorded_row(&a.join("run")), None, "the old row moved");

    crate::safe_copy::copy_tree(&b, &c).unwrap();
    let run_c = c.join("run");
    assert!(is_executable(
        &run_c,
        &fs::symlink_metadata(&run_c).unwrap()
    ));

    crate::fs_retry::remove_dir_all(&b).unwrap();
    assert_eq!(recorded_row(&run_b), None, "the row for b/run is gone");
    assert_eq!(recorded_row(&run_c), Some(true), "the copy keeps its own");

    // Back to the rule: the row goes.
    set_executable(&run_c, false).unwrap();
    assert_eq!(recorded_row(&run_c), None);
}

#[cfg(windows)]
#[test]
fn rows_under_a_folder_are_matched_by_whole_components_and_without_case() {
    let env = Env::new(true);
    let ab = env.home.path().join("ab");
    fs::create_dir_all(&ab).unwrap();
    fs::write(ab.join("x"), "echo").unwrap();
    set_executable(&ab.join("x"), true).unwrap();
    // `a` is not a parent of `ab`.
    assert!(recorded_under(&env.home.path().join("a"))
        .unwrap()
        .is_empty());
    // Another case of the same folder finds the row.
    let upper = env.home.path().join("AB");
    assert_eq!(
        recorded_under(&upper).unwrap().get(Path::new("X")),
        Some(true)
    );
    // A removal through `a` leaves `ab`'s row alone; one through `AB` drops it.
    removed(&env.home.path().join("a"));
    assert_eq!(recorded_row(&ab.join("x")), Some(true));
    removed(&upper);
    assert_eq!(recorded_row(&ab.join("x")), None);
}

#[cfg(windows)]
#[test]
fn a_link_or_special_file_is_never_opened_and_reads_false() {
    use crate::reparse::Entry;
    let env = Env::new(true);
    let f = env.home.path().join("cloud.sh");
    fs::write(&f, "#!/bin/sh\n").unwrap();
    let target = f.clone();
    let _g = crate::skill_tree::tests_seam::set_classifier(move |p| {
        (p == target).then_some(Entry::OtherReparse { tag: 0x9000_001a })
    });
    assert!(!is_executable(&f, &fs::symlink_metadata(&f).unwrap()));
    assert!(set_executable(&f, true).is_err());
}

/// Removes the test home and data-dir variables for one test (under the
/// crate's environment lock) and puts them back on drop.
#[cfg(windows)]
struct NoOverride {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl NoOverride {
    fn new() -> Self {
        let lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let names = ["SCENERY_TEST_HOME", "SCENERY_TEST_DATA_DIR"];
        let saved = names.iter().map(|n| (*n, std::env::var_os(n))).collect();
        for n in names {
            std::env::remove_var(n);
        }
        forget_roots();
        NoOverride { saved, _lock: lock }
    }
}

#[cfg(windows)]
impl Drop for NoOverride {
    fn drop(&mut self) {
        forget_roots();
        for (n, v) in &self.saved {
            match v {
                Some(v) => std::env::set_var(n, v),
                None => std::env::remove_var(n),
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn a_write_with_no_override_and_no_bootstrapped_root_is_refused() {
    let _env = NoOverride::new();
    let real_db = crate::state::AppState::resolve_root_dir()
        .unwrap()
        .join("state.db")
        .into_std_path_buf();
    let real_root = real_db.parent().unwrap().to_path_buf();
    let (db_before, root_before) = (real_db.exists(), real_root.exists());
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("run");
    fs::write(&f, "echo hi").unwrap();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = set_executable(&f, true);
    }));
    let msg = r
        .expect_err("the write must be refused loudly")
        .downcast::<String>()
        .map(|s| *s)
        .unwrap_or_default();
    assert!(msg.contains("refusing"), "{msg}");
    assert_eq!(real_db.exists(), db_before, "the real state.db was touched");
    assert_eq!(
        real_root.exists(),
        root_before,
        "the real data folder was touched"
    );
    // What needs no row still works and writes nothing.
    set_executable(&f, false).unwrap();
}

#[cfg(windows)]
#[test]
fn rows_land_in_the_bootstrapped_roots_state_db() {
    let _env = NoOverride::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    crate::state::AppState::bootstrap_in(root.clone()).unwrap();
    let f = tmp.path().join("run");
    fs::write(&f, "echo hi").unwrap();
    set_executable(&f, true).unwrap();
    let conn = rusqlite::Connection::open(root.join("state.db")).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT executable FROM exec_bits WHERE path = ?1",
            [crate::path_key::stored(&f)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    drop(conn);
    before_change(tmp.path());
}

#[cfg(windows)]
#[test]
fn a_merge_copy_drops_the_stale_rows_of_what_it_overwrote() {
    let env = Env::new(true);
    let h = env.home.path();
    let (src, dest, fresh) = (h.join("src"), h.join("dest"), h.join("fresh"));
    fs::create_dir_all(src.join("scripts")).unwrap();
    fs::create_dir_all(dest.join("scripts")).unwrap();
    fs::write(dest.join("scripts/run"), "old").unwrap();
    set_executable(&dest.join("scripts/run"), true).unwrap();
    fs::write(dest.join("keep"), "mine").unwrap();
    set_executable(&dest.join("keep"), true).unwrap();
    fs::write(src.join("scripts/run"), "echo new").unwrap();
    fs::write(src.join("SKILL.md"), "---\nname: x\n---\n").unwrap();

    crate::safe_copy::copy_tree(&src, &dest).unwrap();
    let run = dest.join("scripts/run");
    assert!(!is_executable(&run, &fs::symlink_metadata(&run).unwrap()));
    assert_eq!(recorded_row(&run), None, "the stale row is gone");
    assert_eq!(
        recorded_row(&dest.join("keep")),
        Some(true),
        "not overwritten"
    );

    // Without `keep`, the merged tree hashes as a fresh copy of src.
    crate::fs_retry::remove_file(&dest.join("keep")).unwrap();
    crate::safe_copy::copy_tree(&src, &fresh).unwrap();
    assert_eq!(
        crate::skill_tree::survey(&dest).unwrap().tree_hash,
        crate::skill_tree::survey(&fresh).unwrap().tree_hash
    );
}

#[cfg(windows)]
#[test]
fn set_executable_false_clears_a_stale_row() {
    let env = Env::new(true);
    let f = env.home.path().join("run");
    fs::write(&f, "echo hi").unwrap();
    set_executable(&f, true).unwrap();
    // The file is replaced by something that is not Scenery.
    fs::write(&f, "echo other").unwrap();
    assert_eq!(recorded_row(&f), Some(true));
    set_executable(&f, false).unwrap();
    assert_eq!(recorded_row(&f), None);
    assert!(!is_executable(&f, &fs::symlink_metadata(&f).unwrap()));
    // And a `#!` file set to not executable keeps a `0` row.
    fs::write(&f, "#!/bin/sh\n").unwrap();
    set_executable(&f, false).unwrap();
    assert_eq!(recorded_row(&f), Some(false));
}

#[cfg(windows)]
#[test]
fn a_single_file_rename_and_remove_carry_the_row() {
    let env = Env::new(true);
    let h = env.home.path();
    let (a, b, c) = (h.join("a"), h.join("b"), h.join("c"));
    fs::write(&a, "echo a").unwrap();
    set_executable(&a, true).unwrap();
    crate::fs_retry::rename(&a, &b).unwrap();
    assert_eq!(recorded_row(&a), None);
    assert_eq!(recorded_row(&b), Some(true));
    // A rename onto a file with its own row replaces that row.
    fs::write(&c, "#!/bin/sh\n").unwrap();
    set_executable(&c, false).unwrap();
    fs::write(&a, "echo plain").unwrap();
    crate::fs_retry::rename(&a, &c).unwrap();
    assert_eq!(recorded_row(&c), None, "c is now the plain file");
    assert!(!is_executable(&c, &fs::symlink_metadata(&c).unwrap()));
    crate::fs_retry::remove_file(&b).unwrap();
    assert_eq!(recorded_row(&b), None);
}
