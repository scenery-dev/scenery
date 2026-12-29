//! Windows stat for the revoke-sweep fingerprint: one handle opened for no
//! access (attributes only: no sharing conflict, no content read, no cloud
//! file hydration), `FileBasicInfo` for the times and attributes and
//! `FileIdInfo` for the volume serial and 128-bit file id. All stable
//! `windows-sys` calls; `std::fs::Metadata` exposes neither the change time
//! nor the file id on stable Rust.
//!
//! [`entry`] reads, from that one handle, also what `std::fs::symlink_metadata`
//! or `std::fs::metadata` reads from the handle it opens itself (the same
//! open: no access, all sharing, `FILE_FLAG_BACKUP_SEMANTICS`, plus
//! `FILE_FLAG_OPEN_REPARSE_POINT` for the entry's own stat), and a plain
//! folder's final path, so the walk opens one handle per entry, not two to
//! four. Directory listing data is not used for any of it: NTFS updates it
//! lazily (a file written through an open handle or another hard link), so
//! it does not give the same facts.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileBasicInfo, FileIdInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, VOLUME_NAME_DOS,
};

/// What the fingerprint folds in for one entry.
pub(super) struct Info {
    pub attributes: u32,
    /// 100 ns ticks since 1601, as NTFS stores them.
    pub last_write: i64,
    pub change_time: i64,
    pub volume: u64,
    pub file_id: u128,
}

/// `<call> failed: os error <code>`, read right after the failing call.
fn last_error(call: &str) -> String {
    let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    format!("{call} failed: os error {code}")
}

/// Opens `p` for no access. `own_link`: open a reparse point itself, never
/// what it points to.
fn open(p: &Path, own_link: bool) -> Result<OwnedHandle, String> {
    super::count_open();
    open_uncounted(p, own_link).map_err(|e| {
        format!(
            "CreateFileW failed: os error {}",
            e.raw_os_error().unwrap_or(0)
        )
    })
}

/// [`open`] without the walk's open count, with the system error kept.
fn open_uncounted(p: &Path, own_link: bool) -> std::io::Result<OwnedHandle> {
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if own_link {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    // SAFETY: `wide` is NUL-terminated and alive for the call; null security
    // attributes and template are allowed.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle just opened and owned by nothing else;
    // the guard closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// Volume serial and file id of `p` itself (a reparse point is opened, never
/// followed; nothing is read or hydrated), for
/// `managed_paths::reparse_hold::same_folder`. Not a walk open.
pub(crate) fn identity(p: &Path) -> std::io::Result<(u64, u128)> {
    let h = open_uncounted(p, true)?;
    ids(&h).map_err(std::io::Error::other)
}

/// Volume serial and file id. `FileIdInfo` (64-bit serial, 128-bit id) where
/// the filesystem answers it, else the 32-bit serial and 64-bit index of
/// `GetFileInformationByHandle`. One filesystem always answers the same way,
/// so the same file gives the same pair on every pass.
fn ids(h: &OwnedHandle) -> Result<(u64, u128), String> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: `h` is open; the buffer is a FILE_ID_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h.as_raw_handle(),
            FileIdInfo,
            (&mut id as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok != 0 {
        return Ok((
            id.VolumeSerialNumber,
            u128::from_le_bytes(id.FileId.Identifier),
        ));
    }
    let mut bh = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `h` is open; `bh` is a writable BY_HANDLE_FILE_INFORMATION.
    let ok = unsafe { GetFileInformationByHandle(h.as_raw_handle(), &mut bh) };
    if ok == 0 {
        return Err(last_error("GetFileInformationByHandle"));
    }
    let index = (u64::from(bh.nFileIndexHigh) << 32) | u64::from(bh.nFileIndexLow);
    Ok((u64::from(bh.dwVolumeSerialNumber), u128::from(index)))
}

/// Times, attributes and identity of `p`; the failing call and its system
/// error code when it cannot be opened or queried.
pub(super) fn query(p: &Path, own_link: bool) -> Result<Info, String> {
    let h = open(p, own_link)?;
    read_info(&h)
}

/// What [`query`] reads from its handle.
fn read_info(h: &OwnedHandle) -> Result<Info, String> {
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: `h` is open; the buffer is a FILE_BASIC_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h.as_raw_handle(),
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error("GetFileInformationByHandleEx(FileBasicInfo)"));
    }
    let (volume, file_id) = ids(h)?;
    Ok(Info {
        attributes: basic.FileAttributes,
        last_write: basic.LastWriteTime,
        change_time: basic.ChangeTime,
        volume,
        file_id,
    })
}

/// What one handle tells about an entry, for the walk.
pub(super) struct Entry {
    /// `Metadata::file_type().is_symlink()`: a reparse point whose tag is a
    /// name surrogate (a symlink, a junction or a mount point).
    pub is_symlink: bool,
    /// `Metadata::is_dir()`: a folder that is not such a link.
    pub is_dir: bool,
    /// `Metadata::len()`.
    pub len: u64,
    /// What [`query`] gives.
    pub info: Info,
    /// The final path (`GetFinalPathNameByHandleW`, `VOLUME_NAME_DOS`, what
    /// `std::fs::canonicalize` returns), only when asked for and the entry is
    /// a folder that is no reparse point at all; else `None`.
    pub final_path: Option<PathBuf>,
}

/// `p` through ONE handle, opened as [`query`] opens it with `own_link`:
/// what `std::fs::symlink_metadata` (`own_link`) or `std::fs::metadata` (not
/// `own_link`) and [`query`] would each read from their own handle. Those
/// open `p` with the same access, sharing and flags (std 1.99
/// `sys::fs::windows::metadata`: access 0, `FILE_FLAG_BACKUP_SEMANTICS`, and
/// `FILE_FLAG_OPEN_REPARSE_POINT` for `symlink_metadata`; `query` sets that
/// flag only on a reparse point, and on anything else it changes nothing),
/// so they reach the same file, and std's `file_attr` is read here the same
/// way: `GetFileInformationByHandle`, then `FileAttributeTagInfo` for a
/// reparse point. `None` when any step fails: the caller then makes the
/// separate calls, which fail or fall back exactly as before (std's
/// directory-listing fallback for a locked file, its long-path form, a
/// handle query that fails).
pub(super) fn entry(p: &Path, own_link: bool, want_final: bool) -> Option<Entry> {
    let h = open(p, own_link).ok()?;
    let mut bh = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `h` is open; `bh` is a writable BY_HANDLE_FILE_INFORMATION.
    if unsafe { GetFileInformationByHandle(h.as_raw_handle(), &mut bh) } == 0 {
        return None;
    }
    let attributes = bh.dwFileAttributes;
    let reparse = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let mut tag = 0;
    if reparse {
        let mut t = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: `h` is open; the buffer is a FILE_ATTRIBUTE_TAG_INFO of the
        // size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                h.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut t as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        if t.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            tag = t.ReparseTag;
        }
    }
    // std's `FileType::new`: a name-surrogate tag makes it a link.
    let is_symlink = reparse && tag & 0x2000_0000 != 0;
    let is_dir = !is_symlink && attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let info = read_info(&h).ok()?;
    let final_path = if want_final && is_dir && !reparse {
        Some(final_path(&h)?)
    } else {
        None
    };
    Some(Entry {
        is_symlink,
        is_dir,
        len: u64::from(bh.nFileSizeLow) | (u64::from(bh.nFileSizeHigh) << 32),
        info,
        final_path,
    })
}

/// `GetFinalPathNameByHandleW(VOLUME_NAME_DOS)`, read as std's
/// `canonicalize` reads it from its own handle (grown until it fits).
fn final_path(h: &OwnedHandle) -> Option<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: `h` is open; `buf` is writable for the length passed.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                h.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(PathBuf::from(OsString::from_wide(&buf[..n])));
        }
        // Too small: `n` is the size needed, NUL included (never equal to
        // the buffer's length; grown anyway so the loop always ends).
        buf.resize(n.max(buf.len() + 1), 0);
    }
}

/// The volume serial of `p` itself (a reparse point is not followed), the
/// same number `query` gives.
pub(super) fn volume_of(p: &Path) -> Option<u64> {
    let h = open(p, true).ok()?;
    ids(&h).ok().map(|(v, _)| v)
}

/// Whether the filesystem holding `p` keeps a change time that a rewrite
/// cannot put back: NTFS and ReFS. FAT and exFAT keep none (and a 2 s
/// write time), others are not known to: the caller then counts the walk as
/// changed on every pass. A `p` that does not exist has nothing to hide:
/// true. Any other failure is returned with its system error code (the
/// caller counts it as no change time).
pub(super) fn fs_sees_rewrites(p: &Path) -> Result<bool, String> {
    let h = match open(p, true) {
        Ok(h) => h,
        Err(_) if std::fs::symlink_metadata(p).is_err() => return Ok(true),
        Err(e) => return Err(e),
    };
    let mut name = [0u16; 64];
    // SAFETY: `h` is open; `name` is writable for the length passed; the
    // optional out-parameters are null.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            h.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error("GetVolumeInformationByHandleW"));
    }
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    let fs = String::from_utf16_lossy(&name[..len]);
    Ok(fs.eq_ignore_ascii_case("NTFS") || fs.eq_ignore_ascii_case("ReFS"))
}
