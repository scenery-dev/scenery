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
        .env(scenery_core::home::TEST_HOME_ENV, home)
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
    // The data folder was removed: `data_kept` is present and null.
    let v = json(&out);
    assert!(v.get("data_kept").is_some_and(|k| k.is_null()), "{v}");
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
    let v = json(&out);
    assert_eq!(v["presence"], "none");
    assert!(v.get("data_kept").is_some_and(|k| k.is_null()), "{v}");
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

// ── Final review C1 / C2 ──────────────────────────────────────────────────────

/// A home with no skills; the platform data folder's parent exists.
fn bare_home() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(data_dir(&home).parent().unwrap()).unwrap();
    (tmp, home)
}

fn data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Scenery")
    } else {
        home.join(".local/share/Scenery")
    }
}

fn skill_md(body: &str) -> String {
    format!("---\nname: x\ndescription: d\n---\n{body}\n")
}

/// `local manage --all` from a fresh inventory; returns the JSON.
fn manage_all(home: &Path, inv_file: &Path) -> (Option<i32>, serde_json::Value) {
    inventory_to(home, inv_file);
    let out = scenery(
        home,
        &[
            "local",
            "manage",
            "--from",
            inv_file.to_str().unwrap(),
            "--all",
            "--json",
        ],
    );
    (out.status.code(), json(&out))
}

/// Every `SKILL.md` content under `home` outside Scenery's data folder, with
/// the folder holding it (relative to `home`).
fn skill_copies(home: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (p, (kind, ..)) in snapshot(home) {
        if kind != 'f' || !p.file_name().is_some_and(|n| n == "SKILL.md") {
            continue;
        }
        if has_scenery_dir(&BTreeMap::from([(p.clone(), ('f', 0, 0, None))])) {
            continue;
        }
        let dir = p.parent().unwrap().to_string_lossy().to_string();
        out.push((dir, fs::read_to_string(home.join(&p)).unwrap()));
    }
    out.sort();
    out
}

fn journal_entries(home: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(data_dir(home).join("restore-journal.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
        .unwrap_or_default()
}

/// C1: remove x, create and manage a new x, restore: both the old and the
/// new content exist, the old one at its original path or in
/// ~/Scenery-restored, and nothing is copied to a path it never lived at.
#[test]
fn removed_skill_survives_managing_the_same_name_again() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(&home.join(".claude/skills/x/SKILL.md"), &skill_md("OLD X"));
    let (code, v) = manage_all(&home, &inv_file);
    assert_eq!(code, Some(0), "{v}");
    let out = scenery(&home, &["local", "remove", "skill:shared:x", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));

    write(&home.join(".agents/skills/x/SKILL.md"), &skill_md("NEW X"));
    let (code, v) = manage_all(&home, &inv_file);
    assert_eq!(code, Some(0), "{v}");
    // The stashed removed record is not an inventory item.
    let inv = inventory_to(&home, &inv_file);
    let xs: Vec<_> = inv["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "skill" && i["name"] == "x")
        .collect();
    assert_eq!(xs.len(), 1, "{inv}");
    assert_eq!(xs[0]["state"], "managed");

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));

    let copies = skill_copies(&home);
    let new_at: Vec<_> = copies.iter().filter(|(_, c)| c.contains("NEW X")).collect();
    let old_at: Vec<_> = copies.iter().filter(|(_, c)| c.contains("OLD X")).collect();
    assert_eq!(new_at.len(), 1, "{copies:?}");
    assert_eq!(new_at[0].0, ".agents/skills/x", "{copies:?}");
    assert_eq!(old_at.len(), 1, "the removed skill is lost: {copies:?}");
    assert!(
        old_at[0].0 == ".claude/skills/x" || old_at[0].0.starts_with("Scenery-restored/x"),
        "{copies:?}"
    );
    assert!(!data_dir(&home).exists(), "every backup was used");
}

/// C1: remove -> manage -> remove -> manage -> restore keeps all three.
#[test]
fn repeated_remove_and_manage_keeps_every_removed_copy() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(&home.join(".claude/skills/x/SKILL.md"), &skill_md("ONE"));
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let out = scenery(&home, &["local", "remove", "skill:shared:x"]);
    assert_eq!(out.status.code(), Some(0));
    write(&home.join(".agents/skills/x/SKILL.md"), &skill_md("TWO"));
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let out = scenery(&home, &["local", "remove", "skill:shared:x"]);
    assert_eq!(out.status.code(), Some(0));
    write(&home.join(".agents/skills/x/SKILL.md"), &skill_md("THREE"));
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let copies = skill_copies(&home);
    for body in ["ONE", "TWO", "THREE"] {
        let n = copies.iter().filter(|(_, c)| c.contains(body)).count();
        assert_eq!(n, 1, "{body}: {copies:?}");
    }
    let three = copies.iter().find(|(_, c)| c.contains("THREE")).unwrap();
    assert_eq!(three.0, ".agents/skills/x");
}

/// C2: a skill holding a FIFO fails to manage; afterwards the journal and
/// the backups hold nothing from that attempt, and `local restore` works.
#[test]
fn a_failed_manage_leaves_no_backup_and_restore_still_works() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(
        &home.join(".claude/skills/a/SKILL.md"),
        "---\nname: a\ndescription: d\n---\na\n",
    );
    write(
        &home.join(".claude/skills/b/SKILL.md"),
        "---\nname: b\ndescription: d\n---\nb\n",
    );
    let fifo = home.join(".claude/skills/b/pipe");
    let mk = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(mk.success());

    let (code, v) = manage_all(&home, &inv_file);
    assert_eq!(code, Some(1), "{v}");
    let res = v["results"].as_array().unwrap();
    let of = |name: &str| {
        res.iter()
            .find(|r| r["id"].as_str().unwrap().ends_with(&format!(":{name}")))
            .unwrap()["result"]
            .clone()
    };
    assert_eq!(of("a"), "managed", "{v}");
    assert_eq!(of("b"), "failed", "{v}");
    let entries = journal_entries(&home);
    assert!(
        entries
            .iter()
            .all(|e| !e["target_path"].as_str().unwrap().ends_with("/b")),
        "{entries:?}"
    );
    let backups: Vec<String> = snapshot(&data_dir(&home).join("restore-backups"))
        .keys()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|p| p.ends_with("/b"))
        .collect();
    assert!(backups.is_empty(), "{backups:?}");
    assert!(fs::symlink_metadata(&fifo).is_ok(), "b is untouched");

    write(&home.join(".agents/skills/a/notes.md"), "edited a");
    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/a/notes.md")).unwrap(),
        "edited a"
    );
    assert!(!data_dir(&home).exists());
}

/// C2: with data free mode did not make, `local restore` restores the free
/// items, exits 0 and leaves the foreign backup and its journal entry exactly
/// as they were.
#[test]
fn restore_with_mixed_data_keeps_foreign_backups_byte_identical() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(
        &home.join(".claude/skills/a/SKILL.md"),
        "---\nname: a\ndescription: d\n---\na\n",
    );
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    write(&home.join(".agents/skills/a/notes.md"), "edited a");

    // A full-runner backup and journal entry left behind by an earlier
    // uninstall.
    let data = data_dir(&home);
    let foreign = data.join("restore-backups/2026-11-01T000000Z-zz/adopted/y");
    write(&foreign.join("SKILL.md"), "the user's y");
    write(&foreign.join("sub/file"), "more");
    let mut entries = journal_entries(&home);
    let entry = serde_json::json!({
        "op": "file_delete",
        "ts": "2026-11-01T00:00:00Z",
        "source": "adopted",
        "slug": "y",
        "target_path": home.join(".claude/skills/y").to_string_lossy(),
        "backup_path": foreign.to_string_lossy(),
        "detail": {"reason": "adopt_takeover"}
    });
    entries.push(entry.clone());
    fs::write(
        data.join("restore-journal.json"),
        serde_json::to_vec_pretty(&entries).unwrap(),
    )
    .unwrap();
    let before = snapshot(&foreign);

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let v = json(&out);
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["result"] == "restored"),
        "{v}"
    );
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/a/notes.md")).unwrap(),
        "edited a"
    );
    assert_eq!(snapshot(&foreign), before, "foreign backup changed");
    // Data was kept: `data_kept` names the masked data folder.
    let masked = format!("~/{}", data.strip_prefix(&home).unwrap().to_string_lossy());
    assert_eq!(v["data_kept"], masked.as_str(), "{v}");
    assert_eq!(
        fs::read_to_string(foreign.join("SKILL.md")).unwrap(),
        "the user's y"
    );
    assert_eq!(
        journal_entries(&home),
        vec![entry],
        "only the foreign entry is left"
    );
    assert!(
        !home.join(".claude/skills/y").exists(),
        "foreign entry not replayed"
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

/// A restore whose final purge fails leaves data behind: `data_kept` names
/// the masked data folder instead of null. (A file with the macOS user
/// immutable flag cannot be removed.)
#[cfg(target_os = "macos")]
#[test]
fn restore_with_a_failed_purge_reports_the_kept_folder() {
    use std::os::unix::ffi::OsStrExt;
    fn set_flags(p: &Path, flags: libc::c_uint) {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::chflags(c.as_ptr(), flags) }, 0);
    }
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(
        &home.join(".claude/skills/a/SKILL.md"),
        "---\nname: a\ndescription: d\n---\na\n",
    );
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let data = data_dir(&home);
    let stuck = data.join("stuck/file");
    write(&stuck, "x");
    set_flags(&stuck, libc::UF_IMMUTABLE);

    let out = scenery(&home, &["local", "restore", "--json"]);
    set_flags(&stuck, 0);
    let v = json(&out);
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/a/SKILL.md")).unwrap(),
        "---\nname: a\ndescription: d\n---\na\n",
        "{v}"
    );
    assert!(data.exists(), "{v}");
    let masked = format!("~/{}", data.strip_prefix(&home).unwrap().to_string_lossy());
    assert_eq!(v["data_kept"], masked.as_str(), "{v}");
}

// ── Archive and Add back ──────────────────────────────────────────────────────

/// `local archive` on a Mac with nothing creates nothing and lists nothing.
#[test]
fn archive_with_nothing_creates_nothing() {
    let (_tmp, home) = bare_home();
    let before = snapshot(&home);
    let out = scenery(&home, &["local", "archive", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v = json(&out);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "archive");
    assert_eq!(v["presence"], "none");
    assert_eq!(v["items"], serde_json::json!([]));
    assert_eq!(snapshot(&home), before);
    let out = scenery(&home, &["local", "restore-one", "skill:shared:x", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["results"][0]["result"], "not_found");
    assert_eq!(snapshot(&home), before);
}

/// Remove -> archive (creates no file) -> restore-one -> inventory shows it
/// managed -> whole restore puts the original back at its path, once.
#[test]
fn remove_archive_restore_one_then_restore() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(&home.join(".claude/skills/x/SKILL.md"), &skill_md("MY X"));
    let before = snapshot(&home);
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let out = scenery(&home, &["local", "remove", "skill:shared:x", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));

    let snap = snapshot(&home);
    let out = scenery(&home, &["local", "archive", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(snapshot(&home), snap, "archive changed the home");
    let v = json(&out);
    assert_eq!(v["presence"], "free_mode");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{v}");
    assert_eq!(items[0]["id"], "skill:shared:x");
    assert_eq!(items[0]["kind"], "skill");
    assert_eq!(items[0]["name"], "x");
    assert!(items[0]["removed_at"].is_string(), "{v}");
    assert!(
        items[0]["backup"].as_str().unwrap().starts_with("~/"),
        "{v}"
    );

    let out = scenery(&home, &["local", "restore-one", "skill:shared:x", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let v = json(&out);
    assert_eq!(v["command"], "restore_one");
    assert_eq!(v["results"][0]["result"], "restored", "{v}");
    let inv = inventory_to(&home, &inv_file);
    assert_eq!(state_of(&inv, "x"), "managed");
    let out = scenery(&home, &["local", "archive", "--json"]);
    assert_eq!(json(&out)["items"], serde_json::json!([]));

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(
        skill_copies(&home),
        vec![(".claude/skills/x".to_string(), skill_md("MY X"))]
    );
    assert!(!data_dir(&home).exists(), "every backup was used");
    // Manage leaves the empty shared folders it made, with or without
    // restore-one; everything else is as it was.
    let mut after = snapshot(&home);
    after.remove(Path::new(".agents/skills"));
    after.remove(Path::new(".agents"));
    assert_eq!(after, before);
}

/// restore-one refuses (exit 3, nothing changes) when the name is managed
/// again, and lists the removed copy under its own id.
#[test]
fn restore_one_refuses_a_name_managed_again() {
    let (tmp, home) = bare_home();
    let inv_file = tmp.path().join("inv.json");
    write(&home.join(".claude/skills/x/SKILL.md"), &skill_md("OLD X"));
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let out = scenery(&home, &["local", "remove", "skill:shared:x"]);
    assert_eq!(out.status.code(), Some(0));
    write(&home.join(".agents/skills/x/SKILL.md"), &skill_md("NEW X"));
    assert_eq!(manage_all(&home, &inv_file).0, Some(0));
    let v = json(&scenery(&home, &["local", "archive", "--json"]));
    let id = v["items"][0]["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("removed:x:"), "{v}");
    let snap = snapshot(&home);
    let out = scenery(&home, &["local", "restore-one", &id, "--json"]);
    assert_eq!(out.status.code(), Some(3), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "name_taken");
    assert_eq!(snapshot(&home), snap);
}

// ── A different copy of a managed skill (choose a copy) ──────────────────────

/// `notes` managed from the shared folder, then a different real folder
/// put at Claude Code's path in place of Scenery's link. Returns the
/// inventory file, rescanned.
fn managed_with_stray(tmp: &Path, home: &Path) -> PathBuf {
    let inv_file = tmp.join("inv.json");
    let (code, v) = manage_all(home, &inv_file);
    assert_eq!(code, Some(0), "{v}");
    let link = home.join(".claude/skills/notes");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    fs::remove_file(&link).unwrap();
    write(
        &link.join("SKILL.md"),
        "---\nname: notes\ndescription: d\n---\nmy own copy\n",
    );
    let inv = inventory_to(home, &inv_file);
    let state = |id: &str| {
        inv["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .map(|i| i["state"].clone())
    };
    assert_eq!(state("skill:shared:notes"), Some("managed".into()), "{inv}");
    assert_eq!(
        state("skill:claude-code:notes"),
        Some("unmanaged".into()),
        "{inv}"
    );
    inv_file
}

fn manage_ids(home: &Path, inv_file: &Path, ids: &[&str], keep: Option<&str>) -> Output {
    let mut argv = vec!["local", "manage", "--from", inv_file.to_str().unwrap()];
    for id in ids {
        argv.extend(["--id", id]);
    }
    if let Some(k) = keep {
        argv.extend(["--keep", k]);
    }
    argv.push("--json");
    scenery(home, &argv)
}

/// Every file under `root` with its bytes (state.db left out).
fn contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    snapshot(root)
        .into_iter()
        .filter(|(p, (k, ..))| *k == 'f' && !p.to_string_lossy().contains("state.db"))
        .map(|(p, _)| (p.clone(), fs::read(root.join(&p)).unwrap()))
        .collect()
}

#[test]
fn a_stray_of_a_managed_skill_is_a_choice_and_restore_puts_it_back() {
    let (tmp, home) = fixture();
    let pre = contents(&home.join(".agents/skills/notes"));
    let inv_file = managed_with_stray(tmp.path(), &home);
    let stray = "skill:claude-code:notes";
    let managed = "skill:shared:notes";

    // No choice yet: both copies are candidates and nothing changes.
    let before = (snapshot(&home), contents(&home));
    let out = manage_ids(&home, &inv_file, &[stray], None);
    assert_eq!(out.status.code(), Some(3), "{}", json(&out));
    let v = json(&out);
    assert_eq!(v["results"][0]["result"], "conflict", "{v}");
    assert_eq!(
        v["results"][0]["candidates"],
        serde_json::json!([stray, managed])
    );
    assert_eq!((snapshot(&home), contents(&home)), before);

    // The app's choice: both ids, keep the managed copy.
    let out = manage_ids(&home, &inv_file, &[stray, managed], Some(managed));
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let v = json(&out);
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["result"] == "managed"),
        "{v}"
    );
    let link = home.join(".claude/skills/notes");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let inv = inventory_to(&home, &inv_file);
    assert!(
        inv["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| !(i["name"] == "notes" && i["state"] == "unmanaged")),
        "{inv}"
    );

    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(contents(&home.join(".agents/skills/notes")), pre);
    assert_eq!(
        fs::read_to_string(link.join("SKILL.md")).unwrap(),
        "---\nname: notes\ndescription: d\n---\nmy own copy\n"
    );
    assert!(!has_scenery_dir(&snapshot(&home)), "data dir left behind");
}

#[test]
fn keeping_the_stray_replaces_the_managed_copy_and_restore_keeps_both() {
    let (tmp, home) = fixture();
    let pre = contents(&home.join(".agents/skills/notes"));
    let inv_file = managed_with_stray(tmp.path(), &home);
    let stray = "skill:claude-code:notes";
    let out = manage_ids(
        &home,
        &inv_file,
        &[stray, "skill:shared:notes"],
        Some(stray),
    );
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(
        fs::read_to_string(home.join(".agents/skills/notes/SKILL.md")).unwrap(),
        "---\nname: notes\ndescription: d\n---\nmy own copy\n"
    );
    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    // The shared folder holds its pre-Scenery content, Claude Code's folder
    // the copy that was there, and nothing is left in the data folder.
    assert_eq!(contents(&home.join(".agents/skills/notes")), pre);
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/notes/SKILL.md")).unwrap(),
        "---\nname: notes\ndescription: d\n---\nmy own copy\n"
    );
    assert!(!has_scenery_dir(&snapshot(&home)), "data dir left behind");
}

/// A copy a Teams sign-in left behind (marker `auto_managed`, no free-mode
/// row, no sidecar) and a different copy at Claude Code's path: free mode
/// offers the choice, takes the leftover over, and restore leaves each copy
/// where it was.
#[test]
fn a_teams_leftover_and_a_stray_are_a_choice_and_restore_keeps_both() {
    let (tmp, home) = fixture();
    let inv_file = tmp.path().join("inv.json");
    let notes = home.join(".agents/skills/notes");
    let pre = contents(&notes);
    // Free mode's state exists (another skill is managed).
    inventory_to(&home, &inv_file);
    let out = manage_ids(&home, &inv_file, &["skill:claude-code:other"], None);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let conn = rusqlite::Connection::open(data_dir(&home).join("state.db")).unwrap();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, installation_id, source_sha256, migrated_at, origin, skill_id)
         VALUES (?1, 'skill', 'notes', 'inst-1', 'x', '2026-11-01T00:00:00Z', 'auto_managed', 'sk-notes')",
        [notes.to_string_lossy()],
    )
    .unwrap();
    drop(conn);
    let stray_md = "---\nname: notes\ndescription: d\n---\nmy own copy\n";
    write(&home.join(".claude/skills/notes/SKILL.md"), stray_md);
    let inv = inventory_to(&home, &inv_file);
    let shared = inv["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "skill:shared:notes")
        .unwrap()
        .clone();
    assert_eq!(shared["state"], "managed", "{inv}");
    let stray = "skill:claude-code:notes";
    let managed = "skill:shared:notes";

    let out = manage_ids(&home, &inv_file, &[stray], None);
    assert_eq!(out.status.code(), Some(3), "{}", json(&out));
    assert_eq!(
        json(&out)["results"][0]["candidates"],
        serde_json::json!([stray, managed])
    );

    let out = manage_ids(&home, &inv_file, &[stray, managed], Some(stray));
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(
        fs::read_to_string(notes.join("SKILL.md")).unwrap(),
        stray_md
    );
    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(contents(&notes), pre);
    assert_eq!(
        fs::read_to_string(home.join(".claude/skills/notes/SKILL.md")).unwrap(),
        stray_md
    );
}

/// A home with a plugin Claude Code installed itself (`helper@acme`): a tree
/// with an executable and an inner link, its `installed_plugins.json` entry
/// and its `enabledPlugins` value, beside another plugin and a marketplace.
fn claude_plugin_home() -> (tempfile::TempDir, PathBuf) {
    let (tmp, home) = bare_home();
    let claude = home.join(".claude");
    let cache = claude.join("plugins/cache/acme/helper/1.0.0");
    write(
        &cache.join(".claude-plugin/plugin.json"),
        r#"{"name":"helper"}"#,
    );
    write(&cache.join("bin/tool"), "#!/bin/sh\necho tool\n");
    fs::set_permissions(cache.join("bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("bin/tool", cache.join("tool-link")).unwrap();
    write(
        &claude.join("plugins/known_marketplaces.json"),
        "{\"acme\": {\"source\": \"x\"}}\n",
    );
    write(
        &claude.join("plugins/marketplaces/acme/marketplace.json"),
        "{}",
    );
    let installed = serde_json::json!({
        "version": 2,
        "plugins": {
            "other@acme": [{"scope": "user", "installPath": "/x", "version": "1"}],
            "helper@acme": [{"scope": "user", "installPath": cache.to_string_lossy(), "version": "1.0.0"}]
        }
    });
    write(
        &claude.join("plugins/installed_plugins.json"),
        &(serde_json::to_string_pretty(&installed).unwrap() + "\n"),
    );
    write(
        &claude.join("settings.json"),
        "{\n  \"model\": \"opus\",\n  \"enabledPlugins\": {\n    \"helper@acme\": true,\n    \"other@acme\": false\n  }\n}\n",
    );
    (tmp, home)
}

fn read_json(p: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

/// `~/.claude` without the two JSON files Scenery edits (compared by value).
fn claude_tree(home: &Path) -> Snapshot {
    let mut s = snapshot(&home.join(".claude"));
    s.remove(Path::new("plugins/installed_plugins.json"));
    s.remove(Path::new("settings.json"));
    s
}

/// Remove of a Claude Code plugin -> Archive -> restore-one puts it back;
/// remove again -> whole-Mac restore puts it back and leaves no data.
#[test]
fn claude_code_plugin_remove_archive_restore_one_then_restore() {
    let (_tmp, home) = claude_plugin_home();
    let installed = home.join(".claude/plugins/installed_plugins.json");
    let settings = home.join(".claude/settings.json");
    let (tree, inst, set) = (
        claude_tree(&home),
        read_json(&installed),
        read_json(&settings),
    );
    let id = "plugin:claude-code:helper@acme";

    let out = scenery(&home, &["local", "remove", id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "removed");
    assert!(!home
        .join(".claude/plugins/cache/acme/helper/1.0.0")
        .exists());
    assert!(read_json(&installed)["plugins"]
        .get("helper@acme")
        .is_none());
    assert!(read_json(&settings)["enabledPlugins"]
        .get("helper@acme")
        .is_none());

    let out = scenery(&home, &["local", "archive", "--json"]);
    let v = json(&out);
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{v}");
    assert_eq!(
        (items[0]["kind"].as_str(), items[0]["name"].as_str()),
        (Some("plugin"), Some("helper"))
    );
    let archived = items[0]["id"].as_str().unwrap().to_string();

    let out = scenery(&home, &["local", "restore-one", &archived, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(json(&out)["results"][0]["result"], "restored");
    assert_eq!(claude_tree(&home), tree);
    assert_eq!(read_json(&installed), inst);
    assert_eq!(read_json(&settings), set);
    assert_eq!(
        json(&scenery(&home, &["local", "archive", "--json"]))["items"],
        serde_json::json!([])
    );

    let out = scenery(&home, &["local", "remove", id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    let out = scenery(&home, &["local", "restore", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", json(&out));
    assert_eq!(claude_tree(&home), tree);
    assert_eq!(read_json(&installed), inst);
    assert_eq!(read_json(&settings), set);
    assert!(!data_dir(&home).exists(), "every backup was used");
}
