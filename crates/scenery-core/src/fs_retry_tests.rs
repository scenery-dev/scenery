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
    let b = t.path().join("b");
    std::fs::write(&a, b"x").unwrap();
    let h = hold(a.clone(), 3000);
    let start = std::time::Instant::now();
    let err = rename(&a, &b).unwrap_err();
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    let msg = err.to_string();
    // The destination is named (same folder, so the source is not).
    assert!(msg.contains(&b.display().to_string()), "{msg}");
    assert!(msg.contains("in use"), "{msg}");
    assert_eq!(os_error(&err).raw_os_error(), Some(32));
    assert_eq!(err.kind(), std::io::Error::from_raw_os_error(32).kind());
    let src = std::error::Error::source(err.get_ref().unwrap()).unwrap();
    assert!(src.to_string().contains("os error 32"), "{src}");
    h.join().unwrap();
}

#[cfg(windows)]
#[test]
fn a_real_access_denied_says_what_windows_said() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    std::fs::write(&a, b"new").unwrap();
    std::fs::write(&b, b"old").unwrap();
    set_read_only(&b, true);
    let err = rename(&a, &b).unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains("in use"), "{msg}");
    assert!(msg.contains(&b.display().to_string()), "{msg}");
    assert!(msg.contains("os error 5"), "{msg}");
    assert_eq!(os_error(&err).raw_os_error(), Some(5));
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read(&b).unwrap(), b"old");
    set_read_only(&b, false);
}

#[test]
fn the_final_error_keeps_the_os_error() {
    for code in [32, 33] {
        let err = exhausted("C:\\x\\p", std::io::Error::from_raw_os_error(code));
        assert_eq!(
            err.to_string(),
            "C:\\x\\p is in use by another program (tried for about a second)"
        );
        assert_eq!(os_error(&err).raw_os_error(), Some(code));
        assert_eq!(err.kind(), std::io::Error::from_raw_os_error(code).kind());
    }
    let os = std::io::Error::from_raw_os_error(5);
    let os_text = os.to_string();
    let err = exhausted("C:\\x\\p", std::io::Error::from_raw_os_error(5));
    assert_eq!(
        err.to_string(),
        format!("C:\\x\\p: {os_text} (tried for about a second)")
    );
    assert_eq!(os_error(&err).raw_os_error(), Some(5));
    assert_eq!(err.kind(), os.kind());
    // An error returned as it was is its own OS error.
    let plain = std::io::Error::from_raw_os_error(2);
    assert_eq!(os_error(&plain).raw_os_error(), Some(2));
}

#[test]
fn a_rename_names_the_destination_and_a_source_elsewhere() {
    let d = Path::new("dir");
    assert_eq!(
        rename_label(&d.join("t.tmp"), &d.join("f")),
        d.join("f").display().to_string()
    );
    let other = Path::new("other").join("t.tmp");
    let label = rename_label(&other, &d.join("f"));
    assert!(
        label.starts_with(&d.join("f").display().to_string()),
        "{label}"
    );
    assert!(label.contains(&other.display().to_string()), "{label}");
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
    assert!(is_reparse_refusal(&err), "the refusal is recognisable");
    assert!(!is_reparse_refusal(&std::io::Error::other("x")));
    assert!(dir.join("a.txt").exists());
    assert!(cloud.exists());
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

#[cfg(windows)]
fn set_read_only(p: &Path, on: bool) {
    // `attrib /L` acts on a link itself, never its target.
    let ok = std::process::Command::new("attrib")
        .arg(if on { "+r" } else { "-r" })
        .arg(p)
        .arg("/L")
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "attrib failed");
}

#[cfg(windows)]
#[test]
fn remove_dir_all_deletes_read_only_folders() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir_all(dir.join("sub").join("deeper")).unwrap();
    std::fs::write(dir.join("sub").join("deeper").join("y.txt"), b"y").unwrap();
    set_read_only(&dir.join("sub").join("deeper").join("y.txt"), true);
    set_read_only(&dir.join("sub").join("deeper"), true);
    set_read_only(&dir.join("sub"), true);
    set_read_only(&dir, true);
    remove_dir_all(&dir).unwrap();
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
}

#[cfg(windows)]
#[test]
fn remove_dir_all_of_a_link_root_removes_only_the_link() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let keep = outside.join("keep.txt");
    std::fs::write(&keep, b"keep").unwrap();
    // A read-only junction.
    let j = t.path().join("j");
    dir_link(&outside, &j);
    set_read_only(&j, true);
    remove_dir_all(&j).unwrap();
    assert_eq!(classify(&j).unwrap(), Entry::Missing);
    // A folder symlink and a file symlink, where they can be made.
    let ds = t.path().join("ds");
    let fs_ = t.path().join("fs");
    if std::os::windows::fs::symlink_dir(&outside, &ds).is_ok()
        && std::os::windows::fs::symlink_file(&keep, &fs_).is_ok()
    {
        remove_dir_all(&ds).unwrap();
        remove_dir_all(&fs_).unwrap();
        assert_eq!(classify(&ds).unwrap(), Entry::Missing);
        assert_eq!(classify(&fs_).unwrap(), Entry::Missing);
    } else {
        // Windows: creating a symlink needs the privilege or Developer Mode.
        eprintln!("symlinks cannot be created here; that part skipped");
    }
    assert_eq!(std::fs::read(&keep).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn a_folder_swapped_for_a_link_after_its_check_is_removed_as_the_link() {
    // The classifier stands in for a folder replaced by a link right after
    // it was classified, and for every later classify of it seeing a folder:
    // the removal must still never delete through the link.
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir_all(outside.join("inner")).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    std::fs::write(outside.join("inner").join("keep2.txt"), b"keep").unwrap();
    let dir = t.path().join("dir");
    let b = dir.join("b");
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(b.join("x.txt"), b"x").unwrap();
    std::fs::write(dir.join("a.txt"), b"a").unwrap();
    let swapped = Cell::new(false);
    remove_dir_all_with(&dir, |p: &Path| {
        if p == b {
            if !swapped.get() {
                assert_eq!(classify(p).unwrap(), Entry::Dir);
                std::fs::remove_file(b.join("x.txt")).unwrap();
                std::fs::remove_dir(&b).unwrap();
                dir_link(&outside, &b);
                assert!(matches!(classify(&b).unwrap(), Entry::Link(_)));
                swapped.set(true);
            }
            return Ok(Entry::Dir);
        }
        classify(p)
    })
    .unwrap();
    assert!(swapped.get());
    assert_eq!(classify(&dir).unwrap(), Entry::Missing);
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(
        std::fs::read(outside.join("inner").join("keep2.txt")).unwrap(),
        b"keep"
    );
}

/// A removal that met a sharing violation may have gone through anyway
/// (the holder let go as the call returned): a later attempt that finds
/// nothing there is done, not an error. A rename gets no such pass, and a
/// first attempt that finds nothing is still `NotFound`.
#[cfg(windows)]
#[test]
fn a_retried_removal_that_finds_nothing_left_succeeded() {
    let sharing = || io::Error::from_raw_os_error(32);
    let gone = || io::Error::from(io::ErrorKind::NotFound);
    let mut calls = 0;
    let out = retry_remove(String::new, false, || {
        calls += 1;
        Err(if calls == 1 { sharing() } else { gone() })
    });
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(calls, 2);

    let first = retry_remove(String::new, false, || Err(gone()));
    assert_eq!(first.unwrap_err().kind(), io::ErrorKind::NotFound);

    let mut calls = 0;
    let rename = retry(String::new, false, || {
        calls += 1;
        Err(if calls == 1 { sharing() } else { gone() })
    });
    assert_eq!(rename.unwrap_err().kind(), io::ErrorKind::NotFound);
}
