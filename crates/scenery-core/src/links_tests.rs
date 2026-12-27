#![allow(clippy::unwrap_used)]

use super::*;
use std::fs;

/// `t/target` holding a SKILL.md.
fn target_in(t: &Path) -> PathBuf {
    let target = t.join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), b"---\nname: demo\n---\n").unwrap();
    target
}

#[test]
fn dir_link_round_trips() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let link = t.path().join("link");

    create_dir_link(&target, &link).unwrap();

    assert!(is_link(&link));
    // Unix: the target as given. Windows: the junction holds the resolved
    // target (no 8.3 names, no links on the way).
    #[cfg(unix)]
    assert_eq!(
        read_target(&link).unwrap(),
        crate::path_key::normalize(&target)
    );
    #[cfg(windows)]
    assert_eq!(
        read_target(&link).unwrap(),
        crate::path_key::canonical(&target).unwrap()
    );
    assert!(points_at(&link, &target));
    assert_eq!(
        fs::read(link.join("SKILL.md")).unwrap(),
        b"---\nname: demo\n---\n"
    );
    remove_link(&link).unwrap();
    assert_eq!(classify(&link).unwrap(), Entry::Missing);
    assert!(target.join("SKILL.md").exists());
}

#[test]
fn create_dir_link_never_replaces_what_is_there() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let link = t.path().join("link");
    fs::create_dir(&link).unwrap();
    fs::write(link.join("mine.txt"), b"mine").unwrap();

    assert!(create_dir_link(&target, &link).is_err());

    assert_eq!(classify(&link).unwrap(), Entry::Dir);
    assert_eq!(fs::read(link.join("mine.txt")).unwrap(), b"mine");
}

#[cfg(windows)]
#[test]
fn windows_dir_link_is_a_junction() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let link = t.path().join("link");
    create_dir_link(&target, &link).unwrap();
    assert_eq!(classify(&link).unwrap(), Entry::Link(LinkKind::Junction));
    // The standard library reads a junction as a symlink (its tag is a name
    // surrogate), so `is_symlink` checks elsewhere see Scenery's junctions.
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    remove_link(&link).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_relative_target_is_resolved_against_the_link_folder() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let link = t.path().join("link");
    create_dir_link(Path::new("target"), &link).unwrap();
    assert!(points_at(&link, &target));
    assert!(read_target(&link).unwrap().is_absolute());
    remove_link(&link).unwrap();
}

#[cfg(windows)]
#[test]
fn junction_to_a_unc_target_fails_cleanly() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let local = target.to_string_lossy().into_owned();
    // `C:\...` as `\\localhost\C$\...`; only the failure is observed,
    // nothing is written through the share.
    let unc = format!(r"\\localhost\{}${}", &local[..1], &local[2..]);
    let link = t.path().join("link");

    let err = create_dir_link(Path::new(&unc), &link).unwrap_err();

    assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
    assert_eq!(classify(&link).unwrap(), Entry::Missing);
}

#[test]
fn remove_link_refuses_a_real_folder() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());

    let err = remove_link(&target).unwrap_err();

    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(classify(&target).unwrap(), Entry::Dir);
    assert_eq!(
        fs::read(target.join("SKILL.md")).unwrap(),
        b"---\nname: demo\n---\n"
    );
    let file = target.join("SKILL.md");
    assert_eq!(
        remove_link(&file).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(file.exists());
}

#[test]
fn points_at_is_false_for_a_dangling_link_and_a_folder() {
    let t = tempfile::tempdir().unwrap();
    let target = target_in(t.path());
    let link = t.path().join("link");
    create_dir_link(&target, &link).unwrap();
    let other = t.path().join("other");
    fs::create_dir(&other).unwrap();
    assert!(!points_at(&link, &other));
    assert!(!points_at(&other, &other));

    crate::fs_retry::remove_dir_all(&target).unwrap();
    assert!(is_link(&link));
    assert!(!points_at(&link, &target));
    remove_link(&link).unwrap();
}

#[cfg(windows)]
#[test]
fn points_at_ignores_case_and_verbatim_prefix() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("Target");
    fs::create_dir(&target).unwrap();
    let link = t.path().join("link");
    create_dir_link(&target, &link).unwrap();

    let lower = PathBuf::from(target.to_string_lossy().to_lowercase());
    assert!(points_at(&link, &lower));
    let verbatim = PathBuf::from(format!(r"\\?\{}", target.display()));
    assert!(points_at(&link, &verbatim));
    remove_link(&link).unwrap();
}

#[cfg(windows)]
#[test]
fn junction_past_max_path() {
    let t = tempfile::tempdir().unwrap();
    let mut target = t.path().join("t");
    let mut link_parent = t.path().join("l");
    while target.as_os_str().len() < 300 {
        target.push("a-folder-name-of-some-length");
        link_parent.push("a-folder-name-of-some-length");
    }
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&link_parent).unwrap();
    fs::write(target.join("SKILL.md"), b"deep").unwrap();
    let link = link_parent.join("link");
    assert!(link.as_os_str().len() > 300);

    create_dir_link(&target, &link).unwrap();

    assert_eq!(classify(&link).unwrap(), Entry::Link(LinkKind::Junction));
    assert_eq!(fs::read(link.join("SKILL.md")).unwrap(), b"deep");
    assert!(points_at(&link, &target));
    remove_link(&link).unwrap();
    assert!(target.join("SKILL.md").exists());
}

thread_local! {
    /// Makes `create_dir_link` fail on this thread.
    pub(super) static FAIL_DIR_LINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(windows)]
thread_local! {
    /// Makes `set_active`'s second rename fail on this thread.
    pub(super) static FAIL_SECOND_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The names in `dir`, sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// The one `.active.scenery-replaced-*` entry in `dir`.
fn replaced_in(dir: &Path) -> PathBuf {
    let found: Vec<String> = names_in(dir)
        .into_iter()
        .filter(|n| n.starts_with(".active.scenery-replaced-"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(is_side_name(std::ffi::OsStr::new(&found[0])));
    dir.join(&found[0])
}

#[test]
fn set_active_replaces_a_link_never_a_folder() {
    let t = tempfile::tempdir().unwrap();
    let v1 = t.path().join("versions/1");
    let v2 = t.path().join("versions/2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();
    let active = t.path().join("active");

    set_active(&v1, &active).unwrap();
    assert!(points_at(&active, &v1));
    set_active(&v2, &active).unwrap();
    assert!(points_at(&active, &v2));
    assert!(v1.exists(), "the old version folder stays");
    // Nothing is left beside it.
    assert_eq!(names_in(t.path()), ["active", "versions"]);

    // A real folder at `active` is moved aside whole, never deleted.
    let real = t.path().join("real");
    fs::create_dir(&real).unwrap();
    let real_active = real.join("active");
    fs::create_dir(&real_active).unwrap();
    fs::write(real_active.join("keep.txt"), b"keep").unwrap();

    set_active(&v2, &real_active).unwrap();

    assert!(points_at(&real_active, &v2));
    let aside = replaced_in(&real);
    assert_eq!(classify(&aside).unwrap(), Entry::Dir);
    assert_eq!(fs::read(aside.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn set_active_moves_a_plain_file_aside() {
    let t = tempfile::tempdir().unwrap();
    let v2 = t.path().join("v2");
    fs::create_dir(&v2).unwrap();
    let active = t.path().join("active");
    fs::write(&active, b"a file").unwrap();

    set_active(&v2, &active).unwrap();

    assert!(points_at(&active, &v2));
    assert_eq!(fs::read(replaced_in(t.path())).unwrap(), b"a file");
}

#[test]
fn set_active_adds_a_counter_when_the_side_name_is_taken() {
    let t = tempfile::tempdir().unwrap();
    let v2 = t.path().join("v2");
    fs::create_dir(&v2).unwrap();
    let active = t.path().join("active");
    fs::create_dir(&active).unwrap();
    fs::write(active.join("one.txt"), b"1").unwrap();
    set_active(&v2, &active).unwrap();
    // Again within the same second: the second one gets a counter.
    remove_link(&active).unwrap();
    fs::create_dir(&active).unwrap();
    fs::write(active.join("two.txt"), b"2").unwrap();
    set_active(&v2, &active).unwrap();

    let aside: Vec<String> = names_in(t.path())
        .into_iter()
        .filter(|n| n.starts_with(".active.scenery-replaced-"))
        .collect();
    assert_eq!(aside.len(), 2, "{aside:?}");
    let has = |f: &str| aside.iter().any(|n| t.path().join(n).join(f).exists());
    assert!(has("one.txt") && has("two.txt"));
}

/// Windows: the folder is moved aside, the junction to a missing target
/// fails, and the folder is moved back. Unix: the parent folder cannot be
/// written, so the move aside fails and nothing is touched (skipped as root,
/// who can write it anyway).
#[test]
fn set_active_leaves_the_folder_when_it_cannot_finish() {
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: root can write a read-only folder");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let active = t.path().join("active");
    fs::create_dir(&active).unwrap();
    fs::write(active.join("keep.txt"), b"keep").unwrap();
    let target = t.path().join("missing");
    #[cfg(unix)]
    let _restore = {
        use std::os::unix::fs::PermissionsExt;
        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        fs::set_permissions(t.path(), fs::Permissions::from_mode(0o500)).unwrap();
        Restore(t.path().to_path_buf())
    };

    let result = set_active(&target, &active);

    assert!(result.is_err());
    assert_eq!(classify(&active).unwrap(), Entry::Dir);
    assert_eq!(fs::read(active.join("keep.txt")).unwrap(), b"keep");
    #[cfg(windows)]
    assert_eq!(names_in(t.path()), ["active"]);
}

/// Every platform: the move aside succeeds, the link fails, and the folder
/// is moved back to `active` with nothing left beside it.
#[test]
fn set_active_moves_the_folder_back_when_the_link_fails() {
    let t = tempfile::tempdir().unwrap();
    let v = t.path().join("v");
    fs::create_dir(&v).unwrap();
    let active = t.path().join("active");
    fs::create_dir(&active).unwrap();
    fs::write(active.join("keep.txt"), b"keep").unwrap();

    FAIL_DIR_LINK.with(|f| f.set(true));
    let result = set_active(&v, &active);
    FAIL_DIR_LINK.with(|f| f.set(false));

    assert!(result.is_err());
    assert_eq!(classify(&active).unwrap(), Entry::Dir);
    assert_eq!(fs::read(active.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(names_in(t.path()), ["active", "v"]);
}

#[test]
fn side_names_are_recognised() {
    for n in [
        ".active.scenery-new",
        ".active.scenery-old",
        ".active.scenery-replaced-1767000000",
        ".active.scenery-replaced-1767000000-2",
        ".1.2.0.scenery-new",
    ] {
        assert!(is_side_name(std::ffi::OsStr::new(n)), "{n}");
    }
    for n in ["active", "1.2.0", ".scenery-managed.json", "SKILL.md"] {
        assert!(!is_side_name(std::ffi::OsStr::new(n)), "{n}");
    }
}

#[test]
fn a_junction_points_only_at_a_resolved_local_drive() {
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
    assert_eq!(
        drive_rest(&w(r"\\?\C:\Users\x")),
        Some(w(r"C:\Users\x").as_slice())
    );
    // What canonicalising a SUBST drive or a folder link to a share yields.
    assert_eq!(drive_rest(&w(r"\\?\UNC\server\share\x")), None);
    assert_eq!(drive_rest(&w(r"\\?\Volume{0b1c2d3e}\x")), None);
    assert_eq!(drive_rest(&w(r"C:\x")), None);
    assert_eq!(drive_rest(&w(r"\\server\share\x")), None);
}

#[cfg(windows)]
#[test]
fn set_active_keeps_the_old_link_when_the_swap_fails() {
    let t = tempfile::tempdir().unwrap();
    let v1 = t.path().join("v1");
    let v2 = t.path().join("v2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();
    let active = t.path().join("active");
    set_active(&v1, &active).unwrap();

    FAIL_SECOND_RENAME.with(|f| f.set(true));
    let result = set_active(&v2, &active);
    FAIL_SECOND_RENAME.with(|f| f.set(false));

    assert!(result.is_err());
    assert!(points_at(&active, &v1), "the old link is back");
    assert_eq!(names_in(t.path()), ["active", "v1", "v2"]);
}

#[cfg(windows)]
#[test]
fn set_active_clears_side_links_a_crash_left() {
    let t = tempfile::tempdir().unwrap();
    let v1 = t.path().join("v1");
    let v2 = t.path().join("v2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();
    let active = t.path().join("active");
    // A crash between the two renames: no `active`, both side links there.
    create_dir_link(&v1, &t.path().join(".active.scenery-old")).unwrap();
    create_dir_link(&v2, &t.path().join(".active.scenery-new")).unwrap();

    set_active(&v2, &active).unwrap();

    assert!(points_at(&active, &v2));
    assert_eq!(
        classify(&t.path().join(".active.scenery-old")).unwrap(),
        Entry::Missing
    );
    assert_eq!(
        classify(&t.path().join(".active.scenery-new")).unwrap(),
        Entry::Missing
    );
}

#[test]
fn mount_point_buffer_layout() {
    let subst: Vec<u16> = r"\??\C:\x".encode_utf16().collect();
    let print: Vec<u16> = r"C:\x".encode_utf16().collect();
    let b = mount_point_buffer(&subst, &print).unwrap();
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    assert_eq!(u32::from_le_bytes([b[0], b[1], b[2], b[3]]), 0xA000_0003);
    assert_eq!(u16_at(4), b.len() - 8, "ReparseDataLength");
    assert_eq!(u16_at(8), 0);
    assert_eq!(u16_at(10), subst.len() * 2);
    assert_eq!(u16_at(12), subst.len() * 2 + 2);
    assert_eq!(u16_at(14), print.len() * 2);
    assert_eq!(b.len(), 16 + (subst.len() + print.len() + 2) * 2);
    let long = vec![u16::from(b'a'); 9000];
    assert_eq!(
        mount_point_buffer(&long, &long).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

/// A special entry (Unix: a FIFO; Windows: an online-only file or another
/// reparse point, the same `OtherReparse` branch) is never moved or replaced.
#[cfg(unix)]
#[test]
fn set_active_never_moves_a_special_entry() {
    let t = tempfile::tempdir().unwrap();
    let v = t.path().join("v");
    fs::create_dir(&v).unwrap();
    let active = t.path().join("active");
    let c = std::ffi::CString::new(active.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: `c` is a NUL-terminated path alive for the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);

    let err = set_active(&v, &active).unwrap_err();

    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(classify(&active).unwrap(), Entry::OtherReparse { tag: 0 });
    assert_eq!(names_in(t.path()), ["active", "v"]);
    assert_eq!(
        move_aside(&active).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}
