//! The user's home folder, found in exactly one place.
//!
//! Debug builds honour `SCENERY_TEST_HOME` so a test can point the runner at
//! a temp folder on every platform: on Windows `dirs::home_dir` reads the
//! profile folder and ignores `HOME`, so `HOME` alone cannot move it there.
//! Release builds never read the variable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Debug builds only: names the home folder to use instead of the real one.
pub const TEST_HOME_ENV: &str = "SCENERY_TEST_HOME";

/// Moves the data dir (and the daemon endpoint); read by
/// `scenery_ipc::test_data_dir_override`.
#[cfg(windows)]
const TEST_DATA_DIR_ENV: &str = "SCENERY_TEST_DATA_DIR";

/// Debug builds: SCENERY_TEST_HOME when set, non-empty and absolute.
/// Otherwise dirs::home_dir() (Unix: $HOME; Windows: the profile folder).
/// Release builds compile the read out.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        if let Some(value) = std::env::var_os(TEST_HOME_ENV) {
            let path = PathBuf::from(value);
            if !path.as_os_str().is_empty() && path.is_absolute() {
                return Some(path);
            }
        }
    }
    dirs::home_dir()
}

/// Test helper. Sets HOME and SCENERY_TEST_HOME to `path`; on Windows also
/// sets SCENERY_TEST_DATA_DIR to `<path>\AppData\Local\Scenery` (created if
/// missing, so AppState and the pipe name follow the fake home). Restores all
/// three on drop. The caller holds its crate's environment lock, as today.
///
/// It only sets variables, so it compiles in every build (release test runs
/// keep working on Unix, where `HOME` alone moves the home); only debug
/// builds read `SCENERY_TEST_HOME`.
#[doc(hidden)]
#[must_use = "the home goes back as soon as the guard is dropped"]
pub struct HomeOverride {
    home: Option<OsString>,
    test_home: Option<OsString>,
    #[cfg(windows)]
    data_dir: Option<OsString>,
}

impl HomeOverride {
    pub fn set(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        let guard = HomeOverride {
            home: std::env::var_os("HOME"),
            test_home: std::env::var_os(TEST_HOME_ENV),
            #[cfg(windows)]
            data_dir: std::env::var_os(TEST_DATA_DIR_ENV),
        };
        std::env::set_var("HOME", path);
        std::env::set_var(TEST_HOME_ENV, path);
        #[cfg(windows)]
        {
            let data = path.join("AppData").join("Local").join("Scenery");
            // A fake home that is not a folder (a test of a broken home)
            // still gets its variables; only the data folder is skipped.
            let _ = std::fs::create_dir_all(&data);
            std::env::set_var(TEST_DATA_DIR_ENV, &data);
        }
        guard
    }
}

fn put_back(name: &str, value: Option<&OsString>) {
    match value {
        Some(v) => std::env::set_var(name, v),
        None => std::env::remove_var(name),
    }
}

impl Drop for HomeOverride {
    fn drop(&mut self) {
        put_back("HOME", self.home.as_ref());
        put_back(TEST_HOME_ENV, self.test_home.as_ref());
        #[cfg(windows)]
        put_back(TEST_DATA_DIR_ENV, self.data_dir.as_ref());
    }
}

/// Serializes this crate's tests that change the home or data-dir variables.
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
