//! Atomic, mode-preserving file replacement.
//!
//! Every rewrite of an AI-client config (`~/.claude.json` above all) goes
//! through [`write_atomic`]. Those files hold other MCP servers' env secrets,
//! Authorization headers and the H3 local key, and Claude Code keeps
//! `~/.claude.json` at 0600. A plain `fs::write` to a temp file followed by a
//! rename would create the temp file at the umask default (often 0644) and
//! carry that wider mode onto the real file, and a chmod after the write
//! would still leave the secrets readable for a moment. Here the temp file is
//! created with its final mode before any content is written.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replace `path` with `contents` via a temp file in the same directory, so
/// readers see either the old or the new file, never a partial one.
///
/// The new file gets the permission bits `path` has now. When `path` does
/// not exist yet it gets `new_file_mode`, or the umask default when that is
/// `None`. On failure the temp file is removed and `path` is left untouched.
///
/// Unix: the temp file is renamed over `path`. `path` is replaced as given:
/// a symlink there is replaced, not followed (resolve it first to write
/// through it).
///
/// Windows has no mode bits; the same rule holds through access lists. The
/// temp file is owner-only ([`crate::owner_only`]) when `path` is owner-only
/// now, or when `path` does not exist and `new_file_mode` has no group or
/// other bits; otherwise it gets the folder's entries. It is opened with no
/// sharing, so nobody else can open it while it is being made owner-only,
/// and flushed to the drive before it is closed. Then, by what `path` is
/// (read with [`crate::reparse::classify`], without following it):
/// - absent: the temp file is moved there (`MoveFileExW` with
///   `MOVEFILE_WRITE_THROUGH`) and keeps its own access list;
/// - a plain file: it is replaced in place (`ReplaceFileW`), so `path` keeps
///   its access list (an inherited one stays inherited), owner, attributes,
///   creation time, short name, object ID and named streams. The file at
///   `path` is a new file (Windows gives it the temp file's file ID): other
///   hard links to the old file keep the old content. A read-only file is
///   refused at once. A file another program holds (and Windows' own
///   "could not move or remove" replace errors) is retried for about a
///   second, then the error names `path`; `path` keeps its old content;
/// - a link (symlink or junction): refused with `InvalidInput`, "<path> is a
///   link; Scenery does not write through it";
/// - an online-only file ([`crate::reparse::is_online_only`]: decided by its
///   attributes): refused with `InvalidInput`, "<path> is marked offline or
///   online-only …";
/// - any other reparse point (a deduplicated file, an app alias and so on):
///   refused with `InvalidInput`, named as a special file;
/// - a folder: refused with `InvalidInput`.
///
/// The replace's backup is `.<name>.scenery-prev-<pid>-<nanos>-<seq>` in the
/// same folder, `<nanos>` the time it was named. With `ReplaceFileW` the
/// backup is the old file itself, renamed, so it keeps the old file's access
/// list (owner-only when the config was); Scenery never creates it. It is
/// deleted after a successful replace (retried for about a second, then a
/// warning naming the folder). It survives only an interrupted replace (a
/// crash, or Windows' 1177 with the move back failing). At the start of each
/// call, looking only at plain files whose whole name has exactly that shape
/// for this `path`'s file name (compared without case, as Windows compares
/// names; never a link, a folder or an online-only entry):
/// - `path` missing: the newest backup by its stamp is moved back to `path`
///   (with a warning) before anything else; any others are kept;
/// - `path` present: backups stamped more than an hour ago are stale copies
///   of an older version and are deleted. A younger one (or one stamped in
///   the future) is never touched: it may be another writer's, in use.
///
/// When a 1177's move back finds its backup gone, the error says the file
/// could not be restored and names the folder; if `path` is then missing,
/// the newest other backup is put back first.
///
/// Two writers to one `path` at once (two threads, or the daemon and the
/// CLI) are not coordinated here: the last replace wins and the other
/// writer's change is lost. Neither deletes the other's backup, so the old
/// content is never lost to that race; the worst case is a writer whose
/// replace fails while the other has already moved its backup back to
/// `path`: it reports an error and `path` holds the old content.
///
/// The replace passes `REPLACEFILE_IGNORE_MERGE_ERRORS` (the plan's flag): a
/// failure to merge the access list (no `WRITE_DAC`, a file system without
/// access lists) still succeeds and leaves the new file with the temp file's
/// list (owner-only when `path` was owner-only, otherwise the folder's
/// entries, which can be wider than a tighter list `path` had). This is not
/// detected.
///
/// A refusal happens before the temp file is created, so nothing is written
/// next to a refused target. Every path is passed to Windows `\\?\`-prefixed,
/// so paths past `MAX_PATH` work.
pub fn write_atomic(path: &Path, contents: &[u8], new_file_mode: Option<u32>) -> io::Result<()> {
    #[cfg(windows)]
    win::prepare(path)?;
    let tmp = temp_path_for(path);
    let result =
        write_new(&tmp, contents, mode_for(path, new_file_mode)?).and_then(|()| swap(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Unix: the rename `write_atomic` has always made.
#[cfg(unix)]
fn swap(tmp: &Path, path: &Path) -> io::Result<()> {
    crate::fs_retry::rename(tmp, path)
}

#[cfg(windows)]
fn swap(tmp: &Path, path: &Path) -> io::Result<()> {
    win::swap(tmp, path)
}

/// `.<name>.vh-tmp-<pid>-<nanos>-<seq>` next to `path`. The sequence number
/// keeps two writers in one process (the pusher runs on several threads)
/// from sharing a temp file even within one clock tick.
fn temp_path_for(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!(
        ".{file_name}.vh-tmp-{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

/// `.<name>.scenery-prev-<pid>-<nanos>-<seq>` next to `path`: the backup
/// name of a Windows replace (see [`write_atomic`]). The name is kept exactly.
#[cfg(windows)]
fn prev_path_for(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().unwrap_or_else(|| "config".as_ref()));
    name.push(".scenery-prev-");
    name.push(format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    parent.join(name)
}

#[cfg(unix)]
fn mode_for(path: &Path, new_file_mode: Option<u32>) -> io::Result<Option<u32>> {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta.permissions().mode() & 0o777)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(new_file_mode),
        Err(e) => Err(e),
    }
}

/// Windows keeps no mode bits, so the "bits `path` has now" are read from
/// its access list: an owner-only file gives `Some(0o600)` and any other
/// existing file `None` (the folder's entries). A new file gets the
/// requested mode. [`write_new`] reads the mode only for "owner-only or not".
#[cfg(windows)]
fn mode_for(path: &Path, new_file_mode: Option<u32>) -> io::Result<Option<u32>> {
    match fs::metadata(path) {
        Ok(_) => Ok(crate::owner_only::is_owner_only(path)?.then_some(0o600)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(new_file_mode),
        Err(e) => Err(e),
    }
}

/// Create `tmp` (which must not exist) with `mode` and write `contents`.
#[cfg(unix)]
fn write_new(tmp: &Path, contents: &[u8], mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Some(mode) = mode {
        options.mode(mode);
    }
    let mut file = options.open(tmp)?;
    if let Some(mode) = mode {
        // `mode()` above is filtered by the umask; set the exact bits.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    file.write_all(contents)
}

/// A mode with no group or other bits makes `tmp` owner-only
/// ([`crate::owner_only::restrict`]) while it is still empty, so the
/// content never exists readable by anyone else.
#[cfg(windows)]
fn write_new(tmp: &Path, contents: &[u8], mode: Option<u32>) -> io::Result<()> {
    let mut file = create_unshared(tmp)?;
    if mode.is_some_and(|m| m & 0o077 == 0) {
        crate::owner_only::restrict(tmp, crate::owner_only::Protect::File)?;
    }
    file.write_all(contents)?;
    // FlushFileBuffers: the content is on the drive before the swap.
    file.sync_all()
}

/// Create `tmp` (which must not exist) with no sharing: until this handle
/// is closed nobody else can open it, so a handle opened under the folder's
/// entries, before the file is made owner-only, cannot exist (an access
/// list change does not revoke a handle already open). `write_new` drops
/// the handle before the rename.
#[cfg(windows)]
fn create_unshared(tmp: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(tmp)
}

/// The Windows swap [`write_atomic`] describes.
#[cfg(windows)]
mod win {
    use super::prev_path_for;
    use crate::fs_retry::{is_transient, RETRY_WAITS_MS};
    use crate::reparse::Entry;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, FILE_ATTRIBUTE_READONLY, MOVEFILE_WRITE_THROUGH,
        REPLACEFILE_IGNORE_MERGE_ERRORS,
    };

    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    const ACCESS_DENIED: i32 = 5;
    const FILE_EXISTS: i32 = 80;
    const ALREADY_EXISTS: i32 = 183;
    /// `ERROR_UNABLE_TO_REMOVE_REPLACED`: both files keep their names.
    const UNABLE_TO_REMOVE_REPLACED: i32 = 1175;
    /// `ERROR_UNABLE_TO_MOVE_REPLACEMENT`: with a backup name both files keep
    /// their names (with none, the target would be gone).
    const UNABLE_TO_MOVE_REPLACEMENT: i32 = 1176;
    /// `ERROR_UNABLE_TO_MOVE_REPLACEMENT_2`: the old file is at the backup
    /// name, `path` is free; [`replace`] moves it back.
    const UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;

    /// Refuses a link, another reparse point or a folder at `path`; returns
    /// what is there otherwise (`Missing` or `File`). Every error names `path`.
    pub(super) fn check_target(path: &Path) -> io::Result<Entry> {
        let refuse = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} {why}", path.display()),
            ))
        };
        let entry = crate::reparse::classify(path).map_err(|e| named(path, e, "", false))?;
        match entry {
            Entry::Missing | Entry::File => Ok(entry),
            Entry::Link(_) => refuse("is a link; Scenery does not write through it"),
            e if crate::reparse::is_online_only(&e) => refuse(
                "is marked offline or online-only (its content may not be on this PC); Scenery does not write through it",
            ),
            Entry::OtherReparse { .. } => refuse(
                "is a special file (such as a deduplicated file or an app alias); Scenery does not write through it",
            ),
            Entry::Dir => refuse("is a folder, not a file"),
        }
    }

    /// [`check_target`], then the backup rule of [`super::write_atomic`]:
    /// put back the newest backup of a missing `path`, or delete the backups
    /// beside an existing one that are over an hour old.
    pub(super) fn prepare(path: &Path) -> io::Result<()> {
        let entry = check_target(path)?;
        #[cfg(test)]
        seam::run_on_prepare();
        if entry == Entry::Missing {
            restore_newest(path)?;
            return Ok(());
        }
        let now = now_nanos();
        for b in own_backups(path) {
            if now
                .checked_sub(b.nanos)
                .is_some_and(|age| age > STALE_AFTER_NANOS)
            {
                delete_backup(&b.path);
            }
        }
        Ok(())
    }

    /// One hour: a backup younger than this may be another writer's.
    const STALE_AFTER_NANOS: u128 = 3_600_000_000_000;

    fn now_nanos() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    /// A backup of `path` found beside it, with the time in its name.
    struct Backup {
        path: PathBuf,
        nanos: u128,
    }

    /// Moves the newest backup of the missing `path` back to it. `Ok(false)`
    /// when there is none.
    fn restore_newest(path: &Path) -> io::Result<bool> {
        let mut backups = own_backups(path);
        backups.sort_by_key(|b| b.nanos);
        let Some(newest) = backups.pop() else {
            return Ok(false);
        };
        move_new(&verbatim(&newest.path)?, &verbatim(path)?).map_err(|e| {
            named(
                path,
                e,
                &format!("its copy {} could not be put back", newest.path.display()),
                false,
            )
        })?;
        tracing::warn!(
            "put back {} from the copy an interrupted write left beside it ({} older copies kept)",
            path.display(),
            backups.len()
        );
        check_target(path)?;
        Ok(true)
    }

    /// The plain files beside `path` whose whole name is
    /// `.<path's name>.scenery-prev-<pid>-<nanos>-<seq>` (the name part
    /// compared without case, as Windows does). None when the folder cannot
    /// be read.
    fn own_backups(path: &Path) -> Vec<Backup> {
        let Some(target) = path.file_name() else {
            return Vec::new();
        };
        let target: Vec<u16> = target.encode_wide().collect();
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let Ok(dir) = std::fs::read_dir(parent) else {
            return Vec::new();
        };
        dir.filter_map(Result::ok)
            .filter_map(|e| {
                let nanos =
                    backup_stamp(&e.file_name().encode_wide().collect::<Vec<_>>(), &target)?;
                let p = e.path();
                (crate::reparse::classify(&p).ok()? == Entry::File)
                    .then_some(Backup { path: p, nanos })
            })
            .collect()
    }

    /// The `<nanos>` of a backup name of `target`, or `None` when `name` is
    /// not exactly `.<target>.scenery-prev-<digits>-<digits>-<digits>`.
    fn backup_stamp(name: &[u16], target: &[u16]) -> Option<u128> {
        let marker: Vec<u16> = ".scenery-prev-".encode_utf16().collect();
        let at = name
            .windows(marker.len())
            .rposition(|w| w == marker.as_slice())?;
        if name.first() != Some(&u16::from(b'.')) || at < 2 {
            return None;
        }
        let rest = String::from_utf16(&name[at + marker.len()..]).ok()?;
        let parts: Vec<&str> = rest.split('-').collect();
        let [pid, nanos, seq] = parts.as_slice() else {
            return None;
        };
        if ![pid, nanos, seq]
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        pid.parse::<u32>().ok()?;
        seq.parse::<u64>().ok()?;
        let nanos = nanos.parse::<u128>().ok()?;
        same_name(&name[1..at], target).then_some(nanos)
    }

    /// Windows' comparison of two names without case
    /// (`CompareStringOrdinal`, ignore case).
    fn same_name(a: &[u16], b: &[u16]) -> bool {
        let (Ok(la), Ok(lb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
            return false;
        };
        if la == 0 || lb == 0 {
            return la == lb;
        }
        // SAFETY: both pointers point at live, non-empty slices of exactly
        // `la` and `lb` units that outlive the call; the lengths are explicit,
        // so no NUL is needed; the function only reads.
        let r = unsafe { CompareStringOrdinal(a.as_ptr(), la, b.as_ptr(), lb, 1) };
        r == CSTR_EQUAL
    }

    /// Deletes a backup (`fs_retry::remove_file` retries a hold for about a
    /// second); gone already is fine; otherwise a warning names the folder.
    fn delete_backup(prev: &Path) {
        match crate::fs_retry::remove_file(prev) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                "could not delete the previous copy of a file in {}: {}",
                prev.parent().unwrap_or_else(|| Path::new(".")).display(),
                crate::fs_retry::os_error(&e)
            ),
        }
    }

    /// Moves `tmp` to an absent `path` or replaces the file there, retrying
    /// what another program's hold causes. Every error names `path`.
    pub(super) fn swap(tmp: &Path, path: &Path) -> io::Result<()> {
        let src = verbatim(tmp)?;
        let dst = verbatim(path)?;
        let mut waits = RETRY_WAITS_MS.iter();
        loop {
            let attempt = match check_target(path)? {
                // `check_target` errors already name `path`.
                Entry::Missing => move_new(&src, &dst),
                _ => replace(&src, &dst, path),
            };
            let e = match attempt {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            if e.raw_os_error() == Some(ACCESS_DENIED) && read_only(path) {
                return Err(named(path, e, "the file is read-only", false));
            }
            if !retryable(&e) {
                return Err(named(path, e, "", false));
            }
            match waits.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(*ms)),
                None => return Err(named(path, e, "", true)),
            }
        }
    }

    fn retryable(e: &io::Error) -> bool {
        is_transient(e)
            || matches!(
                e.raw_os_error(),
                Some(
                    UNABLE_TO_REMOVE_REPLACED
                        | UNABLE_TO_MOVE_REPLACEMENT
                        | UNABLE_TO_MOVE_REPLACEMENT_2
                        // A file appeared at `path` since it was found absent:
                        // the next attempt replaces it.
                        | FILE_EXISTS
                        | ALREADY_EXISTS
                )
            )
    }

    fn read_only(path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_READONLY != 0)
    }

    /// `MoveFileExW(src, dst, MOVEFILE_WRITE_THROUGH)`: never over an
    /// existing file.
    fn move_new(src: &[u16], dst: &[u16]) -> io::Result<()> {
        // SAFETY: both are NUL-terminated wide strings alive for the call.
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// `ReplaceFileW(dst, src, backup, ..)`. A backup name of Scenery's own is
    /// passed so that no documented failure leaves `path` missing: with one,
    /// 1175 and 1176 leave both files under their names, and 1177 leaves the
    /// old file at the backup name, which is moved straight back. On success
    /// the backup (the old file) is deleted.
    fn replace(src: &[u16], dst: &[u16], path: &Path) -> io::Result<()> {
        let backup_path = prev_path_for(path);
        let backup = verbatim(&backup_path)?;
        #[cfg(test)]
        if let Some(code) = seam::take() {
            // Stand in for Windows' failure, in the state its docs give.
            if code == UNABLE_TO_MOVE_REPLACEMENT_2 {
                crate::fs_retry::rename(path, &backup_path)?;
                seam::run_after_rename();
            }
            return Err(after_failure(
                io::Error::from_raw_os_error(code),
                &backup,
                dst,
                path,
                &backup_path,
            ));
        }
        // SAFETY: all three are NUL-terminated wide strings alive for the
        // call; the two reserved pointers are null as required.
        let ok = unsafe {
            ReplaceFileW(
                dst.as_ptr(),
                src.as_ptr(),
                backup.as_ptr(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if ok != 0 {
            delete_backup(&backup_path);
            return Ok(());
        }
        let e = io::Error::last_os_error();
        Err(after_failure(e, &backup, dst, path, &backup_path))
    }

    /// After a failed replace: on 1177 the old file is at the backup name and
    /// `path` is free, so it is moved straight back.
    fn after_failure(
        e: io::Error,
        backup: &[u16],
        dst: &[u16],
        path: &Path,
        backup_path: &Path,
    ) -> io::Error {
        if e.raw_os_error() == Some(UNABLE_TO_MOVE_REPLACEMENT_2) {
            if let Err(back) = move_new(backup, dst) {
                let folder = path.parent().unwrap_or_else(|| Path::new("."));
                let other = if crate::reparse::classify(path).ok() == Some(Entry::Missing) {
                    match restore_newest(path) {
                        Ok(true) => format!(
                            "; the newest other copy in {} was put back instead",
                            folder.display()
                        ),
                        Ok(false) => String::new(),
                        Err(e) => format!("; putting back another copy failed too: {e}"),
                    }
                } else {
                    String::new()
                };
                return io::Error::new(
                    back.kind(),
                    Failed {
                        message: format!(
                            "{} could not be replaced and could not be restored from its copy in {} ({}): {back}{other}",
                            path.display(),
                            folder.display(),
                            backup_path.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        os: back,
                    },
                );
            }
        }
        e
    }

    /// Test-only: the next replace attempts fail with these Windows codes
    /// (this thread only), in order.
    #[cfg(test)]
    pub(super) mod seam {
        use std::cell::RefCell;
        thread_local!(static FORCED: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) });
        pub(in super::super) fn force(codes: &[i32]) {
            FORCED.with(|f| *f.borrow_mut() = codes.to_vec());
        }
        pub(super) fn take() -> Option<i32> {
            FORCED.with(|f| {
                let mut f = f.borrow_mut();
                (!f.is_empty()).then(|| f.remove(0))
            })
        }

        type Hook = RefCell<Option<Box<dyn FnOnce()>>>;
        thread_local!(static ON_PREPARE: Hook = const { RefCell::new(None) });
        thread_local!(static AFTER_RENAME: Hook = const { RefCell::new(None) });
        /// Runs once in the next `prepare`, after `path` was classified and
        /// before the backups are looked at (another writer acting then).
        pub(in super::super) fn on_prepare(f: impl FnOnce() + 'static) {
            ON_PREPARE.with(|h| *h.borrow_mut() = Some(Box::new(f)));
        }
        /// Runs once after a forced 1177 has moved the old file to the backup.
        pub(in super::super) fn after_rename(f: impl FnOnce() + 'static) {
            AFTER_RENAME.with(|h| *h.borrow_mut() = Some(Box::new(f)));
        }
        pub(super) fn run_on_prepare() {
            if let Some(f) = ON_PREPARE.with(|h| h.borrow_mut().take()) {
                f();
            }
        }
        pub(super) fn run_after_rename() {
            if let Some(f) = AFTER_RENAME.with(|h| h.borrow_mut().take()) {
                f();
            }
        }
    }

    /// The error `write_atomic` returns, in `fs_retry`'s words: "in use by
    /// another program" for a sharing or lock violation after the retries,
    /// else what Windows said, with `path` (never the temp file) in front.
    /// Kind and source are the OS error's.
    fn named(path: &Path, os: io::Error, note: &str, tried: bool) -> io::Error {
        if os.get_ref().is_some_and(|inner| inner.is::<Failed>()) {
            return os;
        }
        let p = path.display();
        let tail = if tried {
            " (tried for about a second)"
        } else {
            ""
        };
        let message = match os.raw_os_error() {
            Some(SHARING_VIOLATION | LOCK_VIOLATION) if tried => {
                format!("{p} is in use by another program{tail}")
            }
            _ if !note.is_empty() => format!("{p}: {os} ({note})"),
            _ => format!("{p}: {os}{tail}"),
        };
        io::Error::new(os.kind(), Failed { message, os })
    }

    #[derive(Debug)]
    struct Failed {
        message: String,
        os: io::Error,
    }

    impl std::fmt::Display for Failed {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.message)
        }
    }

    impl std::error::Error for Failed {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.os)
        }
    }

    /// `p` as a NUL-terminated `\\?\` (drive) or `\\?\UNC\` (share) path with
    /// every name kept as written (a trailing dot or space is not stripped;
    /// no name goes through `GetFullPathNameW`). A relative path is joined to
    /// the current folder; separators are fixed, `.` dropped and `..` taken
    /// off the name before it. A drive-relative (`C:x`) or device path is
    /// refused. (A small copy of `reparse`'s rule, kept private here.)
    fn verbatim(p: &Path) -> io::Result<Vec<u16>> {
        let invalid = |why: &str| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: {why}", p.display()),
            )
        };
        let abs: PathBuf = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()?.join(p)
        };
        let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let mut comps = abs.components();
        let mut out = match comps.next() {
            Some(Component::Prefix(pc)) => match pc.kind() {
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
                _ => return Err(invalid("a device path is not a file")),
            },
            _ => return Err(invalid("the path could not be made absolute")),
        };
        if comps.next() != Some(Component::RootDir) {
            return Err(invalid("a drive-relative path is not supported"));
        }
        let mut names = Vec::new();
        for c in comps {
            match c {
                Component::Normal(n) => names.push(n),
                Component::ParentDir => {
                    if names.pop().is_none() {
                        return Err(invalid("the path goes above its root"));
                    }
                }
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
        for n in names {
            out.extend(units(r"\"));
            out.extend(n.encode_wide());
        }
        out.push(0);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vh-atomic-file-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_content_and_leaves_no_temp_file() {
        let dir = temp_dir("basic");
        let path = dir.join("claude.json");
        write_atomic(&path, b"first", None).unwrap();
        write_atomic(&path, b"second, longer", None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second, longer");
        assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[test]
    fn failed_rename_leaves_target_and_no_temp_file() {
        let dir = temp_dir("fail");
        let path = dir.join("claude.json");
        fs::create_dir_all(&path).unwrap();
        assert!(write_atomic(&path, b"new", Some(0o600)).is_err());
        assert!(path.is_dir());
        assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn new_owner_only_file_gets_a_protected_access_list() {
        let dir = temp_dir("acl");
        let secret = dir.join("secret");
        write_atomic(&secret, b"s", Some(0o600)).unwrap();
        let (protected, _) = crate::owner_only::read_dacl(&secret).unwrap();
        assert!(protected);
        assert!(!crate::owner_only::readable_by_others(&secret).unwrap());

        // A rewrite keeps it owner-only, whatever mode is asked for.
        write_atomic(&secret, b"s2", None).unwrap();
        assert!(crate::owner_only::is_owner_only(&secret).unwrap());
        write_atomic(&secret, b"s3", Some(0o644)).unwrap();
        assert!(crate::owner_only::is_owner_only(&secret).unwrap());
        assert_eq!(fs::read(&secret).unwrap(), b"s3");

        // A wider mode keeps the folder's entries, and so does a rewrite of
        // such a file, even when 0600 is asked for (Unix keeps 0664 then).
        let wide = dir.join("wide");
        write_atomic(&wide, b"w", Some(0o644)).unwrap();
        assert!(!crate::owner_only::read_dacl(&wide).unwrap().0);
        write_atomic(&wide, b"w2", Some(0o600)).unwrap();
        assert!(!crate::owner_only::read_dacl(&wide).unwrap().0);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    /// Nobody can open the temp file while it is held, so nobody can hold a
    /// handle from before it was made owner-only.
    #[cfg(windows)]
    #[test]
    fn temp_file_cannot_be_opened_by_a_second_handle() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let dir = temp_dir("share");
        let tmp = dir.join(".x.vh-tmp");
        let file = create_unshared(&tmp).unwrap();
        for read in [true, false] {
            let err = fs::OpenOptions::new()
                .read(read)
                .write(!read)
                .open(&tmp)
                .unwrap_err();
            assert_eq!(
                err.raw_os_error(),
                Some(ERROR_SHARING_VIOLATION),
                "read={read}"
            );
        }
        // Making it owner-only still works while it is held.
        crate::owner_only::restrict(&tmp, crate::owner_only::Protect::File).unwrap();
        drop(file);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    mod replace {
        use super::*;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::time::{Duration, Instant};

        const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

        fn attrib(p: &Path, flag: &str) {
            let ok = std::process::Command::new("attrib")
                .arg(flag)
                .arg(p)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "attrib {flag} failed");
        }

        fn attributes(p: &Path) -> u32 {
            fs::metadata(p).unwrap().file_attributes()
        }

        fn temp_files_in(dir: &Path) -> Vec<String> {
            entries(dir)
                .into_iter()
                .filter(|n| n.contains(".vh-tmp"))
                .collect()
        }

        /// Holds `p` open for reading, sharing read and write but not delete,
        /// for `ms` milliseconds.
        fn hold(p: PathBuf, ms: u64) -> std::thread::JoinHandle<()> {
            const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
            let (tx, rx) = std::sync::mpsc::channel();
            let t = std::thread::spawn(move || {
                let f = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ_WRITE)
                    .open(&p)
                    .unwrap();
                tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(ms));
                drop(f);
            });
            rx.recv().unwrap();
            t
        }

        #[test]
        fn replace_keeps_the_access_list_and_attributes() {
            let dir = temp_dir("keepacl");
            let target = dir.join("settings.json");
            fs::write(&target, "old").unwrap();
            let user = scenery_ipc::windows_security::current_user_sid_string().unwrap();
            crate::owner_only::set_dacl_from_sddl(
                &target,
                &format!("D:P(A;;FA;;;{user})(A;;FR;;;BU)"),
            )
            .unwrap();
            attrib(&target, "+h");
            let before = crate::owner_only::raw_dacl(&target).unwrap();

            write_atomic(&target, b"new", None).unwrap();

            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(crate::owner_only::raw_dacl(&target).unwrap(), before);
            assert_ne!(
                attributes(&target) & FILE_ATTRIBUTE_HIDDEN,
                0,
                "still hidden"
            );
            assert!(temp_files_in(&dir).is_empty());
            attrib(&target, "-h");
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// A file with the folder's inherited entries keeps them, still
        /// marked inherited (not turned into explicit, protected entries).
        /// Windows sets `SE_DACL_AUTO_INHERITED` (0x0400) on the control bits
        /// when it copies the list over; the entries are byte for byte the same.
        #[test]
        fn replace_keeps_an_inherited_access_list_inherited() {
            let dir = temp_dir("inherit");
            let target = dir.join("config.json");
            fs::write(&target, "old").unwrap();
            let before = crate::owner_only::raw_dacl(&target).unwrap();
            assert!(!crate::owner_only::read_dacl(&target).unwrap().0);
            write_atomic(&target, b"new", None).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            const SE_DACL_AUTO_INHERITED: u16 = 0x0400;
            let after = crate::owner_only::raw_dacl(&target).unwrap();
            assert_eq!(after.1, before.1, "same entries");
            assert_eq!(
                after.0 & !SE_DACL_AUTO_INHERITED,
                before.0 & !SE_DACL_AUTO_INHERITED
            );
            let (protected, aces) = crate::owner_only::read_dacl(&target).unwrap();
            assert!(!protected);
            const INHERITED_ACE: u8 = 0x10;
            assert!(aces.unwrap().iter().all(|a| a.flags & INHERITED_ACE != 0));
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn sharing_violation_is_retried_then_named() {
            let dir = temp_dir("held");
            let target = dir.join("claude.json");

            // (a) A short hold is waited out.
            fs::write(&target, "old").unwrap();
            let t = hold(target.clone(), 150);
            write_atomic(&target, b"new", None).unwrap();
            t.join().unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");

            // (b) A long hold fails within 2 s, naming the file.
            fs::write(&target, "old").unwrap();
            let t = hold(target.clone(), 3000);
            let start = Instant::now();
            let err = write_atomic(&target, b"newer", None).unwrap_err();
            let took = start.elapsed();
            assert!(took < Duration::from_secs(2), "took {took:?}");
            let text = err.to_string();
            assert!(text.contains(&target.display().to_string()), "{text}");
            assert!(text.contains("in use by another program"), "{text}");
            assert!(!text.contains(".vh-tmp"), "{text}");
            assert!(
                std::error::Error::source(&err).is_some(),
                "keeps the OS error"
            );
            t.join().unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"old");
            assert!(temp_files_in(&dir).is_empty(), "{:?}", entries(&dir));
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn replace_refuses_a_junction_target() {
            let dir = temp_dir("junction");
            let real = dir.join("real");
            fs::create_dir_all(&real).unwrap();
            fs::write(real.join("inside.txt"), "kept").unwrap();
            let link = dir.join("claude.json");
            let ok = std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(&link)
                .arg(&real)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "mklink /J failed");

            let err = write_atomic(&link, b"new", None).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(err.to_string().contains("is a link"), "{err}");
            assert_eq!(
                crate::reparse::classify(&link).unwrap(),
                crate::reparse::Entry::Link(crate::reparse::LinkKind::Junction)
            );
            assert_eq!(entries(&real), vec!["inside.txt".to_string()]);
            assert_eq!(fs::read(real.join("inside.txt")).unwrap(), b"kept");
            assert_eq!(
                entries(&dir),
                vec!["claude.json".to_string(), "real".to_string()]
            );
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn replace_works_past_max_path() {
            let base = temp_dir("long");
            let mut dir = base.clone();
            while dir.as_os_str().len() < 300 {
                dir.push("d".repeat(40));
            }
            fs::create_dir_all(&dir).unwrap();
            let target = dir.join("claude.json");
            write_atomic(&target, b"first", Some(0o600)).unwrap();
            write_atomic(&target, b"second", None).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"second");
            assert!(crate::owner_only::is_owner_only(&target).unwrap());
            assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
            let _ = crate::fs_retry::remove_dir_all(&base);
        }

        #[test]
        fn a_read_only_target_is_refused_at_once() {
            let dir = temp_dir("readonly");
            let target = dir.join("claude.json");
            fs::write(&target, "old").unwrap();
            attrib(&target, "+r");
            assert_ne!(attributes(&target) & FILE_ATTRIBUTE_READONLY, 0);
            let start = Instant::now();
            let err = write_atomic(&target, b"new", None).unwrap_err();
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "{:?}",
                start.elapsed()
            );
            assert!(
                err.to_string().contains(&target.display().to_string()),
                "{err}"
            );
            assert!(err.to_string().contains("read-only"), "{err}");
            assert_eq!(fs::read(&target).unwrap(), b"old");
            assert!(temp_files_in(&dir).is_empty());
            attrib(&target, "-r");
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// A missing `path` with one backup beside it (an interrupted
        /// replace) gets the backup back before the write: the result keeps
        /// the backup's access list, which only a replace of it would give.
        #[test]
        fn a_missing_target_gets_its_one_backup_back_first() {
            let dir = temp_dir("prevback");
            let target = dir.join("claude.json");
            let prev = dir.join(".claude.json.scenery-prev-1-2-3");
            fs::write(&prev, "old").unwrap();
            let user = scenery_ipc::windows_security::current_user_sid_string().unwrap();
            crate::owner_only::set_dacl_from_sddl(
                &prev,
                &format!("D:P(A;;FA;;;{user})(A;;FR;;;BU)"),
            )
            .unwrap();
            let acl = crate::owner_only::raw_dacl(&prev).unwrap();

            write_atomic(&target, b"new", Some(0o600)).unwrap();

            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(crate::owner_only::raw_dacl(&target).unwrap(), acl);
            assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn stale_backups_beside_an_existing_target_are_deleted() {
            let dir = temp_dir("prevstale");
            let target = dir.join("claude.json");
            fs::write(&target, "current").unwrap();
            fs::write(dir.join(".claude.json.scenery-prev-1-2-3"), "older").unwrap();
            fs::write(dir.join(".claude.json.scenery-prev-4-5-6"), "oldest").unwrap();
            // Another file's backup is not touched.
            fs::write(dir.join(".other.json.scenery-prev-1-2-3"), "x").unwrap();
            write_atomic(&target, b"new", None).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(
                entries(&dir),
                vec![
                    ".other.json.scenery-prev-1-2-3".to_string(),
                    "claude.json".to_string()
                ]
            );
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        fn now_nanos() -> u128 {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        }

        const HOUR: u128 = 3_600_000_000_000;

        /// A backup name in the shape Scenery makes, stamped `nanos`.
        fn backup_name(target: &str, nanos: u128) -> String {
            format!(".{target}.scenery-prev-7-{nanos}-1")
        }

        /// The review's interleaving: writer A sees `path`, writer B's replace
        /// then moves the old file to B's (fresh) backup, and A runs its
        /// sweep. B's backup must survive so B can still put it back.
        #[test]
        fn a_fresh_backup_of_another_writer_survives_the_sweep() {
            let dir = temp_dir("race");
            let target = dir.join("claude.json");
            fs::write(&target, "old").unwrap();
            let b_backup = dir.join(backup_name("claude.json", now_nanos()));
            let (t, b) = (target.clone(), b_backup.clone());
            win::seam::on_prepare(move || crate::fs_retry::rename(&t, &b).unwrap());
            write_atomic(&target, b"A", None).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"A");
            assert_eq!(fs::read(&b_backup).unwrap(), b"old");
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// The sweep beside an existing `path` deletes only plain files named
        /// exactly like this target's backups and stamped over an hour ago.
        #[test]
        fn only_this_targets_old_backups_are_swept() {
            let dir = temp_dir("sweep");
            let target = dir.join("config");
            fs::write(&target, "current").unwrap();
            let now = now_nanos();
            let old = backup_name("config", now - 2 * HOUR);
            let old_other_case = backup_name("CONFIG", now - 3 * HOUR);
            let kept_names = [
                backup_name("config", now - HOUR / 2),
                backup_name("config", now + HOUR),
                backup_name("config.json", now - 2 * HOUR),
                ".config.scenery-prev-x".to_string(),
                ".config.scenery-prev-7-12-1-1".to_string(),
                format!(".config.scenery-prev-x.scenery-prev-7-{}-1", now - 2 * HOUR),
            ];
            for n in [&old, &old_other_case].into_iter().chain(kept_names.iter()) {
                fs::write(dir.join(n), "x").unwrap();
            }
            let folder = backup_name("config", now - 4 * HOUR + 1);
            fs::create_dir(dir.join(&folder)).unwrap();
            let real = dir.join("real");
            fs::create_dir(&real).unwrap();
            let junction = backup_name("config", now - 4 * HOUR + 2);
            let ok = std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(dir.join(&junction))
                .arg(&real)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "mklink /J failed");

            write_atomic(&target, b"new", None).unwrap();

            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert!(!dir.join(&old).exists());
            assert!(!dir.join(&old_other_case).exists());
            for n in &kept_names {
                assert!(dir.join(n).exists(), "{n} was deleted");
            }
            assert!(dir.join(&folder).is_dir());
            assert_eq!(
                crate::reparse::classify(&dir.join(&junction)).unwrap(),
                crate::reparse::Entry::Link(crate::reparse::LinkKind::Junction)
            );
            let _ = crate::fs_retry::remove_dir(&dir.join(&junction));
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// `path` missing with several backups: the newest by its stamp is
        /// put back (the result keeps its access list), the rest are kept, and
        /// a folder named like a backup is never moved.
        #[test]
        fn a_missing_target_gets_the_newest_backup_back() {
            let dir = temp_dir("newest");
            let target = dir.join("claude.json");
            let now = now_nanos();
            let older = dir.join(backup_name("claude.json", now - 3 * HOUR));
            let newer = dir.join(backup_name("Claude.json", now - 2 * HOUR));
            let folder = dir.join(backup_name("claude.json", now - HOUR));
            fs::write(&older, "older").unwrap();
            fs::write(&newer, "newer").unwrap();
            fs::create_dir(&folder).unwrap();
            let user = scenery_ipc::windows_security::current_user_sid_string().unwrap();
            crate::owner_only::set_dacl_from_sddl(
                &newer,
                &format!("D:P(A;;FA;;;{user})(A;;FR;;;BU)"),
            )
            .unwrap();
            let acl = crate::owner_only::raw_dacl(&newer).unwrap();

            write_atomic(&target, b"new", Some(0o600)).unwrap();

            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(crate::owner_only::raw_dacl(&target).unwrap(), acl);
            assert!(!newer.exists());
            assert_eq!(fs::read(&older).unwrap(), b"older");
            assert!(folder.is_dir());
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// A 1177 whose own backup is gone (as an old, wrong sweep would
        /// leave it): the error says the file could not be restored and names
        /// the folder, and the newest other backup is put back at `path`.
        #[test]
        fn a_lost_backup_is_reported_and_another_copy_put_back() {
            const MOVE_REPLACEMENT_2: i32 = 1177;
            let dir = temp_dir("lost");
            let target = dir.join("claude.json");
            let folder = dir.display().to_string();
            for other in [true, false] {
                fs::write(&target, "old").unwrap();
                // Younger than an hour, so the sweep at the start keeps it.
                let spare = dir.join(backup_name("claude.json", now_nanos() - HOUR / 2));
                if other {
                    fs::write(&spare, "spare").unwrap();
                }
                let d = dir.clone();
                win::seam::force(&[MOVE_REPLACEMENT_2]);
                win::seam::after_rename(move || {
                    // Delete the backup this replace just made.
                    for e in fs::read_dir(&d).unwrap() {
                        let n = e.unwrap().file_name().to_string_lossy().into_owned();
                        if n.contains(".scenery-prev-7-") {
                            continue;
                        }
                        if n.contains(".scenery-prev-") {
                            fs::remove_file(d.join(n)).unwrap();
                        }
                    }
                });
                let err = write_atomic(&target, b"new", None).unwrap_err();
                win::seam::force(&[]);
                let text = err.to_string();
                assert!(text.contains("could not be restored"), "{text}");
                assert!(text.contains(&folder), "{text}");
                if other {
                    assert_eq!(fs::read(&target).unwrap(), b"spare");
                    assert!(!spare.exists());
                } else {
                    assert!(!target.exists());
                }
                assert!(temp_files_in(&dir).is_empty(), "{:?}", entries(&dir));
            }
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// An entry marked offline (no cloud tag) is refused without
        /// claiming it is in the cloud.
        #[test]
        fn an_offline_target_is_refused_without_naming_the_cloud() {
            let dir = temp_dir("offline");
            let target = dir.join("claude.json");
            fs::write(&target, "old").unwrap();
            attrib(&target, "+O");
            let err = write_atomic(&target, b"new", None).unwrap_err();
            attrib(&target, "-O");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            let text = err.to_string();
            assert!(text.contains("is marked offline or online-only"), "{text}");
            assert!(!text.to_lowercase().contains("cloud"), "{text}");
            assert!(!text.contains("OneDrive"), "{text}");
            assert_eq!(fs::read(&target).unwrap(), b"old");
            assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// Windows' replace errors (forced through the test seam, in the
        /// state its documentation gives) are retried; 1177's old file is
        /// moved back from the backup each time.
        #[test]
        fn replace_errors_are_retried_and_leave_the_old_file() {
            const REMOVE_REPLACED: i32 = 1175;
            const MOVE_REPLACEMENT: i32 = 1176;
            const MOVE_REPLACEMENT_2: i32 = 1177;
            let dir = temp_dir("seam");
            let target = dir.join("claude.json");

            for codes in [
                vec![MOVE_REPLACEMENT, MOVE_REPLACEMENT],
                vec![MOVE_REPLACEMENT_2, REMOVE_REPLACED],
            ] {
                fs::write(&target, "old").unwrap();
                win::seam::force(&codes);
                write_atomic(&target, b"new", None).unwrap();
                assert_eq!(fs::read(&target).unwrap(), b"new", "{codes:?}");
                assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
            }

            for code in [REMOVE_REPLACED, MOVE_REPLACEMENT_2] {
                fs::write(&target, "old").unwrap();
                win::seam::force(&[code; 10]);
                let err = write_atomic(&target, b"new", None).unwrap_err();
                win::seam::force(&[]);
                let os = std::error::Error::source(&err)
                    .and_then(|e| e.downcast_ref::<io::Error>())
                    .and_then(io::Error::raw_os_error);
                assert_eq!(os, Some(code));
                let text = err.to_string();
                assert!(text.contains(&target.display().to_string()), "{text}");
                assert!(text.contains("tried for about a second"), "{text}");
                assert_eq!(fs::read(&target).unwrap(), b"old", "{code}");
                assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
            }
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        /// The replaced file's other hard links keep the old content: the
        /// file at `path` is a new file (Windows gives it the replacement's
        /// file ID), and the old file lives on under its other names.
        #[test]
        fn a_hard_link_to_the_target_keeps_the_old_content() {
            let dir = temp_dir("hardlink");
            let target = dir.join("claude.json");
            let other = dir.join("other-name.json");
            fs::write(&target, "old").unwrap();
            fs::hard_link(&target, &other).unwrap();
            write_atomic(&target, b"new", None).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(fs::read(&other).unwrap(), b"old");
            assert!(temp_files_in(&dir).is_empty());
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    mod modes {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn mode(path: &Path) -> u32 {
            fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn keeps_an_existing_owner_only_mode() {
            let dir = temp_dir("keep600");
            let path = dir.join("claude.json");
            fs::write(&path, "old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            write_atomic(&path, b"new", None).unwrap();
            assert_eq!(mode(&path), 0o600);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn keeps_an_existing_wider_mode_rather_than_imposing_the_default() {
            let dir = temp_dir("keep664");
            let path = dir.join("settings.json");
            fs::write(&path, "old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
            write_atomic(&path, b"new", Some(0o600)).unwrap();
            assert_eq!(mode(&path), 0o664);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn new_file_gets_the_requested_mode_regardless_of_umask() {
            let dir = temp_dir("new600");
            let path = dir.join("claude.json");
            write_atomic(&path, b"{}", Some(0o600)).unwrap();
            assert_eq!(mode(&path), 0o600);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn replaces_a_symlink_rather_than_following_it() {
            let dir = temp_dir("symlink");
            let real = dir.join("real.json");
            fs::write(&real, "real").unwrap();
            let link = dir.join("claude.json");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            write_atomic(&link, b"new", Some(0o600)).unwrap();
            assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read(&real).unwrap(), b"real");
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }
    }
}
