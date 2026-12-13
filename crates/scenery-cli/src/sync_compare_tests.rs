#![allow(clippy::unwrap_used)]

use super::*;
use crate::sync_choose::tests::{fx, home, mixed, pair, Fx};
use std::fs;

fn file<'a>(a: &'a Against, path: &str) -> &'a FileDiff {
    a.files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}: {:?}", a.files))
}

/// Every path under `p` with its bytes (a link's target), sorted: proof that
/// nothing was written, created or removed.
fn snapshot(p: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let m = fs::symlink_metadata(&p).unwrap();
            if m.file_type().is_symlink() {
                out.push((rel, fs::read_link(&p).unwrap().into_os_string().into_vec()));
            } else if m.is_dir() {
                out.push((rel.clone(), Vec::new()));
                walk(base, &p, out);
            } else {
                out.push((rel, fs::read(&p).unwrap()));
            }
        }
    }
    use std::os::unix::ffi::OsStringExt;
    let mut v = Vec::new();
    walk(p, p, &mut v);
    v.sort();
    v
}

/// The mixed pair (own synced copy + held stray), with the stray changed so
/// each status shows: `SKILL.md` and `extra.txt` changed, `only-here.md`
/// only here, `scripts/deep/run.sh` the same... except it is not (the body
/// differs), so a same file `same.txt` is added to both, and a binary file.
fn scenario(f: &Fx) -> crate::sync_choose::tests::Mixed {
    let m = mixed(f, true);
    for d in [&m.canonical, &m.stray] {
        fs::write(d.join("same.txt"), "same on both sides\n").unwrap();
    }
    fs::write(m.stray.join("only-here.md"), "only in the stray\n").unwrap();
    fs::write(
        m.canonical.join("only-other.md"),
        "only in the synced copy\n",
    )
    .unwrap();
    fs::write(
        m.stray.join("logo.png"),
        [0x89u8, b'P', b'N', b'G', 0, 1, 2],
    )
    .unwrap();
    fs::write(
        m.canonical.join("logo.png"),
        [0x89u8, b'P', b'N', b'G', 0, 9, 9],
    )
    .unwrap();
    fs::write(m.stray.join(".DS_Store"), "finder").unwrap();
    m
}

#[test]
fn compare_lists_each_file_with_its_status_and_text() {
    let f = fx(true);
    let m = scenario(&f);
    let c = compare(&f.env, &m.stray_id);
    assert_eq!(c.exit, 0, "{}", c.report.message);
    let r = &c.report;
    assert_eq!(r.result, LocalOutcome::Compared);
    assert_eq!(r.name.as_deref(), Some("notes"));
    assert_eq!(r.here.as_ref().unwrap().path, "~/.claude/skills/notes");
    assert_eq!(r.against.len(), 1);
    let a = &r.against[0];
    assert_eq!((a.published, a.own), (true, Some(true)));
    assert_eq!(a.path, "~/.agents/skills/notes");

    let skill = file(a, "SKILL.md");
    assert_eq!(skill.status, "changed");
    assert!(skill
        .here
        .as_ref()
        .unwrap()
        .text
        .as_ref()
        .unwrap()
        .contains("stray copy"));
    assert!(skill
        .other
        .as_ref()
        .unwrap()
        .text
        .as_ref()
        .unwrap()
        .contains("original copy"));
    let only = file(a, "only-here.md");
    assert_eq!(only.status, "only_here");
    assert_eq!(
        only.here.as_ref().unwrap().text.as_deref(),
        Some("only in the stray\n")
    );
    assert!(only.other.is_none());
    assert_eq!(file(a, "only-other.md").status, "only_other");
    let same = file(a, "same.txt");
    assert_eq!(same.status, "same");
    assert!(
        same.here.as_ref().unwrap().text.is_none(),
        "no text for same"
    );
    let bin = file(a, "logo.png");
    assert_eq!(bin.status, "changed");
    assert!(bin.binary_or_large);
    assert!(bin.here.as_ref().unwrap().text.is_none());
    assert_eq!(bin.here.as_ref().unwrap().size, Some(7));
    assert!(bin.here.as_ref().unwrap().sha256.is_some());
    // The runner's own sidecar and Finder litter are never listed; folders
    // with files in them are not listed on their own.
    assert!(a.files.iter().all(|f| f.path != MANAGED_MARKER_FILENAME
        && f.path != ".DS_Store"
        && f.path != "scripts"));
    assert!(!r.truncated);
    let mut sorted: Vec<&str> = a.files.iter().map(|f| f.path.as_str()).collect();
    sorted.sort();
    assert_eq!(
        a.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        sorted
    );
}

#[test]
fn compare_writes_nothing() {
    let f = fx(true);
    let m = scenario(&f);
    let before = snapshot(home(&f));
    let mut out = Vec::new();
    assert_eq!(run_in(&f.env, &m.stray_id, true, &mut out).unwrap(), 0);
    assert_eq!(snapshot(home(&f)), before);
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["command"], "sync_compare");
}

#[test]
fn a_symlink_is_listed_with_its_target_and_never_followed() {
    let f = fx(true);
    let m = scenario(&f);
    let target = home(&f).join("elsewhere.txt");
    fs::write(&target, "outside").unwrap();
    std::os::unix::fs::symlink(&target, m.stray.join("link.txt")).unwrap();
    let c = compare(&f.env, &m.stray_id);
    let l = file(&c.report.against[0], "link.txt");
    assert_eq!(l.status, "only_here");
    let side = l.here.as_ref().unwrap();
    assert_eq!(side.kind, "symlink");
    assert_eq!(side.target.as_deref(), Some("~/elsewhere.txt"));
    assert!(side.text.is_none() && side.sha256.is_none());
}

#[test]
fn a_plain_pair_compares_against_the_other_held_copy() {
    let f = fx(true);
    let (_claude, _shared, claude_id, shared_id) = pair(&f);
    let c = compare(&f.env, &claude_id);
    assert_eq!(c.exit, 0, "{}", c.report.message);
    let a = &c.report.against;
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].id, shared_id);
    assert_eq!((a[0].published, a[0].own), (false, None));
    assert_eq!(file(&a[0], "extra.txt").status, "changed");
}

#[test]
fn compare_refuses_what_it_cannot_compare() {
    {
        let f = fx(true);
        let m = scenario(&f);
        let c = compare(&f.env, &m.canonical_id);
        assert_eq!(c.exit, 2);
        assert_eq!(c.report.result, LocalOutcome::Refused);
        assert!(c.report.against.is_empty() && c.report.here.is_none());
        assert_eq!(compare(&f.env, "skill:shared:nope").exit, 2);
    }
    let free = fx(false);
    let m = mixed(&free, true);
    assert_eq!(compare(&free.env, &m.stray_id).exit, 2);
}

#[test]
fn text_beyond_the_budget_is_left_out_and_said() {
    let f = fx(true);
    let m = scenario(&f);
    let chunk = "x".repeat(200 * 1024);
    for i in 0..22 {
        fs::write(m.stray.join(format!("big-{i:02}.md")), &chunk).unwrap();
    }
    let c = compare(&f.env, &m.stray_id);
    assert!(c.report.truncated);
    let a = &c.report.against[0];
    let cut = a.files.iter().filter(|f| f.truncated).count();
    assert!(cut >= 1, "{cut}");
    let inlined: usize = a
        .files
        .iter()
        .flat_map(|f| [f.here.as_ref(), f.other.as_ref()])
        .flatten()
        .filter_map(|s| s.text.as_ref().map(String::len))
        .sum();
    assert!(inlined <= BUDGET);
}

#[test]
fn root_gets_the_error_json() {
    let mut f = fx(true);
    f.env.status.euid = 0;
    let mut out = Vec::new();
    assert_eq!(
        run_in(&f.env, "skill:shared:notes", true, &mut out).unwrap(),
        2
    );
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["error"], "run_as_root");
}

/// A secret-named file is never inlined: hash and size only, `withheld`.
/// A FIFO is never opened (it is not listed at all).
#[test]
fn secret_named_files_are_withheld_and_fifos_never_block() {
    let f = fx(true);
    let m = scenario(&f);
    fs::write(m.stray.join(".env"), "TOKEN=abc\n").unwrap();
    fs::write(m.stray.join("server.pem"), "-----BEGIN-----\n").unwrap();
    let fifo = m.stray.join("pipe");
    let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let r = compare(&f.env, &m.stray_id);
    assert_eq!(r.exit, 0, "{}", r.report.message);
    let a = &r.report.against[0];
    for name in [".env", "server.pem"] {
        let e = file(a, name);
        assert_eq!(e.withheld, Some("secret_name"), "{name}");
        assert!(e.binary_or_large, "{name}");
        let side = e.here.as_ref().unwrap();
        assert!(side.text.is_none() && side.sha256.is_some(), "{name}");
    }
    assert!(a.files.iter().all(|f| f.path != "pipe"));
    let json = serde_json::to_string(&r.report).unwrap();
    assert!(!json.contains("TOKEN=abc"));
    assert!(file(a, "only-here.md").withheld.is_none());
    assert!(!json.contains("\"withheld\":null"));
}
