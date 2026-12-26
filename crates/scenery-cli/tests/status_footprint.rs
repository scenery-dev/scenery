//! `scenery status --json` leaves no footprint: exit 0, valid JSON, and the
//! whole fixture HOME (data folder included) has the same size, mtime and
//! mode for every path, with no new path, for presence none, free mode and a
//! full runner. Real binary, fixture HOME.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type Snapshot = BTreeMap<PathBuf, (u64, i64, i64, u32)>;

fn snapshot(root: &Path) -> Snapshot {
    let mut out = Snapshot::new();
    walk(root, root, &mut out);
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Snapshot) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let m = fs::symlink_metadata(&p).unwrap();
        let rel = p.strip_prefix(root).unwrap().to_path_buf();
        out.insert(rel, (m.len(), m.mtime(), m.mtime_nsec(), m.mode()));
        if m.is_dir() {
            walk(root, &p, out);
        }
    }
}

fn home(tmp: &Path) -> PathBuf {
    let home = tmp.join("home");
    let skill = home.join(".agents/skills/notes");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: notes\ndescription: d\n---\nbody\n",
    )
    .unwrap();
    home
}

fn scenery(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap()
}

fn status(home: &Path) -> serde_json::Value {
    let before = snapshot(home);
    let out = scenery(home, &["status", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(snapshot(home), before, "status changed the home folder");
    // The plain-text form is read-only too.
    let out = scenery(home, &["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(snapshot(home), before, "status changed the home folder");
    v
}

#[test]
fn status_with_no_scenery_data_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = home(tmp.path());
    let v = status(&home);
    assert_eq!(v["presence"], "none");
    assert_eq!(v["daemon_running"], false);
    assert!(v["install_kind"].is_null() && v["registry"].is_null());
}

#[test]
fn status_in_free_mode_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = home(tmp.path());
    let inv = scenery(&home, &["inventory", "--json"]);
    let inv_file = tmp.path().join("inv.json");
    fs::write(&inv_file, &inv.stdout).unwrap();
    let out = scenery(
        &home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--all",
            "--json",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v = status(&home);
    assert_eq!(v["presence"], "free_mode");
    assert_eq!(v["managed"]["skills"], 1, "{v}");
    assert_eq!(v["signed_in"], false);
}

#[test]
fn status_with_a_full_runner_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = home(tmp.path());
    // The per-user agent file alone means a full runner.
    #[cfg(target_os = "macos")]
    let agent = home.join("Library/LaunchAgents/dev.scenery.agent.plist");
    #[cfg(not(target_os = "macos"))]
    let agent = home.join(".config/systemd/user/scenery.service");
    fs::create_dir_all(agent.parent().unwrap()).unwrap();
    fs::write(&agent, "x").unwrap();
    let v = status(&home);
    assert_eq!(v["presence"], "full_runner");
    assert_eq!(v["install_kind"], "user_agent");
    assert_eq!(v["daemon_running"], false);
}

/// `state.db` in WAL mode with a live `-wal` (a writer holds it open, the
/// newest row is only in the `-wal`): status reads that row and creates no
/// file; `state.db` and its `-wal` keep their size and mtime.
#[test]
fn status_reads_a_live_wal_and_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = home(tmp.path());
    let inv = scenery(&home, &["inventory", "--json"]);
    let inv_file = tmp.path().join("inv.json");
    fs::write(&inv_file, &inv.stdout).unwrap();
    let out = scenery(
        &home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--all",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    let db = find(&home, "state.db").expect("state.db");
    let writer = rusqlite::Connection::open(&db).unwrap();
    let mode: String = writer
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    writer
        .execute_batch("PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    writer
        .execute(
            "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, changed_at) \
             VALUES ('skill:shared:later', 'skill', 'later', 'disabled', NULL, '[]', 'now')",
            [],
        )
        .unwrap();
    let wal = db.with_file_name("state.db-wal");
    assert!(wal.is_file() && fs::metadata(&wal).unwrap().len() > 0);

    let mut before = snapshot(&home);
    // The live writer owns the shared-memory index; only creations and the
    // database files themselves are compared.
    before.retain(|p, _| !p.ends_with("state.db-shm"));
    let out = scenery(&home, &["status", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut after = snapshot(&home);
    after.retain(|p, _| !p.ends_with("state.db-shm"));
    assert_eq!(after, before, "status changed or created a file");
    assert_eq!(v["managed"]["skills"], 2, "the -wal row was not read: {v}");
    drop(writer);
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()? {
        let p = e.ok()?.path();
        if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
        if p.is_dir() && !p.is_symlink() {
            if let Some(f) = find(&p, name) {
                return Some(f);
            }
        }
    }
    None
}
