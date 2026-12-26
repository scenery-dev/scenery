//! `scenery auth logout --json` in a throwaway HOME: it signs out even when
//! the server cannot be reached, and it never touches a skill, plugin or
//! backup. The real home and keychain are never involved.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

const REGISTRY: &str = "http://127.0.0.1:9";

fn data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Scenery")
    } else {
        home.join(".local/share/Scenery")
    }
}

/// A home with a state.db holding one `auth_tokens` row (a refresh token).
fn signed_in_home(tmp: &Path) -> PathBuf {
    signed_in_home_to(tmp, &[REGISTRY])
}

/// The same, signed in to each of `registries`, with a device session
/// (device_id, device_uuid and a cached identity) shared by them.
fn signed_in_home_to(tmp: &Path, registries: &[&str]) -> PathBuf {
    let home = tmp.join("home");
    fs::create_dir_all(home.join("Library/Application Support")).unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(data_dir(&home)).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    for r in registries {
        rusqlite::Connection::open(state.db_path.as_std_path())
            .unwrap()
            .execute(
                "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, 'acc', 'ref')",
                [r],
            )
            .unwrap();
    }
    state.set_sync_state("device_id", "id-1").unwrap();
    state.set_sync_state("device_uuid", "uuid-1").unwrap();
    state
        .set_sync_state(
            scenery_core::auth::ACCOUNT_IDENTITY_KEY,
            "{\"email\":\"a@b.c\"}",
        )
        .unwrap();
    home
}

fn logout(home: &Path) -> (i32, serde_json::Value) {
    logout_from(home, REGISTRY)
}

fn logout_from(home: &Path, registry: &str) -> (i32, serde_json::Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(["auth", "logout", "--registry-url", registry, "--json"])
        .env_clear()
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("PATH", "/usr/bin:/bin")
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        // Never post a real change notification from a test run.
        .env("SCENERY_NO_NOTIFY", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let v = serde_json::from_str(&text).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {text} / {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}

fn token_rows(home: &Path) -> i64 {
    rusqlite::Connection::open(data_dir(home).join("state.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM auth_tokens", [], |r| r.get(0))
        .unwrap()
}

/// Every path under `root` with its kind and content hash (a symlink by its
/// target text), so any change shows.
fn listing(root: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let key = path.display().to_string();
            if meta.file_type().is_symlink() {
                out.insert(
                    key,
                    format!("link -> {}", fs::read_link(&path).unwrap().display()),
                );
            } else if meta.is_dir() {
                out.insert(key, "dir".into());
                walk(&path, out);
            } else {
                let hash = Sha256::digest(fs::read(&path).unwrap());
                out.insert(key, format!("file {hash:x}"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

#[test]
fn logout_json_offline_still_signs_out() {
    let t = tempfile::tempdir().unwrap();
    let home = signed_in_home(t.path());
    assert_eq!(token_rows(&home), 1);
    let started = std::time::Instant::now();
    let (code, v) = logout(&home);
    assert!(started.elapsed().as_secs() < 20, "logout hung offline");
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "sign_out");
    assert_eq!(v["signed_out"], true);
    assert_eq!(v["session_revoked"], false);
    assert_eq!(v["daemon_notified"], false);
    assert_eq!(v["registry"], REGISTRY);
    assert_eq!(token_rows(&home), 0);
    assert_eq!(v["message"], format!("Logged out from {REGISTRY}."));

    // A second run: nothing to sign out, still exit 0.
    let (code, v) = logout(&home);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["signed_out"], false);
    assert_eq!(v["message"], format!("Not signed in to {REGISTRY}."));
}

#[test]
fn logout_leaves_every_skill_in_place() {
    let t = tempfile::tempdir().unwrap();
    let home = signed_in_home(t.path());
    let skill = home.join(".agents/skills/notes");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: notes\n---\nhi\n").unwrap();
    fs::create_dir_all(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&skill, home.join(".claude/skills/notes")).unwrap();
    let backup = data_dir(&home).join("restore-backups/x");
    fs::create_dir_all(&backup).unwrap();
    fs::write(backup.join("f"), "backup bytes").unwrap();

    let skills = [home.join(".agents"), home.join(".claude")];
    let before: Vec<_> = skills.iter().map(|p| listing(p)).collect();
    let backups_before = listing(&data_dir(&home).join("restore-backups"));

    let (code, v) = logout(&home);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["signed_out"], true);

    let after: Vec<_> = skills.iter().map(|p| listing(p)).collect();
    assert_eq!(before, after, "sign out changed a skill folder");
    assert_eq!(
        backups_before,
        listing(&data_dir(&home).join("restore-backups")),
        "sign out changed a backup"
    );
}

const A: &str = "http://127.0.0.1:9";
const B: &str = "http://127.0.0.1:10";

/// Every device-session key in `sync_state`, as the home holds it now.
fn device_state(home: &Path) -> Vec<Option<String>> {
    let c = rusqlite::Connection::open(data_dir(home).join("state.db")).unwrap();
    [
        "device_id",
        "device_uuid",
        scenery_core::auth::ACCOUNT_IDENTITY_KEY,
    ]
    .iter()
    .map(|k| {
        c.query_row("SELECT value FROM sync_state WHERE key = ?1", [k], |r| {
            r.get::<_, String>(0)
        })
        .ok()
    })
    .collect()
}

fn registries(home: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(data_dir(home).join("state.db")).unwrap();
    let mut s = c
        .prepare("SELECT registry_url FROM auth_tokens ORDER BY 1")
        .unwrap();
    s.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

#[test]
fn logout_of_another_registry_leaves_the_session_alone() {
    let t = tempfile::tempdir().unwrap();
    let home = signed_in_home_to(t.path(), &[A]);
    let before = device_state(&home);
    assert!(before.iter().all(|v| v.is_some()));
    let (code, v) = logout_from(&home, B);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["signed_out"], false);
    assert_eq!(registries(&home), vec![A.to_string()]);
    assert_eq!(device_state(&home), before, "device session was touched");
}

#[test]
fn logout_of_one_of_two_registries_keeps_the_device_session() {
    let t = tempfile::tempdir().unwrap();
    let home = signed_in_home_to(t.path(), &[A, B]);
    let before = device_state(&home);
    let (code, v) = logout_from(&home, B);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["signed_out"], true);
    assert_eq!(registries(&home), vec![A.to_string()]);
    assert_eq!(device_state(&home), before, "device session was touched");
}

#[test]
fn logout_of_the_only_registry_clears_the_device_session() {
    let t = tempfile::tempdir().unwrap();
    let home = signed_in_home_to(t.path(), &[A]);
    let (code, v) = logout_from(&home, A);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["signed_out"], true);
    assert!(registries(&home).is_empty());
    // device_id and the cached identity go; the Mac's stable device_uuid stays.
    assert_eq!(
        device_state(&home),
        vec![None, Some("uuid-1".to_string()), None]
    );
}

#[test]
fn logout_json_with_unreadable_data_prints_a_report_and_exits_1() {
    let t = tempfile::tempdir().unwrap();
    // A HOME that is a file: the data folder cannot be made.
    let home = t.path().join("home-is-a-file");
    fs::write(&home, "x").unwrap();
    let (code, v) = logout(&home);
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["signed_out"], false);
    assert_eq!(v["message"], "Scenery could not read its data on this Mac.");
}
