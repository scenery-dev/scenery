//! `scenery market` end to end with the real binary, a fixture HOME and a
//! local mock of GitHub (`SCENERY_MARKET_TEST_ORIGIN`, debug builds only).
//! Nothing here touches the real home or the real network.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

type Snapshot = BTreeMap<PathBuf, (char, u64)>;

fn snapshot(root: &Path) -> Snapshot {
    fn walk(root: &Path, dir: &Path, out: &mut Snapshot) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let m = fs::symlink_metadata(&p).unwrap();
            let kind = if m.is_dir() { 'd' } else { 'f' };
            let size = if m.is_dir() { 0 } else { m.len() };
            out.insert(p.strip_prefix(root).unwrap().to_path_buf(), (kind, size));
            if m.is_dir() {
                walk(root, &p, out);
            }
        }
    }
    let mut out = Snapshot::new();
    walk(root, root, &mut out);
    out
}

fn tarball() -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    let body = "---\nname: notes\ndescription: d\n---\nbody\n";
    let mut h = tar::Header::new_gnu();
    h.set_size(body.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    b.append_data(
        &mut h,
        format!("r-{SHA}/skills/notes/SKILL.md"),
        body.as_bytes(),
    )
    .unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data_parent = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".local/share")
    };
    fs::create_dir_all(data_parent).unwrap();
    (tmp, home)
}

fn scenery(home: &Path, origin: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        .env("SCENERY_REGISTRY_URL", "http://127.0.0.1:9")
        .env("SCENERY_MARKET_TEST_ORIGIN", origin)
        .output()
        .unwrap()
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

/// A mock GitHub that must be asked exactly once for the pin and once for
/// the tarball over the whole test.
struct Github {
    server: mockito::ServerGuard,
    pin: mockito::Mock,
    codeload: mockito::Mock,
}

fn github() -> Github {
    let mut server = mockito::Server::new();
    let pin = server
        .mock("GET", "/api/repos/o/r/commits/HEAD")
        .with_body(SHA)
        .expect(1)
        .create();
    let codeload = server
        .mock("GET", format!("/codeload/o/r/tar.gz/{SHA}").as_str())
        .with_body(tarball())
        .expect(1)
        .create();
    Github {
        server,
        pin,
        codeload,
    }
}

impl Github {
    fn assert_once(&self) {
        self.pin.assert();
        self.codeload.assert();
    }
}

#[test]
fn add_then_list_end_to_end() {
    let (_tmp, home) = fixture();
    let g = github();
    let out = scenery(&home, &g.server.url(), &["market", "add", "o/r", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let added = json(&out);
    assert_eq!(added["results"][0]["result"], "added");
    let list = json(&scenery(
        &home,
        &g.server.url(),
        &["market", "list", "--json"],
    ));
    assert_eq!(list["sources"], added["sources"]);
    assert_eq!(list["sources"][0]["commit"], SHA);
    assert_eq!(list["sources"][0]["items"][0]["name"], "notes");
    g.assert_once();
}

#[test]
fn inventory_and_local_never_contact_the_origin() {
    let (_tmp, home) = fixture();
    let g = github();
    scenery(&home, &g.server.url(), &["market", "add", "o/r", "--json"]);
    for args in [
        &["inventory", "--json"][..],
        &["local", "restore", "--json"],
    ] {
        let out = scenery(&home, &g.server.url(), args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
    }
    g.assert_once();
}

#[test]
fn list_and_remove_make_no_request() {
    let (_tmp, home) = fixture();
    let g = github();
    scenery(&home, &g.server.url(), &["market", "add", "o/r", "--json"]);
    scenery(&home, &g.server.url(), &["market", "list", "--json"]);
    let out = scenery(
        &home,
        &g.server.url(),
        &["market", "remove", "o/r", "--json"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["results"][0]["result"], "removed");
    g.assert_once();
}

#[test]
fn add_touches_nothing_outside_market_dir() {
    let (_tmp, home) = fixture();
    let before = snapshot(&home);
    let g = github();
    let out = scenery(&home, &g.server.url(), &["market", "add", "o/r", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let after = snapshot(&home);
    let market = after
        .keys()
        .filter(|p| p.components().any(|c| c.as_os_str() == "market"))
        .count();
    assert!(market > 0);
    let outside: Vec<_> = after
        .iter()
        .filter(|(p, _)| !p.components().any(|c| c.as_os_str() == "market"))
        .filter(|(p, v)| before.get(*p) != Some(v))
        .collect();
    // Only the folders above `market/` may be new.
    for (p, (kind, _)) in &outside {
        assert_eq!(*kind, 'd', "unexpected file {p:?}");
        assert!(p.ends_with("Scenery") || before.contains_key(*p), "{p:?}");
    }
    assert!(!after.keys().any(|p| p.ends_with("state.db")));
    g.assert_once();
}

#[test]
fn the_apps_argument_shape_puts_user_text_after_double_dash() {
    // The Mac app passes every flag first, then `--`, then the typed text.
    let (_tmp, home) = fixture();
    let g = github();
    // `-h` is a value, not the help flag: a usage failure with nothing on stdout.
    let out = scenery(
        &home,
        &g.server.url(),
        &["market", "add", "--json", "--", "-h"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Usage: scenery market add"));
    // A real input works the same way.
    let out = scenery(
        &home,
        &g.server.url(),
        &["market", "add", "--json", "--", "o/r"],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(json(&out)["results"][0]["result"], "added");
    // And the other commands take their values after `--` too.
    let out = scenery(
        &home,
        &g.server.url(),
        &[
            "market",
            "uninstall",
            "--json",
            "--",
            "market:o/r:skill:skills/notes",
        ],
    );
    assert_eq!(json(&out)["results"][0]["result"], "not_found");
    let out = scenery(
        &home,
        &g.server.url(),
        &["local", "disable", "--json", "--", "skill:shared:nope"],
    );
    assert!(json(&out)["results"][0]["id"] == "skill:shared:nope");
    g.assert_once();
}
