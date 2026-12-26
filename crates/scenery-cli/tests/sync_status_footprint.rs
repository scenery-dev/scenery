//! `scenery sync status` (text and JSON) creates nothing: with no Scenery
//! folder in HOME it exits 1 and the HOME listing is unchanged.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;

fn listing(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = walkdir(p);
    v.sort();
    v
}

fn walkdir(p: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(p).unwrap() {
        let path = e.unwrap().path();
        out.push(path.display().to_string());
        if path.is_dir() {
            out.extend(walkdir(&path));
        }
    }
    out
}

#[test]
fn sync_status_with_no_scenery_folder_creates_nothing() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let before = listing(&home);
    for args in [&["sync", "status"][..], &["sync", "status", "--json"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_scenery"))
            .args(args)
            .env("HOME", &home)
            .env(scenery_core::home::TEST_HOME_ENV, &home)
            .env("SCENERY_DISABLE_KEYCHAIN", "1")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("state.db is missing"));
        assert_eq!(listing(&home), before, "{args:?} changed the home folder");
    }
}
