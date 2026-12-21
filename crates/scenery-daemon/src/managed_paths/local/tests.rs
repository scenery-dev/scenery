//! Tests for free-mode manage. Every test runs in a temporary HOME and data
//! dir; nothing touches the real home.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;
use scenery_core::restore_journal::JournalSource;
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use tempfile::TempDir;

pub(super) struct Env {
    _tmp: TempDir,
    pub(super) home: PathBuf,
    pub(super) state: AppState,
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
}

impl Env {
    pub(super) fn new() -> Self {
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
    pub(super) fn agents(&self, slug: &str) -> PathBuf {
        self.home.join(".agents/skills").join(slug)
    }
    pub(super) fn claude(&self, slug: &str) -> PathBuf {
        self.home.join(".claude/skills").join(slug)
    }
    pub(super) fn root(&self) -> PathBuf {
        self.state.root_dir.as_std_path().to_path_buf()
    }
    pub(super) fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }
    pub(super) fn journal(&self) -> RestoreJournal {
        RestoreJournal::for_state(&self.state)
    }
    pub(super) fn src(&self, id: &str, path: &Path) -> SkillSource {
        SkillSource {
            id: id.into(),
            path: path.to_path_buf(),
            expected_hash: None,
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Trees with read-only directories must not strand the temp dir.
        let _ = remove_tree(self._tmp.path());
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

pub(super) fn skill(dir: &Path, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("SKILL.md"), body).unwrap();
    fs::write(dir.join("notes.md"), "notes").unwrap();
}

pub(super) fn hash(dir: &Path) -> String {
    survey(dir).unwrap().tree_hash
}

#[cfg(unix)]
/// Every entry under `root`: kind, mode, bytes or link target.
pub(super) fn snapshot(root: &Path) -> BTreeMap<String, String> {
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

pub(super) fn row_origin(env: &Env, path: &Path) -> Option<String> {
    env.conn()
        .query_row(
            "SELECT origin FROM managed_path_markers WHERE path = ?1",
            [path.to_string_lossy().to_string()],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
}

pub(super) fn adopted_entries(env: &Env) -> usize {
    env.journal()
        .read_all()
        .unwrap()
        .iter()
        .filter(|e| e.source == JournalSource::Adopted)
        .count()
}

pub(super) fn only(r: Vec<LocalResult>) -> LocalResult {
    assert_eq!(r.len(), 1);
    r.into_iter().next().unwrap()
}

pub(super) fn hidden_leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

/// Journal entries seen by the `before_swap` hook (the data dir sits beside
/// the fixture HOME).
static SEEN_AT_SWAP: AtomicUsize = AtomicUsize::new(usize::MAX);

#[cfg(unix)]
#[test]
fn backup_exists_before_original_changes() {
    let env = Env::new();
    skill(&env.agents("i"), "orig");
    let before = snapshot(&env.home);
    let hooks = Hooks {
        before_swap: || {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            let root =
                camino::Utf8PathBuf::from_path_buf(home.parent().unwrap().join("data")).unwrap();
            let entries = RestoreJournal::new(root).read_all().unwrap();
            let ok = entries.len() == 1
                && entries[0].backup_path.as_deref().is_some_and(|b| {
                    fs::read(Path::new(b).join("SKILL.md")).ok().as_deref() == Some(&b"orig"[..])
                });
            SEEN_AT_SWAP.store(usize::from(ok), Ordering::SeqCst);
            Err(anyhow::anyhow!("injected swap failure"))
        },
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
    assert_eq!(
        SEEN_AT_SWAP.load(Ordering::SeqCst),
        1,
        "a full backup and its entry existed before the swap"
    );
    // The undo verified the original and dropped its own backup (C2).
    assert!(env.journal().read_all().unwrap().is_empty());
    let left = fs::read_dir(env.root().join("restore-backups"))
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(left, 0);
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
            if to.to_string_lossy().contains("/asides/") && from.is_dir() {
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

#[cfg(unix)]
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
    assert_eq!(
        adopted_entries(&env),
        0,
        "the original was verified, so its backup went with the undo"
    );
    assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

// ── Fix round 1 ─────────────────────────────────────────────────────────────────

use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(unix)]
fn mkdir_mode(p: &Path, mode: u32) {
    fs::create_dir_all(p).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn mode_of(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

// F1: containment

#[cfg(unix)]
#[test]
fn sources_outside_the_skills_folders_are_never_touched() {
    let env = Env::new();
    // Right name, wrong place.
    let repo = env.home.join("code/repo/x");
    skill(&repo, "x");
    // Right place, wrong name.
    skill(&env.claude("other"), "o");
    // The home directory itself (holds a SKILL.md) and the filesystem root.
    fs::write(env.home.join("SKILL.md"), "home skill").unwrap();
    let before = snapshot(&env.home);
    let r = manage_skill(
        &env.state,
        &env.home,
        "x",
        &[
            env.src("outside", &repo),
            env.src("wrong-name", &env.claude("other")),
            env.src("home", &env.home),
            env.src("root", Path::new("/")),
        ],
        None,
    );
    for x in &r {
        assert_eq!(x.result, LocalOutcome::Unsupported, "{x:?}");
        assert_eq!(
            x.message,
            "not in a skills folder Scenery manages; left as it is"
        );
    }
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(adopted_entries(&env), 0);
}

// F2: a commit that cannot be recorded

#[cfg(unix)]
#[test]
fn a_failed_commit_undoes_everything_and_recovery_deletes_nothing() {
    for claude_only in [false, true] {
        let env = Env::new();
        let (slug, path) = if claude_only {
            ("k", env.claude("k"))
        } else {
            ("k", env.agents("k"))
        };
        skill(&path, "keep");
        let before = snapshot(&env.home);
        let hooks = Hooks {
            before_commit: || Err(anyhow::anyhow!("injected commit failure")),
            ..Hooks::real()
        };
        let r = only(manage_skill_with(
            &env.state,
            &env.home,
            slug,
            &[env.src("skill:x:k", &path)],
            None,
            &hooks,
        ));
        assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
        assert!(r.message.contains("injected commit failure"));
        assert_eq!(snapshot(&env.home), before);
        recover_interrupted(&env.state);
        assert!(recover_pending(&env.state, &env.home).is_empty());
        assert_eq!(snapshot(&env.home), before, "recovery deleted nothing");
        assert!(local_state::list(&env.conn()).unwrap().is_empty());
    }
}

// F3: the Claude link

#[cfg(unix)]
#[test]
fn a_correct_preexisting_link_is_kept_and_never_removed() {
    let env = Env::new();
    skill(&env.agents("s"), "s");
    fs::create_dir_all(env.claude("s").parent().unwrap()).unwrap();
    symlink(env.agents("s"), env.claude("s")).unwrap();

    // A later failure leaves the user's link alone.
    let hooks = Hooks {
        before_commit: || Err(anyhow::anyhow!("boom")),
        ..Hooks::real()
    };
    let before = snapshot(&env.home);
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "s",
        &[env.src("skill:shared:s", &env.agents("s"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(snapshot(&env.home), before);

    let r = only(manage_skill(
        &env.state,
        &env.home,
        "s",
        &[env.src("skill:shared:s", &env.agents("s"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(fs::read_link(env.claude("s")).unwrap(), env.agents("s"));
}

#[cfg(unix)]
#[test]
fn claude_skills_folder_that_is_a_link_to_agents_skills_just_works() {
    let env = Env::new();
    skill(&env.agents("t"), "t");
    fs::create_dir_all(env.home.join(".claude")).unwrap();
    symlink(
        env.home.join(".agents/skills"),
        env.home.join(".claude/skills"),
    )
    .unwrap();
    mkdir_mode(&env.agents("t").join("sub"), 0o750);
    let before = snapshot(&env.agents("t"));

    let hooks = Hooks {
        before_commit: || Err(anyhow::anyhow!("boom")),
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "t",
        &[env.src("skill:shared:t", &env.agents("t"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(
        snapshot(&env.agents("t")),
        before,
        "tree and modes untouched"
    );

    let r = only(manage_skill(
        &env.state,
        &env.home,
        "t",
        &[env.src("skill:shared:t", &env.agents("t"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(fs::symlink_metadata(env.agents("t"))
        .unwrap()
        .file_type()
        .is_dir());
    assert!(env.home.join(".claude/skills").is_symlink());
    assert_eq!(mode_of(&env.agents("t").join("sub")), 0o750);
}

// F4: crash recovery

pub(super) static CRASH_AT: AtomicUsize = AtomicUsize::new(usize::MAX);
/// Every stop point; the first `UNDONE` ones leave a state recovery must undo
/// completely, `AfterManaged` leaves a finished manage with aside copies.
pub(super) const STAGES: [Stage; 11] = [
    Stage::AfterBackups,
    Stage::AfterPendingRow,
    Stage::AfterSwap,
    Stage::AfterCommitRecorded,
    Stage::AfterCommit,
    Stage::AfterMarkerRow,
    Stage::AfterAsideRecorded,
    Stage::AfterAsides,
    Stage::AfterLinkRecorded,
    Stage::AfterLink,
    Stage::AfterManaged,
];
pub(super) const UNDONE: usize = 10;

fn stage_index(st: Stage) -> usize {
    STAGES.iter().position(|s| *s == st).unwrap()
}

/// Dot-prefixed entries in the two skills folders other than the
/// conversion's own staging and old names.
fn stray_hidden(home: &Path) -> Vec<String> {
    let mut v = Vec::new();
    for d in [home.join(".claude/skills"), home.join(".agents/skills")] {
        v.extend(
            hidden_leftovers(&d)
                .into_iter()
                .filter(|n| !n.contains("scenery-staging-") && !n.contains("scenery-old-")),
        );
    }
    v
}

pub(super) fn crash_hooks() -> Hooks {
    Hooks {
        crash: |st| STAGES.iter().position(|s| *s == st) == Some(CRASH_AT.load(Ordering::SeqCst)),
        ..Hooks::real()
    }
}

#[cfg(unix)]
fn crash_scenario(replace: bool) {
    for (n, stage) in STAGES.iter().enumerate().take(UNDONE) {
        let env = Env::new();
        let (slug, sources, keep): (&str, Vec<SkillSource>, Option<&str>) = if replace {
            skill(&env.agents("e"), "shared");
            skill(&env.claude("e"), "claude");
            mkdir_mode(&env.claude("e").join("d"), 0o750);
            (
                "e",
                vec![
                    env.src("skill:shared:e", &env.agents("e")),
                    env.src("skill:claude:e", &env.claude("e")),
                ],
                Some("skill:claude:e"),
            )
        } else {
            skill(&env.claude("b"), "bee");
            mkdir_mode(&env.claude("b").join("d"), 0o700);
            ("b", vec![env.src("skill:claude:b", &env.claude("b"))], None)
        };
        let before = snapshot(&env.home);

        CRASH_AT.store(n, Ordering::SeqCst);
        let r = manage_skill_with(&env.state, &env.home, slug, &sources, keep, &crash_hooks());
        CRASH_AT.store(usize::MAX, Ordering::SeqCst);
        assert!(
            r.iter().all(|x| x.result == LocalOutcome::Failed),
            "{stage:?}: {r:?}"
        );

        assert!(
            stray_hidden(&env.home).is_empty(),
            "{stage:?}: hidden dir in a skills folder"
        );
        recover_interrupted(&env.state);
        let rec = recover_pending(&env.state, &env.home);
        if n >= 1 {
            assert_eq!(rec.len(), 1, "{stage:?}");
            assert_eq!(rec[0].result, LocalOutcome::Restored, "{stage:?}: {rec:?}");
        }
        assert_eq!(snapshot(&env.home), before, "{stage:?}: home restored");
        assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
        assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
        assert!(
            local_state::list(&env.conn()).unwrap().is_empty(),
            "{stage:?}"
        );
        assert!(row_origin(&env, &env.agents(slug)).is_none(), "{stage:?}");

        // A fresh manage of the same slug succeeds.
        let r = manage_skill(&env.state, &env.home, slug, &sources, keep);
        assert!(
            r.iter().all(|x| x.result == LocalOutcome::Managed),
            "{stage:?}: {r:?}"
        );
        assert!(
            stray_hidden(&env.home).is_empty(),
            "{stage:?}: after success"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_crash_at_any_step_is_undone_for_a_claude_only_skill() {
    crash_scenario(false);
}

#[cfg(unix)]
#[test]
fn a_crash_at_any_step_is_undone_when_a_differing_copy_replaces_the_canonical() {
    crash_scenario(true);
}

#[cfg(unix)]
#[test]
fn manage_recovers_a_pending_attempt_before_doing_anything_else() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    skill(&env.claude("c"), "cee");
    let before = snapshot(&env.home);
    CRASH_AT.store(stage_index(Stage::AfterAsides), Ordering::SeqCst);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    CRASH_AT.store(usize::MAX, Ordering::SeqCst);
    assert!(!env.claude("b").exists(), "Claude lost the skill mid-crash");
    // Managing a different slug runs recovery first.
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "c",
        &[env.src("skill:claude:c", &env.claude("c"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed);
    assert_eq!(fs::read(env.claude("b").join("SKILL.md")).unwrap(), b"bee");
    assert!(!before.is_empty());
}

#[test]
fn recovery_never_deletes_a_canonical_directory_it_cannot_show_it_created() {
    let env = Env::new();
    // A pending row claims the canonical path did not exist, but a user
    // directory (no sidecar, matches no backup) is sitting there.
    skill(&env.agents("u"), "users own");
    let info = PendingInfo {
        canonical_touched: true,
        canonical_existed: false,
        ..Default::default()
    };
    persist(&env.conn(), "u", &env.agents("u"), &[], &info).unwrap();
    let rec = recover_pending(&env.state, &env.home);
    assert!(rec[0].message.contains("left as it is"), "{rec:?}");
    assert_eq!(
        fs::read(env.agents("u").join("SKILL.md")).unwrap(),
        b"users own"
    );
}

#[test]
fn a_rollback_is_not_reported_complete_unless_the_originals_match_their_backups() {
    let env = Env::new();
    let backup = env.home.join("fake-backup");
    skill(&backup, "x");
    let mut info = PendingInfo::default();
    info.backups.insert(
        env.claude("v").to_string_lossy().to_string(),
        backup.to_string_lossy().to_string(),
    );
    let errs = rollback_info(
        &env.root(),
        &info,
        "v",
        &env.agents("v"),
        &env.claude("v"),
        &env.conn(),
        &env.home,
    );
    assert!(
        errs.errs.iter().any(|e| e.contains("not confirmed")),
        "{:?}",
        errs.errs
    );
    assert!(finish_undo(errs, "~/b").contains("did not fully work"));
}

// F5: an incomplete cross-device move

#[cfg(unix)]
#[test]
fn a_partial_cross_device_removal_is_undone_from_the_complete_copy() {
    let env = Env::new();
    skill(&env.claude("w"), "w");
    fs::write(env.claude("w").join("more.md"), "more").unwrap();
    let before = snapshot(&env.claude("w"));
    let hooks = Hooks {
        rename: |from, to| {
            if to.to_string_lossy().contains("/asides/") {
                Err(io::Error::from_raw_os_error(18))
            } else {
                fs::rename(from, to)
            }
        },
        remove_dir: |p| {
            fs::remove_file(p.join("notes.md"))?;
            Err(io::Error::other("injected removal failure"))
        },
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "w",
        &[env.src("skill:claude:w", &env.claude("w"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(
        r.message.contains("checked against the backup"),
        "{}",
        r.message
    );
    assert_eq!(snapshot(&env.claude("w")), before);
    assert!(hidden_leftovers(&env.home.join(".claude/skills")).is_empty());
    assert!(!env.agents("w").exists());
}

// F6: Changed only for the changed source

#[cfg(unix)]
#[test]
fn only_the_changed_copy_is_changed_the_others_are_refused() {
    let env = Env::new();
    skill(&env.agents("y"), "same");
    skill(&env.claude("y"), "same");
    let before = snapshot(&env.home);
    let mut bad = env.src("skill:claude:y", &env.claude("y"));
    bad.expected_hash = Some("nope".into());
    let r = manage_skill(
        &env.state,
        &env.home,
        "y",
        &[env.src("skill:shared:y", &env.agents("y")), bad],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Refused);
    assert_eq!(
        r[0].message,
        "not managed because another copy of this skill changed; scan again"
    );
    assert_eq!(r[1].result, LocalOutcome::Changed);
    assert_eq!(snapshot(&env.home), before);
}

// F7: modes and messages

#[cfg(unix)]
#[test]
fn directory_modes_are_kept_in_the_copy_and_in_the_backup() {
    let env = Env::new();
    skill(&env.claude("z"), "z");
    mkdir_mode(&env.claude("z").join("a750"), 0o750);
    fs::write(env.claude("z").join("a750/f"), "f").unwrap();
    mkdir_mode(&env.claude("z").join("a700"), 0o700);
    fs::write(env.claude("z").join("a700/f"), "f").unwrap();
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "z",
        &[env.src("skill:claude:z", &env.claude("z"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(mode_of(&env.agents("z").join("a750")), 0o750);
    assert_eq!(mode_of(&env.agents("z").join("a700")), 0o700);
    let entries = env.journal().read_all().unwrap();
    let backup = PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert_eq!(mode_of(&backup.join("a750")), 0o750);
    assert_eq!(mode_of(&backup.join("a700")), 0o700);
}

#[test]
fn a_replaced_copy_says_so_and_names_its_backup_even_if_it_differs_only_in_ignored_files() {
    let env = Env::new();
    skill(&env.agents("q2"), "same");
    skill(&env.claude("q2"), "same");
    fs::write(env.agents("q2").join(".env"), "A=1").unwrap();
    fs::write(env.claude("q2").join(".env"), "A=2").unwrap();
    let r = manage_skill(
        &env.state,
        &env.home,
        "q2",
        &[
            env.src("skill:shared:q2", &env.agents("q2")),
            env.src("skill:claude:q2", &env.claude("q2")),
        ],
        None,
    );
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert_eq!(fs::read(env.agents("q2").join(".env")).unwrap(), b"A=1");
    assert!(
        r[1].message.starts_with("Replaced by the copy you kept"),
        "{}",
        r[1].message
    );
    assert!(r[1].message.contains("backed up at"));
    assert!(!r[1].message.contains(env.home.to_str().unwrap()));
    assert!(r[0].message.starts_with("Managed."));
}

// ── Fix round 2 ─────────────────────────────────────────────────────────────────

fn crash_at(stage: Stage) {
    CRASH_AT.store(stage_index(stage), Ordering::SeqCst);
}

fn crash_off() {
    CRASH_AT.store(usize::MAX, Ordering::SeqCst);
}

// N1 / rule A: new content at an original path is never replaced

#[cfg(unix)]
#[test]
fn recovery_keeps_new_content_at_an_original_path_and_restores_beside_it() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    let original = snapshot(&env.claude("b"));
    crash_at(Stage::AfterAsides);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    assert!(!env.claude("b").exists());
    // The user reinstalls something at the same path.
    skill(&env.claude("b"), "brand new");
    fs::write(env.claude("b").join("extra"), "x").unwrap();
    let new_state = snapshot(&env.claude("b"));

    recover_interrupted(&env.state);
    let rec = recover_pending(&env.state, &env.home);
    assert_eq!(rec[0].result, LocalOutcome::Restored, "{rec:?}");
    assert!(
        rec[0].message.contains("~/Scenery-restored/b"),
        "{}",
        rec[0].message
    );
    assert!(!rec[0].message.contains(env.home.to_str().unwrap()));
    assert_eq!(snapshot(&env.claude("b")), new_state, "new b untouched");
    assert_eq!(snapshot(&env.home.join("Scenery-restored/b")), original);
    assert!(
        !env.home.join(".claude/skills/b.scenery-restored").exists(),
        "never inside a skills folder"
    );
    assert_eq!(mode_of(&env.home.join("Scenery-restored")), 0o700);
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
}

// N2 / rule D: nothing from a tampered row is acted on

#[cfg(unix)]
#[test]
fn a_row_with_unvalidated_paths_is_refused_and_nothing_changes() {
    for case in 0..4 {
        let env = Env::new();
        skill(&env.claude("b"), "bee");
        let backup = env.root().join("restore-backups/x/adopted/b");
        skill(&backup, "bee");
        let outside = env.home.join("code/b");
        skill(&outside, "precious");
        let elsewhere = env.home.join("elsewhere/b");
        skill(&elsewhere, "precious too");
        let (orig, bk, aside): (PathBuf, PathBuf, Option<PathBuf>) = match case {
            0 => (outside.clone(), backup.clone(), None),
            1 => (env.claude("b"), backup.clone(), Some(elsewhere.clone())),
            2 => (env.claude("b"), env.claude("b"), None),
            _ => (
                env.home.join(".claude/skills/../skills/b"),
                backup.clone(),
                None,
            ),
        };
        let mut info = PendingInfo::default();
        info.backups.insert(
            orig.to_string_lossy().to_string(),
            bk.to_string_lossy().to_string(),
        );
        if let Some(a) = aside {
            info.asides.insert(
                orig.to_string_lossy().to_string(),
                a.to_string_lossy().to_string(),
            );
        }
        persist(&env.conn(), "b", &env.agents("b"), &[], &info).unwrap();
        let before = snapshot(&env.home);
        let backups_before = snapshot(&env.root().join("restore-backups"));
        let rec = recover_pending(&env.state, &env.home);
        assert_eq!(rec[0].result, LocalOutcome::Failed, "case {case}: {rec:?}");
        assert!(
            rec[0].message.contains("not usable"),
            "case {case}: {}",
            rec[0].message
        );
        assert_eq!(snapshot(&env.home), before, "case {case}");
        assert_eq!(
            snapshot(&env.root().join("restore-backups")),
            backups_before
        );
    }
}

// N3 / rule B: edits made after a crash are kept

#[cfg(unix)]
#[test]
fn edits_made_to_the_new_canonical_after_a_crash_are_kept_beside() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    let original = snapshot(&env.claude("b"));
    crash_at(Stage::AfterCommit);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    fs::write(env.agents("b").join("notes.md"), "edited by Codex").unwrap();

    recover_interrupted(&env.state);
    let rec = recover_pending(&env.state, &env.home);
    assert_eq!(rec[0].result, LocalOutcome::Restored, "{rec:?}");
    assert!(
        rec[0].message.contains("~/Scenery-restored/b"),
        "{}",
        rec[0].message
    );
    let kept = env.home.join("Scenery-restored/b");
    assert_eq!(fs::read(kept.join("notes.md")).unwrap(), b"edited by Codex");
    assert!(!kept.join(".scenery-managed.json").exists());
    assert!(!env.agents("b").exists());
    assert_eq!(snapshot(&env.claude("b")), original);
}

// N4 / rule C: leftover asides

#[test]
fn leftover_aside_of_a_finished_manage_is_removed_by_the_next_command() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    skill(&env.claude("c"), "cee");
    crash_at(Stage::AfterManaged);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    let asides = env.root().join("asides");
    assert!(
        fs::read_dir(&asides).unwrap().count() > 0,
        "aside kept in the data dir"
    );
    assert!(stray_hidden(&env.home).is_empty());
    let item = local_state::get(&env.conn(), "skill:shared:b")
        .unwrap()
        .unwrap();
    assert_eq!(item.state, "managed");
    assert!(item.prev_value.is_some());

    let r = only(manage_skill(
        &env.state,
        &env.home,
        "c",
        &[env.src("skill:claude:c", &env.claude("c"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed);
    assert!(fs::read_dir(&asides)
        .map(|d| d.count() == 0)
        .unwrap_or(true));
    let item = local_state::get(&env.conn(), "skill:shared:b")
        .unwrap()
        .unwrap();
    let info: PendingInfo = serde_json::from_str(item.prev_value.as_deref().unwrap()).unwrap();
    assert!(info.asides.is_empty(), "the aside record is cleared");
    assert_eq!(info.backups.len(), 1, "the backups stay named");
    assert_eq!(item.state, "managed");
}

#[test]
fn a_leftover_aside_that_differs_from_its_backup_is_kept_and_mentioned() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    crash_at(Stage::AfterManaged);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    let aside = fs::read_dir(env.root().join("asides"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("b");
    fs::write(aside.join("SKILL.md"), "changed").unwrap();
    let rec = recover_pending(&env.state, &env.home);
    assert!(rec[0].message.contains("kept"), "{rec:?}");
    assert!(aside.exists());
}

// N5 / rule E: read-only directories

#[cfg(unix)]
#[test]
fn a_read_only_subdirectory_is_preserved_and_never_strands_a_removal() {
    for in_place in [false, true] {
        let env = Env::new();
        let src = if in_place {
            env.agents("r")
        } else {
            env.claude("r")
        };
        skill(&src, "r");
        mkdir_mode(&src.join("ro"), 0o755);
        fs::write(src.join("ro/f"), "f").unwrap();
        fs::set_permissions(src.join("ro"), fs::Permissions::from_mode(0o500)).unwrap();
        let r = only(manage_skill(
            &env.state,
            &env.home,
            "r",
            &[env.src("skill:x:r", &src)],
            None,
        ));
        assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
        assert_eq!(mode_of(&env.agents("r").join("ro")), 0o500);
        assert!(
            stray_hidden(&env.home).is_empty(),
            "no old/staging leftovers"
        );
        assert!(fs::read_dir(env.root().join("conversions-in-progress"))
            .map(|d| d.count() == 0)
            .unwrap_or(true));
        remove_tree(&env.root()).unwrap();
        assert!(!env.root().exists());
    }
}

#[cfg(unix)]
#[test]
fn a_forced_failure_with_a_read_only_subdirectory_rolls_back_cleanly() {
    let env = Env::new();
    skill(&env.claude("r"), "r");
    mkdir_mode(&env.claude("r").join("ro"), 0o755);
    fs::write(env.claude("r").join("ro/f"), "f").unwrap();
    fs::set_permissions(
        env.claude("r").join("ro"),
        fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let before = snapshot(&env.home);
    let hooks = Hooks {
        before_swap: || Err(anyhow::anyhow!("forced")),
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "r",
        &[env.src("skill:claude:r", &env.claude("r"))],
        None,
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(snapshot(&env.home), before);
    assert!(stray_hidden(&env.home).is_empty());
    remove_tree(&env.root()).unwrap();
    assert!(!env.root().exists());
}

// ── Fix round 3 ─────────────────────────────────────────────────────────────────

// P1: a source that changes after its backup is never lost

fn edit_after_backup_agents(p: &Path) {
    if p.ends_with(".agents/skills/y") {
        fs::write(p.join("notes.md"), "edited after backup").unwrap();
    }
}

fn edit_after_backup_claude(p: &Path) {
    if p.ends_with(".claude/skills/y") {
        fs::write(p.join("notes.md"), "edited after backup").unwrap();
    }
}

#[test]
fn a_winner_that_changes_after_its_backup_is_changed_and_untouched() {
    let env = Env::new();
    skill(&env.agents("y"), "same");
    skill(&env.claude("y"), "same");
    let hooks = Hooks {
        after_backups: edit_after_backup_agents,
        ..Hooks::real()
    };
    let r = manage_skill_with(
        &env.state,
        &env.home,
        "y",
        &[
            env.src("skill:shared:y", &env.agents("y")),
            env.src("skill:claude:y", &env.claude("y")),
        ],
        None,
        &hooks,
    );
    assert_eq!(r[0].result, LocalOutcome::Changed, "{r:?}");
    assert_eq!(r[1].result, LocalOutcome::Refused);
    assert_eq!(
        fs::read(env.agents("y").join("notes.md")).unwrap(),
        b"edited after backup"
    );
    assert!(env.claude("y").join("SKILL.md").exists());
    assert!(!fs::symlink_metadata(env.claude("y"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(row_origin(&env, &env.agents("y")).is_none());
    assert!(stray_hidden(&env.home).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_non_winner_that_changes_after_its_backup_is_moved_back_with_its_edit() {
    let env = Env::new();
    skill(&env.agents("y"), "same");
    skill(&env.claude("y"), "same");
    let hooks = Hooks {
        after_backups: edit_after_backup_claude,
        ..Hooks::real()
    };
    let r = manage_skill_with(
        &env.state,
        &env.home,
        "y",
        &[
            env.src("skill:shared:y", &env.agents("y")),
            env.src("skill:claude:y", &env.claude("y")),
        ],
        None,
        &hooks,
    );
    assert_eq!(r[1].result, LocalOutcome::Changed, "{r:?}");
    assert_eq!(r[0].result, LocalOutcome::Refused);
    assert_eq!(
        fs::read(env.claude("y").join("notes.md")).unwrap(),
        b"edited after backup",
        "the edit survives"
    );
    assert_eq!(
        fs::read(env.agents("y").join("notes.md")).unwrap(),
        b"notes"
    );
    assert!(!env.agents("y").join(".scenery-managed.json").exists());
    assert!(row_origin(&env, &env.agents("y")).is_none());
}

#[test]
fn an_aside_that_changed_since_its_backup_is_moved_back_never_deleted() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    crash_at(Stage::AfterAsides);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    let aside = fs::read_dir(env.root().join("asides"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("b");
    fs::write(aside.join("notes.md"), "edited in the aside").unwrap();
    recover_interrupted(&env.state);
    let rec = recover_pending(&env.state, &env.home);
    assert_eq!(rec[0].result, LocalOutcome::Restored, "{rec:?}");
    assert_eq!(
        fs::read(env.claude("b").join("notes.md")).unwrap(),
        b"edited in the aside"
    );
}

// P2: where set-aside content goes

#[cfg(unix)]
#[test]
fn set_aside_copies_never_replace_each_other() {
    let env = Env::new();
    for n in 0..3 {
        let from = env.home.join(format!("tmp{n}"));
        skill(&from, &format!("v{n}"));
        let dest = set_aside_dir(&env.home, "b", &from).unwrap();
        let want = match n {
            0 => "b",
            1 => "b-2",
            _ => "b-3",
        };
        assert_eq!(dest, env.home.join("Scenery-restored").join(want));
        assert_eq!(
            fs::read(dest.join("SKILL.md")).unwrap(),
            format!("v{n}").as_bytes()
        );
    }
    assert_eq!(mode_of(&env.home.join("Scenery-restored")), 0o700);
}

// P3: validation and comparison details

#[cfg(unix)]
#[test]
fn rows_whose_data_folders_are_symlinks_or_whose_asides_are_misshapen_are_refused() {
    for case in 0..3 {
        let env = Env::new();
        skill(&env.claude("b"), "bee");
        let backup = env.root().join("restore-backups/x/adopted/b");
        skill(&backup, "bee");
        let mut info = PendingInfo::default();
        let orig = env.claude("b").to_string_lossy().to_string();
        info.backups
            .insert(orig.clone(), backup.to_string_lossy().to_string());
        let asides = env.root().join("asides");
        let aside_path = match case {
            0 => {
                // The aside folder is a symlink.
                let real = env.home.join("realasides");
                fs::create_dir_all(real.join("t")).unwrap();
                symlink(&real, &asides).unwrap();
                asides.join("t/b")
            }
            1 => asides.join("t/u/b"),   // too deep
            _ => asides.join("t/other"), // final name is not the slug
        };
        info.asides
            .insert(orig, aside_path.to_string_lossy().to_string());
        persist(&env.conn(), "b", &env.agents("b"), &[], &info).unwrap();
        let before = snapshot(&env.home);
        let rec = recover_pending(&env.state, &env.home);
        assert_eq!(rec[0].result, LocalOutcome::Failed, "case {case}: {rec:?}");
        assert!(rec[0].message.contains("not usable"), "case {case}");
        assert_eq!(snapshot(&env.home), before, "case {case}");
    }
}

#[cfg(unix)]
#[test]
fn comparisons_stream_large_files_and_do_not_follow_links() {
    let env = Env::new();
    let (a, b) = (env.home.join("a"), env.home.join("b"));
    for d in [&a, &b] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("big"), vec![7u8; 300_000]).unwrap();
    }
    assert!(tree_equal(&a, &b, None, true));
    let mut other = vec![7u8; 300_000];
    *other.last_mut().unwrap() = 8;
    fs::write(b.join("big"), other).unwrap();
    assert!(!tree_equal(&a, &b, None, true));
    assert!(!is_subset(&a, &b));
    // A link is compared by its target, never followed.
    fs::remove_file(b.join("big")).unwrap();
    symlink(a.join("big"), b.join("big")).unwrap();
    assert!(!tree_equal(&a, &b, None, true));
}

// ── Fix round 4 ─────────────────────────────────────────────────────────────────

// Q1: the in-place winner's `old` is never deleted unverified

fn edit_canonical_before_swap(canonical: &Path) {
    fs::write(canonical.join("notes.md"), "edited just before the swap").unwrap();
}

#[cfg(unix)]
#[test]
fn an_in_place_winner_edited_just_before_the_swap_is_kept_and_changed() {
    let env = Env::new();
    skill(&env.agents("y"), "same");
    skill(&env.claude("y"), "same");
    let claude_before = snapshot(&env.claude("y"));
    let hooks = Hooks {
        after_staging: edit_canonical_before_swap,
        ..Hooks::real()
    };
    let r = manage_skill_with(
        &env.state,
        &env.home,
        "y",
        &[
            env.src("skill:shared:y", &env.agents("y")),
            env.src("skill:claude:y", &env.claude("y")),
        ],
        None,
        &hooks,
    );
    assert_eq!(r[0].result, LocalOutcome::Changed, "{r:?}");
    assert_eq!(r[1].result, LocalOutcome::Refused, "{r:?}");
    // The edited original is back at the canonical path, verbatim.
    assert_eq!(
        fs::read(env.agents("y").join("notes.md")).unwrap(),
        b"edited just before the swap"
    );
    assert!(!env.agents("y").join(".scenery-managed.json").exists());
    assert_eq!(snapshot(&env.claude("y")), claude_before);
    assert!(row_origin(&env, &env.agents("y")).is_none());
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
    assert!(hidden_leftovers(&env.home.join(".agents/skills")).is_empty());
    assert!(stray_hidden(&env.home).is_empty());
}

// Q2: a cross-device move removes its source only after a verified copy

fn edit_during_copy(from: &Path) {
    fs::write(from.join("notes.md"), "edited during the copy").unwrap();
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn a_source_edited_during_a_cross_device_copy_is_kept_and_changed() {
    let env = Env::new();
    skill(&env.claude("m"), "move me");
    let hooks = Hooks {
        rename: |from, to| {
            if to.to_string_lossy().contains("/asides/") {
                Err(io::Error::from_raw_os_error(18))
            } else {
                fs::rename(from, to)
            }
        },
        after_copy: edit_during_copy,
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
    assert_eq!(r.result, LocalOutcome::Changed, "{}", r.message);
    assert!(!fs::symlink_metadata(env.claude("m"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read(env.claude("m").join("notes.md")).unwrap(),
        b"edited during the copy"
    );
    assert!(!env.agents("m").exists());
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
    let asides_left: Vec<_> = fs::read_dir(env.root().join("asides"))
        .map(|rd| rd.flatten().collect())
        .unwrap_or_default();
    assert!(asides_left.is_empty(), "the unverified copy is removed");
}

// Q3: never copy into, merge into or remove an existing destination

#[cfg(unix)]
#[test]
fn moves_never_merge_into_or_remove_an_existing_destination() {
    let env = Env::new();
    let exdev = Hooks {
        rename: |_, _| Err(io::Error::from_raw_os_error(18)),
        ..Hooks::real()
    };
    for (n, hooks) in [Hooks::real(), exdev].iter().enumerate() {
        for empty in [false, true] {
            let from = env.home.join(format!("from{n}{empty}"));
            let to = env.home.join(format!("to{n}{empty}"));
            skill(&from, "mine");
            fs::create_dir_all(&to).unwrap();
            if !empty {
                fs::write(to.join("SKILL.md"), "someone else's").unwrap();
            }
            let (from_before, to_before) = (snapshot(&from), snapshot(&to));
            assert!(move_dir(hooks, &from, &to).is_err(), "{n} {empty}");
            assert_eq!(snapshot(&from), from_before, "{n} {empty}");
            assert_eq!(snapshot(&to), to_before, "{n} {empty}");
            assert!(to.is_dir());
        }
    }
    // Rebuilding from a backup refuses a destination that appeared.
    let backup = env.root().join("restore-backups/x/adopted/b");
    skill(&backup, "backed up");
    let dest = env.claude("b");
    skill(&dest, "appeared meanwhile");
    let dest_before = snapshot(&dest);
    assert!(restore_from_backup(&env.root(), &backup, &dest).is_err());
    assert_eq!(snapshot(&dest), dest_before);
}

#[cfg(unix)]
#[test]
fn an_empty_folder_left_by_an_interrupted_move_is_completed_from_the_backup() {
    let env = Env::new();
    skill(&env.claude("b"), "bee");
    let original = snapshot(&env.claude("b"));
    crash_at(Stage::AfterAsides);
    manage_skill_with(
        &env.state,
        &env.home,
        "b",
        &[env.src("skill:claude:b", &env.claude("b"))],
        None,
        &crash_hooks(),
    );
    crash_off();
    // Simulate a stop right after a put-back claimed the original path: the
    // aside is gone (as if lost) and an empty folder sits at the original.
    let token = fs::read_dir(env.root().join("asides"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    remove_tree(&token.join("b")).unwrap();
    fs::create_dir(env.claude("b")).unwrap();
    recover_interrupted(&env.state);
    let rec = recover_pending(&env.state, &env.home);
    assert_eq!(rec[0].result, LocalOutcome::Restored, "{rec:?}");
    assert_eq!(snapshot(&env.claude("b")), original);
}

// Q4: ~/Scenery-restored is never followed and keeps its mode

#[cfg(unix)]
#[test]
fn a_symlinked_scenery_restored_is_never_followed() {
    let env = Env::new();
    let elsewhere = env.home.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, env.home.join("Scenery-restored")).unwrap();
    let from = env.home.join("tmp");
    skill(&from, "keep me");
    let before = snapshot(&from);
    let err = set_aside_dir(&env.home, "b", &from).unwrap_err();
    assert!(format!("{err:#}").contains("symlink"), "{err:#}");
    assert_eq!(snapshot(&from), before, "content stays where it was");
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn an_existing_scenery_restored_keeps_its_mode() {
    let env = Env::new();
    mkdir_mode(&env.home.join("Scenery-restored"), 0o755);
    let from = env.home.join("tmp");
    skill(&from, "keep me");
    let dest = set_aside_dir(&env.home, "b", &from).unwrap();
    assert_eq!(dest, env.home.join("Scenery-restored/b"));
    assert_eq!(mode_of(&env.home.join("Scenery-restored")), 0o755);
}
