//! On Windows, a command whose implementation a later plan builds fails
//! loudly with `WINDOWS_NOT_READY` (client configs wait for the Clients plan,
//! `uninstall` for the Package plan), a command Windows never offers answers
//! `NOT_OFFERED_ON_WINDOWS`, and neither changes anything in the user's real
//! profile; the skill commands run; `--version` works. Real binary.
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

use scenery_core::platform::{NOT_OFFERED_ON_WINDOWS, WINDOWS_NOT_READY};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

/// Path -> (is_dir, size, modified).
type Fingerprint = BTreeMap<PathBuf, (bool, u64, Option<SystemTime>)>;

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

/// Runs `args` with a temp home and a temp data dir (nothing in either yet),
/// returning the output and the data dir. Every child process in this file
/// goes through here, so none reads or writes the real profile or a real
/// `state.db`.
fn run_temp(args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    run_in_temp_home(args, home.path(), &data.path().join("Scenery"))
}

#[test]
fn unfinished_windows_paths_fail_loudly() {
    let cases: [&[&str]; 2] = [&["daemon", "install"], &["daemon", "uninstall"]];
    for args in cases {
        let before = snapshot();
        let out = run_temp(args);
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
    let out = run_temp(&["--version"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "--version printed {stdout}"
    );
}

/// Runs `args` in a temp home (an empty `.claude` folder in it) with a temp
/// data dir that does not exist yet. The child gets `SCENERY_TEST_HOME` set
/// to the temp home, so it never sees the real profile.
fn run_in_temp_home(args: &[&str], home: &Path, root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("USERPROFILE", home)
        .env("SCENERY_TEST_DATA_DIR", root)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
        .output()
        .unwrap()
}

/// Runs each command and asserts it refuses with exit 1 and `message`, before
/// anything is created: the `.claude` folder stays empty, nothing else
/// appears in the home, the data dir is not created and the real profile is
/// unchanged. `dirs::home_dir` ignores `USERPROFILE` on Windows, hence the
/// real-profile snapshot as well.
fn assert_refused(cases: &[&[&str]], message: &str) {
    for args in cases {
        let home = tempfile::tempdir().unwrap();
        let claude = home.path().join(".claude");
        std::fs::create_dir(&claude).unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Scenery");
        let before = snapshot();
        let out = run_in_temp_home(args, home.path(), &root);
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}; stderr: {stderr}");
        assert!(
            stderr.contains(message),
            "{args:?} stderr lacks {message:?}: {stderr}"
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

/// `skill install` is lifted: it reaches the (unreachable) registry and
/// fails with exit 1 and the registry connection error, not a hold, a
/// bootstrap failure or a panic, and the real profile is unchanged.
#[test]
fn skill_commands_run_in_the_test_home() {
    for args in [
        &["skill", "install", "some-skill"][..],
        &["skill", "install", "--link", "some-skill"][..],
    ] {
        let before = snapshot();
        let out = run_temp(args);
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}; stderr: {stderr}");
        assert!(
            stderr.contains("failed to reach registry at http://127.0.0.1:9/"),
            "{args:?} did not fail on the registry connection: {stderr}"
        );
        assert!(
            !stderr.contains(WINDOWS_NOT_READY)
                && !stderr.contains(NOT_OFFERED_ON_WINDOWS)
                && !stderr.contains("failed to bootstrap state")
                && !stderr.contains("panicked"),
            "{args:?} failed for another reason: {stderr}"
        );
        assert_eq!(before, after, "{args:?} changed the real profile");
    }
}

/// `skill init` writes only its output folder.
#[test]
fn skill_init_writes_only_its_output_dir() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().join("Scenery");
    let out_dir = home.path().join("out");
    let before = snapshot();
    let out = run_in_temp_home(
        &[
            "skill",
            "init",
            "demo",
            "--output-dir",
            out_dir.to_str().unwrap(),
        ],
        home.path(),
        &root,
    );
    let after = snapshot();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(out_dir.join("demo").join("SKILL.md").is_file());
    let mut in_home: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    in_home.sort();
    assert_eq!(
        in_home,
        [".claude", "out"],
        "skill init wrote into the home"
    );
    let in_claude: Vec<_> = std::fs::read_dir(home.path().join(".claude"))
        .unwrap()
        .flatten()
        .collect();
    assert!(in_claude.is_empty(), "skill init wrote {in_claude:?}");
    assert!(!root.exists(), "skill init created the data dir");
    assert_eq!(before, after, "skill init changed the real profile");
}

#[test]
fn mcp_client_config_commands_refuse() {
    assert_refused(&[&["mcp", "setup"], &["mcp", "remove"]], WINDOWS_NOT_READY);
}

#[test]
fn plugin_uninstall_refuses() {
    assert_refused(
        &[&["plugin", "uninstall", "some-plugin"]],
        WINDOWS_NOT_READY,
    );
}

#[test]
fn migrate_rollback_refuses() {
    assert_refused(
        &[&["migrate", "rollback", "--ts", "2026-01-01T000000Z", "--yes"]],
        WINDOWS_NOT_READY,
    );
}

#[test]
fn whole_product_uninstall_refuses() {
    assert_refused(
        &[&["uninstall", "--yes"], &["uninstall", "--dry-run"]],
        WINDOWS_NOT_READY,
    );
}

/// Free mode and the Mac app's commands are never offered on Windows, the
/// read-only ones included.
#[test]
fn free_mode_and_mac_app_commands_are_not_offered() {
    assert_refused(
        &[
            &["local", "manage", "--from", "inventory.json", "--all"],
            &["local", "disable", "skill:shared:x"],
            &["local", "enable", "skill:shared:x"],
            &["local", "remove", "skill:shared:x"],
            &["local", "restore", "--json"],
            &["local", "restore-one", "removed:x:1"],
            &["local", "archive", "--json"],
            &["local", "compare", "skill:shared:x"],
            &["market", "add", "owner/repo"],
            &["market", "refresh"],
            &["market", "install", "market:owner/repo:skill:x"],
            &["market", "update", "market:owner/repo:skill:x"],
            &["market", "uninstall", "market:owner/repo:skill:x"],
            &["market", "remove", "owner/repo"],
            &["market", "list", "--json"],
            &["sync", "choose", "--keep", "x"],
            &["sync", "choose", "--use", "x"],
            &["sync", "compare", "x"],
            &["sync", "attention", "--json"],
            &["scan", "--once"],
        ],
        NOT_OFFERED_ON_WINDOWS,
    );
}

/// The read-only commands Windows keeps still run (whatever their answer, it
/// is not a refusal), in a temp home, and create nothing in the real profile.
#[test]
fn read_only_commands_still_run() {
    let cases: [&[&str]; 3] = [
        &["status", "--json"],
        &["inventory", "--json"],
        &["sync", "status", "--json"],
    ];
    for args in cases {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("Scenery");
        let before = snapshot();
        let out = run_in_temp_home(args, home.path(), &root);
        let after = snapshot();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains(WINDOWS_NOT_READY) && !stderr.contains(NOT_OFFERED_ON_WINDOWS),
            "{args:?} was refused: {stderr}"
        );
        assert!(!root.exists(), "{args:?} created the data dir");
        assert_eq!(
            std::fs::read_dir(home.path()).unwrap().count(),
            1,
            "{args:?} wrote into the home"
        );
        assert_eq!(before, after, "{args:?} changed the real profile");
    }
}

/// The authoring commands write only the folder they are given.
#[test]
fn authoring_commands_write_only_their_output_dir() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".claude")).unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().join("Scenery");
    let work = home.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let missing = work.join("missing");
    let out_dir = work.join("out");
    let before = snapshot();
    for args in [
        vec![
            "skill",
            "convert",
            missing.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
        ],
        vec![
            "plugin",
            "import",
            missing.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
        ],
        vec![
            "plugin",
            "export",
            missing.to_str().unwrap(),
            "--output-dir",
            out_dir.to_str().unwrap(),
        ],
    ] {
        let out = run_in_temp_home(&args, home.path(), &root);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains(WINDOWS_NOT_READY) && !stderr.contains(NOT_OFFERED_ON_WINDOWS),
            "{args:?} was refused: {stderr}"
        );
    }
    let in_claude: Vec<_> = std::fs::read_dir(home.path().join(".claude"))
        .unwrap()
        .flatten()
        .collect();
    assert!(in_claude.is_empty());
    assert!(!root.exists());
    assert_eq!(before, snapshot());
}
