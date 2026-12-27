//! Whether a file of a skill is executable, the same answer on every platform.
//!
//! The tree hash ([`crate::skill_tree`]) and the upload archive ([`crate::pack`])
//! carry one executable bit per file. On macOS and Linux it is the owner-execute
//! bit of the file's mode, exactly as before. Windows has no such bit, so it is
//! decided by a rule plus a record:
//!
//! - the rule: a file is executable when its first two bytes are `#!`;
//! - the record: the table `exec_bits` in `state.db`, keyed by
//!   [`crate::path_key::stored`] of the file, holds a row only where the bit
//!   differs from the rule (a script without `#!` that a skill ships with mode
//!   `0o755`, or a file that starts with `#!` but is not executable).
//!
//! The record is a table, not a file-system attribute, so an editor that saves
//! by replacing the file keeps the bit. It follows the file through Scenery's
//! own renames, copies and removals ([`moved`], [`copied`], [`removed`], called
//! by [`crate::fs_retry`] and [`crate::safe_copy`]). A file moved by another
//! program loses its row and falls back to the rule; when that changes its bit,
//! drift sees an edit, which is visible, not silent.
//!
//! # Cost (Windows)
//!
//! Reads go through one read-only connection per process, opened with
//! [`crate::state::open_read_only_no_new_files`] (so a read never creates
//! `state.db`, a journal, `-wal` or `-shm`) and reopened when the data folder
//! changes. Every hook first reads the rows under its path on that connection
//! and returns when there are none: one data-folder lookup, one `stat` of
//! `state.db` and, when it exists, one `SELECT` over `exec_bits` (a table that
//! holds only the exceptions to the rule, usually empty or a handful of rows),
//! filtered by [`crate::path_key::starts_with`]. The filter is in Rust because
//! the stored form keeps the case of names and Windows compares names without
//! case (`CompareStringOrdinal`), which SQL cannot express. A write opens
//! `state.db` read-write (never creating it) with the 5 s busy timeout the
//! other state writers use, only when a row actually changes.
//!
//! A failure to update rows is logged at warn; the file operation that called
//! the hook is never undone or failed by it.
//!
//! On macOS and Linux [`moved`], [`copied`] and [`removed`] do nothing and
//! nothing here opens `state.db`.

use std::path::{Path, PathBuf};

/// The `#!` rule: is this the start of an executable script?
pub fn shebang(head: &[u8]) -> bool {
    head.starts_with(b"#!")
}

/// Unix: owner-execute bit (mode & 0o100), exactly as today. Windows: the exec_bits row for `path`
/// when there is one, else whether the file starts with `#!`.
///
/// Windows: `path` is classified first ([`crate::reparse::classify`]); a
/// link, an online-only file or anything else that is not a plain file is
/// never opened and answers false.
pub fn is_executable(path: &Path, meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = path;
        meta.permissions().mode() & 0o100 != 0
    }
    #[cfg(windows)]
    {
        let _ = meta;
        win::is_executable(path)
    }
}

/// Unix: today's chmod rule. Windows: writes or deletes the row (deleted when `executable` equals the `#!` rule).
///
/// Unix: `true` adds the execute bits matching the read bits (so the umask
/// still decides who may run it), `false` clears every execute bit. This is
/// the rule the unpacker and the pusher apply.
///
/// Windows: `path` must be a plain file. With no `state.db` a row that would
/// be needed cannot be written: that is an error (`NotFound`), and a call
/// that needs no row succeeds without creating anything.
pub fn set_executable(path: &Path, executable: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode();
        let new = if executable {
            mode | ((mode & 0o444) >> 2)
        } else {
            mode & !0o111
        };
        if new != mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(new))?;
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        win::set_executable(path, executable)
    }
}

/// Windows bookkeeping, no-ops on Unix: rows under `from` move to `to` (rows
/// already under `to` are dropped, as the rename replaced what was there).
#[inline]
pub fn moved(from: &Path, to: &Path) {
    #[cfg(windows)]
    win::moved(from, to);
    #[cfg(not(windows))]
    let _ = (from, to);
}

/// Windows bookkeeping, no-ops on Unix: rows under `src` are copied to `dest`.
#[inline]
pub fn copied(src: &Path, dest: &Path) {
    #[cfg(windows)]
    win::copied(src, dest);
    #[cfg(not(windows))]
    let _ = (src, dest);
}

/// Windows bookkeeping, no-ops on Unix: rows under `p` are dropped.
#[inline]
pub fn removed(p: &Path) {
    #[cfg(windows)]
    win::removed(p);
    #[cfg(not(windows))]
    let _ = p;
}

/// Windows: before `p` is renamed or removed, let go of the cached read
/// connection when `state.db` is at or under `p` (an open handle would keep
/// the folder from being removed). No-op on Unix.
#[inline]
pub fn before_change(p: &Path) {
    #[cfg(windows)]
    win::before_change(p);
    #[cfg(not(windows))]
    let _ = p;
}

/// The rows recorded under one folder, read once for a whole walk.
/// Unix: always empty, read from nothing.
#[derive(Debug, Default, Clone)]
pub struct Recorded {
    /// `(path relative to the folder, executable)`.
    rows: Vec<(PathBuf, bool)>,
}

impl Recorded {
    /// The recorded bit for the file at `rel` (relative to the folder), if any.
    /// Windows compares names without case, as [`crate::path_key`] does.
    pub fn get(&self, rel: &Path) -> Option<bool> {
        self.rows
            .iter()
            .find(|(r, _)| crate::path_key::same_place(r, rel))
            .map(|(_, e)| *e)
    }

    /// Every row, sorted by relative path, `/`-joined (for a change stamp).
    pub fn entries(&self) -> Vec<(String, bool)> {
        let mut v: Vec<(String, bool)> = self
            .rows
            .iter()
            .map(|(r, e)| (crate::path_key::rel_slash(r), *e))
            .collect();
        v.sort();
        v
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// The rows under `root`, in one query (Windows; empty on Unix). `root` is
/// looked up as given and, when it differs, as its canonical path, so a
/// survey through a link or another spelling still finds them. An error
/// reading `state.db` is returned, never read as "no rows" (that would
/// change hashes).
pub fn recorded_under(root: &Path) -> std::io::Result<Recorded> {
    #[cfg(windows)]
    {
        win::recorded_under(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(Recorded::default())
    }
}

#[cfg(windows)]
mod win {
    use super::{shebang, Recorded};
    use crate::path_key;
    use crate::reparse::Entry;
    use rusqlite::Connection;
    use std::io::{self, Read};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use tracing::warn;

    const CREATE: &str =
        "CREATE TABLE IF NOT EXISTS exec_bits (path TEXT PRIMARY KEY, executable INTEGER NOT NULL)";

    /// The one read connection of this process and the `state.db` it is on.
    static READ: Mutex<Option<(PathBuf, Connection)>> = Mutex::new(None);

    fn db_path() -> Option<PathBuf> {
        crate::state::AppState::resolve_root_dir()
            .ok()
            .map(|r| r.join("state.db").into_std_path_buf())
    }

    fn classify(p: &Path) -> io::Result<Entry> {
        #[cfg(test)]
        if let Some(e) = crate::skill_tree::tests_seam::classified(p) {
            return Ok(e);
        }
        crate::reparse::classify(p)
    }

    /// Every row, on the cached read connection. `Ok(None)` when `state.db`
    /// does not exist (nothing is created) or has no `exec_bits` table.
    fn all_rows() -> io::Result<Option<Vec<(String, bool)>>> {
        let Some(db) = db_path() else {
            return Ok(None);
        };
        let mut guard = READ.lock().unwrap_or_else(|e| e.into_inner());
        if !db.is_file() {
            *guard = None;
            return Ok(None);
        }
        if !matches!(&*guard, Some((p, _)) if *p == db) {
            *guard = None;
            let c = crate::state::open_read_only_no_new_files(&db).map_err(io::Error::other)?;
            // A daemon's write holds the file for a moment; wait it out
            // rather than read "no rows" and change a hash.
            c.busy_timeout(std::time::Duration::from_secs(2))
                .map_err(io::Error::other)?;
            *guard = Some((db, c));
        }
        let Some((_, conn)) = guard.as_ref() else {
            return Ok(None);
        };
        let read = || -> rusqlite::Result<Vec<(String, bool)>> {
            let mut stmt = conn.prepare_cached("SELECT path, executable FROM exec_bits")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        };
        match read() {
            Ok(rows) => Ok(Some(rows)),
            Err(e) if e.to_string().contains("no such table") => Ok(Some(Vec::new())),
            Err(e) => {
                // Drop the connection so the next call opens a fresh one.
                *guard = None;
                Err(io::Error::other(e))
            }
        }
    }

    /// `row` relative to `base` when it is `base` or under it, by whole
    /// components, without case (as [`path_key::starts_with`]).
    fn rel_under(row: &Path, base: &Path) -> Option<PathBuf> {
        if !path_key::starts_with(row, base) {
            return None;
        }
        let n = path_key::normalize(base).components().count();
        Some(path_key::normalize(row).components().skip(n).collect())
    }

    fn rows_under(base: &Path) -> io::Result<Vec<(String, PathBuf, bool)>> {
        Ok(all_rows()?
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(p, e)| rel_under(Path::new(&p), base).map(|rel| (p, rel, e)))
            .collect())
    }

    pub(super) fn recorded_under(root: &Path) -> io::Result<Recorded> {
        let all = all_rows()?.unwrap_or_default();
        if all.is_empty() {
            return Ok(Recorded::default());
        }
        let mut bases = vec![root.to_path_buf()];
        if let Ok(c) = path_key::canonical(root) {
            if !path_key::same_place(&c, root) {
                bases.push(c);
            }
        }
        let mut rows = Vec::new();
        for (p, e) in all {
            if let Some(rel) = bases.iter().find_map(|b| rel_under(Path::new(&p), b)) {
                rows.push((rel, e));
            }
        }
        Ok(Recorded { rows })
    }

    /// The first two bytes of a plain file, read without following a
    /// reparse point.
    fn head(path: &Path) -> io::Result<Vec<u8>> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let mut buf = Vec::with_capacity(2);
        f.take(2).read_to_end(&mut buf)?;
        Ok(buf)
    }

    pub(super) fn is_executable(path: &Path) -> bool {
        if !matches!(classify(path), Ok(Entry::File)) {
            return false;
        }
        match rows_under(path) {
            Ok(rows) => {
                if let Some((_, _, e)) = rows.iter().find(|(_, rel, _)| rel.as_os_str().is_empty())
                {
                    return *e;
                }
            }
            Err(e) => warn!(
                path = %path.display(),
                error = %e,
                "could not read the recorded executable bit; using the #! rule"
            ),
        }
        head(path).map(|h| shebang(&h)).unwrap_or(false)
    }

    /// Open `state.db` read-write (never created), run `f` in one
    /// IMMEDIATE transaction. `NotFound` when `state.db` does not exist.
    fn write<T>(
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
    ) -> io::Result<T> {
        let db = db_path().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Scenery's data folder is not known",
            )
        })?;
        if !db.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", db.display()),
            ));
        }
        let mut conn = Connection::open_with_flags(
            &db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(io::Error::other)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(io::Error::other)?;
        conn.execute_batch(CREATE).map_err(io::Error::other)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        let out = f(&tx).map_err(io::Error::other)?;
        tx.commit().map_err(io::Error::other)?;
        Ok(out)
    }

    /// Rows under `base`, read inside a write transaction.
    fn tx_rows_under(
        tx: &rusqlite::Transaction<'_>,
        base: &Path,
    ) -> rusqlite::Result<Vec<(String, PathBuf, bool)>> {
        let mut stmt = tx.prepare("SELECT path, executable FROM exec_bits")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(p, e)| rel_under(Path::new(&p), base).map(|rel| (p, rel, e)))
            .collect())
    }

    fn delete(tx: &rusqlite::Transaction<'_>, key: &str) -> rusqlite::Result<()> {
        tx.execute("DELETE FROM exec_bits WHERE path = ?1", [key])?;
        Ok(())
    }

    fn put(tx: &rusqlite::Transaction<'_>, path: &Path, exec: bool) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT OR REPLACE INTO exec_bits (path, executable) VALUES (?1, ?2)",
            rusqlite::params![path_key::stored(path), i64::from(exec)],
        )?;
        Ok(())
    }

    pub(super) fn set_executable(path: &Path, executable: bool) -> io::Result<()> {
        match classify(path)? {
            Entry::File => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a plain file", path.display()),
                ))
            }
        }
        let rule = shebang(&head(path)?);
        let has_row = rows_under(path)?
            .iter()
            .any(|(_, rel, _)| rel.as_os_str().is_empty());
        if executable == rule && !has_row {
            return Ok(());
        }
        write(|tx| {
            for (key, rel, _) in tx_rows_under(tx, path)? {
                if rel.as_os_str().is_empty() {
                    delete(tx, &key)?;
                }
            }
            if executable != rule {
                put(tx, path, executable)?;
            }
            Ok(())
        })
    }

    fn warn_failed(what: &str, p: &Path, e: &io::Error) {
        warn!(
            path = %p.display(),
            error = %e,
            "could not {what} the recorded executable bits; the files fall back to the #! rule"
        );
    }

    pub(super) fn moved(from: &Path, to: &Path) {
        let any = match (rows_under(from), rows_under(to)) {
            (Ok(a), Ok(b)) => !a.is_empty() || !b.is_empty(),
            // Unknown: let the write transaction look.
            _ => true,
        };
        if !any {
            return;
        }
        let r = write(|tx| {
            for (key, _, _) in tx_rows_under(tx, to)? {
                delete(tx, &key)?;
            }
            for (key, rel, e) in tx_rows_under(tx, from)? {
                delete(tx, &key)?;
                put(tx, &to.join(rel), e)?;
            }
            Ok(())
        });
        if let Err(e) = r {
            if e.kind() != io::ErrorKind::NotFound {
                warn_failed("move", from, &e);
            }
        }
    }

    pub(super) fn copied(src: &Path, dest: &Path) {
        match rows_under(src) {
            Ok(rows) if rows.is_empty() => return,
            _ => {}
        }
        let r = write(|tx| {
            for (_, rel, e) in tx_rows_under(tx, src)? {
                put(tx, &dest.join(rel), e)?;
            }
            Ok(())
        });
        if let Err(e) = r {
            if e.kind() != io::ErrorKind::NotFound {
                warn_failed("copy", src, &e);
            }
        }
    }

    pub(super) fn removed(p: &Path) {
        match rows_under(p) {
            Ok(rows) if rows.is_empty() => return,
            _ => {}
        }
        let r = write(|tx| {
            for (key, _, _) in tx_rows_under(tx, p)? {
                delete(tx, &key)?;
            }
            Ok(())
        });
        if let Err(e) = r {
            if e.kind() != io::ErrorKind::NotFound {
                warn_failed("drop", p, &e);
            }
        }
    }

    pub(super) fn before_change(p: &Path) {
        let mut guard = READ.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, Some((db, _)) if path_key::starts_with(db, p)) {
            *guard = None;
        }
    }

    /// The row for exactly `path`, for tests.
    #[cfg(test)]
    pub(crate) fn row(path: &Path) -> Option<bool> {
        rows_under(path)
            .ok()?
            .into_iter()
            .find(|(_, rel, _)| rel.as_os_str().is_empty())
            .map(|(_, _, e)| e)
    }
}

/// The row for exactly `path` (Windows), for tests.
#[cfg(all(test, windows))]
pub(crate) fn recorded_row(path: &Path) -> Option<bool> {
    win::row(path)
}

#[cfg(test)]
#[path = "exec_bit_tests.rs"]
pub(crate) mod tests;
