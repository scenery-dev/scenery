//! `scenery local` end to end with the real binary and a fixture HOME. Every
//! test runs against its own temporary home and data dir; nothing here
//! touches the real ones.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Path -> (kind, size, mode, link target). Modification times are left out.
type Snapshot = BTreeMap<PathBuf, (char, u64, u32, Option<PathBuf>)>;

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
        let kind = if m.is_dir() {
            'd'
        } else if m.file_type().is_symlink() {
            'l'
        } else {
            'f'
        };
        let target = m
            .file_type()
            .is_symlink()
            .then(|| fs::read_link(&p).unwrap());
        // A directory's own size is the file system's bookkeeping, not content.
        let size = if m.is_dir() { 0 } else { m.len() };
        out.insert(rel, (kind, size, m.mode(), target));
        if m.is_dir() {
            walk(root, &p, out);
        }
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A home with a skill in the shared folder and one in the Claude Code folder.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    // The platform data folder's parent exists before the run, so a purge
    // that leaves it alone still gives an identical snapshot.
    let data_parent = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".local/share")
    };
    fs::create_dir_all(data_parent).unwrap();
    let notes = home.join(".agents/skills/notes");
    write(
        &notes.join("SKILL.md"),
        "---\nname: notes\ndescription: d\n---\nbody\n",
    );
    write(&notes.join(".hidden"), "dot file\n");
    write(&notes.join("scripts/run.sh"), "#!/bin/sh\necho hi\n");
    fs::set_permissions(
        notes.join("scripts/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("SKILL.md", notes.join("link-to-skill")).unwrap();
    let other = home.join(".claude/skills/other");
    write(
        &other.join("SKILL.md"),
        "---\nname: other\ndescription: d\n---\nother body\n",
    );
    (tmp, home)
}

fn scenery(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env("HOME", home)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap()
}

fn inventory_to(home: &Path, file: &Path) -> serde_json::Value {
    let out = scenery(home, &["inventory", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    fs::write(file, &out.stdout).unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

fn state_of(inv: &serde_json::Value, name: &str) -> String {
    inv["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "skill" && i["name"] == name)
        .unwrap_or_else(|| panic!("no skill {name} in {inv}"))["state"]
        .as_str()
        .unwrap()
        .to_string()
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "not json ({e}): {} / {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn has_scenery_dir(snap: &Snapshot) -> bool {
    snap.keys()
        .any(|p| p.components().any(|c| c.as_os_str() == "Scenery"))
}

#[test]
fn end_to_end() {
    let (tmp, home) = fixture();
    let inv_file = tmp.path().join("inv.json");
    let before = snapshot(&home);

    inventory_to(&home, &inv_file);
    let from = inv_file.to_str().unwrap();
    let out = scenery(
        &home,
        &["local", "manage", "--from", from, "--all", "--json"],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "manage");
    let results = v["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{v}");
    assert!(results.iter().all(|r| r["result"] == "managed"), "{v}");

    let inv = inventory_to(&home, &inv_file);
    assert_eq!(state_of(&inv, "notes"), "managed");
    assert_eq!(state_of(&inv, "other"), "managed");

    let out = scenery(&home, &["local", "disable", "skill:shared:notes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "disabled");
    let inv = inventory_to(&home, &inv_file);
    assert_eq!(state_of(&inv, "notes"), "disabled");

    let out = scenery(&home, &["local", "enable", "skill:shared:notes", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "enabled");

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let after = snapshot(&home);
    assert!(!has_scenery_dir(&after), "data dir left behind");
    assert_eq!(after, before, "HOME is not what it was before manage");
    assert!(!home.join("Scenery-restored").exists());
}

#[test]
fn only_expected_paths_change_on_manage() {
    let (tmp, home) = fixture();
    let inv_file = tmp.path().join("inv.json");
    let before = snapshot(&home);
    inventory_to(&home, &inv_file);
    let out = scenery(
        &home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--all",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    let after = snapshot(&home);
    for (p, v) in &after {
        if before.get(p) == Some(v) {
            continue;
        }
        let s = p.to_string_lossy();
        let ok = has_scenery_dir(&BTreeMap::from([(p.clone(), v.clone())]))
            || s.starts_with(".agents/skills/notes")
            || s.starts_with(".agents/skills/other")
            || s.starts_with(".claude/skills/notes")
            || s.starts_with(".claude/skills/other")
            || s == ".agents"
            || s == ".agents/skills";
        assert!(ok, "unexpected change: {s}");
    }
    for p in before.keys() {
        let s = p.to_string_lossy();
        assert!(
            after.contains_key(p)
                || s.starts_with(".agents/skills/")
                || s.starts_with(".claude/skills/"),
            "path vanished: {s}"
        );
    }
}

#[test]
fn no_process_survives_and_no_agent_is_installed() {
    let (tmp, home) = fixture();
    let inv_file = tmp.path().join("inv.json");
    inventory_to(&home, &inv_file);
    let out = scenery(
        &home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--all",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    assert!(!home.join("Library/LaunchAgents").exists());
    assert!(!home.join(".config/systemd").exists());
    // The fixture path is on this test's command lines only.
    let pg = Command::new("pgrep")
        .args(["-f", tmp.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(
        pg.status.code(),
        Some(1),
        "a process still runs: {}",
        String::from_utf8_lossy(&pg.stdout)
    );
}

#[test]
fn restore_with_nothing_managed_creates_nothing() {
    let (_tmp, home) = fixture();
    let before = snapshot(&home);
    let out = scenery(&home, &["local", "restore"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing to restore"));
    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["presence"], "none");
    assert_eq!(snapshot(&home), before);
}

#[test]
fn manage_with_stale_inventory_exits_3() {
    let (tmp, home) = fixture();
    let inv_file = tmp.path().join("inv.json");
    inventory_to(&home, &inv_file);
    write(
        &home.join(".agents/skills/notes/SKILL.md"),
        "---\nname: notes\ndescription: d\n---\nedited after the scan\n",
    );
    let out = scenery(
        &home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--id",
            "skill:shared:notes",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(3), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "changed");
    assert_eq!(
        fs::read_to_string(home.join(".agents/skills/notes/SKILL.md")).unwrap(),
        "---\nname: notes\ndescription: d\n---\nedited after the scan\n"
    );
}

#[test]
fn bad_inventory_is_a_usage_error() {
    let (tmp, home) = fixture();
    let bad = tmp.path().join("bad.json");
    fs::write(&bad, "not json").unwrap();
    let out = scenery(
        &home,
        &["local", "manage", "--from", bad.to_str().unwrap(), "--all"],
    );
    assert_eq!(out.status.code(), Some(2));
    fs::write(&bad, r#"{"schema":2,"items":[]}"#).unwrap();
    let out = scenery(
        &home,
        &["local", "manage", "--from", bad.to_str().unwrap(), "--all"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(!has_scenery_dir(&snapshot(&home)));
}
