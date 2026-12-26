//! The user's home folder, read in exactly one place.
//!
//! It lives here rather than in `scenery-core` because the shim links
//! `scenery-mcp` without `scenery-core` and still reads `~/.claude.json`.
//! Product code calls it as `scenery_core::home::home_dir` (or, in
//! `scenery-mcp`, `scenery_ipc::home::home_dir`); `scenery_core::home` holds
//! the test helper that sets it.
//!
//! Debug builds honour `SCENERY_TEST_HOME` so a test can point the runner at
//! a temp folder on every platform: on Windows `dirs::home_dir` reads the
//! profile folder and ignores `HOME`, so `HOME` alone cannot move it there.
//! Release builds never read the variable.

use std::path::PathBuf;

/// Debug builds only: names the home folder to use instead of the real one.
pub const TEST_HOME_ENV: &str = "SCENERY_TEST_HOME";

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
    #[allow(clippy::disallowed_methods)] // the one place that may call it
    dirs::home_dir()
}
