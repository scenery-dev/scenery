//! What a path is, without following it.
//!
//! [`classify`] says whether a path is missing, a plain file, a folder, a
//! link (a symlink, or on Windows a junction) or some other reparse point
//! (on Windows a cloud placeholder, a deduplicated or tiered file, an app
//! execution alias and so on). It never follows the path itself: the last
//! component is read as it is. Walks, copies and removals decide through it,
//! so Scenery never deletes or writes through a link.
//!
//! A path that does not exist is [`Entry::Missing`]; a path whose metadata
//! cannot be read is an error, never a guess. On Unix a FIFO, socket or
//! device is none of file, folder or link: it is reported as
//! `OtherReparse { tag: 0 }`, so a caller leaves it alone as it would any
//! other entry it does not know how to handle.
//!
//! On Windows the reparse tag is read through a handle opened with
//! `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` for
//! attributes only, so the reparse point itself is opened (a cloud
//! placeholder is not hydrated, a link is not followed). Every Win32 call
//! gets a `\\?\`-prefixed absolute path.
//!
//! Online-only files (Plan 3 ruling, 2026-12-27). Whether a normal process
//! sees a cloud placeholder's reparse point at all is not settled (Windows
//! may hide it from everything but the sync engine), so "online-only" is
//! decided by attributes every process sees: `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`,
//! `FILE_ATTRIBUTE_RECALL_ON_OPEN` or `FILE_ATTRIBUTE_OFFLINE` on the entry
//! itself. Such an entry (file or folder) is `OtherReparse` with its cloud
//! tag when one is visible, otherwise with `IO_REPARSE_TAG_CLOUD`, whether
//! or not a reparse point is visible on it; [`is_online_only`] tells it
//! apart. An entry with a cloud-files tag and none of those attributes is a
//! hydrated file or folder and is reported as plain. Every other non-link
//! tag (dedup, app execution alias, a volume mount point and so on) stays
//! `OtherReparse`. The rule is verified against real OneDrive only in the
//! owner's VM check.

use std::path::{Component, Path, PathBuf};

/// A link [`classify`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// A symbolic link (Unix, or Windows `IO_REPARSE_TAG_SYMLINK`).
    Symlink,
    /// A Windows junction (`IO_REPARSE_TAG_MOUNT_POINT`).
    Junction,
}

/// What a path is, read without following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// Nothing is there.
    Missing,
    /// A plain file.
    File,
    /// A plain folder.
    Dir,
    /// A link: never followed, never written or deleted through.
    Link(LinkKind),
    /// Any other reparse point, with its tag (Windows: cloud placeholders and
    /// the rest). On Unix, tag 0: a FIFO, socket or device.
    OtherReparse { tag: u32 },
}

/// `FILE_ATTRIBUTE_DIRECTORY`.
const ATTR_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const ATTR_REPARSE_POINT: u32 = 0x400;
/// `IO_REPARSE_TAG_SYMLINK`.
const TAG_SYMLINK: u32 = 0xA000_000C;
/// `IO_REPARSE_TAG_MOUNT_POINT` (a junction).
const TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// `IO_REPARSE_TAG_CLOUD`, the generic cloud-files tag; the family is this
/// value with any of bits 12-15 set (`IO_REPARSE_TAG_CLOUD_1` to `_F`).
pub const TAG_CLOUD: u32 = 0x9000_001A;
/// `FILE_ATTRIBUTE_OFFLINE`.
const ATTR_OFFLINE: u32 = 0x1000;
/// `FILE_ATTRIBUTE_RECALL_ON_OPEN`.
const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
/// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
/// Any of these on an entry makes it online-only.
const ATTRS_ONLINE_ONLY: u32 = ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS;

/// Whether `tag` is one of the cloud-files tags (`IO_REPARSE_TAG_CLOUD` and
/// `IO_REPARSE_TAG_CLOUD_1` through `_F`).
pub fn is_cloud_tag(tag: u32) -> bool {
    tag & !0xF000 == TAG_CLOUD
}

/// Whether [`classify`] reported an online-only file or folder (see the
/// module doc): the only `OtherReparse` entries that carry a cloud tag.
pub fn is_online_only(entry: &Entry) -> bool {
    matches!(entry, Entry::OtherReparse { tag } if is_cloud_tag(*tag))
}

/// From symlink_metadata; on Windows FILE_ATTRIBUTE_REPARSE_POINT and the tag read through a
/// handle opened with FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS. Never follows anything.
pub fn classify(p: &Path) -> std::io::Result<Entry> {
    let p = entry_path(p)?;
    #[cfg(windows)]
    {
        win::classify(&p)
    }
    #[cfg(unix)]
    {
        let m = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(e) => return Err(e),
        };
        let t = m.file_type();
        Ok(if t.is_symlink() {
            Entry::Link(LinkKind::Symlink)
        } else if t.is_dir() {
            Entry::Dir
        } else if t.is_file() {
            Entry::File
        } else {
            Entry::OtherReparse { tag: 0 }
        })
    }
}

/// `p` rebuilt from its components, so the system call is asked about the
/// entry itself: no trailing separator (with one, `lstat` follows a link)
/// and no `.` components. An empty path, or one whose final component is
/// `..`, names no entry of its own and is an error.
fn entry_path(p: &Path) -> std::io::Result<PathBuf> {
    let mut out = PathBuf::new();
    let mut ends_in_parent = false;
    for c in p.components() {
        match c {
            Component::CurDir => continue,
            Component::ParentDir => ends_in_parent = true,
            _ => ends_in_parent = false,
        }
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        return Err(invalid("an empty path names no entry"));
    }
    if ends_in_parent {
        return Err(invalid("a path ending in `..` names no entry of its own"));
    }
    Ok(out)
}

/// Windows: `p` in the `\\?\` form [`classify`] hands to Win32 (see
/// `win::verbatim`), for the other modules that call Win32 on a path.
#[cfg(windows)]
pub(crate) fn verbatim_path(p: &Path) -> std::io::Result<PathBuf> {
    win::verbatim(p)
}

fn invalid(why: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, why)
}

/// Pure rule, tested everywhere. With the reparse attribute:
/// IO_REPARSE_TAG_SYMLINK -> Link(Symlink), IO_REPARSE_TAG_MOUNT_POINT ->
/// Link(Junction). Then an online-only attribute (RECALL_ON_DATA_ACCESS,
/// RECALL_ON_OPEN, OFFLINE) -> OtherReparse with the visible cloud tag, else
/// IO_REPARSE_TAG_CLOUD, reparse attribute or not. A cloud tag without those
/// attributes (hydrated) -> File or Dir; any other tag -> OtherReparse; no
/// reparse attribute -> File or Dir.
pub fn classify_attrs(attributes: u32, tag: u32, is_dir: bool) -> Entry {
    let reparse = attributes & ATTR_REPARSE_POINT != 0;
    if reparse {
        match tag {
            TAG_SYMLINK => return Entry::Link(LinkKind::Symlink),
            TAG_MOUNT_POINT => return Entry::Link(LinkKind::Junction),
            _ => {}
        }
    }
    if attributes & ATTRS_ONLINE_ONLY != 0 {
        return Entry::OtherReparse {
            tag: if reparse && is_cloud_tag(tag) {
                tag
            } else {
                TAG_CLOUD
            },
        };
    }
    if reparse && !is_cloud_tag(tag) {
        return Entry::OtherReparse { tag };
    }
    if is_dir || attributes & ATTR_DIRECTORY != 0 {
        Entry::Dir
    } else {
        Entry::File
    }
}

/// An `IO_REPARSE_TAG_MOUNT_POINT` entry told apart by its reparse data (a
/// `REPARSE_DATA_BUFFER`, as `FSCTL_GET_REPARSE_POINT` returns it): a
/// substitute name that is the root of a volume (`\??\Volume{..}\`) is a
/// volume mount point, reported as `OtherReparse` with the mount-point tag
/// so it is never removed as a link; anything else is a junction. A buffer
/// that is short or inconsistent is an error, never a guess.
#[cfg_attr(not(windows), allow(dead_code))]
fn mount_point_entry(buf: &[u8]) -> std::io::Result<Entry> {
    let bad = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the junction's reparse data could not be read",
        )
    };
    let u16_at = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]) as usize;
    if buf.len() < 16 {
        return Err(bad());
    }
    if u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) != TAG_MOUNT_POINT {
        return Err(bad());
    }
    let end = 8 + u16_at(4);
    if end > buf.len() || end < 16 {
        return Err(bad());
    }
    let (offset, len) = (u16_at(8), u16_at(10));
    let names = &buf[16..end];
    if offset % 2 != 0 || len % 2 != 0 || offset + len > names.len() {
        return Err(bad());
    }
    let units: Vec<u16> = names[offset..offset + len]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let subst = String::from_utf16_lossy(&units).to_ascii_lowercase();
    let volume_root = subst
        .strip_prefix(r"\??\volume{")
        .and_then(|rest| rest.split_once('}'))
        .is_some_and(|(guid, after)| !guid.contains('\\') && (after.is_empty() || after == r"\"));
    Ok(if volume_root {
        Entry::OtherReparse {
            tag: TAG_MOUNT_POINT,
        }
    } else {
        Entry::Link(LinkKind::Junction)
    })
}

#[cfg(windows)]
mod win {
    use super::{
        classify_attrs, invalid, mount_point_entry, Entry, ATTR_DIRECTORY, ATTR_REPARSE_POINT,
        TAG_MOUNT_POINT,
    };
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileAttributeTagInfo, GetFileInformationByHandleEx, GetFullPathNameW,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        MAXIMUM_REPARSE_DATA_BUFFER_SIZE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// `p` as a `\\?\` (drive) or `\\?\UNC\` (share) path with every name
    /// kept exactly as written: Win32 would strip a trailing dot or space
    /// from a name and read `aux.js` as a device, `\\?\` does neither. Only
    /// separators are fixed, `.` components dropped, `..` taken off the name
    /// before it (never above the root) and a trailing separator dropped. A
    /// relative path is joined to the current folder (or, for `C:x` and
    /// `\x`, that drive's current folder or root); no name of `p` ever goes
    /// through `GetFullPathNameW`. A device path (`\\.\`, or a `\\?\` form
    /// other than a drive, a share or `Volume{..}`, such as a pipe) is refused.
    pub(super) fn verbatim(p: &Path) -> io::Result<PathBuf> {
        let abs = absolute(p)?;
        let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let mut head: Option<Vec<u16>> = None;
        let mut names: Vec<&OsStr> = Vec::new();
        for c in abs.components() {
            match c {
                Component::Prefix(pc) => {
                    head = Some(match pc.kind() {
                        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                            units(&format!(r"\\?\{}:", (d as char).to_ascii_uppercase()))
                        }
                        Prefix::UNC(s, sh) | Prefix::VerbatimUNC(s, sh) => [
                            units(r"\\?\UNC\"),
                            s.encode_wide().collect(),
                            units(r"\"),
                            sh.encode_wide().collect(),
                        ]
                        .concat(),
                        // Only a volume (`\\?\Volume{..}`); a pipe, `GLOBALROOT`
                        // or another device is never handed to a metadata call.
                        Prefix::Verbatim(x)
                            if x.to_string_lossy()
                                .to_ascii_lowercase()
                                .starts_with("volume{") =>
                        {
                            [units(r"\\?\"), x.encode_wide().collect()].concat()
                        }
                        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => {
                            return Err(invalid("a device path is not a file or folder"))
                        }
                    })
                }
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir => {
                    if names.pop().is_none() {
                        return Err(invalid("the path goes above its root"));
                    }
                }
                Component::Normal(n) => names.push(n),
            }
        }
        let mut out = head.ok_or_else(|| invalid("the path could not be made absolute"))?;
        out.extend(units(r"\"));
        for (i, n) in names.iter().enumerate() {
            if i > 0 {
                out.extend(units(r"\"));
            }
            out.extend(n.encode_wide());
        }
        Ok(PathBuf::from(OsString::from_wide(&out)))
    }

    /// `p` if absolute; otherwise its components pushed onto the folder it
    /// is relative to. Only that base comes from the system.
    fn absolute(p: &Path) -> io::Result<PathBuf> {
        if p.is_absolute() {
            return Ok(p.to_path_buf());
        }
        let mut comps = p.components().peekable();
        let mut base = match comps.peek() {
            Some(Component::Prefix(pc)) => {
                // `C:x`: that drive's current folder.
                let head = pc.as_os_str().to_os_string();
                comps.next();
                full_path(Path::new(&head))?
            }
            Some(Component::RootDir) => {
                // `\x`: the root of the current drive.
                comps.next();
                full_path(Path::new(r"\"))?
            }
            _ => std::env::current_dir()?,
        };
        for c in comps {
            base.push(c.as_os_str());
        }
        Ok(base)
    }

    /// `GetFullPathNameW` (a string operation that never touches the disk),
    /// only ever for a bare drive (`C:`) or `\`, so no name is renamed.
    fn full_path(p: &Path) -> io::Result<PathBuf> {
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf: Vec<u16> = vec![0; 512];
        loop {
            // SAFETY: `wide` is NUL-terminated and alive for the call; `buf`
            // is writable for the length passed; the file-part pointer is null.
            let n = unsafe {
                GetFullPathNameW(
                    wide.as_ptr(),
                    buf.len() as u32,
                    buf.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            } as usize;
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < buf.len() {
                buf.truncate(n);
                return Ok(PathBuf::from(OsString::from_wide(&buf)));
            }
            // Too small: `n` is the length needed, NUL included.
            buf = vec![0; n];
        }
    }

    pub(super) fn classify(p: &Path) -> io::Result<Entry> {
        let v = verbatim(p)?;
        let m = match std::fs::symlink_metadata(&v) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(e) => return Err(e),
        };
        let attrs = m.file_attributes();
        if attrs & ATTR_REPARSE_POINT == 0 {
            return Ok(classify_attrs(attrs, 0, attrs & ATTR_DIRECTORY != 0));
        }
        let h = match open_itself(&v) {
            Ok(h) => h,
            // Gone between the two reads.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(e) => return Err(e),
        };
        let info = tag_info(&h)?;
        let entry = classify_attrs(
            info.FileAttributes,
            info.ReparseTag,
            info.FileAttributes & ATTR_DIRECTORY != 0,
        );
        if info.FileAttributes & ATTR_REPARSE_POINT != 0 && info.ReparseTag == TAG_MOUNT_POINT {
            return mount_point_entry(&reparse_data(&h)?);
        }
        Ok(entry)
    }

    /// `v` itself (a reparse point is opened, never followed), for
    /// attributes only.
    fn open_itself(v: &Path) -> io::Result<OwnedHandle> {
        let wide: Vec<u16> = v.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // security attributes and template are allowed.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `h` is a valid handle just opened and owned by nothing
        // else; the guard closes it on every path.
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }

    /// Attributes and reparse tag through the open handle.
    fn tag_info(h: &OwnedHandle) -> io::Result<FILE_ATTRIBUTE_TAG_INFO> {
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: `h` is open; the buffer is a FILE_ATTRIBUTE_TAG_INFO of the
        // size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                h.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    /// The reparse data of the open reparse point (`FSCTL_GET_REPARSE_POINT`,
    /// which needs no access right beyond the open).
    fn reparse_data(h: &OwnedHandle) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
        let mut got: u32 = 0;
        // SAFETY: `h` is open; no input buffer; `buf` is writable for the
        // length passed; `got` is a writable u32; no overlapped I/O.
        let ok = unsafe {
            DeviceIoControl(
                h.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                std::ptr::null(),
                0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(got as usize);
        Ok(buf)
    }
}

#[cfg(test)]
#[path = "reparse_tests.rs"]
mod tests;
