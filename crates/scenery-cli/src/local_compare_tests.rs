#![allow(clippy::unwrap_used)]

use super::*;
use crate::install::RunnerPresence;
use camino::Utf8PathBuf;
use std::fs;
use std::path::Path;

struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    home_override: Option<scenery_core::home::HomeOverride>,
    prev_extra: Option<std::ffi::OsString>,
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        drop(self.home_override.take());
        if let Some(v) = &self.prev_extra {
            std::env::set_var("SCENERY_EXTRA_SKILL_ROOTS", v);
        }
    }
}

struct Fx {
    _tmp: tempfile::TempDir,
    env: LocalEnv,
    _home: HomeGuard,
}

fn skill_md(body: &str) -> String {
    format!("---\nname: notes\ndescription: Takes notes.\n---\n{body}\n")
}

fn write(p: &Path, text: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// A free-mode home with `notes` in the shared folder and in Claude Code's
/// folder, the two differing (a changed file, a file in only one, a secret).
fn fx(presence: RunnerPresence) -> Fx {
    let lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::Builder::new()
        .prefix("lc")
        .tempdir_in("/tmp")
        .unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    // The scan reads the home from `$HOME`: point it at the fixture.
    let guard = HomeGuard {
        _lock: lock,
        home_override: Some(scenery_core::home::HomeOverride::set(&home)),
        prev_extra: std::env::var_os("SCENERY_EXTRA_SKILL_ROOTS"),
    };
    std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
    let shared = home.join(".agents/skills/notes");
    let claude = home.join(".claude/skills/notes");
    write(&shared.join("SKILL.md"), &skill_md("shared body"));
    write(&claude.join("SKILL.md"), &skill_md("claude body"));
    write(&claude.join("extra.md"), "only in claude\n");
    write(&claude.join(".env"), "TOKEN=hunter2\n");
    write(&shared.join("same.txt"), "same\n");
    write(&claude.join("same.txt"), "same\n");
    let env = LocalEnv {
        euid: 501,
        home: home.clone(),
        root: Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
        presence,
    };
    Fx {
        _tmp: tmp,
        env,
        _home: guard,
    }
}

const CLAUDE: &str = "skill:claude-code:notes";
const SHARED: &str = "skill:shared:notes";

/// Every path under `p` with its bytes, sorted.
fn snapshot(p: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let m = fs::symlink_metadata(&p).unwrap();
            if m.file_type().is_symlink() {
                out.push((
                    rel,
                    fs::read_link(&p)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                        .into_bytes(),
                ));
            } else if m.is_dir() {
                out.push((rel.clone(), Vec::new()));
                walk(base, &p, out);
            } else {
                out.push((rel, fs::read(&p).unwrap()));
            }
        }
    }
    let mut v = Vec::new();
    walk(p, p, &mut v);
    v.sort();
    v
}

#[test]
fn compares_the_differing_copies_file_by_file() {
    let f = fx(RunnerPresence::FreeMode);
    let c = compare(&f.env, CLAUDE);
    assert_eq!(c.exit, 0, "{}", c.report.message);
    let r = &c.report;
    assert_eq!(r.command, "local_compare");
    assert_eq!(r.presence, "free_mode");
    assert_eq!(r.result, LocalOutcome::Compared);
    assert_eq!(r.name.as_deref(), Some("notes"));
    assert_eq!(r.here.as_ref().unwrap().path, "~/.claude/skills/notes");
    assert_eq!(r.against.len(), 1);
    let a = &r.against[0];
    assert_eq!(a.id, SHARED);
    assert_eq!(a.path, "~/.agents/skills/notes");
    assert_eq!((a.published, a.own), (false, None));
    let file = |p: &str| a.files.iter().find(|f| f.path == p).unwrap();
    let skill = file("SKILL.md");
    assert_eq!(skill.status, "changed");
    assert!(skill
        .here
        .as_ref()
        .unwrap()
        .text
        .as_ref()
        .unwrap()
        .contains("claude body"));
    assert!(skill
        .other
        .as_ref()
        .unwrap()
        .text
        .as_ref()
        .unwrap()
        .contains("shared body"));
    assert_eq!(file("extra.md").status, "only_here");
    assert_eq!(file("same.txt").status, "same");
    assert!(file("same.txt").here.as_ref().unwrap().text.is_none());
}

#[test]
fn a_secret_named_file_is_never_inlined() {
    let f = fx(RunnerPresence::FreeMode);
    let c = compare(&f.env, CLAUDE);
    let env_file = c.report.against[0]
        .files
        .iter()
        .find(|x| x.path == ".env")
        .unwrap();
    assert_eq!(env_file.status, "only_here");
    assert!(env_file.binary_or_large);
    assert_eq!(env_file.withheld, Some("secret_name"));
    assert!(env_file.here.as_ref().unwrap().text.is_none());
    let json = serde_json::to_string(&c.report).unwrap();
    assert!(!json.contains("hunter2"), "the secret reached the report");
}

#[test]
fn the_other_copy_can_be_the_one_asked_about() {
    let f = fx(RunnerPresence::FreeMode);
    let c = compare(&f.env, SHARED);
    assert_eq!(c.exit, 0);
    assert_eq!(c.report.against[0].id, CLAUDE);
    let extra = c.report.against[0]
        .files
        .iter()
        .find(|x| x.path == "extra.md")
        .unwrap();
    assert_eq!(extra.status, "only_other");
}

#[test]
fn copies_with_the_same_content_are_refused() {
    let f = fx(RunnerPresence::FreeMode);
    let claude = f.env.home.join(".claude/skills/notes");
    scenery_core::fs_retry::remove_dir_all(&claude).unwrap();
    write(&claude.join("SKILL.md"), &skill_md("shared body"));
    write(&claude.join("same.txt"), "same\n");
    let c = compare(&f.env, CLAUDE);
    assert_eq!(c.exit, 2, "{}", c.report.message);
    assert_eq!(c.report.result, LocalOutcome::Refused);
    assert!(c.report.against.is_empty() && c.report.here.is_none());
}

#[test]
fn a_skill_with_no_other_copy_is_refused() {
    let f = fx(RunnerPresence::FreeMode);
    scenery_core::fs_retry::remove_dir_all(&f.env.home.join(".agents/skills/notes")).unwrap();
    let c = compare(&f.env, CLAUDE);
    assert_eq!((c.exit, c.report.result), (2, LocalOutcome::Refused));
}

#[test]
fn an_unknown_id_is_not_found() {
    let f = fx(RunnerPresence::FreeMode);
    for id in [
        "skill:claude-code:nothing",
        "mcp:claude-code:notes",
        "nonsense",
    ] {
        let c = compare(&f.env, id);
        assert_eq!(
            (c.exit, c.report.result),
            (2, LocalOutcome::NotFound),
            "{id}"
        );
    }
}

#[test]
fn a_full_runner_is_refused() {
    let f = fx(RunnerPresence::FullRunner);
    let c = compare(&f.env, CLAUDE);
    assert_eq!((c.exit, c.report.result), (2, LocalOutcome::Refused));
    assert!(c.report.message.contains("already managing"));
}

#[test]
fn a_copy_that_is_a_link_is_compared_by_its_target() {
    let f = fx(RunnerPresence::FreeMode);
    let claude = f.env.home.join(".claude/skills/notes");
    let dev = f.env.home.join("dev/notes");
    fs::create_dir_all(dev.parent().unwrap()).unwrap();
    scenery_core::fs_retry::rename(&claude, &dev).unwrap();
    std::os::unix::fs::symlink(&dev, &claude).unwrap();
    let c = compare(&f.env, CLAUDE);
    assert_eq!(c.exit, 0, "{}", c.report.message);
    assert!(c.report.against[0]
        .files
        .iter()
        .any(|x| x.path == "extra.md"));
}

#[test]
fn compare_writes_nothing() {
    let f = fx(RunnerPresence::FreeMode);
    let tmp = f.env.home.parent().unwrap().to_path_buf();
    let before = snapshot(&tmp);
    let mut out = Vec::new();
    assert_eq!(run_in(&f.env, CLAUDE, true, &mut out).unwrap(), 0);
    assert_eq!(
        run_in(&f.env, "skill:claude-code:none", true, &mut out).unwrap(),
        2
    );
    assert_eq!(
        before,
        snapshot(&tmp),
        "the home or the data folder changed"
    );
    assert!(
        !f.env.root.as_std_path().exists(),
        "a data folder was created"
    );
}

#[test]
fn root_gets_a_json_refusal() {
    let mut f = fx(RunnerPresence::FreeMode);
    f.env.euid = 0;
    let mut out = Vec::new();
    assert_eq!(run_in(&f.env, CLAUDE, true, &mut out).unwrap(), 2);
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["error"], "run_as_root");
}

/// Free mode manages the shared copy (a real `local_managed` marker, its
/// sidecar and Claude Code's link), then a different copy replaces the link
/// at Claude Code's path: the stray is compared with the managed copy.
#[test]
fn a_stray_is_compared_with_the_managed_copy() {
    use scenery_daemon::managed_paths::local::{manage_skill, SkillSource};
    let f = fx(RunnerPresence::FreeMode);
    let claude = f.env.home.join(".claude/skills/notes");
    let parked = f.env.home.join("parked-notes");
    scenery_core::fs_retry::rename(&claude, &parked).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(f.env.root.clone()).unwrap();
    let shared = f.env.home.join(".agents/skills/notes");
    let r = manage_skill(
        &state,
        &f.env.home,
        "notes",
        &[SkillSource {
            id: SHARED.into(),
            path: shared.clone(),
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    assert!(shared.join(".scenery-managed.json").exists());
    drop(state);
    fs::remove_file(&claude).unwrap();
    scenery_core::fs_retry::rename(&parked, &claude).unwrap();

    let tmp = f.env.home.parent().unwrap().to_path_buf();
    let before = snapshot(&tmp);
    let c = compare(&f.env, CLAUDE);
    assert_eq!(c.exit, 0, "{}", c.report.message);
    assert_eq!(c.report.result, LocalOutcome::Compared);
    assert_eq!(c.report.against.len(), 1);
    let a = &c.report.against[0];
    assert_eq!(a.id, SHARED);
    assert_eq!(a.path, "~/.agents/skills/notes");
    // Scenery's sidecar is not part of what differs.
    assert!(a.files.iter().all(|x| x.path != ".scenery-managed.json"));
    assert_eq!(
        a.files
            .iter()
            .find(|x| x.path == "SKILL.md")
            .unwrap()
            .status,
        "changed"
    );
    // The managed copy itself is not waiting for a choice.
    let c = compare(&f.env, SHARED);
    assert_eq!((c.exit, c.report.result), (2, LocalOutcome::Refused));
    assert_eq!(before, snapshot(&tmp), "compare changed something");
}
