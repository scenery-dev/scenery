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

use std::path::Path;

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

/// From symlink_metadata; on Windows FILE_ATTRIBUTE_REPARSE_POINT and the tag read through a
/// handle opened with FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS. Never follows anything.
pub fn classify(p: &Path) -> std::io::Result<Entry> {
    #[cfg(windows)]
    {
        win::classify(p)
    }
    #[cfg(unix)]
    {
        let m = match std::fs::symlink_metadata(p) {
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

/// Pure rule, tested everywhere: IO_REPARSE_TAG_SYMLINK -> Link(Symlink), IO_REPARSE_TAG_MOUNT_POINT ->
/// Link(Junction), any other tag -> OtherReparse; no reparse attribute -> File or Dir.
pub fn classify_attrs(attributes: u32, tag: u32, is_dir: bool) -> Entry {
    if attributes & ATTR_REPARSE_POINT == 0 {
        return if is_dir || attributes & ATTR_DIRECTORY != 0 {
            Entry::Dir
        } else {
            Entry::File
        };
    }
    match tag {
        TAG_SYMLINK => Entry::Link(LinkKind::Symlink),
        TAG_MOUNT_POINT => Entry::Link(LinkKind::Junction),
        tag => Entry::OtherReparse { tag },
    }
}

#[cfg(windows)]
mod win {
    use super::{classify_attrs, Entry, ATTR_DIRECTORY, ATTR_REPARSE_POINT};
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileAttributeTagInfo, GetFileInformationByHandleEx, GetFullPathNameW,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    /// `p` made absolute ([`full_path`], which does not touch the disk)
    /// with the `\\?\` (drive) or `\\?\UNC\` (share) prefix and no trailing
    /// separator. A device path (`\\.\`) or another form that cannot carry the
    /// prefix is refused.
    pub(super) fn verbatim(p: &Path) -> io::Result<PathBuf> {
        let plain = crate::path_key::normalize(&full_path(p)?);
        let w: Vec<u16> = plain.as_os_str().encode_wide().collect();
        let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let out: Vec<u16> = if w.starts_with(&units(r"\\?\")) {
            w
        } else if w.starts_with(&units(r"\\.\")) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a device path is not a file or folder",
            ));
        } else if w.starts_with(&units(r"\\")) {
            [units(r"\\?\UNC\"), w[2..].to_vec()].concat()
        } else if w.len() >= 3 && w[1] == b':' as u16 && w[2] == b'\\' as u16 {
            [units(r"\\?\"), w].concat()
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path could not be made absolute",
            ));
        };
        Ok(PathBuf::from(OsString::from_wide(&out)))
    }

    /// `GetFullPathNameW`: a string operation that never touches the disk
    /// (resolves `.`, `..` and the current folder; `std::path::absolute` is
    /// past the crate's minimum Rust version). It is the one call that takes
    /// the path as given, since a relative path cannot carry `\\?\`.
    fn full_path(p: &Path) -> io::Result<PathBuf> {
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        if wide.len() == 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty path"));
        }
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
        let info = match tag_info(&v) {
            Ok(i) => i,
            // Gone between the two reads.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(e) => return Err(e),
        };
        Ok(classify_attrs(
            info.FileAttributes,
            info.ReparseTag,
            info.FileAttributes & ATTR_DIRECTORY != 0,
        ))
    }

    /// Attributes and reparse tag of `v` itself (a reparse point is opened,
    /// never followed), from a handle opened for attributes only.
    fn tag_info(v: &Path) -> io::Result<FILE_ATTRIBUTE_TAG_INFO> {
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
        let h = unsafe { OwnedHandle::from_raw_handle(h) };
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
}

#[cfg(test)]
#[path = "reparse_tests.rs"]
mod tests;
