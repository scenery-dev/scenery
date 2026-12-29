//! Tests only: counts the SQLite connections opened on one test's `state.db`,
//! and the write transactions committed on them.
//!
//! One SQLite auto-extension, registered once per test process, runs for
//! every connection any thread opens. It counts the connection when its main
//! database file is the `state.db` of a watched data folder (matched by the
//! folder's own name, which every test makes unique, so tests running in
//! parallel never count each other's opens).

use rusqlite::ffi;
use std::ffi::{c_char, c_int, CStr};
use std::sync::{Mutex, Once};

/// `(folder name, opens, commits)` for every live [`OpenCounter`].
static WATCHED: Mutex<Vec<(String, usize, usize)>> = Mutex::new(Vec::new());
static REGISTER: Once = Once::new();

/// Called by SQLite at the end of every `sqlite3_open_v2`.
///
/// # Safety
/// SQLite passes a live handle; nothing here opens or closes a database.
unsafe extern "C" fn on_open(
    db: *mut ffi::sqlite3,
    _err: *mut *mut c_char,
    _api: *const ffi::sqlite3_api_routines,
) -> c_int {
    if bump(db, |opens, _| *opens += 1) {
        // SAFETY: `db` is live; the hook gets `db` itself back and only reads
        // its file name.
        unsafe { ffi::sqlite3_commit_hook(db, Some(on_commit), db.cast()) };
    }
    ffi::SQLITE_OK
}

/// Called by SQLite before each commit of a write transaction on a counted
/// connection. Never vetoes it.
///
/// # Safety
/// `user` is the connection's own handle, live while its hook can run.
unsafe extern "C" fn on_commit(user: *mut std::ffi::c_void) -> c_int {
    bump(user.cast(), |_, commits| *commits += 1);
    0
}

/// Applies `f` to every watched folder `db`'s `state.db` belongs to; true when
/// there was one.
fn bump(db: *mut ffi::sqlite3, f: impl Fn(&mut usize, &mut usize)) -> bool {
    // SAFETY: `db` is a live connection; "main" is NUL-terminated.
    let name = unsafe { ffi::sqlite3_db_filename(db, c"main".as_ptr()) };
    if name.is_null() {
        return false;
    }
    // SAFETY: SQLite returns a NUL-terminated string that lives as long as `db`.
    let file = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let file = file.replace('\\', "/");
    if !file.ends_with("/state.db") {
        return false;
    }
    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let mut any = false;
    for (folder, opens, commits) in watched.iter_mut() {
        if file.contains(&format!("/{folder}/")) {
            f(opens, commits);
            any = true;
        }
    }
    any
}

/// Counts opens of `<root>/state.db` while it lives.
pub(crate) struct OpenCounter {
    folder: String,
}

impl OpenCounter {
    /// Start counting the opens of `root`'s `state.db` (`root`'s last
    /// component must be unique to the test).
    pub(crate) fn watch(root: &std::path::Path) -> OpenCounter {
        REGISTER.call_once(|| {
            // SAFETY: `on_open` opens no database and never touches the
            // auto-extension list.
            unsafe { rusqlite::auto_extension::register_auto_extension(on_open) }
                .expect("register the open counter");
        });
        let folder = root
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a named data folder")
            .to_string();
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((folder.clone(), 0, 0));
        OpenCounter { folder }
    }

    /// Opens counted so far.
    pub(crate) fn count(&self) -> usize {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(f, _, _)| *f == self.folder)
            .map(|(_, n, _)| *n)
            .unwrap_or(0)
    }

    /// Write transactions committed so far on the connections it counted.
    pub(crate) fn commits(&self) -> usize {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(f, _, _)| *f == self.folder)
            .map(|(_, _, c)| *c)
            .unwrap_or(0)
    }
}

impl Drop for OpenCounter {
    fn drop(&mut self) {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(f, _, _)| *f != self.folder);
    }
}
