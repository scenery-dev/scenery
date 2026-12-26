//! On Windows, every command whose Windows implementation a later plan
//! builds fails loudly with `WINDOWS_NOT_READY` and changes nothing in the
//! user's real profile; `--version` still works. Real binary.
//!
//! The profile is not redirected: `dirs` reads the Known Folder API on
//! Windows. Observed on the build box (Windows Server 2025): `home_dir`
//! ignores `USERPROFILE` and `LOCALAPPDATA`, and `data_local_dir` ignores
//! `LOCALAPPDATA` but follows `USERPROFILE` (`<USERPROFILE>\AppData\Local`
//! when that folder exists, `None` when it does not). The home folder is
//! therefore always the real one, so the test snapshots the places the
//! binary would write (its data folders and the Claude Code config it
//! wires) before and after each command and asserts they are unchanged.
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
    let cases: [&[&str]; 2] = [&["daemon", "install"], &["daemon", "uninstall"]];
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

/// Runs each command with a temp home (an empty `.claude` folder in it) and
/// a temp data dir that does not exist yet, and asserts each one refuses
/// with exit 1 and the not-ready message, before anything is created: the
/// `.claude` folder stays empty, nothing else appears in the home, the data
/// dir is not created and the real profile is unchanged. `dirs::home_dir`
/// ignores `USERPROFILE` on Windows (the temp `USERPROFILE` only moves
/// `data_local_dir`, to `None` here since it has no `AppData\Local`), hence
/// the real-profile snapshot as well.
fn assert_refused(cases: &[&[&str]]) {
    for args in cases {
        let home = tempfile::tempdir().unwrap();
        let claude = home.path().join(".claude");
        std::fs::create_dir(&claude).unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Scenery");
        let before = snapshot();
        let out = Command::new(env!("CARGO_BIN_EXE_scenery"))
            .args(*args)
            .env("HOME", home.path())
            .env(scenery_core::home::TEST_HOME_ENV, home.path())
            .env("USERPROFILE", home.path())
            .env("SCENERY_TEST_DATA_DIR", &root)
            .env("SCENERY_DISABLE_KEYCHAIN", "1")
            .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
            .output()
            .unwrap();
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}; stderr: {stderr}");
        assert!(
            stderr.contains(WINDOWS_NOT_READY),
            "{args:?} stderr lacks the not-ready message: {stderr}"
        );
        let in_claude: Vec<_> = std::fs::read_dir(&claude).unwrap().flatten().collect();
        assert!(in_claude.is_empty(), "{args:?} wrote {in_claude:?}");
        let in_home: Vec<_> = std::fs::read_dir(home.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(in_home, [".claude"], "{args:?} wrote into the home");
        assert!(!root.exists(), "{args:?} created the data dir");
        assert_eq!(before, after, "{args:?} changed the real profile");
    }
}

#[test]
fn skill_commands_that_write_client_folders_refuse() {
    assert_refused(&[
        &["skill", "install", "some-skill"],
        &["skill", "install", "--link", "some-skill"],
        &["skill", "uninstall", "some-skill"],
        &["skill", "update", "some-skill"],
        &["skill", "merge", "some-skill", "--apply"],
    ]);
}

#[test]
fn local_commands_that_write_refuse() {
    assert_refused(&[
        &["local", "manage", "--from", "inventory.json", "--all"],
        &["local", "disable", "skill:shared:x"],
        &["local", "enable", "skill:shared:x"],
        &["local", "remove", "skill:shared:x"],
        &["local", "restore", "--json"],
        &["local", "restore-one", "removed:x:1"],
    ]);
}

#[test]
fn market_commands_that_write_refuse() {
    assert_refused(&[
        &["market", "add", "owner/repo"],
        &["market", "refresh"],
        &["market", "install", "market:owner/repo:skill:x"],
        &["market", "update", "market:owner/repo:skill:x"],
        &["market", "uninstall", "market:owner/repo:skill:x"],
        &["market", "remove", "owner/repo"],
    ]);
}

#[test]
fn mcp_client_config_commands_refuse() {
    assert_refused(&[&["mcp", "setup"], &["mcp", "remove"]]);
}

#[test]
fn plugin_uninstall_refuses() {
    assert_refused(&[&["plugin", "uninstall", "some-plugin"]]);
}

#[test]
fn sync_choose_refuses() {
    assert_refused(&[
        &["sync", "choose", "--keep", "skill:claude-code:x"],
        &["sync", "choose", "--use", "skill:claude-code:x"],
    ]);
}

#[test]
fn migrate_rollback_refuses() {
    assert_refused(&[&["migrate", "rollback", "--ts", "2026-01-01T000000Z", "--yes"]]);
}

#[test]
fn whole_product_uninstall_refuses() {
    assert_refused(&[&["uninstall", "--yes"], &["uninstall", "--dry-run"]]);
}

/// The read-only neighbours of the refused commands still run on Windows
/// (whatever their answer, it is not the not-ready refusal) and create
/// nothing.
#[test]
fn read_only_commands_still_run() {
    let cases: [&[&str]; 4] = [
        &["local", "archive", "--json"],
        &["market", "list", "--json"],
        &["sync", "attention", "--json"],
        &["status", "--json"],
    ];
    for args in cases {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Scenery");
        let before = snapshot();
        let out = Command::new(env!("CARGO_BIN_EXE_scenery"))
            .args(args)
            .env("SCENERY_TEST_DATA_DIR", &root)
            .env("SCENERY_DISABLE_KEYCHAIN", "1")
            .env_remove("SCENERY_REGISTRY_URL")
            .output()
            .unwrap();
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains(WINDOWS_NOT_READY),
            "{args:?} was refused: {stderr}"
        );
        assert!(!root.exists(), "{args:?} created the data dir");
        assert_eq!(before, after, "{args:?} changed the real profile");
    }
}

#[test]
fn authoring_commands_that_write_folders_refuse() {
    assert_refused(&[
        &["skill", "import", "SKILL.md"],
        &["skill", "init", "demo", "--output-dir", "out"],
        &["skill", "convert", "x", "--output-dir", "out"],
        &["plugin", "import", "x", "--output-dir", "out"],
        &["plugin", "export", "x", "--output-dir", "out"],
        &[
            "skill",
            "author",
            "--name",
            "demo",
            "--prompt-file",
            "prompt.txt",
            "--skip-metadata",
            "--output-dir",
            "out",
        ],
    ]);
}
