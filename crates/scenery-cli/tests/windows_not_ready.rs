//! On Windows, every command whose Windows implementation a later plan
//! builds fails loudly with `WINDOWS_NOT_READY` and creates nothing under
//! the user profile; `--version` still works. Real binary, temp profile.
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use scenery_core::platform::WINDOWS_NOT_READY;
use std::path::Path;
use std::process::{Command, Output};

fn run(profile: &Path, args: &[&str]) -> Output {
    let local = profile.join("AppData").join("Local");
    let roaming = profile.join("AppData").join("Roaming");
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env("USERPROFILE", profile)
        .env("HOME", profile)
        .env("LOCALAPPDATA", &local)
        .env("APPDATA", &roaming)
        .env_remove("SCENERY_REGISTRY_URL")
        .output()
        .unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        out.push(e.unwrap().path().display().to_string());
    }
    out
}

#[test]
fn unfinished_windows_paths_fail_loudly() {
    let cases: [&[&str]; 4] = [
        &["daemon", "run", "--foreground"],
        &["daemon", "install"],
        &["mcp", "setup"],
        &["uninstall", "--yes"],
    ];
    for args in cases {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let out = run(&profile, args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} exited 0; stderr: {stderr}");
        assert!(
            stderr.contains(WINDOWS_NOT_READY),
            "{args:?} stderr lacks the not-ready message: {stderr}"
        );
        assert!(
            entries(&profile).is_empty(),
            "{args:?} created {:?}",
            entries(&profile)
        );
    }
}

#[test]
fn version_works_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let out = run(tmp.path(), &["--version"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "--version printed {stdout}"
    );
}
