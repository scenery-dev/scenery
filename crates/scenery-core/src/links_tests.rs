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
    assert_eq!(
        read_target(&link).unwrap(),
        crate::path_key::normalize(&target)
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
    let names: Vec<_> = fs::read_dir(t.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");

    let real = t.path().join("real-active");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("keep.txt"), b"keep").unwrap();
    let err = set_active(&v2, &real).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(classify(&real).unwrap(), Entry::Dir);
    assert_eq!(fs::read(real.join("keep.txt")).unwrap(), b"keep");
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
