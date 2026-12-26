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

#[cfg(unix)]
#[test]
fn unix_trailing_slash_does_not_follow_the_link() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let l = t.path().join("l");
    std::os::unix::fs::symlink(&target, &l).unwrap();
    let with_slash = std::path::PathBuf::from(format!("{}/", l.display()));
    assert_eq!(classify(&l).unwrap(), Entry::Link(LinkKind::Symlink));
    assert_eq!(
        classify(&with_slash).unwrap(),
        Entry::Link(LinkKind::Symlink)
    );
    let with_dot = std::path::PathBuf::from(format!("{}/.", l.display()));
    assert_eq!(classify(&with_dot).unwrap(), Entry::Link(LinkKind::Symlink));
}

#[test]
fn final_parent_or_empty_is_an_error() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("d");
    std::fs::create_dir(&d).unwrap();
    let up = d.join("..");
    assert_eq!(
        classify(&up).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        classify(std::path::Path::new("")).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}

/// A REPARSE_DATA_BUFFER for IO_REPARSE_TAG_MOUNT_POINT with `subst` as
/// its substitute name and `print` as its print name.
fn mount_buffer(subst: &str, print: &str) -> Vec<u8> {
    let s: Vec<u16> = subst.encode_utf16().collect();
    let p: Vec<u16> = print.encode_utf16().collect();
    let mut path = Vec::new();
    for u in s
        .iter()
        .chain([0u16].iter())
        .chain(p.iter())
        .chain([0u16].iter())
    {
        path.extend_from_slice(&u.to_le_bytes());
    }
    let mut b = Vec::new();
    b.extend_from_slice(&0xA000_0003u32.to_le_bytes());
    b.extend_from_slice(&((8 + path.len()) as u16).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // substitute offset
    b.extend_from_slice(&((s.len() * 2) as u16).to_le_bytes());
    b.extend_from_slice(&(((s.len() + 1) * 2) as u16).to_le_bytes()); // print offset
    b.extend_from_slice(&((p.len() * 2) as u16).to_le_bytes());
    b.extend_from_slice(&path);
    b
}

#[test]
fn mount_point_buffer_tells_a_volume_from_a_junction() {
    let guid = r"\??\Volume{0b1c2d3e-0000-0000-0000-100000000000}\";
    assert_eq!(
        mount_point_entry(&mount_buffer(r"\??\C:\t\target", r"C:\t\target")).unwrap(),
        Entry::Link(LinkKind::Junction)
    );
    assert_eq!(
        mount_point_entry(&mount_buffer(r"\??\C:\", r"C:\")).unwrap(),
        Entry::Link(LinkKind::Junction)
    );
    // A junction to a folder named through a volume path is still a junction.
    assert_eq!(
        mount_point_entry(&mount_buffer(&format!("{guid}sub"), "")).unwrap(),
        Entry::Link(LinkKind::Junction)
    );
    // The root of a volume: a volume mount point, never a link to remove.
    assert_eq!(
        mount_point_entry(&mount_buffer(guid, "")).unwrap(),
        Entry::OtherReparse { tag: 0xA000_0003 }
    );
    assert_eq!(
        mount_point_entry(&mount_buffer(&guid.to_lowercase(), "")).unwrap(),
        Entry::OtherReparse { tag: 0xA000_0003 }
    );
    // Short or inconsistent buffers are errors, never a guess.
    let good = mount_buffer(r"\??\C:\t", "");
    assert!(mount_point_entry(&good[..12]).is_err());
    assert!(mount_point_entry(&good[..good.len() - 4]).is_err());
    let mut wrong_tag = good.clone();
    wrong_tag[0] = 0x0C;
    assert!(mount_point_entry(&wrong_tag).is_err());
}

#[cfg(windows)]
#[test]
fn windows_trailing_dot_names_are_the_entry_asked_about() {
    let t = tempfile::tempdir().unwrap();
    let plain = t.path().join("x");
    std::fs::write(&plain, b"plain").unwrap();
    let target = t.path().join("target.txt");
    std::fs::write(&target, b"t").unwrap();
    // `x.` can only be made through `\\?\`.
    let dotted = std::path::PathBuf::from(format!(r"{}\x.", t.path().display()));
    let dotted_v = win::verbatim(&dotted).unwrap();
    assert!(dotted_v.to_string_lossy().ends_with(r"\x."));
    std::os::windows::fs::symlink_file(&target, &dotted_v).unwrap();
    assert_eq!(classify(&dotted).unwrap(), Entry::Link(LinkKind::Symlink));
    assert_eq!(classify(&plain).unwrap(), Entry::File);
    std::fs::remove_file(&plain).unwrap();
    assert_eq!(classify(&dotted).unwrap(), Entry::Link(LinkKind::Symlink));
    // Trailing space too.
    let spaced = std::path::PathBuf::from(format!(r"{}\y ", t.path().display()));
    std::fs::create_dir(win::verbatim(&spaced).unwrap()).unwrap();
    assert_eq!(classify(&spaced).unwrap(), Entry::Dir);
    assert_eq!(classify(&t.path().join("y")).unwrap(), Entry::Missing);
    std::fs::remove_file(&dotted_v).unwrap();
    std::fs::remove_dir(win::verbatim(&spaced).unwrap()).unwrap();
}

#[cfg(windows)]
#[test]
fn verbatim_keeps_every_name() {
    use std::path::Path;
    assert_eq!(
        win::verbatim(Path::new(r"C:\t\a.")).unwrap(),
        Path::new(r"\\?\C:\t\a.")
    );
    assert_eq!(
        win::verbatim(Path::new(r"\\?\C:\t\a.")).unwrap(),
        Path::new(r"\\?\C:\t\a.")
    );
    assert_eq!(
        win::verbatim(Path::new(r"C:\t\aux.js")).unwrap(),
        Path::new(r"\\?\C:\t\aux.js")
    );
    assert_eq!(
        win::verbatim(Path::new(r"C:\t\.\a\..\b ")).unwrap(),
        Path::new(r"\\?\C:\t\b ")
    );
    assert_eq!(
        win::verbatim(Path::new(r"\\srv\share\x.")).unwrap(),
        Path::new(r"\\?\UNC\srv\share\x.")
    );
    assert_eq!(
        win::verbatim(Path::new(r"C:\")).unwrap(),
        Path::new(r"\\?\C:\")
    );
    assert!(win::verbatim(Path::new(r"C:\..\x")).is_err());
    // A relative name is joined to the current folder, never renamed.
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        win::verbatim(Path::new("x.")).unwrap(),
        win::verbatim(&cwd).unwrap().join("x.")
    );
    assert!(win::verbatim(Path::new(r"a\y "))
        .unwrap()
        .to_string_lossy()
        .ends_with(r"\a\y "));
}

/// A mount-point reparse point set by hand on an empty temp folder with
/// `FSCTL_SET_REPARSE_POINT`; nothing is mounted and no administrator is
/// needed. The guard takes the reparse point off that one folder and then
/// removes it only if it is empty (`remove_dir`, never recursive).
#[cfg(windows)]
struct HandMadeMountPoint(std::path::PathBuf);

#[cfg(windows)]
impl HandMadeMountPoint {
    fn open(dir: &std::path::Path) -> std::os::windows::io::OwnedHandle {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            OPEN_EXISTING,
        };
        let wide: Vec<u16> = win::verbatim(dir)
            .unwrap()
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // security attributes and template are allowed.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        assert!(
            h != INVALID_HANDLE_VALUE && !h.is_null(),
            "open {}: {}",
            dir.display(),
            std::io::Error::last_os_error()
        );
        // SAFETY: `h` is a valid handle just opened and owned by nothing
        // else; the guard closes it.
        unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(h) }
    }

    fn ioctl(h: &std::os::windows::io::OwnedHandle, code: u32, input: &[u8]) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        let mut got: u32 = 0;
        // SAFETY: `h` is open; `input` is readable for the length passed; no
        // output buffer; `got` is a writable u32; no overlapped I/O.
        unsafe {
            DeviceIoControl(
                h.as_raw_handle(),
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut got,
                std::ptr::null_mut(),
            ) != 0
        }
    }

    /// Makes the empty folder `dir` and sets `buffer` on it.
    fn new(dir: &std::path::Path, buffer: &[u8]) -> Self {
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
        std::fs::create_dir(dir).unwrap();
        let guard = HandMadeMountPoint(dir.to_path_buf());
        let h = Self::open(dir);
        assert!(
            Self::ioctl(&h, FSCTL_SET_REPARSE_POINT, buffer),
            "FSCTL_SET_REPARSE_POINT: {}",
            std::io::Error::last_os_error()
        );
        guard
    }
}

#[cfg(windows)]
impl Drop for HandMadeMountPoint {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Ioctl::FSCTL_DELETE_REPARSE_POINT;
        // A REPARSE_GUID_DATA_BUFFER header for a Microsoft tag: the tag and
        // a zero data length.
        let mut header = 0xA000_0003u32.to_le_bytes().to_vec();
        header.extend_from_slice(&[0, 0, 0, 0]);
        if std::fs::symlink_metadata(&self.0).is_ok() {
            let h = Self::open(&self.0);
            Self::ioctl(&h, FSCTL_DELETE_REPARSE_POINT, &header);
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// A mount point whose target is the root of a volume (one that does not
/// exist) is not a link; the same buffer naming an ordinary folder is a
/// junction.
#[cfg(windows)]
#[test]
fn volume_mount_point_is_not_a_junction() {
    let t = tempfile::tempdir().unwrap();
    let vol = t.path().join("vol");
    let guid = r"\??\Volume{5ce0e1a7-0000-4000-8000-00000000dead}\";
    let _vol = HandMadeMountPoint::new(&vol, &mount_buffer(guid, ""));
    assert_eq!(
        classify(&vol).unwrap(),
        Entry::OtherReparse { tag: 0xA000_0003 }
    );
    let target = t.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let target_v = win::verbatim(&target).unwrap();
    let subst = format!(r"\??\{}", &target_v.to_string_lossy()[4..]);
    let print = target_v.to_string_lossy()[4..].to_string();
    let j = t.path().join("j");
    let _j = HandMadeMountPoint::new(&j, &mount_buffer(&subst, &print));
    assert_eq!(classify(&j).unwrap(), Entry::Link(LinkKind::Junction));
    assert_eq!(classify(&target).unwrap(), Entry::Dir);
}

/// `\\?\` forms other than a drive, a share or a volume (pipes, devices)
/// are refused before any metadata call.
#[cfg(windows)]
#[test]
fn verbatim_device_forms_are_refused() {
    use std::path::Path;
    for p in [r"\\?\pipe\x", r"\\?\GLOBALROOT\Device\Null", r"\\?\NUL"] {
        assert!(win::verbatim(Path::new(p)).is_err(), "{p}");
    }
    assert!(win::verbatim(Path::new(
        r"\\?\Volume{5ce0e1a7-0000-4000-8000-00000000dead}\x"
    ))
    .is_ok());
    for p in [r"\\?\pipe\x", r"\\?\GLOBALROOT\Device\Null", r"\\?\NUL"] {
        assert_eq!(
            classify(Path::new(p)).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput,
            "{p}"
        );
    }
}
