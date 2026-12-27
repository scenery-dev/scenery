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
