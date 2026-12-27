//! "Restore original setup" after a busy session, end to end with the real
//! binary, a fixture HOME that holds Scenery's data folder at its real place
//! (so `market/` is covered) and a local mock of GitHub. Nothing here touches
//! the real home or the real network.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};

const SHA_1: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_2: &str = "89abcdef0123456789abcdef0123456789abcdef";
const A: &str = "scenery-fixtures/demo-a";
const B: &str = "scenery-fixtures/demo-b";
const MA: &str = "scn-scenery-fixtures-demo-a-0dd5935428f7";

fn skill_md(name: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {name} skill.\n---\n{body}\n")
}

fn tarball(repo: &str, sha: &str, files: &[(&str, String)]) -> Vec<u8> {
    let top = format!("{}-{sha}", repo.split('/').next_back().unwrap());
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    for (path, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, format!("{top}/{path}"), body.as_bytes())
            .unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

fn repo_a(proofread: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            ".claude-plugin/marketplace.json",
            json!({"name": "demo-a", "plugins": [
                {"name": "w", "source": "./plugins/w"},
                {"name": "x", "source": "./plugins/x"}]})
            .to_string(),
        ),
        (
            "plugins/w/.claude-plugin/plugin.json",
            json!({"name": "w", "version": "1.0.0"}).to_string(),
        ),
        ("plugins/w/commands/edit.md", "Edit the text.\n".into()),
        (
            "plugins/w/skills/proofread/SKILL.md",
            skill_md("proofread", proofread),
        ),
        (
            "plugins/x/.claude-plugin/plugin.json",
            json!({"name": "x", "version": "0.1.0"}).to_string(),
        ),
        (
            "plugins/x/skills/second/SKILL.md",
            skill_md("second", "Second."),
        ),
        ("skills/notes/SKILL.md", skill_md("notes", "Market notes.")),
    ]
}

fn repo_b() -> Vec<(&'static str, String)> {
    vec![
        (
            ".claude-plugin/marketplace.json",
            json!({"name": "demo-b", "plugins": [{"name": "y", "source": "./plugins/y"}]})
                .to_string(),
        ),
        (
            "plugins/y/.claude-plugin/plugin.json",
            json!({"name": "y", "version": "2.0.0"}).to_string(),
        ),
        ("plugins/y/commands/go.md", "Go.\n".into()),
        (
            "plugins/y/skills/other/SKILL.md",
            skill_md("other", "Other."),
        ),
    ]
}

fn write(p: &Path, body: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn data_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Scenery")
}

/// A realistic Mac: Claude Code settings with the user's keys, a plugin the
/// user installed from another marketplace, a skill of their own, Codex.
fn prepare(home: &Path) {
    fs::create_dir_all(home.join("Library/Application Support")).unwrap();
    write(
        &home.join(".claude/settings.json"),
        "{\n    \"theme\" : \"dark\" ,\n  \"enabledPlugins\": {\"theirs@their-market\": true}\n}\n",
    );
    write(
        &home.join(".claude/plugins/known_marketplaces.json"),
        "{ \"their-market\" : {\"source\":{\"source\":\"github\",\"repo\":\"a/b\"}} }\n",
    );
    let cache = home.join(".claude/plugins/cache/their-market/theirs/1.0.0");
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        &format!(
            "{{\n \"version\" : 2,\n \"plugins\" : {{ \"theirs@their-market\": [{{\"scope\":\"user\",\"installPath\":\"{}\"}}] }}\n}}\n",
            cache.display()
        ),
    );
    write(
        &cache.join(".claude-plugin/plugin.json"),
        r#"{"name":"theirs","version":"1.0.0"}"#,
    );
    write(
        &home.join(".agents/skills/my-own/SKILL.md"),
        &skill_md("my-own", "Mine."),
    );
    write(&home.join(".codex/config.toml"), "model = \"x\"\n");
}

type Tree = BTreeMap<String, String>;

/// Every path under `home` with its bytes, link target and mode, except
/// Scenery's own data folder.
fn tree(home: &Path) -> Tree {
    use std::os::unix::fs::PermissionsExt;
    fn walk(base: &Path, dir: &Path, skip: &Path, out: &mut Tree) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p == skip {
                continue;
            }
            let rel = p.strip_prefix(base).unwrap().display().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            let mode = m.permissions().mode() & 0o777;
            if m.file_type().is_symlink() {
                out.insert(rel, format!("link {:?}", fs::read_link(&p).unwrap()));
            } else if m.is_dir() {
                out.insert(rel, format!("dir {mode:o}"));
                walk(base, &p, skip, out);
            } else {
                out.insert(rel, format!("file {mode:o} {:?}", fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Tree::new();
    walk(home, home, &data_dir(home), &mut out);
    out
}

fn without_restored(mut t: Tree) -> Tree {
    t.retain(|k, _| k != "Scenery-restored" && !k.starts_with("Scenery-restored/"));
    t
}

struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    server: mockito::ServerGuard,
    mocks: Vec<mockito::Mock>,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        prepare(&home);
        let server = mockito::Server::new();
        Self {
            _tmp: tmp,
            home,
            server,
            mocks: Vec::new(),
        }
    }

    fn serve(&mut self, repo: &str, sha: &str, files: &[(&str, String)]) {
        self.mocks.push(
            self.server
                .mock("GET", format!("/api/repos/{repo}/commits/HEAD").as_str())
                .with_body(sha)
                .create(),
        );
        self.mocks.push(
            self.server
                .mock("GET", format!("/codeload/{repo}/tar.gz/{sha}").as_str())
                .with_body(tarball(repo, sha, files))
                .create(),
        );
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_scenery"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env(scenery_core::home::TEST_HOME_ENV, &self.home)
            .env("SCENERY_DISABLE_KEYCHAIN", "1")
            .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
            .env("SCENERY_MARKET_TEST_ORIGIN", self.server.url())
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str], want_exit: i32) -> Value {
        let out = self.run(args);
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(
            out.status.code(),
            Some(want_exit),
            "{args:?}: {text} / {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{args:?} not JSON ({e}): {text}"))
    }

    /// The busy session: two plugins from one repo, one from another, a
    /// single skill, one plugin turned off, one updated after a refresh.
    fn session(&mut self) {
        self.serve(A, SHA_1, &repo_a("Proofread v1."));
        self.serve(B, SHA_1, &repo_b());
        self.json(&["market", "add", A, "--json"], 0);
        self.json(&["market", "add", B, "--json"], 0);
        for id in [
            format!("market:{A}:plugin:w"),
            format!("market:{A}:plugin:x"),
            format!("market:{B}:plugin:y"),
            format!("market:{A}:skill:skills/notes"),
        ] {
            let v = self.json(&["market", "install", &id, "--json"], 0);
            assert_eq!(v["results"][0]["result"], "installed", "{v}");
        }
        let v = self.json(
            &[
                "local",
                "disable",
                &format!("plugin:shared:x@{MA}"),
                "--json",
            ],
            0,
        );
        assert_eq!(v["results"][0]["result"], "off", "{v}");
        // The branch moves: refresh, then update the plugin.
        self.mocks.clear();
        self.serve(A, SHA_2, &repo_a("Proofread v2."));
        self.json(&["market", "refresh", A, "--json"], 0);
        let v = self.json(
            &[
                "market",
                "update",
                &format!("market:{A}:plugin:w"),
                "--json",
            ],
            0,
        );
        assert_eq!(v["results"][0]["result"], "updated", "{v}");
    }

    fn market_rows(&self) -> i64 {
        let db = data_dir(&self.home).join("state.db");
        let Ok(c) =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            return 0;
        };
        c.query_row(
            "SELECT COUNT(*) FROM local_items WHERE kind LIKE 'market_%' OR id LIKE 'plugin:shared:%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }
}

fn set_aside(v: &Value) -> Vec<String> {
    v["set_aside"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn restore_returns_a_busy_home_byte_for_byte() {
    let mut w = World::new();
    let before = tree(&w.home);
    w.session();
    assert_ne!(tree(&w.home), before);
    assert!(data_dir(&w.home).join("market").exists());
    let v = w.json(&["local", "restore", "--json"], 0);
    assert!(set_aside(&v).is_empty(), "{v}");
    assert_eq!(tree(&w.home), before);
    assert!(!data_dir(&w.home).join("market").exists());
    assert_eq!(w.market_rows(), 0);
}

#[test]
fn restore_names_every_edited_copy_it_sets_aside() {
    let mut w = World::new();
    let before = tree(&w.home);
    w.session();
    fs::write(
        w.home.join(".agents/skills/proofread/SKILL.md"),
        "my edited skill\n",
    )
    .unwrap();
    let cache_file = w.home.join(format!(
        ".claude/plugins/cache/{MA}/w/1.0.0/commands/edit.md"
    ));
    fs::write(&cache_file, "my edited cache file\n").unwrap();
    let v = w.json(&["local", "restore", "--json"], 0);
    let aside = set_aside(&v);
    assert!(
        aside.contains(&"~/Scenery-restored/proofread".to_string()),
        "{aside:?}"
    );
    let cache_copy = aside
        .iter()
        .find(|p| p.starts_with("~/Scenery-restored/w-cache"))
        .unwrap_or_else(|| panic!("no cache copy named: {aside:?}"));
    let real = |p: &str| w.home.join(p.strip_prefix("~/").unwrap());
    assert_eq!(
        fs::read_to_string(real("~/Scenery-restored/proofread/SKILL.md")).unwrap(),
        "my edited skill\n"
    );
    assert_eq!(
        fs::read_to_string(real(cache_copy).join("commands/edit.md")).unwrap(),
        "my edited cache file\n"
    );
    assert_eq!(aside.len(), 2, "{aside:?}");
    assert_eq!(without_restored(tree(&w.home)), without_restored(before));
    assert!(!data_dir(&w.home).join("market").exists());
    assert_eq!(w.market_rows(), 0);
}

#[test]
fn restore_twice_is_a_no_op() {
    let mut w = World::new();
    w.session();
    w.json(&["local", "restore", "--json"], 0);
    let after_first = tree(&w.home);
    let v = w.json(&["local", "restore", "--json"], 0);
    assert_eq!(v["results"], json!([]), "{v}");
    assert_eq!(tree(&w.home), after_first);
    assert!(!data_dir(&w.home).exists(), "the second run created data");
}

#[test]
fn restore_after_a_failed_restore_finishes() {
    let mut w = World::new();
    let before = tree(&w.home);
    w.session();
    // The user moved settings.json elsewhere and linked to it.
    let settings = w.home.join(".claude/settings.json");
    let moved = w.home.join("elsewhere.json");
    scenery_core::fs_retry::rename(&settings, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &settings).unwrap();
    let moved_bytes = fs::read(&moved).unwrap();
    let v = w.json(&["local", "restore", "--json"], 1);
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["result"] == "failed"),
        "{v}"
    );
    assert_eq!(
        fs::read(&moved).unwrap(),
        moved_bytes,
        "written through the link"
    );
    assert!(data_dir(&w.home).join("state.db").exists(), "data kept");
    // The user puts the file back; the second run finishes the job.
    fs::remove_file(&settings).unwrap();
    scenery_core::fs_retry::rename(&moved, &settings).unwrap();
    let v = w.json(&["local", "restore", "--json"], 0);
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["result"] != "failed"),
        "{v}"
    );
    assert_eq!(tree(&w.home), before);
    assert!(!data_dir(&w.home).join("market").exists());
    assert_eq!(w.market_rows(), 0);
}
