use super::*;

#[test]
fn attrs_rule() {
    assert_eq!(
        classify_attrs(0x400, 0xA000_000C, false),
        Entry::Link(LinkKind::Symlink)
    );
    assert_eq!(
        classify_attrs(0x410, 0xA000_0003, true),
        Entry::Link(LinkKind::Junction)
    );
    assert_eq!(
        classify_attrs(0x400, 0x9000_601A, false),
        Entry::OtherReparse { tag: 0x9000_601A }
    ); // cloud
    assert_eq!(classify_attrs(0x10, 0, true), Entry::Dir);
}

#[test]
fn attrs_rule_plain_entries_ignore_the_tag() {
    assert_eq!(classify_attrs(0x20, 0, false), Entry::File);
    assert_eq!(classify_attrs(0x80, 0xA000_000C, false), Entry::File);
    assert_eq!(classify_attrs(0x10, 0xA000_0003, false), Entry::Dir);
}

/// The local constants are the real Windows values, and every cloud
/// placeholder tag is reported as some other reparse point, never a link.
#[cfg(windows)]
#[test]
fn attrs_rule_uses_the_real_constants() {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    use windows_sys::Win32::System::SystemServices::{
        IO_REPARSE_TAG_APPEXECLINK, IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_1,
        IO_REPARSE_TAG_CLOUD_6, IO_REPARSE_TAG_CLOUD_F, IO_REPARSE_TAG_DEDUP,
        IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
    };
    assert_eq!(FILE_ATTRIBUTE_DIRECTORY, ATTR_DIRECTORY);
    assert_eq!(FILE_ATTRIBUTE_REPARSE_POINT, ATTR_REPARSE_POINT);
    assert_eq!(IO_REPARSE_TAG_SYMLINK, TAG_SYMLINK);
    assert_eq!(IO_REPARSE_TAG_MOUNT_POINT, TAG_MOUNT_POINT);
    let r = FILE_ATTRIBUTE_REPARSE_POINT;
    assert_eq!(
        classify_attrs(r, IO_REPARSE_TAG_SYMLINK, false),
        Entry::Link(LinkKind::Symlink)
    );
    assert_eq!(
        classify_attrs(
            r | FILE_ATTRIBUTE_DIRECTORY,
            IO_REPARSE_TAG_MOUNT_POINT,
            true
        ),
        Entry::Link(LinkKind::Junction)
    );
    for tag in [
        IO_REPARSE_TAG_CLOUD,
        IO_REPARSE_TAG_CLOUD_1,
        IO_REPARSE_TAG_CLOUD_6,
        IO_REPARSE_TAG_CLOUD_F,
        IO_REPARSE_TAG_DEDUP,
        IO_REPARSE_TAG_APPEXECLINK,
    ] {
        assert_eq!(classify_attrs(r, tag, false), Entry::OtherReparse { tag });
        assert_eq!(
            classify_attrs(r | FILE_ATTRIBUTE_DIRECTORY, tag, true),
            Entry::OtherReparse { tag }
        );
    }
}

#[test]
fn missing_file_and_dir() {
    let t = tempfile::tempdir().unwrap();
    let f = t.path().join("f.txt");
    std::fs::write(&f, b"x").unwrap();
    let d = t.path().join("d");
    std::fs::create_dir(&d).unwrap();
    assert_eq!(classify(&t.path().join("nope")).unwrap(), Entry::Missing);
    assert_eq!(
        classify(&t.path().join("nope").join("deeper")).unwrap(),
        Entry::Missing
    );
    assert_eq!(classify(&f).unwrap(), Entry::File);
    assert_eq!(classify(&d).unwrap(), Entry::Dir);
}

#[cfg(unix)]
#[test]
fn unix_symlink_is_a_link() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let l = t.path().join("l");
    std::os::unix::fs::symlink(&target, &l).unwrap();
    assert_eq!(classify(&l).unwrap(), Entry::Link(LinkKind::Symlink));
    // A dangling link is still a link, never Missing.
    let dangling = t.path().join("dangling");
    std::os::unix::fs::symlink(t.path().join("gone"), &dangling).unwrap();
    assert_eq!(classify(&dangling).unwrap(), Entry::Link(LinkKind::Symlink));
}

#[cfg(unix)]
#[test]
fn unix_fifo_is_not_a_file() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("fifo");
    let ok = std::process::Command::new("mkfifo")
        .arg(&p)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    assert_eq!(classify(&p).unwrap(), Entry::OtherReparse { tag: 0 });
}

#[cfg(windows)]
#[test]
fn junction_made_by_mklink_is_a_junction() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"keep").unwrap();
    let j = t.path().join("j");
    let ok = std::process::Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(&j)
        .arg(&target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "mklink /J failed");
    assert_eq!(classify(&j).unwrap(), Entry::Link(LinkKind::Junction));
    // Target untouched.
    assert_eq!(classify(&target).unwrap(), Entry::Dir);
    assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
    // A junction whose target is gone is still a junction, never Missing.
    std::fs::remove_file(target.join("keep.txt")).unwrap();
    std::fs::remove_dir(&target).unwrap();
    assert_eq!(classify(&j).unwrap(), Entry::Link(LinkKind::Junction));
}

#[cfg(windows)]
#[test]
fn windows_symlinks_are_links_and_spellings_agree() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("file.txt");
    std::fs::write(&file, b"x").unwrap();
    let dir = t.path().join("dir");
    std::fs::create_dir(&dir).unwrap();
    let fl = t.path().join("fl");
    std::os::windows::fs::symlink_file(&file, &fl).unwrap();
    let dl = t.path().join("dl");
    std::os::windows::fs::symlink_dir(&dir, &dl).unwrap();
    assert_eq!(classify(&fl).unwrap(), Entry::Link(LinkKind::Symlink));
    assert_eq!(classify(&dl).unwrap(), Entry::Link(LinkKind::Symlink));
    // Dangling file symlink.
    let dangling = t.path().join("dangling");
    std::os::windows::fs::symlink_file(t.path().join("gone"), &dangling).unwrap();
    assert_eq!(classify(&dangling).unwrap(), Entry::Link(LinkKind::Symlink));
    // Other spellings of the same paths: forward slashes, trailing
    // separator, already verbatim.
    let slashed = std::path::PathBuf::from(dl.to_string_lossy().replace('\\', "/"));
    assert_eq!(classify(&slashed).unwrap(), Entry::Link(LinkKind::Symlink));
    let trailing = std::path::PathBuf::from(format!("{}\\", dl.display()));
    assert_eq!(classify(&trailing).unwrap(), Entry::Link(LinkKind::Symlink));
    let v = win::verbatim(&dir).unwrap();
    assert!(v.to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(classify(&v).unwrap(), Entry::Dir);
}

#[cfg(windows)]
#[test]
fn verbatim_forms() {
    use std::path::Path;
    assert_eq!(
        win::verbatim(Path::new(r"c:/x/y/")).unwrap(),
        Path::new(r"\\?\C:\x\y")
    );
    assert_eq!(
        win::verbatim(Path::new(r"\\srv\share\a")).unwrap(),
        Path::new(r"\\?\UNC\srv\share\a")
    );
    assert_eq!(
        win::verbatim(Path::new(r"\\?\C:\x")).unwrap(),
        Path::new(r"\\?\C:\x")
    );
    let rel = win::verbatim(Path::new(r"a\..\b")).unwrap();
    let want = win::verbatim(&std::env::current_dir().unwrap().join("b")).unwrap();
    assert_eq!(rel, want);
    assert!(win::verbatim(Path::new(r"\\.\pipe\x")).is_err());
    assert!(classify(Path::new(r"\\.\pipe\x")).is_err());
}
