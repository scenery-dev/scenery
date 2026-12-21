//! On Windows, every command whose Windows implementation a later plan
//! builds fails loudly with `WINDOWS_NOT_READY` and changes nothing in the
//! user's real profile; `--version` still works. Real binary.
//!
//! The profile is not redirected: `dirs` reads the Known Folder API on
//! Windows and ignores `USERPROFILE`, `HOME`, `APPDATA` and `LOCALAPPDATA`,
//! so the binary always resolves the real per-user folders. The test
//! therefore snapshots the places the binary would write (its data folders
//! and the Claude Code config it wires) before and after each command and
//! asserts they are unchanged.
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use scenery_core::platform::WINDOWS_NOT_READY;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

/// Path -> (is_dir, size, modified).
type Fingerprint = BTreeMap<PathBuf, (bool, u64, Option<SystemTime>)>;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env_remove("SCENERY_REGISTRY_URL")
        .output()
        .unwrap()
}

/// The real per-user locations a Scenery command could create or change.
fn watched() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = dirs::data_dir() {
        out.push(d.join("Scenery"));
    }
    if let Some(d) = dirs::data_local_dir() {
        out.push(d.join("Scenery"));
    }
    if let Some(h) = dirs::home_dir() {
        out.push(h.join(".claude.json"));
        out.push(h.join(".claude"));
        out.push(h.join(".agents"));
    }
    assert!(out.len() == 5, "a per-user folder could not be resolved");
    out
}

/// Records `root` and everything under it; an absent `root` adds nothing.
fn fingerprint(root: &Path, out: &mut Fingerprint) {
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return;
    };
    out.insert(
        root.to_path_buf(),
        (meta.is_dir(), meta.len(), meta.modified().ok()),
    );
    if meta.is_dir() {
        for e in std::fs::read_dir(root).unwrap() {
            fingerprint(&e.unwrap().path(), out);
        }
    }
}

fn snapshot() -> Fingerprint {
    let mut out = BTreeMap::new();
    for p in watched() {
        fingerprint(&p, &mut out);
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
        let before = snapshot();
        let out = run(args);
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} exited 0; stderr: {stderr}");
        assert!(
            stderr.contains(WINDOWS_NOT_READY),
            "{args:?} stderr lacks the not-ready message: {stderr}"
        );
        assert_eq!(before, after, "{args:?} changed the real profile");
    }
}

#[test]
fn version_works_on_windows() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "--version printed {stdout}"
    );
}
