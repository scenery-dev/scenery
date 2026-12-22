//! Windows stat for the revoke-sweep fingerprint: one handle opened for no
//! access (attributes only: no sharing conflict, no content read, no cloud
//! file hydration), `FileBasicInfo` for the times and attributes and
//! `FileIdInfo` for the volume serial and 128-bit file id. All stable
//! `windows-sys` calls; `std::fs::Metadata` exposes neither the change time
//! nor the file id on stable Rust.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileBasicInfo, FileIdInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetVolumeInformationByHandleW, BY_HANDLE_FILE_INFORMATION,
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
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
        return Err(last_error("CreateFileW"));
    }
    // SAFETY: `h` is a valid handle just opened and owned by nothing else;
    // the guard closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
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
    let (volume, file_id) = ids(&h)?;
    Ok(Info {
        attributes: basic.FileAttributes,
        last_write: basic.LastWriteTime,
        change_time: basic.ChangeTime,
        volume,
        file_id,
    })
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
