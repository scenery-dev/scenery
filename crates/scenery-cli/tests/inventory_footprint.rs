//! `scenery inventory` leaves no footprint: the fixture HOME is unchanged
//! after a run, no `Scenery` data dir appears, and an existing `state.db` is
//! neither refused nor modified.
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

fn build_home(home: &Path) {
    let skill = home.join(".agents/skills/notes");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: notes\ndescription: d\n---\nbody\n",
    )
    .unwrap();
    let plugin = home.join(".claude/plugins/cache/acme/helper/1.0.0");
    fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"helper","version":"1.0.0"}"#,
    )
    .unwrap();
    fs::write(
        home.join(".claude/plugins/installed_plugins.json"),
        format!(
            r#"{{"version":2,"plugins":{{"helper@acme":[{{"scope":"user","installPath":"{}"}}]}}}}"#,
            plugin.display()
        ),
    )
    .unwrap();
    fs::write(
        home.join(".claude/settings.json"),
        r#"{"enabledPlugins":{"helper@acme":true}}"#,
    )
    .unwrap();
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","some-server"]}}}"#,
    )
    .unwrap();
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .arg("inventory")
        .args(args)
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    build_home(&home);
    (tmp, home)
}

#[test]
fn json_run_leaves_home_unchanged() {
    let (_tmp, home) = fixture();
    let before = snapshot(&home);
    let out = run(&home, &["--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let after = snapshot(&home);
    assert_eq!(after, before, "HOME changed");
    assert!(
        !after
            .keys()
            .any(|p| p.components().any(|c| c.as_os_str() == "Scenery")),
        "a Scenery data dir was created"
    );
}

#[test]
fn json_has_schema_1_and_expected_items() {
    let (_tmp, home) = fixture();
    let out = run(&home, &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["schema"], 1);
    let items = v["items"].as_array().unwrap();
    let has = |kind: &str, name: &str| items.iter().any(|i| i["kind"] == kind && i["name"] == name);
    assert!(has("skill", "notes"), "{items:?}");
    assert!(has("plugin", "helper"), "{items:?}");
    assert!(has("mcp", "fs"), "{items:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains(home.to_str().unwrap()), "unmasked home path");
}

#[test]
fn plain_summary_lists_counts() {
    let (_tmp, home) = fixture();
    let out = run(&home, &[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("1 skill"), "{text}");
    assert!(text.contains("1 MCP server"), "{text}");
}

#[test]
fn works_when_state_db_exists() {
    let (_tmp, home) = fixture();
    let data_dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Scenery")
    } else {
        home.join(".local/share/Scenery")
    };
    fs::create_dir_all(&data_dir).unwrap();
    let db = data_dir.join("state.db");
    fs::write(&db, b"").unwrap();
    let before = snapshot(&home);
    let m = fs::metadata(&db).unwrap();
    let out = run(&home, &["--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["name"] == "notes"));
    let m2 = fs::metadata(&db).unwrap();
    assert_eq!(
        (m.len(), m.mtime(), m.mtime_nsec()),
        (m2.len(), m2.mtime(), m2.mtime_nsec())
    );
    assert_eq!(snapshot(&home), before, "HOME changed");
}
