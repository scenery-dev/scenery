//! Folder links: one copy of a skill shown in several places.
//!
//! Scenery writes a skill once and links the other places to it: Claude
//! Code's `~/.claude/skills/<slug>` links to `~/.agents/skills/<slug>`, and a
//! versioned install's `active` links to `versions/<v>`. Every folder link
//! Scenery makes, reads or removes goes through this module (a clippy rule
//! bans `std::os::unix::fs::symlink` and the Windows `symlink_dir` /
//! `symlink_file` elsewhere).
//!
//! On macOS and Linux a link is a symlink, made exactly as given (a relative
//! target stays relative). On Windows it is a junction: an unprivileged user
//! cannot make a symlink without Developer Mode, but can make a junction. A
//! junction always holds an absolute local path, so a relative target is
//! resolved against the link's folder first, and a junction made inside the
//! Scenery folder breaks if that whole folder is moved (nothing in Scenery
//! moves it). A target on another computer (`\\server\share`, a mapped
//! network drive) is refused; callers then use a copy.
//!
//! A link is handled as a link: [`remove_link`] removes only the link and
//! refuses anything that is not one, and [`set_active`] replaces an `active`
//! link but never a real folder.

use crate::reparse::{classify, Entry, LinkKind};
use std::io;
use std::path::{Path, PathBuf};

/// Debug builds: "1" makes create_dir_link fail with ERROR_PRIVILEGE_NOT_HELD (1314), so box tests reach Copy.
pub const NO_DIR_LINKS_ENV: &str = "SCENERY_TEST_NO_DIR_LINKS";

/// `ERROR_PRIVILEGE_NOT_HELD`, what Windows answers a symlink made without
/// the privilege; the test seam answers it too.
const PRIVILEGE_NOT_HELD: i32 = 1314;

/// Debug builds: whether [`NO_DIR_LINKS_ENV`] is "1". Release builds never
/// read it.
fn links_turned_off_for_test() -> bool {
    #[cfg(debug_assertions)]
    {
        std::env::var_os(NO_DIR_LINKS_ENV).is_some_and(|v| v == "1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// Unix: a symlink. Windows: a junction to the absolute, normalised `target` (CreateDirectoryW, then
/// FSCTL_SET_REPARSE_POINT with a mount-point buffer, substitute `\??\X:\...`, print `X:\...`); a
/// half-made link folder is removed on failure. A UNC or non-local target fails, which callers read as "use a copy".
///
/// Nothing at `link` is ever replaced: when anything is there the call
/// fails. On Windows the target must be an existing folder.
pub fn create_dir_link(target: &Path, link: &Path) -> io::Result<()> {
    if links_turned_off_for_test() {
        return Err(io::Error::from_raw_os_error(PRIVILEGE_NOT_HELD));
    }
    #[cfg(unix)]
    {
        #[allow(clippy::disallowed_methods)] // the one place that makes a folder link
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        win::create_junction(target, link)
    }
}

/// Removes the link itself (Unix remove_file; Windows remove_dir for a junction or directory symlink,
/// remove_file for a file symlink) through fs_retry. Anything that is not a link: InvalidInput, untouched.
///
/// The entry is classified right before it is removed, and neither call
/// follows a link: `remove_file` (unlink) fails on a real folder, and on
/// Windows `remove_dir` on a junction removes the junction, never what it
/// points at, and fails on a folder that holds anything. Nothing there:
/// `NotFound`.
pub fn remove_link(p: &Path) -> io::Result<()> {
    match classify(p)? {
        Entry::Link(kind) => {
            if link_is_dir(p, kind)? {
                crate::fs_retry::remove_dir(p)
            } else {
                crate::fs_retry::remove_file(p)
            }
        }
        Entry::Missing => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist", p.display()),
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a link, so it was left as it is", p.display()),
        )),
    }
}

/// Whether the link at `p` is removed as a folder (Windows: a junction, or a
/// symlink Windows marks as a folder). Unix: never, a link is unlinked.
fn link_is_dir(p: &Path, kind: LinkKind) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        Ok(match kind {
            LinkKind::Junction => true,
            LinkKind::Symlink => std::fs::symlink_metadata(p)?.file_type().is_symlink_dir(),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (p, kind);
        Ok(false)
    }
}

/// read_link, normalised.
///
/// Windows: a junction's target comes back as `X:\...` (the `\\?\` or `\??\`
/// form is dropped by [`crate::path_key::normalize`]).
pub fn read_target(p: &Path) -> io::Result<PathBuf> {
    let t = std::fs::read_link(p)?;
    #[cfg(windows)]
    let t = {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let w: Vec<u16> = t.as_os_str().encode_wide().collect();
        let nt: Vec<u16> = r"\??\".encode_utf16().collect();
        if w.starts_with(&nt) {
            let mut v: Vec<u16> = r"\\?\".encode_utf16().collect();
            v.extend_from_slice(&w[nt.len()..]);
            PathBuf::from(OsString::from_wide(&v))
        } else {
            t
        }
    };
    Ok(crate::path_key::normalize(&t))
}

/// `p` itself is a link (a symlink, or on Windows a junction), read without
/// following it. False when it cannot be read.
pub fn is_link(p: &Path) -> bool {
    matches!(classify(p), Ok(Entry::Link(_)))
}

/// `link` is a link whose resolved target is the same place as `target` (canonical forms, same_place).
///
/// False, never an error, for a dangling link, a missing `target` or
/// anything at `link` that is not a link. Windows: case and the `\\?\`
/// prefix do not matter.
pub fn points_at(link: &Path, target: &Path) -> bool {
    if !is_link(link) {
        return false;
    }
    match (
        crate::path_key::canonical(link),
        crate::path_key::canonical(target),
    ) {
        (Ok(a), Ok(b)) => crate::path_key::same_place(&a, &b),
        _ => false,
    }
}

/// The versioned layout's `active` link (and the `--link` version dir). Same rules as create_dir_link;
/// replaces an existing `active` link, never a real folder.
///
/// Anything at `active` that is not a link: `InvalidInput`, untouched.
///
/// Unix: an existing link is unlinked, then the symlink is made (the
/// sequence the runner has always used). Windows: the new junction is made
/// beside it as `.<name>.scenery-new`, the old link is renamed to
/// `.<name>.scenery-old`, the new one renamed into place, then the old one
/// removed. If the second rename fails the old link is renamed back, so a
/// failure leaves the link that was there. A crash between the two renames
/// leaves no `active` and the two side links: the next `set_active` for it
/// removes them (links only) before it starts, and the reconciler reads a
/// missing `active` as "not installed here" and sets it again.
pub fn set_active(version_dir: &Path, active: &Path) -> io::Result<()> {
    let existing = classify(active)?;
    match existing {
        Entry::Missing | Entry::Link(_) => {}
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a link, so Scenery did not replace it",
                    active.display()
                ),
            ))
        }
    }
    #[cfg(unix)]
    {
        if matches!(existing, Entry::Link(_)) {
            crate::fs_retry::remove_file(active)?;
        }
        create_dir_link(version_dir, active)
    }
    #[cfg(windows)]
    {
        let (new, old) = side_names(active)?;
        clear_side_link(&new)?;
        clear_side_link(&old)?;
        if matches!(existing, Entry::Missing) {
            return create_dir_link(version_dir, active);
        }
        create_dir_link(version_dir, &new)?;
        if let Err(e) = crate::fs_retry::rename(active, &old) {
            let _ = remove_link(&new);
            return Err(e);
        }
        if let Err(e) = crate::fs_retry::rename(&new, active) {
            // Put the old link back where it was.
            if crate::fs_retry::rename(&old, active).is_ok() {
                let _ = remove_link(&new);
            }
            return Err(e);
        }
        // The new link is in place; a leftover old one is cleared next time.
        let _ = remove_link(&old);
        Ok(())
    }
}

/// `.<name>.scenery-new` and `.<name>.scenery-old` beside `active`.
#[cfg(windows)]
fn side_names(active: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let name = active.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no name", active.display()),
        )
    })?;
    let side = |suffix: &str| {
        let mut n = std::ffi::OsString::from(".");
        n.push(name);
        n.push(suffix);
        active.with_file_name(n)
    };
    Ok((side(".scenery-new"), side(".scenery-old")))
}

/// Removes a side link a crash left; anything else there stops the call.
#[cfg(windows)]
fn clear_side_link(p: &Path) -> io::Result<()> {
    match classify(p)? {
        Entry::Missing => Ok(()),
        Entry::Link(_) => remove_link(p),
        _ => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is in the way and is not a link", p.display()),
        )),
    }
}

/// A `REPARSE_DATA_BUFFER` for `IO_REPARSE_TAG_MOUNT_POINT`: substitute name
/// `subst` and print name `print` (UTF-16, no NUL), each followed by a NUL in
/// the path buffer. Offsets and lengths are in bytes and leave the NULs out;
/// `ReparseDataLength` counts the four offset/length fields and the path
/// buffer. Too long for a reparse point (16 KiB): `InvalidInput`.
#[cfg(any(windows, test))]
fn mount_point_buffer(subst: &[u16], print: &[u16]) -> io::Result<Vec<u8>> {
    /// `MAXIMUM_REPARSE_DATA_BUFFER_SIZE`.
    const MAX: usize = 16 * 1024;
    let too_long = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the link's target path is too long for a folder link",
        )
    };
    let path_bytes = (subst.len() + 1 + print.len() + 1) * 2;
    let data_len = 8 + path_bytes;
    if 8 + data_len > MAX {
        return Err(too_long());
    }
    let u16_of = |n: usize| u16::try_from(n).map_err(|_| too_long());
    let mut b = Vec::with_capacity(8 + data_len);
    b.extend_from_slice(&0xA000_0003u32.to_le_bytes());
    b.extend_from_slice(&u16_of(data_len)?.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    b.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    b.extend_from_slice(&u16_of(subst.len() * 2)?.to_le_bytes());
    b.extend_from_slice(&u16_of((subst.len() + 1) * 2)?.to_le_bytes()); // PrintNameOffset
    b.extend_from_slice(&u16_of(print.len() * 2)?.to_le_bytes());
    for u in subst.iter().chain(&[0]).chain(print).chain(&[0]) {
        b.extend_from_slice(&u.to_le_bytes());
    }
    Ok(b)
}

#[cfg(windows)]
mod win {
    use super::mount_point_buffer;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetDriveTypeW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    fn not_local() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a folder link needs a folder on a drive of this computer",
        )
    }

    pub(super) fn create_junction(target: &Path, link: &Path) -> io::Result<()> {
        let target = if target.is_relative() {
            link.parent()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "the link has no parent folder")
                })?
                .join(target)
        } else {
            target.to_path_buf()
        };
        let vt = crate::reparse::verbatim_path(&target)?;
        let wide: Vec<u16> = vt.as_os_str().encode_wide().collect();
        let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
        // `\\?\X:\...`: anything else (a share, a volume) is not a drive path.
        let rest = wide
            .strip_prefix(prefix.as_slice())
            .filter(|r| {
                r.len() >= 3
                    && r[0] < 0x80
                    && (r[0] as u8).is_ascii_alphabetic()
                    && r[1] == u16::from(b':')
                    && r[2] == u16::from(b'\\')
            })
            .ok_or_else(not_local)?;
        let root: Vec<u16> = rest[..3].iter().copied().chain(Some(0)).collect();
        // SAFETY: `root` is a NUL-terminated `X:\` alive for the call.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        if !matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
            return Err(not_local());
        }
        if !std::fs::metadata(&vt)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a folder", target.display()),
            ));
        }
        let subst: Vec<u16> = r"\??\".encode_utf16().chain(rest.iter().copied()).collect();
        let buffer = mount_point_buffer(&subst, rest)?;

        let vl = crate::reparse::verbatim_path(link)?;
        std::fs::create_dir(&vl)?;
        let set = open_for_write(&vl).and_then(|h| set_reparse_point(&h, &buffer));
        if let Err(e) = set {
            // The folder was made empty by this call and nothing was set on
            // it, so it is ours to remove.
            let _ = crate::fs_retry::remove_dir(&vl);
            return Err(e);
        }
        Ok(())
    }

    /// The folder `v` itself (never followed), for writing its reparse point.
    fn open_for_write(v: &Path) -> io::Result<OwnedHandle> {
        let wide: Vec<u16> = v.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // security attributes and template are allowed.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                0,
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

    fn set_reparse_point(h: &OwnedHandle, buffer: &[u8]) -> io::Result<()> {
        let mut got: u32 = 0;
        // SAFETY: `h` is open for writing; `buffer` is readable for the
        // length passed; no output buffer; `got` is a writable u32; no
        // overlapped I/O.
        let ok = unsafe {
            DeviceIoControl(
                h.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
