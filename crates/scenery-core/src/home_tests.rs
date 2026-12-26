//! The home folder and its debug-only test seam.
#![allow(clippy::unwrap_used)]

use super::{home_dir, HomeOverride, TEST_HOME_ENV};
#[cfg(all(windows, debug_assertions))]
use crate::state::AppState;
use std::ffi::OsString;

const DATA_DIR_ENV: &str = "SCENERY_TEST_DATA_DIR";

fn lock() -> std::sync::MutexGuard<'static, ()> {
    super::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// Sets one variable for one test and restores it on drop.
struct EnvGuard {
    name: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(name: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(name);
        std::env::set_var(name, value);
        EnvGuard { name, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(v) => std::env::set_var(self.name, v),
            None => std::env::remove_var(self.name),
        }
    }
}

fn snapshot() -> [Option<OsString>; 3] {
    [
        std::env::var_os("HOME"),
        std::env::var_os(TEST_HOME_ENV),
        std::env::var_os(DATA_DIR_ENV),
    ]
}

// Release builds compile the seam out, so only debug builds can test it.
#[cfg(debug_assertions)]
#[test]
fn test_home_overrides_the_profile_folder() {
    let _l = lock();
    let t = tempdir();
    let _g = HomeOverride::set(t.path());
    assert_eq!(home_dir().unwrap(), t.path());
}

#[test]
fn relative_override_is_ignored() {
    let _l = lock();
    let _g = EnvGuard::set(TEST_HOME_ENV, "relative/dir");
    assert_eq!(home_dir(), dirs::home_dir());
}

#[test]
fn empty_override_is_ignored() {
    let _l = lock();
    let _g = EnvGuard::set(TEST_HOME_ENV, "");
    assert_eq!(home_dir(), dirs::home_dir());
}

// Release builds compile the seam out, so only debug builds can test it.
#[cfg(all(windows, debug_assertions))]
#[test]
fn override_moves_the_data_folder_into_the_fake_home() {
    let _l = lock();
    let t = tempdir();
    let _g = HomeOverride::set(t.path());
    let want = t.path().join("AppData").join("Local").join("Scenery");
    assert_eq!(AppState::resolve_root_dir().unwrap().as_std_path(), want);
    assert!(want.is_dir(), "the data folder is created");
}

#[cfg(unix)]
#[test]
fn unix_override_leaves_the_data_folder_rule_alone() {
    let _l = lock();
    let _clear = EnvGuard::set(DATA_DIR_ENV, "");
    std::env::remove_var(DATA_DIR_ENV);
    let t = tempdir();
    let _g = HomeOverride::set(t.path());
    assert!(std::env::var_os(DATA_DIR_ENV).is_none());
}

#[test]
fn drop_restores_every_variable() {
    let _l = lock();
    let before = snapshot();
    {
        let t = tempdir();
        let _g = HomeOverride::set(t.path());
        assert_ne!(snapshot(), before);
    }
    assert_eq!(snapshot(), before);
}

// Release builds compile the seam out, so only debug builds can test it.
#[cfg(debug_assertions)]
#[test]
fn nested_overrides_unwind_in_order() {
    let _l = lock();
    let before = snapshot();
    let a = tempdir();
    let b = tempdir();
    {
        let _ga = HomeOverride::set(a.path());
        let in_a = snapshot();
        {
            let _gb = HomeOverride::set(b.path());
            assert_eq!(home_dir().unwrap(), b.path());
        }
        assert_eq!(snapshot(), in_a);
        assert_eq!(home_dir().unwrap(), a.path());
    }
    assert_eq!(snapshot(), before);
}
