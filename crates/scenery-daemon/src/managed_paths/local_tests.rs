//! Tests for free-mode manage. Every test runs in a temporary HOME and data
//! dir; nothing touches the real home.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;
use scenery_core::restore_journal::JournalSource;
use std::collections::BTreeMap;
use std::os::unix::fs::{symlink, PermissionsExt};
use tempfile::TempDir;

struct Env {
    _tmp: TempDir,
    home: PathBuf,
    state: AppState,
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
}

impl Env {
    fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        // Belt and braces: nothing here reads HOME, but if it did it must
        // see the fixture.
        let prev_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            _lock: lock,
            prev_home,
        }
    }
    fn agents(&self, slug: &str) -> PathBuf {
        self.home.join(".agents/skills").join(slug)
    }
    fn claude(&self, slug: &str) -> PathBuf {
        self.home.join(".claude/skills").join(slug)
    }
    fn root(&self) -> PathBuf {
        self.state.root_dir.as_std_path().to_path_buf()
    }
    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }
    fn journal(&self) -> RestoreJournal {
        RestoreJournal::for_state(&self.state)
    }
    fn src(&self, id: &str, path: &Path) -> SkillSource {
        SkillSource {
            id: id.into(),
            path: path.to_path_buf(),
            expected_hash: None,
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn skill(dir: &Path, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("SKILL.md"), body).unwrap();
    fs::write(dir.join("notes.md"), "notes").unwrap();
}

fn hash(dir: &Path) -> String {
    survey(dir).unwrap().tree_hash
}

/// Every entry under `root`: kind, mode, bytes or link target.
fn snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            let mode = m.permissions().mode() & 0o777;
            if m.file_type().is_symlink() {
                out.insert(rel, format!("link {:?}", fs::read_link(&p).unwrap()));
            } else if m.is_dir() {
                out.insert(rel, format!("dir {mode:o}"));
                walk(base, &p, out);
            } else {
                out.insert(rel, format!("file {mode:o} {:?}", fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn row_origin(env: &Env, path: &Path) -> Option<String> {
    env.conn()
        .query_row(
            "SELECT origin FROM managed_path_markers WHERE path = ?1",
            [path.to_string_lossy().to_string()],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
}

fn adopted_entries(env: &Env) -> usize {
    env.journal()
        .read_all()
        .unwrap()
        .iter()
        .filter(|e| e.source == JournalSource::Adopted)
        .count()
}

fn only(r: Vec<LocalResult>) -> LocalResult {
    assert_eq!(r.len(), 1);
    r.into_iter().next().unwrap()
}

fn hidden_leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn manage_shared_skill_in_place() {
    let env = Env::new();
    skill(&env.agents("a"), "hello");
    let before = snapshot(&env.agents("a"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "a",
        &[env.src("skill:shared:a", &env.agents("a"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(!r.message.contains(env.home.to_str().unwrap()));
    assert!(r.message.contains('~'));

    // Byte identical plus exactly the sidecar.
    let mut after = snapshot(&env.agents("a"));
    assert!(after.remove(".scenery-managed.json").is_some());
    assert_eq!(after, before);

    assert_eq!(
        row_origin(&env, &env.agents("a")).as_deref(),
        Some("local_managed")
    );
    assert!(fs::symlink_metadata(env.claude("a"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(adopted_entries(&env), 1);
    let entries = env.journal().read_all().unwrap();
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(fs::read(backup.join("SKILL.md")).unwrap(), b"hello");
    let item = local_state::get(&env.conn(), "skill:shared:a")
        .unwrap()
        .unwrap();
    assert_eq!(item.state, "managed");
    assert_eq!(item.original_paths, vec![env.agents("a").to_string_lossy()]);
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
}

#[test]
fn manage_claude_only_skill_moves_and_links() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    let before = snapshot(&env.claude("b"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    let mut after = snapshot(&env.agents("b"));
    after.remove(".scenery-managed.json").unwrap();
    assert_eq!(after, before);
    assert!(fs::symlink_metadata(env.claude("b"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(env.claude("b").join("SKILL.md")).unwrap(), b"bee");
    assert_eq!(adopted_entries(&env), 1);
    assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
    let item = local_state::get(&env.conn(), "skill:shared:b")
        .unwrap()
        .unwrap();
    assert_eq!(item.original_paths, vec![env.claude("b").to_string_lossy()]);
}

#[test]
fn tree_is_lossless() {
    let env = Env::new();
    let d = env.claude("c");
    skill(&d, "c");
    fs::create_dir_all(d.join(".git")).unwrap();
    fs::write(d.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
    fs::write(d.join(".env"), "SECRET=1").unwrap();
    fs::create_dir_all(d.join("node_modules/x")).unwrap();
    fs::write(d.join("node_modules/x/y.js"), "y").unwrap();
    fs::write(d.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(d.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(d.join(".env"), "SECRET=1").unwrap();
    fs::set_permissions(d.join(".env"), fs::Permissions::from_mode(0o600)).unwrap();
    symlink("SKILL.md", d.join("inner-link")).unwrap();
    symlink("/nonexistent/elsewhere", d.join("dangling")).unwrap();
    let before = snapshot(&d);

    let r = only(manage_skill(
        &env.state,
        &env.home,
        "c",
        &[env.src("skill:claude:c", &d)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    let mut after = snapshot(&env.agents("c"));
    after.remove(".scenery-managed.json").unwrap();
    assert_eq!(after, before);
    assert!(fs::symlink_metadata(env.agents("c").join("inner-link"))
        .unwrap()
        .file_type()
        .is_symlink());
    // And the backup holds it too.
    let entries = env.journal().read_all().unwrap();
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(snapshot(&backup), before);
}

#[test]
fn identical_copies_collapse() {
    let env = Env::new();
    skill(&env.agents("d"), "same");
    skill(&env.claude("d"), "same");
    let r = manage_skill(
        &env.state,
        &env.home,
        "d",
        &[
            env.src("skill:shared:d", &env.agents("d")),
            env.src("skill:claude:d", &env.claude("d")),
        ],
        None,
    );
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert!(fs::symlink_metadata(env.claude("d"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(env.agents("d").join("SKILL.md")).unwrap(), b"same");
    assert_eq!(adopted_entries(&env), 2);
    let item = local_state::get(&env.conn(), "skill:shared:d")
        .unwrap()
        .unwrap();
    assert_eq!(item.original_paths.len(), 2);
}

#[test]
fn differing_copies_conflict_until_keep_is_given() {
    let env = Env::new();
    skill(&env.agents("e"), "shared version");
    skill(&env.claude("e"), "claude version");
    let srcs = || {
        vec![
            env.src("skill:shared:e", &env.agents("e")),
            env.src("skill:claude:e", &env.claude("e")),
        ]
    };
    let before = snapshot(&env.home);
    let r = manage_skill(&env.state, &env.home, "e", &srcs(), None);
    assert!(r.iter().all(|x| x.result == LocalOutcome::Conflict));
    assert_eq!(r[0].candidates, vec!["skill:shared:e", "skill:claude:e"]);
    assert_eq!(snapshot(&env.home), before);

    let r = manage_skill(&env.state, &env.home, "e", &srcs(), Some("skill:claude:e"));
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert_eq!(
        fs::read(env.agents("e").join("SKILL.md")).unwrap(),
        b"claude version"
    );
    // The loser is in a backup.
    let entries = env.journal().read_all().unwrap();
    let bodies: Vec<Vec<u8>> = entries
        .iter()
        .map(|e| fs::read(PathBuf::from(e.backup_path.clone().unwrap()).join("SKILL.md")).unwrap())
        .collect();
    assert!(bodies.contains(&b"shared version".to_vec()));
    assert!(bodies.contains(&b"claude version".to_vec()));
}

#[test]
fn name_clash_with_different_content_is_a_conflict() {
    let env = Env::new();
    skill(&env.agents("f"), "someone else's");
    skill(&env.claude("f"), "mine");
    let before = snapshot(&env.home);
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "f",
        &[env.src("skill:claude:f", &env.claude("f"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Conflict, "{}", r.message);
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(adopted_entries(&env), 0);
}

#[test]
fn changed_since_scan_is_refused() {
    let env = Env::new();
    skill(&env.agents("g"), "one");
    skill(&env.claude("h"), "two");
    let before = snapshot(&env.home);
    let mut s = env.src("skill:shared:g", &env.agents("g"));
    s.expected_hash = Some("0000".into());
    let r = only(manage_skill(&env.state, &env.home, "g", &[s], None));
    assert_eq!(r.result, LocalOutcome::Changed);
    assert_eq!(snapshot(&env.home), before);
    assert!(!env.root().join("restore-backups").exists());
    assert!(!env.root().join("conversions-in-progress").exists());

    // The right hash goes through.
    let mut s = env.src("skill:shared:g", &env.agents("g"));
    s.expected_hash = Some(hash(&env.agents("g")));
    let r = only(manage_skill(&env.state, &env.home, "g", &[s], None));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
}

#[test]
fn symlinked_source_is_unsupported_and_untouched() {
    let env = Env::new();
    let repo = env.home.join("repo/skill");
    skill(&repo, "dev skill");
    fs::create_dir_all(env.claude("l").parent().unwrap()).unwrap();
    symlink(&repo, env.claude("l")).unwrap();
    let before = snapshot(&env.home);
    let mut s = env.src("skill:claude:l", &env.claude("l"));
    s.expected_hash = Some("wrong".into()); // even before the hash check
    let r = only(manage_skill(&env.state, &env.home, "l", &[s], None));
    assert_eq!(r.result, LocalOutcome::Unsupported);
    assert_eq!(r.message, "linked from elsewhere; left as it is");
    assert_eq!(snapshot(&env.home), before);
}

#[test]
fn backup_exists_before_original_changes() {
    let env = Env::new();
    skill(&env.agents("i"), "orig");
    let before = snapshot(&env.home);
    let hooks = Hooks {
        before_swap: || Err(anyhow::anyhow!("injected swap failure")),
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "i",
        &[env.src("skill:shared:i", &env.agents("i"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert!(r.message.contains("injected swap failure"));
    assert!(r.message.contains("backup"), "{}", r.message);
    assert_eq!(snapshot(&env.home), before, "original and tree untouched");
    let entries = env.journal().read_all().unwrap();
    assert_eq!(entries.len(), 1);
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(fs::read(backup.join("SKILL.md")).unwrap(), b"orig");
    assert!(row_origin(&env, &env.agents("i")).is_none());
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
}

#[test]
fn interrupted_manage_recovers_on_next_command() {
    let env = Env::new();
    skill(&env.agents("x"), "x original");
    let c = Conversion::begin(&env.root(), "x", &env.agents("x")).unwrap();
    fs::write(c.staging().join("SKILL.md"), "half").unwrap();
    drop(c); // the process dies here

    skill(&env.claude("y"), "y");
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "y",
        &[env.src("skill:claude:y", &env.claude("y"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(
        fs::read(env.agents("x").join("SKILL.md")).unwrap(),
        b"x original"
    );
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
    assert!(fs::read_dir(env.root().join("conversions-in-progress"))
        .map(|rd| rd.count() == 0)
        .unwrap_or(true));
}

#[test]
fn crash_after_new_dir_is_renamed_in_is_rolled_back() {
    // A brand-new canonical path (claude-only skill) created by a conversion
    // that never committed is removed again by recovery.
    let env = Env::new();
    fs::create_dir_all(env.agents("z").parent().unwrap()).unwrap();
    let mut c = Conversion::begin(&env.root(), "z", &env.agents("z")).unwrap();
    fs::write(c.staging().join("SKILL.md"), "new").unwrap();
    c.swap_prebacked().unwrap();
    assert!(env.agents("z").exists());
    drop(c);
    let report = recover_interrupted(&env.state);
    assert_eq!(report.rolled_back, vec!["z"]);
    assert!(!env.agents("z").exists());
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
}

#[test]
fn cross_device_move_falls_back_to_copy() {
    let env = Env::new();
    skill(&env.claude("m"), "move me");
    let hooks = Hooks {
        rename: |from, to| {
            // Only the move-aside crosses "devices".
            if to.to_string_lossy().contains("scenery-aside") && from.is_dir() {
                Err(io::Error::from_raw_os_error(18))
            } else {
                fs::rename(from, to)
            }
        },
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "m",
        &[env.src("skill:claude:m", &env.claude("m"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(fs::symlink_metadata(env.claude("m"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read(env.agents("m").join("SKILL.md")).unwrap(),
        b"move me"
    );
    assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
}

#[test]
fn copy_link_mode_rolls_back() {
    let env = Env::new();
    skill(&env.claude("n"), "keep me");
    let before = snapshot(&env.claude("n"));
    let hooks = Hooks {
        link: |canonical, link| {
            copy_tree(canonical, link)?;
            Ok(LinkMode::Copy)
        },
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "n",
        &[env.src("skill:claude:n", &env.claude("n"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert!(r.message.contains("symlink"), "{}", r.message);
    assert!(r.message.contains("backup"));
    assert!(!r.message.contains("not fully"), "{}", r.message);
    // Original is back as a real directory with the same content.
    assert!(!fs::symlink_metadata(env.claude("n"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(snapshot(&env.claude("n")), before);
    assert!(!env.agents("n").exists());
    assert!(row_origin(&env, &env.agents("n")).is_none());
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
    assert_eq!(adopted_entries(&env), 1, "backup left in place");
    assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
}

#[test]
fn copy_link_mode_rolls_back_an_in_place_replacement() {
    // Two differing copies, the claude one wins: the canonical path is
    // rebuilt from its backup on failure.
    let env = Env::new();
    skill(&env.agents("o"), "shared");
    skill(&env.claude("o"), "claude");
    let before = snapshot(&env.home);
    let hooks = Hooks {
        link: |_, _| Ok(LinkMode::Copy),
        ..Hooks::real()
    };
    let r = manage_skill_with(
        &env.state,
        &env.home,
        "o",
        &[
            env.src("skill:shared:o", &env.agents("o")),
            env.src("skill:claude:o", &env.claude("o")),
        ],
        Some("skill:claude:o"),
        &hooks,
    );
    assert!(r.iter().all(|x| x.result == LocalOutcome::Failed), "{r:?}");
    assert_eq!(snapshot(&env.home), before);
    assert!(row_origin(&env, &env.agents("o")).is_none());
}

#[test]
fn already_managed_is_a_no_op() {
    let env = Env::new();
    skill(&env.agents("p"), "p");
    let s = || vec![env.src("skill:shared:p", &env.agents("p"))];
    assert_eq!(
        only(manage_skill(&env.state, &env.home, "p", &s(), None)).result,
        LocalOutcome::Managed
    );
    let before = snapshot(&env.home);
    let entries = env.journal().read_all().unwrap().len();
    let r = only(manage_skill(&env.state, &env.home, "p", &s(), None));
    assert_eq!(r.result, LocalOutcome::Managed);
    assert_eq!(r.message, "already managed");
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(env.journal().read_all().unwrap().len(), entries);

    // An owner edit is still "managed" (EditedOwn), also untouched.
    fs::write(env.agents("p").join("SKILL.md"), "edited").unwrap();
    let r = only(manage_skill(&env.state, &env.home, "p", &s(), None));
    assert_eq!(r.message, "already managed");
    assert_eq!(
        fs::read(env.agents("p").join("SKILL.md")).unwrap(),
        b"edited"
    );
}

#[test]
fn a_users_own_sidecar_is_replaced_and_backed_up() {
    let env = Env::new();
    skill(&env.claude("q"), "q");
    fs::write(
        env.claude("q").join(".scenery-managed.json"),
        "not scenery's",
    )
    .unwrap();
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "q",
        &[env.src("skill:claude:q", &env.claude("q"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(r.message.contains(".scenery-managed.json"));
    let now = fs::read_to_string(env.agents("q").join(".scenery-managed.json")).unwrap();
    assert!(now.contains("local_managed"));
    let entries = env.journal().read_all().unwrap();
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(
        fs::read(backup.join(".scenery-managed.json")).unwrap(),
        b"not scenery's"
    );
}

#[test]
fn a_second_process_is_refused_while_the_lock_is_held() {
    let env = Env::new();
    skill(&env.claude("r"), "r");
    let held = try_lock_skill_removal(env.state.db_path.as_std_path())
        .unwrap()
        .unwrap();
    let before = snapshot(&env.home);
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "r",
        &[env.src("skill:claude:r", &env.claude("r"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(snapshot(&env.home), before);
    drop(held);
}
