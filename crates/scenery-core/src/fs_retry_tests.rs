use super::*;
use crate::reparse::{classify, Entry};
use std::cell::Cell;
use std::path::Path;

/// A folder link at `link` to `target`: a symlink on Unix, a junction made by
/// `mklink /J` on Windows (both inside the test's temp dir).
fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let ok = std::process::Command::new("cmd")
            .arg("/c")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "mklink /J failed");
    }
}

#[cfg(windows)]
fn hold(p: std::path::PathBuf, ms: u64) -> std::thread::JoinHandle<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&p)
            .unwrap();
        tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(ms));
        drop(f);
    });
    rx.recv().unwrap();
    t
}

#[cfg(windows)]
#[test]
fn rename_waits_out_a_short_hold() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    std::fs::write(&a, b"x").unwrap();
    let h = hold(a.clone(), 150);
    rename(&a, &b).unwrap();
    h.join().unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"x");
    assert!(!a.exists());
}

#[cfg(windows)]
#[test]
fn sharing_violation_beyond_the_budget_names_the_file() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    std::fs::write(&a, b"x").unwrap();
    let h = hold(a.clone(), 3000);
    let start = std::time::Instant::now();
    let err = rename(&a, &t.path().join("b")).unwrap_err();
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    let msg = err.to_string();
    assert!(msg.contains(&a.display().to_string()), "{msg}");
    assert!(msg.contains("in use"), "{msg}");
    h.join().unwrap();
}

#[cfg(windows)]
#[test]
fn remove_dir_all_clears_read_only_files() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for f in [dir.join("x.txt"), dir.join("sub").join("y.txt")] {
        std::fs::write(&f, b"x").unwrap();
        let mut perm = std::fs::metadata(&f).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&f, perm).unwrap();
    }
    remove_dir_all(&dir).unwrap();
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
}

#[cfg(windows)]
#[test]
fn remove_dir_all_leaves_a_junction_target() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let keep = outside.join("keep.txt");
    std::fs::write(&keep, b"keep").unwrap();
    // Read-only, so a removal that reached it would have to clear that first.
    let mut perm = std::fs::metadata(&keep).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&keep, perm).unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir(&dir).unwrap();
    dir_link(&outside, &dir.join("j"));
    remove_dir_all(&dir).unwrap();
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(&keep).unwrap(), b"keep");
    assert!(std::fs::metadata(&keep).unwrap().permissions().readonly());
    // Leave the temp dir removable.
    let mut perm = std::fs::metadata(&keep).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&keep, perm).unwrap();
}

#[cfg(windows)]
#[test]
fn remove_dir_all_of_a_junction_removes_only_the_junction() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let j = t.path().join("j");
    dir_link(&outside, &j);
    remove_dir_all(&j).unwrap();
    assert_eq!(classify(&j).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[cfg(windows)]
#[test]
fn remove_dir_all_removes_symlinks_as_links() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir(&dir).unwrap();
    let made = std::os::windows::fs::symlink_dir(&outside, dir.join("d")).is_ok()
        && std::os::windows::fs::symlink_file(outside.join("keep.txt"), dir.join("f")).is_ok();
    if !made {
        // Windows: creating a symlink needs the privilege or Developer Mode.
        eprintln!("symlinks cannot be created here; skipped");
        return;
    }
    remove_dir_all(&dir).unwrap();
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn unix_never_retries() {
    assert!(!is_transient(&std::io::Error::from_raw_os_error(16)));
}

#[test]
fn a_non_link_reparse_point_stops_the_removal_before_any_delete() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("a.txt"), b"a").unwrap();
    let cloud = dir.join("b").join("cloud.txt");
    std::fs::write(&cloud, b"c").unwrap();
    let err = remove_dir_all_with(&dir, |p: &Path| {
        if p == cloud {
            Ok(Entry::OtherReparse { tag: 0x9000_001A })
        } else {
            classify(p)
        }
    })
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Other);
    assert!(err.to_string().contains("cloud.txt"), "{err}");
    assert!(dir.join("a.txt").exists());
    assert!(cloud.exists());
}

#[test]
fn a_folder_that_became_a_link_after_the_check_is_removed_as_a_link() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let dir = t.path().join("dir");
    let b = dir.join("b");
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(b.join("x.txt"), b"x").unwrap();
    let asked = Cell::new(0);
    remove_dir_all_with(&dir, |p: &Path| {
        if p == b {
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                // Between the check and the delete, `b` becomes a link out.
                std::fs::remove_file(b.join("x.txt")).unwrap();
                std::fs::remove_dir(&b).unwrap();
                dir_link(&outside, &b);
                assert!(matches!(classify(&b).unwrap(), Entry::Link(_)));
            }
        }
        classify(p)
    })
    .unwrap();
    assert_eq!(asked.get(), 2);
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn remove_dir_all_never_follows_a_link_inside() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir(&dir).unwrap();
    dir_link(&outside, &dir.join("l"));
    remove_dir_all(&dir).unwrap();
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn missing_and_file_are_errors() {
    let t = tempfile::tempdir().unwrap();
    let err = remove_dir_all(&t.path().join("nope")).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    let f = t.path().join("f");
    std::fs::write(&f, b"x").unwrap();
    assert!(remove_dir_all(&f).is_err());
    assert!(f.exists());
}

#[test]
fn rename_and_removals_work_on_plain_entries() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    std::fs::write(&a, b"1").unwrap();
    std::fs::write(&b, b"2").unwrap();
    // Onto an existing file: replaced.
    rename(&a, &b).unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"1");
    remove_file(&b).unwrap();
    let d = t.path().join("d");
    std::fs::create_dir(&d).unwrap();
    std::fs::write(d.join("x"), b"x").unwrap();
    assert!(remove_dir(&d).is_err(), "not empty");
    remove_file(&d.join("x")).unwrap();
    remove_dir(&d).unwrap();
    assert_eq!(classify(&d).unwrap(), Entry::Missing);
}
