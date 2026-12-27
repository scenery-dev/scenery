//! Tests for choosing between free mode's managed copy of a skill and a
//! different, unmanaged copy of the same name (`manage --keep`). Every test
//! runs in a temporary HOME and data dir (the `Env` of `tests.rs`); nothing
//! touches the real home.
#![allow(clippy::unwrap_used)]

use super::record::info_of;
use super::restore::{restore_all_with, RestoreHooks, RestoreStage};
use super::tests::{
    crash_hooks, hash, only, row_origin, skill, snapshot, Env, CRASH_AT, STAGES, UNDONE,
};
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type Tree = BTreeMap<String, String>;

const MANAGED: &str = "skill:shared:notes";
const STRAY: &str = "skill:claude-code:notes";

fn pi(env: &Env) -> PathBuf {
    env.home.join(".pi/agent/skills/notes")
}

/// The tree without Scenery's sidecar.
fn plain(p: &Path) -> Tree {
    let mut t = snapshot(p);
    t.remove(SIDECAR);
    t
}

fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// `notes` managed from `dir` (its pre-Scenery content), then a different
/// real folder put at Claude Code's path in place of Scenery's link (what
/// a client reinstalling the skill does). Returns the pre-Scenery tree.
fn managed_then_stray(env: &Env, from_claude: bool) -> Tree {
    let orig = if from_claude {
        env.claude("notes")
    } else {
        env.agents("notes")
    };
    skill(&orig, "managed body");
    let pre = snapshot(&orig);
    let id = if from_claude { STRAY } else { MANAGED };
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[env.src(id, &orig)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(is_link(&env.claude("notes")));
    fs::remove_file(env.claude("notes")).unwrap();
    skill(&env.claude("notes"), "stray body");
    fs::write(env.claude("notes").join("only-stray.md"), "mine\n").unwrap();
    pre
}

/// The stray as the scan saw it.
fn stray(env: &Env) -> SkillSource {
    SkillSource {
        id: STRAY.into(),
        path: env.claude("notes"),
        expected_hash: Some(hash(&env.claude("notes"))),
    }
}

/// Everything Scenery and the user have: the home and the data dir, plus
/// the rows that say what Scenery manages.
fn world(env: &Env) -> (Tree, Tree, Vec<String>) {
    let conn = env.conn();
    let mut rows: Vec<String> = local_state::list(&conn)
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{} {} {:?} {:?}",
                r.id, r.state, r.original_paths, r.prev_value
            )
        })
        .collect();
    let mut stmt = conn
        .prepare(
            "SELECT path, source_sha256, migrated_at, origin, tree_hash, hash_version FROM managed_path_markers ORDER BY path",
        )
        .unwrap();
    let markers = stmt
        .query_map([], |r| {
            Ok(format!(
                "{} {} {} {:?} {:?} {:?}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    rows.extend(markers);
    let mut data = snapshot(&env.root());
    // Empty work folders, lock files and an empty journal are not content.
    data.retain(|k, v| {
        !k.starts_with("state.db")
            && !k.ends_with(".lock")
            && k != "asides"
            && k != "conversions-in-progress"
            && k != "restore-backups"
            && !(k == "restore-journal.json" && v.ends_with("[91, 93]"))
    });
    (snapshot(&env.home), data, rows)
}

fn restore(env: &Env) -> RestoreReport {
    restore_all(&env.state, &env.home)
}

fn restored_dir(env: &Env) -> PathBuf {
    env.home.join("Scenery-restored/notes")
}

#[test]
fn without_keep_the_managed_copy_and_the_stray_are_both_candidates_and_nothing_changes() {
    let env = Env::new();
    managed_then_stray(&env, false);
    let before = world(&env);
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Conflict, "{}", r.message);
    assert_eq!(r.candidates, vec![STRAY, MANAGED]);
    assert!(
        r.message.contains("Choose which one to keep"),
        "{}",
        r.message
    );
    assert_eq!(world(&env), before, "a conflict changed something");

    // Listing the managed copy too gives it the same answer.
    let r = manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env), env.src(MANAGED, &env.agents("notes"))],
        None,
    );
    assert!(
        r.iter().all(|x| x.result == LocalOutcome::Conflict),
        "{r:?}"
    );
    assert_eq!(r[1].candidates, vec![STRAY, MANAGED]);
    assert_eq!(world(&env), before);
}

#[test]
fn keep_managed_sets_the_stray_aside_and_restore_puts_it_back() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(MANAGED),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(r.message.contains("is backed up at"), "{}", r.message);
    // The managed copy is as it was; Claude Code links to it again.
    assert_eq!(plain(&env.agents("notes")), pre);
    assert!(is_link(&env.claude("notes")));
    assert_eq!(
        fs::read(env.claude("notes").join("SKILL.md")).unwrap(),
        b"managed body"
    );
    // The stray is in a backup, named by the row.
    let row = local_state::get(&env.conn(), MANAGED).unwrap().unwrap();
    assert_eq!(row.state, "managed");
    assert!(row
        .original_paths
        .contains(&env.claude("notes").to_string_lossy().to_string()));
    let named = backups_named_by(&row).unwrap();
    assert!(
        named.iter().any(|b| snapshot(Path::new(b)) == stray_tree),
        "the stray's backup is not named: {named:?}"
    );

    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), pre);
    assert!(!is_link(&env.claude("notes")));
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
    assert!(!env.home.join("Scenery-restored").exists(), "{rep:?}");
}

#[test]
fn keep_stray_replaces_the_managed_content_and_restore_returns_the_pre_scenery_state() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    // An edit made to the managed copy after it was managed.
    fs::write(env.agents("notes").join("notes.md"), "edited managed").unwrap();
    let edited = plain(&env.agents("notes"));
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    // The stray's content is the managed copy now, with Scenery's sidecar.
    assert_eq!(plain(&env.agents("notes")), stray_tree);
    assert!(env.agents("notes").join(SIDECAR).exists());
    assert!(is_link(&env.claude("notes")));
    assert_eq!(
        row_origin(&env, &env.agents("notes")).as_deref(),
        Some("local_managed")
    );
    let prov = super::super::marker::marker_provenance(
        &env.conn(),
        &env.agents("notes").to_string_lossy(),
    );
    assert_eq!(prov.tree_hash, Some(hash(&env.agents("notes"))));
    assert_eq!(
        super::super::marker::db_ownership(&env.conn(), "skill", &env.agents("notes")),
        super::super::marker::DbOwnership::Verified
    );
    // The content that was in use is in a backup the row names.
    let row = local_state::get(&env.conn(), MANAGED).unwrap().unwrap();
    let named = backups_named_by(&row).unwrap();
    assert!(
        named.iter().any(|b| plain(Path::new(b)) == edited),
        "the replaced content is not kept: {named:?}"
    );
    // The shared path stays the one pre-Scenery original; Claude Code's path
    // is new.
    assert_eq!(
        row.original_paths,
        vec![
            env.agents("notes").to_string_lossy().to_string(),
            env.claude("notes").to_string_lossy().to_string()
        ]
    );

    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    // Each path holds what it held before Scenery; the replaced edit is kept.
    assert_eq!(snapshot(&env.agents("notes")), pre);
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
    assert_eq!(snapshot(&restored_dir(&env)), edited);
    assert_eq!(rep.set_aside, vec!["~/Scenery-restored/notes".to_string()]);
}

#[test]
fn keep_managed_when_the_stray_sits_at_the_original_path() {
    let env = Env::new();
    // Managed from Claude Code's folder: that path's original is recorded.
    let pre = managed_then_stray(&env, true);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(MANAGED),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(is_link(&env.claude("notes")));
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    // The pre-Scenery original goes back; the later stray is kept beside.
    assert_eq!(snapshot(&env.claude("notes")), pre);
    assert!(!env.agents("notes").exists());
    assert_eq!(snapshot(&restored_dir(&env)), stray_tree);
}

#[test]
fn keep_stray_when_it_sits_at_the_original_path() {
    let env = Env::new();
    let pre = managed_then_stray(&env, true);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(plain(&env.agents("notes")), stray_tree);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    // The path gets its pre-Scenery original; the kept copy is not lost.
    assert_eq!(snapshot(&env.claude("notes")), pre);
    assert!(!env.agents("notes").exists());
    assert_eq!(snapshot(&restored_dir(&env)), stray_tree);
}

#[test]
fn a_stray_changed_since_the_scan_answers_changed() {
    let env = Env::new();
    managed_then_stray(&env, false);
    let before = world(&env);
    let mut s = stray(&env);
    s.expected_hash = Some("0".repeat(64));
    for keep in [None, Some(MANAGED), Some(STRAY)] {
        let r = only(manage_skill(
            &env.state,
            &env.home,
            "notes",
            &[s.clone_for_test()],
            keep,
        ));
        assert_eq!(r.result, LocalOutcome::Changed, "{keep:?}: {}", r.message);
        assert_eq!(world(&env), before, "{keep:?}");
    }
}

#[test]
fn three_copies_keep_one_stray_and_restore_puts_each_back() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    skill(&pi(&env), "pi body");
    let claude_tree = snapshot(&env.claude("notes"));
    let pi_tree = snapshot(&pi(&env));
    let pi_src = SkillSource {
        id: "skill:pi:notes".into(),
        path: pi(&env),
        expected_hash: Some(hash(&pi(&env))),
    };
    let srcs = || {
        vec![
            stray(&env),
            SkillSource {
                id: pi_src.id.clone(),
                path: pi_src.path.clone(),
                expected_hash: pi_src.expected_hash.clone(),
            },
        ]
    };
    let r = manage_skill(&env.state, &env.home, "notes", &srcs(), None);
    assert!(
        r.iter().all(|x| x.result == LocalOutcome::Conflict),
        "{r:?}"
    );
    assert_eq!(r[0].candidates, vec![STRAY, "skill:pi:notes", MANAGED]);

    let r = manage_skill(
        &env.state,
        &env.home,
        "notes",
        &srcs(),
        Some("skill:pi:notes"),
    );
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert_eq!(plain(&env.agents("notes")), pi_tree);
    assert!(is_link(&env.claude("notes")));
    assert!(!pi(&env).exists());

    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), pre);
    assert_eq!(snapshot(&env.claude("notes")), claude_tree);
    assert_eq!(snapshot(&pi(&env)), pi_tree);
    assert!(!env.home.join("Scenery-restored").exists(), "{rep:?}");
}

#[test]
fn keeping_a_stray_is_undone_after_a_crash_at_any_step() {
    for (n, stage) in STAGES.iter().enumerate().take(UNDONE) {
        let env = Env::new();
        managed_then_stray(&env, false);
        let before = world(&env);
        CRASH_AT.store(n, Ordering::SeqCst);
        let r = manage_skill_with(
            &env.state,
            &env.home,
            "notes",
            &[stray(&env)],
            Some(STRAY),
            &crash_hooks(),
        );
        CRASH_AT.store(usize::MAX, Ordering::SeqCst);
        assert!(
            r.iter().all(|x| x.result == LocalOutcome::Failed),
            "{stage:?}: {r:?}"
        );
        recover_interrupted(&env.state);
        let rec = recover_pending(&env.state, &env.home);
        assert!(
            rec.iter().all(|r| r.result == LocalOutcome::Restored),
            "{stage:?}: {rec:?}"
        );
        assert_eq!(world(&env), before, "{stage:?}: not put back as it was");

        // The choice still works afterwards.
        let r = only(manage_skill(
            &env.state,
            &env.home,
            "notes",
            &[stray(&env)],
            Some(STRAY),
        ));
        assert_eq!(r.result, LocalOutcome::Managed, "{stage:?}: {}", r.message);
    }
}

#[test]
fn keeping_a_stray_that_fails_before_the_commit_is_undone_at_once() {
    let env = Env::new();
    managed_then_stray(&env, false);
    let before = world(&env);
    let hooks = Hooks {
        before_commit: || Err(anyhow::anyhow!("injected commit failure")),
        ..Hooks::real()
    };
    let r = only(manage_skill_with(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
        &hooks,
    ));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("put back as it was"), "{}", r.message);
    assert_eq!(world(&env), before);
}

static R_AT: AtomicUsize = AtomicUsize::new(usize::MAX);
static R_FIRED: AtomicBool = AtomicBool::new(false);
const R_STAGES: [RestoreStage; 6] = [
    RestoreStage::AfterUnlink,
    RestoreStage::AfterSidecar,
    RestoreStage::AfterCopy,
    RestoreStage::AfterAsideCopy,
    RestoreStage::AfterMove,
    RestoreStage::AfterMarker,
];

#[test]
fn a_restore_cut_short_after_keeping_a_stray_finishes_on_the_next_run() {
    for (n, stage) in R_STAGES.iter().enumerate() {
        let env = Env::new();
        let pre = managed_then_stray(&env, false);
        fs::write(env.agents("notes").join("notes.md"), "edited managed").unwrap();
        let edited = plain(&env.agents("notes"));
        let stray_tree = snapshot(&env.claude("notes"));
        let r = only(manage_skill(
            &env.state,
            &env.home,
            "notes",
            &[stray(&env)],
            Some(STRAY),
        ));
        assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
        R_AT.store(n, Ordering::SeqCst);
        R_FIRED.store(false, Ordering::SeqCst);
        let hooks = RestoreHooks {
            base: Hooks::real(),
            crash: |st| {
                R_STAGES.iter().position(|s| *s == st) == Some(R_AT.load(Ordering::SeqCst))
                    && !R_FIRED.swap(true, Ordering::SeqCst)
            },
        };
        restore_all_with(&env.state, &env.home, &hooks);
        R_AT.store(usize::MAX, Ordering::SeqCst);
        let rep = restore(&env);
        assert!(
            rep.results
                .iter()
                .all(|r| r.result == LocalOutcome::Restored),
            "{stage:?}: {rep:?}"
        );
        assert_eq!(snapshot(&env.agents("notes")), pre, "{stage:?}");
        assert_eq!(snapshot(&env.claude("notes")), stray_tree, "{stage:?}");
        assert_eq!(snapshot(&restored_dir(&env)), edited, "{stage:?}");
        assert!(
            !env.home.join("Scenery-restored/notes-2").exists(),
            "{stage:?}: a second copy"
        );
    }
}

impl SkillSource {
    fn clone_for_test(&self) -> Self {
        Self {
            id: self.id.clone(),
            path: self.path.clone(),
            expected_hash: self.expected_hash.clone(),
        }
    }
}

#[test]
fn two_unmanaged_copies_each_go_back_to_their_own_content() {
    let env = Env::new();
    skill(&env.agents("notes"), "shared version");
    skill(&env.claude("notes"), "claude version");
    let before = snapshot(&env.home);
    let srcs = vec![
        env.src(MANAGED, &env.agents("notes")),
        env.src(STRAY, &env.claude("notes")),
    ];
    let r = manage_skill(&env.state, &env.home, "notes", &srcs, Some(STRAY));
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert_eq!(
        fs::read(env.agents("notes").join("SKILL.md")).unwrap(),
        b"claude version"
    );
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.home), before, "{rep:?}");
}

#[test]
fn a_removed_skill_after_keeping_a_stray_restores_each_path() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    let r = remove_skill(&env.state, &env.home, MANAGED);
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert!(!env.agents("notes").exists() && !env.claude("notes").exists());
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), pre);
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
}

// ── Add back after a choice ─────────────────────────────────────────────────

fn remove_and_add_back(env: &Env) {
    let r = remove_skill(&env.state, &env.home, MANAGED);
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    let r = restore_one(&env.state, &env.home, MANAGED, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert!(is_link(&env.claude("notes")));
}

/// Every free-mode backup in the journal is named by a row (so a restore
/// that used them all removes the data folder).
fn every_backup_named(env: &Env) {
    let mut named = Vec::new();
    for row in local_state::list(&env.conn()).unwrap() {
        named.extend(backups_named_by(&row).unwrap());
    }
    for e in env.journal().read_all().unwrap() {
        let b = e.backup_path.clone().unwrap();
        assert!(named.contains(&b), "unnamed backup {b}: {named:?}");
    }
}

#[test]
fn add_back_after_keeping_one_of_two_unmanaged_copies_manages_the_kept_one() {
    let env = Env::new();
    skill(&env.claude("notes"), "claude version");
    skill(&pi(&env), "pi version");
    let before = snapshot(&env.home);
    let pi_tree = snapshot(&pi(&env));
    let srcs = vec![
        env.src(STRAY, &env.claude("notes")),
        env.src("skill:pi:notes", &pi(&env)),
    ];
    let r = manage_skill(
        &env.state,
        &env.home,
        "notes",
        &srcs,
        Some("skill:pi:notes"),
    );
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    remove_and_add_back(&env);
    assert_eq!(plain(&env.agents("notes")), pi_tree);
    every_backup_named(&env);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    // The empty skills folder manage created stays, as after any restore.
    let mut after = snapshot(&env.home);
    after.remove(".agents");
    after.remove(".agents/skills");
    assert_eq!(after, before, "{rep:?}");
}

#[test]
fn add_back_after_keeping_a_stray_manages_the_stray() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    fs::write(env.agents("notes").join("notes.md"), "edited managed").unwrap();
    let edited = plain(&env.agents("notes"));
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    remove_and_add_back(&env);
    assert_eq!(plain(&env.agents("notes")), stray_tree);
    assert!(!env.home.join("Scenery-restored").exists());
    every_backup_named(&env);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), pre);
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
    assert_eq!(snapshot(&restored_dir(&env)), edited);
    assert!(!env.home.join("Scenery-restored/notes-2").exists());
}

#[test]
fn add_back_after_keeping_a_stray_at_the_original_path_manages_the_stray() {
    let env = Env::new();
    let pre = managed_then_stray(&env, true);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    every_backup_named(&env);
    remove_and_add_back(&env);
    assert_eq!(plain(&env.agents("notes")), stray_tree);
    assert!(!env.home.join("Scenery-restored").exists());
    // ~/.agents/skills is no original of the skill: restore keeps the copy
    // in use beside, and puts the pre-Scenery original back.
    let row = local_state::get(&env.conn(), MANAGED).unwrap().unwrap();
    assert_eq!(
        row.original_paths,
        vec![env.claude("notes").to_string_lossy().to_string()]
    );
    every_backup_named(&env);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.claude("notes")), pre);
    assert!(!env.agents("notes").exists());
    assert_eq!(snapshot(&restored_dir(&env)), stray_tree);
    assert!(!env.home.join("Scenery-restored/notes-2").exists());
}

#[test]
fn keeping_a_stray_equal_to_the_managed_copy_keeps_the_managed_copy() {
    let env = Env::new();
    let pre = managed_then_stray(&env, false);
    // The Claude Code copy equals the managed one; the Pi copy differs.
    scenery_core::fs_retry::remove_dir_all(&env.claude("notes")).unwrap();
    skill(&env.claude("notes"), "managed body");
    skill(&pi(&env), "pi body");
    let pi_tree = snapshot(&pi(&env));
    let srcs = vec![
        stray(&env),
        SkillSource {
            id: "skill:pi:notes".into(),
            path: pi(&env),
            expected_hash: Some(hash(&pi(&env))),
        },
    ];
    let r = manage_skill(&env.state, &env.home, "notes", &srcs, Some(STRAY));
    assert!(r.iter().all(|x| x.result == LocalOutcome::Managed), "{r:?}");
    assert_eq!(plain(&env.agents("notes")), pre);
    let row = local_state::get(&env.conn(), MANAGED).unwrap().unwrap();
    assert!(info_of(&row).unwrap().kept.is_empty());
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&pi(&env)), pi_tree);
    assert!(!env.home.join("Scenery-restored").exists(), "{rep:?}");
}

// ── A full runner's leftover (marker `auto_managed`, no free-mode row) ───────

/// What a Teams sign-in leaves after the runner went away: a real folder at
/// `~/.agents/skills/notes` with an `auto_managed` marker row (installation
/// and skill ids), no sidecar, no `local_items` row; a different copy at
/// Claude Code's path.
fn runner_leftover(env: &Env) -> Tree {
    skill(&env.agents("notes"), "synced body");
    let key = env.agents("notes").to_string_lossy().to_string();
    let conn = env.conn();
    super::super::marker::insert_db_marker(
        &conn,
        &super::super::marker::ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: "notes".into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "x".into(),
            migrated_at: "2026-11-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    super::super::marker::set_marker_provenance(
        &conn,
        &key,
        &super::super::marker::Provenance {
            origin: Some("auto_managed".into()),
            skill_id: Some("sk-notes".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skill(&env.claude("notes"), "stray body");
    snapshot(&env.agents("notes"))
}

#[test]
fn a_runner_leftover_and_a_stray_are_a_choice_and_nothing_changes_without_one() {
    let env = Env::new();
    runner_leftover(&env);
    let before = world(&env);
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Conflict, "{}", r.message);
    assert_eq!(r.candidates, vec![STRAY, MANAGED]);
    assert_eq!(world(&env), before);
}

#[test]
fn keeping_a_runner_leftover_takes_it_over_and_restore_leaves_it_in_place() {
    let env = Env::new();
    let leftover = runner_leftover(&env);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(MANAGED),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(plain(&env.agents("notes")), leftover);
    assert!(env.agents("notes").join(SIDECAR).exists());
    assert!(is_link(&env.claude("notes")));
    assert_eq!(
        row_origin(&env, &env.agents("notes")).as_deref(),
        Some("local_managed")
    );
    let row = local_state::get(&env.conn(), MANAGED).unwrap().unwrap();
    assert_eq!(row.state, "managed");
    every_backup_named(&env);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), leftover);
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
    assert!(row_origin(&env, &env.agents("notes")).is_none());
    assert!(!env.home.join("Scenery-restored").exists());
}

#[test]
fn keeping_the_stray_over_a_runner_leftover_and_restore_puts_both_back() {
    let env = Env::new();
    let leftover = runner_leftover(&env);
    let stray_tree = snapshot(&env.claude("notes"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        Some(STRAY),
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(plain(&env.agents("notes")), stray_tree);
    every_backup_named(&env);
    let rep = restore(&env);
    assert!(
        rep.results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{rep:?}"
    );
    assert_eq!(snapshot(&env.agents("notes")), leftover);
    assert_eq!(snapshot(&env.claude("notes")), stray_tree);
    assert!(!env.home.join("Scenery-restored").exists());
}

#[test]
fn taking_over_a_runner_leftover_is_undone_after_a_crash_at_any_step() {
    for (n, stage) in STAGES.iter().enumerate().take(UNDONE) {
        for keep in [MANAGED, STRAY] {
            let env = Env::new();
            runner_leftover(&env);
            let before = world(&env);
            CRASH_AT.store(n, Ordering::SeqCst);
            let r = manage_skill_with(
                &env.state,
                &env.home,
                "notes",
                &[stray(&env)],
                Some(keep),
                &crash_hooks(),
            );
            CRASH_AT.store(usize::MAX, Ordering::SeqCst);
            assert!(
                r.iter().all(|x| x.result == LocalOutcome::Failed),
                "{stage:?} {keep}: {r:?}"
            );
            recover_interrupted(&env.state);
            let rec = recover_pending(&env.state, &env.home);
            assert!(
                rec.iter().all(|r| r.result == LocalOutcome::Restored),
                "{stage:?} {keep}: {rec:?}"
            );
            assert_eq!(world(&env), before, "{stage:?} {keep}: not put back");
        }
    }
}

// ── An edited catalog copy is the member's work: never overwritten ───────────

#[test]
fn an_edited_catalog_copy_is_refused_and_untouched() {
    let env = Env::new();
    skill(&env.agents("notes"), "edited by me");
    let key = env.agents("notes").to_string_lossy().to_string();
    let conn = env.conn();
    super::super::marker::insert_db_marker(
        &conn,
        &super::super::marker::ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: "notes".into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "what-scenery-wrote".into(),
            migrated_at: "2026-11-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    super::super::marker::set_marker_provenance(
        &conn,
        &key,
        &super::super::marker::Provenance {
            tree_hash: Some("t".into()),
            ..Default::default()
        },
    )
    .unwrap();
    skill(&env.claude("notes"), "stray body");
    let before = world(&env);
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "notes",
        &[stray(&env)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Unsupported, "{}", r.message);
    assert_eq!(world(&env), before);
}
