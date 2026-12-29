//! Tests only: counts the SQLite connections opened on one test's `state.db`.
//!
//! One SQLite auto-extension, registered once per test process, runs for
//! every connection any thread opens. It counts the connection when its main
//! database file is the `state.db` of a watched data folder (matched by the
//! folder's own name, which every test makes unique, so tests running in
//! parallel never count each other's opens).

use rusqlite::ffi;
use std::ffi::{c_char, c_int, CStr};
use std::sync::{Mutex, Once};

/// `(folder name, opens)` for every live [`OpenCounter`].
static WATCHED: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());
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
    // SAFETY: `db` is the connection being opened; "main" is NUL-terminated.
    let name = unsafe { ffi::sqlite3_db_filename(db, c"main".as_ptr()) };
    if name.is_null() {
        return ffi::SQLITE_OK;
    }
    // SAFETY: SQLite returns a NUL-terminated string that lives as long as `db`.
    let file = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let file = file.replace('\\', "/");
    if file.ends_with("/state.db") {
        let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
        for (folder, n) in watched.iter_mut() {
            if file.contains(&format!("/{folder}/")) {
                *n += 1;
            }
        }
    }
    ffi::SQLITE_OK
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
            .push((folder.clone(), 0));
        OpenCounter { folder }
    }

    /// Opens counted so far.
    pub(crate) fn count(&self) -> usize {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(f, _)| *f == self.folder)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    }
}

impl Drop for OpenCounter {
    fn drop(&mut self) {
        WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(f, _)| *f != self.folder);
    }
}
