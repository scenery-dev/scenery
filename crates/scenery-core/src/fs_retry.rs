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
//! On Windows each successful call also carries the executable bits recorded
//! in `state.db` ([`crate::exec_bit`]): a rename moves the rows under the old
//! path to the new one, a removal drops them. The bookkeeping never fails or
//! undoes the file operation (a failure is logged at warn).
//!
//! [`remove_dir_all`] on Windows first checks the whole tree through
//! [`crate::reparse::classify`] and refuses it when any entry is a reparse
//! point other than a link (a cloud placeholder, a volume mount point and so
//! on), before anything is deleted. The deleting itself is
//! `std::fs::remove_dir_all`, which on Windows works through handles opened
//! on each entry itself: it never follows a link, removes a link as a link,
//! and deletes read-only files and folders.

// This module is the one place the banned calls are made.
#![allow(clippy::disallowed_methods)]

use std::io;
use std::path::Path;

#[cfg(any(windows, test))]
use crate::reparse::{Entry, LinkKind};

/// The waits between the 10 attempts (about 1.1 s in all).
pub const RETRY_WAITS_MS: [u64; 9] = [10, 20, 40, 80, 160, 200, 200, 200, 200];

/// `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`, `ERROR_ACCESS_DENIED`,
/// `ERROR_DIR_NOT_EMPTY`.
#[cfg(any(windows, test))]
const SHARING_VIOLATION: i32 = 32;
#[cfg(any(windows, test))]
const LOCK_VIOLATION: i32 = 33;
#[cfg(windows)]
const ACCESS_DENIED: i32 = 5;
#[cfg(windows)]
const DIR_NOT_EMPTY: i32 = 145;

/// Windows: ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33), ERROR_ACCESS_DENIED (5) on a
/// rename or delete, ERROR_DIR_NOT_EMPTY (145) right after a child delete. Unix: never.
///
/// `ERROR_ACCESS_DENIED` is retried because Defender and a pending delete
/// report it for a moment, so a real permission error takes about a second to
/// fail. `ERROR_DIR_NOT_EMPTY` is only retried by [`remove_dir_all`] (a child
/// whose delete is still pending keeps its folder for a moment); [`remove_dir`]
/// does not retry it, so a caller asking "remove this folder if it is empty"
/// gets its answer at once.
pub fn is_transient(e: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(
            e.raw_os_error(),
            Some(SHARING_VIOLATION | LOCK_VIOLATION | ACCESS_DENIED | DIR_NOT_EMPTY)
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
/// while the failure [`is_transient`]. When the retries run out the error
/// names `to`, and `from` too when it is in another folder; it says "in use by
/// another program" only for a sharing or lock violation, and otherwise what
/// Windows said. Its kind is the OS error's kind and its source is the OS
/// error itself (see [`os_error`]).
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::exec_bit::before_change(from);
        retry(
            || rename_label(from, to),
            false,
            || std::fs::rename(from, to),
        )?;
        crate::exec_bit::moved(from, to);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

/// Never follows a link at `p` or inside it (a link is removed as a link). Windows: read-only
/// entries are deleted as they are (no attribute is cleared); a non-link reparse point anywhere in the
/// tree fails the call with ErrorKind::Other naming that entry, before anything is deleted
/// ([`is_reparse_refusal`] recognises that error).
///
/// Unix: exactly `std::fs::remove_dir_all` (which removes a link at `p`
/// itself and never follows one inside).
///
/// Windows: `p` is classified first. A link there is removed as the link (a
/// folder link with `std::fs::remove_dir_all`, which removes only the link, a
/// file symlink with `std::fs::remove_file`). A plain folder is checked whole,
/// top-down, going only into plain folders: any other reparse point in it, or
/// any entry that cannot be read, fails the call with nothing deleted. Then
/// `std::fs::remove_dir_all` deletes the tree, retried while the failure
/// [`is_transient`]. It opens every entry without following it and deletes
/// relative to its folder's handle, so a folder swapped for a link after the
/// check is removed as the link; read-only entries are deleted as they are
/// (Windows' delete that ignores the read-only attribute), so no attribute is
/// ever cleared, on the tree or on a link's target. A reparse point other
/// than a link that appears after the check is deleted as a single entry.
pub fn remove_dir_all(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::exec_bit::before_change(p);
        remove_tree(p, &crate::reparse::classify)?;
        crate::exec_bit::removed(p);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_dir_all(p)
    }
}

/// Unix: exactly `std::fs::remove_file`. Windows: retried while the failure
/// [`is_transient`]; the final error names `p` (see [`rename`]).
pub fn remove_file(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::exec_bit::before_change(p);
        retry_remove(
            || p.display().to_string(),
            false,
            || std::fs::remove_file(p),
        )?;
        crate::exec_bit::removed(p);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(p)
    }
}

/// Unix: exactly `std::fs::remove_dir`. Windows: retried while the failure
/// [`is_transient`], except `ERROR_DIR_NOT_EMPTY`, which is returned at once;
/// the final error names `p` (see [`rename`]).
pub fn remove_dir(p: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry_remove(|| p.display().to_string(), false, || std::fs::remove_dir(p))?;
        crate::exec_bit::removed(p);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_dir(p)
    }
}

/// The OS error under an error from this module: the error itself when it
/// was returned as it was, or the source of the error that says the retries
/// ran out. Its `raw_os_error()` is the Windows code.
pub fn os_error(e: &io::Error) -> &io::Error {
    #[cfg(any(windows, test))]
    {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<Exhausted>())
            .map_or(e, |x| &x.os)
    }
    #[cfg(not(any(windows, test)))]
    {
        e
    }
}

/// What the retries ran into last, and the words for it.
#[cfg(any(windows, test))]
#[derive(Debug)]
struct Exhausted {
    message: String,
    os: io::Error,
}

#[cfg(any(windows, test))]
impl std::fmt::Display for Exhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(any(windows, test))]
impl std::error::Error for Exhausted {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.os)
    }
}

/// The error after the last attempt: "in use by another program" for a
/// sharing or lock violation, else what the OS said, with `label` (the
/// path) in front. Kind and source are the OS error's.
#[cfg(any(windows, test))]
fn exhausted(label: &str, os: io::Error) -> io::Error {
    let message = match os.raw_os_error() {
        Some(SHARING_VIOLATION | LOCK_VIOLATION) => {
            format!("{label} is in use by another program (tried for about a second)")
        }
        _ => format!("{label}: {os} (tried for about a second)"),
    };
    io::Error::new(os.kind(), Exhausted { message, os })
}

/// `to`, and `from` too when it is in another folder.
#[cfg(any(windows, test))]
fn rename_label(from: &Path, to: &Path) -> String {
    if from.parent() == to.parent() {
        to.display().to_string()
    } else {
        format!("{} (moved from {})", to.display(), from.display())
    }
}

/// `op` until it succeeds, fails for good, or [`RETRY_WAITS_MS`] runs out.
/// `ERROR_DIR_NOT_EMPTY` counts as transient only with `dir_not_empty`.
#[cfg(any(windows, test))]
fn retry(
    label: impl Fn() -> String,
    dir_not_empty: bool,
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut waits = RETRY_WAITS_MS.iter();
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if retryable(&e, dir_not_empty) => match waits.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(*ms)),
                None => return Err(exhausted(&label(), e)),
            },
            Err(e) => return Err(e),
        }
    }
}

/// [`retry`] for a removal: `NotFound` after an earlier attempt failed is
/// success, because that attempt may have gone through after all (a holder
/// such as Defender let go as the call returned).
#[cfg(any(windows, test))]
fn retry_remove(
    label: impl Fn() -> String,
    dir_not_empty: bool,
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let mut tried = false;
    retry(label, dir_not_empty, || match op() {
        Err(e) if tried && e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => {
            tried = true;
            other
        }
    })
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

/// [`remove_dir_all`]'s Windows removal with the classifier given, so a test
/// can stand in a reparse point no test can make.
#[cfg(test)]
fn remove_dir_all_with(p: &Path, classify: impl Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    remove_tree(p, &classify)
}

/// The check, then the standard library's removal, as [`remove_dir_all`]
/// describes.
#[cfg(any(windows, test))]
fn remove_tree(p: &Path, classify: &dyn Fn(&Path) -> io::Result<Entry>) -> io::Result<()> {
    let label = || p.display().to_string();
    match classify(p)? {
        Entry::Missing => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", p.display()),
            ))
        }
        Entry::Link(kind) => {
            return if link_is_dir(p, kind)? {
                retry_remove(label, true, || std::fs::remove_dir_all(p))
            } else {
                retry_remove(label, false, || std::fs::remove_file(p))
            }
        }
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
    retry_remove(label, true, || std::fs::remove_dir_all(p))
}

/// Every entry under `root`, top-down, going only into plain folders. Fails
/// on the first non-link reparse point and on any entry that cannot be read;
/// deletes nothing.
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

#[cfg(any(windows, test))]
fn refused(p: &Path) -> io::Error {
    io::Error::other(ReparseRefusal(format!(
        "{} is a special file (such as a cloud placeholder or a mounted drive) that Scenery does not remove; nothing was deleted",
        p.display()
    )))
}

/// The error [`remove_dir_all`] carries when it refuses a tree because of a
/// reparse point other than a link (see [`is_reparse_refusal`]).
#[derive(Debug)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
struct ReparseRefusal(String);

impl std::fmt::Display for ReparseRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ReparseRefusal {}

/// Whether `e` is [`remove_dir_all`]'s refusal of a tree that holds a reparse
/// point other than a link (an online-only file, a mounted drive and so on),
/// with nothing deleted. Never true on macOS and Linux, where the call does
/// not refuse.
pub fn is_reparse_refusal(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(|inner| inner.is::<ReparseRefusal>())
}

/// Whether the link at `p` is a folder link (a junction, or a symlink
/// Windows marks as a folder), read from the link itself.
#[cfg(any(windows, test))]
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
        // A Unix link is always removed with unlink.
        let _ = (p, kind);
        Ok(false)
    }
}

#[cfg(test)]
#[path = "fs_retry_tests.rs"]
mod tests;
