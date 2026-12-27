//! Renames and removals that wait out a file another program holds.
//!
//! On Windows a rename or delete fails for a moment whenever another program
//! has the file open: Defender scanning it, the search indexer, an editor
//! saving. Every rename and tree removal in Scenery goes through this module
//! (a clippy rule bans `std::fs::rename` and `std::fs::remove_dir_all`
//! elsewhere), which retries such failures for about a second and then fails
//! with an error naming the path.
//!
//! On macOS and Linux nothing changes: [`rename`], [`remove_file`],
//! [`remove_dir`] and [`remove_dir_all`] are exactly the `std::fs` calls, with
//! no retry and the same errors.
//!
//! [`remove_dir_all`] on Windows is Scenery's own walk, through
//! [`crate::reparse::classify`]: it never follows a link at the path or
//! inside it (a link is removed as a link), it refuses the whole tree when
//! any entry in it is another kind of reparse point (a cloud placeholder, a
//! volume mount point and so on) before anything is deleted, and it clears
//! `FILE_ATTRIBUTE_READONLY` on each entry of the tree (never on a link's
//! target) before deleting it.

// This module is the one place the banned calls are made.
#![allow(clippy::disallowed_methods)]

use std::io;
use std::path::Path;

#[cfg(any(windows, test))]
use crate::reparse::{Entry, LinkKind};

/// The waits between the 10 attempts (about 1.1 s in all).
pub const RETRY_WAITS_MS: [u64; 9] = [10, 20, 40, 80, 160, 200, 200, 200, 200];

/// `ERROR_DIR_NOT_EMPTY`.
#[cfg(windows)]
const DIR_NOT_EMPTY: i32 = windows_sys::Win32::Foundation::ERROR_DIR_NOT_EMPTY as i32;

/// Windows: ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33), ERROR_ACCESS_DENIED (5) on a
/// rename or delete, ERROR_DIR_NOT_EMPTY (145) right after a child delete. Unix: never.
///
/// `ERROR_ACCESS_DENIED` is retried because Defender and a pending delete
/// report it for a moment, so a real permission error takes about a second to
/// fail. `ERROR_DIR_NOT_EMPTY` is only retried by [`remove_dir_all`], after it
/// deleted the folder's children (a child whose delete is still pending keeps
/// the folder from being removed for a moment); [`remove_dir`] does not retry
/// it, so a caller asking "remove this folder if it is empty" gets its answer
/// at once.
pub fn is_transient(e: &io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
        };
        matches!(
            e.raw_os_error(),
            Some(c) if c == ERROR_SHARING_VIOLATION as i32
                || c == ERROR_LOCK_VIOLATION as i32
                || c == ERROR_ACCESS_DENIED as i32
                || c == DIR_NOT_EMPTY
        )
    }
    #[cfg(not(windows))]
    {
        let _ = e;
        false
    }
}

/// The final error names the path: "<path> is in use by another program (tried for about a second)".
///
/// Unix: exactly `std::fs::rename`. Windows: `std::fs::rename` (which
/// replaces an existing file at `to`, and moves a link as a link), retried
/// while the failure [`is_transient`]; the path named is `from`.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry(from, false, || std::fs::rename(from, to))
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

/// Never follows a link at `p` or inside it (a link is removed as a link). Windows: clears
/// FILE_ATTRIBUTE_READONLY on each entry before deleting it; a non-link reparse point anywhere in the
/// tree fails the call with ErrorKind::Other naming that entry, before anything is deleted.
///
/// Unix: exactly `std::fs::remove_dir_all` (which removes a link at `p`
/// itself and never follows one inside).
///
/// Windows, in two passes: the first walks the whole tree top-down (going
/// only into plain folders) and fails on any non-link reparse point; the
/// second walks it again and deletes, classifying every entry once more as it
/// reaches it, so an entry that became a link since the first pass is removed
/// as a link and never descended into, and one that became another reparse
/// point fails the call there. A link at `p` itself is removed as a link.
pub fn remove_dir_all(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        remove_tree(p, &crate::reparse::classify)
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_dir_all(p)
    }
}

/// Unix: exactly `std::fs::remove_file`. Windows: retried while the failure
/// [`is_transient`]; the final error names `p`.
pub fn remove_file(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry(p, false, || std::fs::remove_file(p))
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(p)
    }
}

/// Unix: exactly `std::fs::remove_dir`. Windows: retried while the failure
/// [`is_transient`], except `ERROR_DIR_NOT_EMPTY`, which is returned at once;
/// the final error names `p`.
pub fn remove_dir(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry(p, false, || std::fs::remove_dir(p))
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_dir(p)
    }
}

/// [`remove_dir_all`]'s Windows walk with the classifier given, so a test can
/// stand in a reparse point no test can make.
#[cfg(test)]
fn remove_dir_all_with(p: &Path, classify: impl Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    remove_tree(p, &classify)
}

/// `op` until it succeeds, fails for good, or [`RETRY_WAITS_MS`] runs out.
/// `ERROR_DIR_NOT_EMPTY` counts as transient only with `dir_not_empty`.
#[cfg(any(windows, test))]
fn retry(
    path: &Path,
    dir_not_empty: bool,
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut waits = RETRY_WAITS_MS.iter();
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if retryable(&e, dir_not_empty) => match waits.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(*ms)),
                None => {
                    return Err(io::Error::new(
                        e.kind(),
                        format!(
                            "{} is in use by another program (tried for about a second)",
                            path.display()
                        ),
                    ))
                }
            },
            Err(e) => return Err(e),
        }
    }
}

#[cfg(any(windows, test))]
fn retryable(e: &io::Error, dir_not_empty: bool) -> bool {
    #[cfg(windows)]
    if !dir_not_empty && e.raw_os_error() == Some(DIR_NOT_EMPTY) {
        return false;
    }
    let _ = dir_not_empty;
    is_transient(e)
}

/// The two-pass removal [`remove_dir_all`] describes.
#[cfg(any(windows, test))]
fn remove_tree(p: &Path, classify: &dyn Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    match classify(p)? {
        Entry::Missing => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", p.display()),
            ))
        }
        Entry::Link(kind) => return remove_link(p, kind),
        Entry::File => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a file, not a folder", p.display()),
            ))
        }
        Entry::OtherReparse { .. } => return Err(refused(p)),
        Entry::Dir => {}
    }
    check_tree(p, classify)?;
    delete_tree(p, classify)
}

/// Pass one: every entry under `root`, top-down, going only into plain
/// folders. Fails on the first non-link reparse point; deletes nothing.
#[cfg(any(windows, test))]
fn check_tree(root: &Path, classify: &dyn Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for child in std::fs::read_dir(&d)? {
            let c = child?.path();
            match classify(&c)? {
                Entry::Dir => dirs.push(c),
                Entry::OtherReparse { .. } => return Err(refused(&c)),
                Entry::Missing | Entry::File | Entry::Link(_) => {}
            }
        }
    }
    Ok(())
}

/// Pass two: delete, children before their folder, classifying each entry
/// again as it is reached.
#[cfg(any(windows, test))]
fn delete_tree(root: &Path, classify: &dyn Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    // (folder, its children already handled)
    let mut stack = vec![(root.to_path_buf(), false)];
    while let Some((d, done)) = stack.pop() {
        if done {
            retry(&d, true, || {
                clear_read_only(&d)?;
                std::fs::remove_dir(&d)
            })?;
            continue;
        }
        // The folder itself, again: it may have changed since it was pushed.
        match classify(&d)? {
            Entry::Dir => {}
            Entry::Missing => continue,
            Entry::Link(kind) => {
                remove_link(&d, kind)?;
                continue;
            }
            Entry::File => {
                remove_plain_file(&d)?;
                continue;
            }
            Entry::OtherReparse { .. } => return Err(refused(&d)),
        }
        stack.push((d.clone(), true));
        for child in std::fs::read_dir(&d)? {
            let c = child?.path();
            match classify(&c)? {
                Entry::Missing => {}
                // Classified once more when popped.
                Entry::Dir => stack.push((c, false)),
                Entry::File => remove_plain_file(&c)?,
                Entry::Link(kind) => remove_link(&c, kind)?,
                Entry::OtherReparse { .. } => return Err(refused(&c)),
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn refused(p: &Path) -> io::Error {
    io::Error::other(format!(
        "{} is a special file (such as a cloud placeholder or a mounted drive) that Scenery does not remove; nothing was deleted from that folder",
        p.display()
    ))
}

#[cfg(any(windows, test))]
fn remove_plain_file(p: &Path) -> io::Result<()> {
    retry(p, false, || {
        clear_read_only(p)?;
        std::fs::remove_file(p)
    })
}

/// The link itself, never what it points to. Windows: a junction or a folder
/// symlink with the folder call, a file symlink with the file call.
#[cfg(any(windows, test))]
fn remove_link(p: &Path, kind: LinkKind) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        let as_dir = match kind {
            LinkKind::Junction => true,
            // symlink_metadata reads the link itself.
            LinkKind::Symlink => std::fs::symlink_metadata(p)?.file_type().is_symlink_dir(),
        };
        retry(p, false, || {
            clear_read_only(p)?;
            if as_dir {
                std::fs::remove_dir(p)
            } else {
                std::fs::remove_file(p)
            }
        })
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        std::fs::remove_file(p)
    }
}

/// Clears `FILE_ATTRIBUTE_READONLY` on the entry itself (a link is opened as
/// the link, never its target). Not on Unix, where it does not exist.
#[cfg(any(windows, test))]
fn clear_read_only(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win::clear_read_only(p)
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileBasicInfo, GetFileInformationByHandleEx, SetFileInformationByHandle,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
    };

    pub(super) fn clear_read_only(p: &Path) -> io::Result<()> {
        let v = crate::reparse::verbatim(p)?;
        let wide: Vec<u16> = v.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // security attributes and template are allowed. The reparse point
        // itself is opened, never followed.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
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
        let mut info = FILE_BASIC_INFO::default();
        // SAFETY: `h` is open; the buffer is a FILE_BASIC_INFO of the size
        // passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                h.as_raw_handle(),
                FileBasicInfo,
                (&mut info as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.FileAttributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(());
        }
        let attrs = info.FileAttributes & !FILE_ATTRIBUTE_READONLY;
        // Zero times mean "leave unchanged"; zero attributes would too, so
        // an entry with no other attribute gets FILE_ATTRIBUTE_NORMAL.
        let new = FILE_BASIC_INFO {
            CreationTime: 0,
            LastAccessTime: 0,
            LastWriteTime: 0,
            ChangeTime: 0,
            FileAttributes: if attrs == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                attrs
            },
        };
        // SAFETY: `h` is open with FILE_WRITE_ATTRIBUTES; the buffer is a
        // FILE_BASIC_INFO of the size passed.
        let ok = unsafe {
            SetFileInformationByHandle(
                h.as_raw_handle(),
                FileBasicInfo,
                (&new as *const FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "fs_retry_tests.rs"]
mod tests;
