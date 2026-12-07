#![allow(clippy::unwrap_used)]
use super::*;
use std::cell::{Cell, RefCell};
use std::io::Write;

const C1: &str = "0123456789abcdef0123456789abcdef01234567";
const C2: &str = "89abcdef0123456789abcdef0123456789abcdef";
const NOW: &str = "2026-12-06T10:00:00Z";

fn repo() -> RepoRef {
    RepoRef {
        owner: "o".into(),
        repo: "r".into(),
    }
}

/// A GitHub-style tarball (`r-<sha>/...`) from `(path, body)` pairs.
fn tarball(files: &[(&str, &str)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    for (name, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, format!("r-top/{name}"), body.as_bytes())
            .unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

/// A tarball with a raw `..` entry (the tar builder refuses to write one).
fn evil_tarball() -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    let mut h = tar::Header::new_gnu();
    h.set_size(1);
    h.set_mode(0o644);
    let name = b"r-top/../evil";
    h.as_old_mut().name[..name.len()].copy_from_slice(name);
    h.set_cksum();
    b.append(&h, &b"x"[..]).unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

struct Fake {
    commit: RefCell<String>,
    tar: RefCell<Vec<u8>>,
    pins: Cell<usize>,
    downloads: Cell<usize>,
    fail_download: Cell<bool>,
}

impl Fake {
    fn new(commit: &str, tar: Vec<u8>) -> Self {
        Self {
            commit: RefCell::new(commit.into()),
            tar: RefCell::new(tar),
            pins: Cell::new(0),
            downloads: Cell::new(0),
            fail_download: Cell::new(false),
        }
    }
}

impl RepoFetcher for Fake {
    fn pin(&self, _: &RepoRef) -> Result<String, FetchError> {
        self.pins.set(self.pins.get() + 1);
        Ok(self.commit.borrow().clone())
    }
    fn download(&self, _: &RepoRef, _: &str, to: &Path) -> Result<u64, FetchError> {
        self.downloads.set(self.downloads.get() + 1);
        if self.fail_download.get() {
            return Err(FetchError::Network("down".into()));
        }
        let bytes = self.tar.borrow();
        fs::File::create(to).unwrap().write_all(&bytes).unwrap();
        Ok(bytes.len() as u64)
    }
}

fn skill_tar() -> Vec<u8> {
    tarball(&[
        (
            "skills/notes/SKILL.md",
            "---\nname: notes\ndescription: d\n---\nbody\n",
        ),
        (
            "skills/other/SKILL.md",
            "---\nname: other\ndescription: d\n---\nbody\n",
        ),
    ])
}

fn root() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("data");
    (d, r)
}

#[test]
fn add_writes_snapshot_and_sources_json() {
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    let out = add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(matches!(out, AddOutcome::Added(_)));
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("market/sources.json")).unwrap())
            .unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["sources"][0]["id"], "o/r");
    assert_eq!(json["sources"][0]["commit"], C1);
    assert!(snapshot_dir(&root, "o/r", C1)
        .join("skills/notes/SKILL.md")
        .is_file());
    let tmp = root.join("market/tmp");
    assert!(!tmp.exists() || fs::read_dir(tmp).unwrap().next().is_none());
    assert_eq!(load_sources(&root).unwrap()[0].items.len(), 2);
}

#[test]
fn a_killed_download_leaves_nothing_that_the_next_add_keeps() {
    // `market add` killed mid-download (Cancel in the app) leaves its temp
    // file and maybe a half-unpacked folder; the next add or refresh clears
    // them before it does anything else, also when it ends up up to date.
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    let tmp = root.join("market/tmp");
    fs::create_dir_all(tmp.join("half")).unwrap();
    fs::write(tmp.join("dead.tar.gz"), b"partial").unwrap();
    fs::write(tmp.join("half/x"), b"x").unwrap();
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(!tmp.exists() || fs::read_dir(&tmp).unwrap().next().is_none());
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("dead2.tar.gz"), b"partial").unwrap();
    let out = add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(matches!(out, AddOutcome::UpToDate(_)));
    assert!(!tmp.exists() || fs::read_dir(&tmp).unwrap().next().is_none());
}

#[test]
fn refresh_same_commit_is_up_to_date_without_download() {
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let out = add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(matches!(out, AddOutcome::UpToDate(_)));
    assert_eq!(f.downloads.get(), 1);
    assert_eq!(f.pins.get(), 2);
}

#[test]
fn refresh_new_commit_replaces_snapshot_and_drops_old() {
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    *f.commit.borrow_mut() = C2.into();
    let out = add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(matches!(out, AddOutcome::Refreshed(_)));
    assert!(snapshot_dir(&root, "o/r", C2).is_dir());
    assert!(!snapshot_dir(&root, "o/r", C1).exists());
    assert_eq!(load_sources(&root).unwrap()[0].commit, C2);
}

#[test]
fn failed_download_keeps_previous_state() {
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let before = fs::read(root.join("market/sources.json")).unwrap();
    *f.commit.borrow_mut() = C2.into();
    f.fail_download.set(true);
    assert!(add_or_refresh(&root, &repo(), &f, NOW).is_err());
    assert_eq!(fs::read(root.join("market/sources.json")).unwrap(), before);
    assert!(snapshot_dir(&root, "o/r", C1).is_dir());
    assert!(!snapshot_dir(&root, "o/r", C2).exists());
}

#[test]
fn unsafe_tarball_writes_nothing() {
    let (_d, root) = root();
    let f = Fake::new(C1, evil_tarball());
    let err = add_or_refresh(&root, &repo(), &f, NOW).unwrap_err();
    assert!(matches!(err, FetchError::Unsafe(_)), "{err:?}");
    assert!(!root.join("market/sources.json").exists());
    assert!(!root.join("market/snapshots").exists());
    assert!(!root.join("evil").exists() && !root.join("market/evil").exists());
}

#[test]
fn overlay_marks_name_taken_from_disk() {
    let (d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let home = d.path().join("home");
    fs::create_dir_all(home.join(".claude/skills/notes")).unwrap();
    let mut sources = load_sources(&root).unwrap();
    overlay_states(&mut sources, &home, &[]);
    let state = |n: &str| {
        sources[0]
            .items
            .iter()
            .find(|i| i.name == n)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(state("notes"), "name_taken");
    assert_eq!(state("other"), "available");
}

#[test]
fn overlay_marks_installed_and_update_available() {
    let (d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let mut sources = load_sources(&root).unwrap();
    let item = sources[0].items[0].clone();
    let info = |h: &str| InstalledInfo {
        inventory_id: "skill:shared:x".into(),
        commit: C1.into(),
        content_hash: h.into(),
        accepted_findings: false,
        state: "managed".into(),
        missing_clients: Vec::new(),
        part_of: None,
    };
    let same = info(item.content_hash.as_deref().unwrap());
    overlay_states(
        &mut sources,
        &d.path().join("home"),
        &[(item.id.clone(), same)],
    );
    assert_eq!(sources[0].items[0].state, "installed");
    sources[0].items[0].state = "available".into();
    overlay_states(
        &mut sources,
        &d.path().join("home"),
        &[(item.id.clone(), info("old"))],
    );
    assert_eq!(sources[0].items[0].state, "update_available");
}

#[test]
fn remove_source_forgets_and_deletes_snapshot() {
    let (_d, root) = root();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(remove_source(&root, "o/r").unwrap());
    assert!(load_sources(&root).unwrap().is_empty());
    assert!(!snapshot_dir(&root, "o/r", C1).exists());
    assert!(!remove_source(&root, "o/r").unwrap());
}

#[test]
fn lock_is_exclusive() {
    let (_d, root) = root();
    let a = try_lock(&root).unwrap().unwrap();
    assert!(try_lock(&root).unwrap().is_none());
    drop(a);
    assert!(try_lock(&root).unwrap().is_some());
}

#[test]
fn inline_entry_env_never_reaches_list_json_or_sources_json() {
    let (_d, root) = root();
    let f = Fake::new(
        C1,
        tarball(&[
            (
                ".claude-plugin/marketplace.json",
                r#"{"plugins":[{"name":"a","source":"./a","mcpServers":{"s":{"command":"x","env":{"TOKEN":"abc-secret"}}}}]}"#,
            ),
            ("a/commands/x.md", "x"),
        ]),
    );
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let on_disk = std::fs::read_to_string(root.join("market/sources.json")).unwrap();
    assert!(!on_disk.contains("abc-secret"));
    let listed = serde_json::to_string(&load_sources(&root).unwrap()).unwrap();
    assert!(!listed.contains("abc-secret"));
}

fn plugin_tar() -> Vec<u8> {
    tarball(&[
        (
            ".claude-plugin/marketplace.json",
            r#"{"plugins":[{"name":"w","source":"./plugins/w"}]}"#,
        ),
        (
            "plugins/w/skills/s/SKILL.md",
            "---\nname: s\ndescription: d\n---\nbody\n",
        ),
    ])
}

#[test]
fn overlay_marks_plugins_installed_and_update_available() {
    let (d, root) = root();
    let f = Fake::new(C1, plugin_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let home = d.path().join("home");
    // A folder with the plugin's name is not "name taken" for a plugin.
    fs::create_dir_all(home.join(".agents/skills/w")).unwrap();
    let mut sources = load_sources(&root).unwrap();
    let ix = sources[0]
        .items
        .iter()
        .position(|i| i.kind == "plugin")
        .unwrap();
    assert_eq!(sources[0].items[ix].state, "available");
    overlay_states(&mut sources, &home, &[]);
    assert_eq!(sources[0].items[ix].state, "available");
    let id = sources[0].items[ix].id.clone();
    let hash = sources[0].items[ix].content_hash.clone().unwrap();
    let info = |h: &str, state: &str| InstalledInfo {
        inventory_id: "plugin:shared:w@scn-o-r".into(),
        commit: C1.into(),
        content_hash: h.into(),
        accepted_findings: false,
        state: state.into(),
        missing_clients: vec!["codex".into()],
        part_of: None,
    };
    overlay_states(
        &mut sources,
        &home,
        &[(id.clone(), info(&hash, "disabled"))],
    );
    let item = &sources[0].items[ix];
    assert_eq!(item.state, "installed");
    let got = item.installed.as_ref().unwrap();
    assert_eq!(got.state, "disabled");
    assert_eq!(got.missing_clients, ["codex"]);
    sources[0].items[ix].state = "available".into();
    overlay_states(&mut sources, &home, &[(id, info("old", "managed"))]);
    assert_eq!(sources[0].items[ix].state, "update_available");
}

#[test]
fn clear_tmp_leaves_plugin_scratch_alone() {
    let (_d, root) = root();
    let plugin = market_dir(&root).join("plugin-tmp/old-x");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("cache"), "parked").unwrap();
    let ours = tmp_dir(&root).join("leftover");
    fs::create_dir_all(&ours).unwrap();
    let f = Fake::new(C1, skill_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    assert!(!ours.exists(), "market/tmp is cleared");
    assert_eq!(fs::read_to_string(plugin.join("cache")).unwrap(), "parked");
}

#[test]
fn overlay_does_not_treat_a_part_skill_as_a_standalone_install() {
    let (d, root) = root();
    let f = Fake::new(C1, plugin_tar());
    add_or_refresh(&root, &repo(), &f, NOW).unwrap();
    let home = d.path().join("home");
    let mut sources = load_sources(&root).unwrap();
    let ix = sources[0]
        .items
        .iter()
        .position(|i| i.kind == "skill")
        .unwrap();
    let id = sources[0].items[ix].id.clone();
    let info = |part_of: Option<&str>| InstalledInfo {
        inventory_id: "skill:shared:s".into(),
        commit: C1.into(),
        content_hash: "an older hash".into(),
        accepted_findings: false,
        state: "managed".into(),
        missing_clients: Vec::new(),
        part_of: part_of.map(str::to_string),
    };
    // Alone, a differing hash is an update.
    overlay_states(&mut sources, &home, &[(id.clone(), info(None))]);
    assert_eq!(sources[0].items[ix].state, "update_available");
    let json = serde_json::to_value(&sources[0].items[ix]).unwrap();
    assert!(json["installed"].get("part_of").is_none(), "{json}");
    // With a plugin it is installed with the plugin: never an update of its own.
    sources[0].items[ix].state = "available".into();
    overlay_states(
        &mut sources,
        &home,
        &[(id, info(Some("market:o/r:plugin:w")))],
    );
    assert_eq!(sources[0].items[ix].state, "installed");
    let json = serde_json::to_value(&sources[0].items[ix]).unwrap();
    assert_eq!(json["installed"]["part_of"], "market:o/r:plugin:w");
}
