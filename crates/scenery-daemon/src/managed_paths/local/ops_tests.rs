//! Tests for turn off, turn on and remove. Every test runs in a temporary
//! HOME and data dir (the `Env` of `tests.rs`); nothing touches the real home.
#![allow(clippy::unwrap_used)]

use super::ops::{recover_ops, run_command, OpHooks, OpStage};
use super::tests::{only, row_origin, skill, snapshot, Env};
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Manage a Claude-only skill `slug`; returns the snapshot of its tree
/// (without the sidecar).
fn managed(env: &Env, slug: &str) -> BTreeMap<String, String> {
    skill(&env.claude(slug), &format!("body of {slug}"));
    fs::create_dir_all(env.claude(slug).join("scripts")).unwrap();
    fs::write(env.claude(slug).join("scripts/run.sh"), "echo hi\n").unwrap();
    let r = only(manage_skill(
        &env.state,
        &env.home,
        slug,
        &[env.src(&format!("skill:claude:{slug}"), &env.claude(slug))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert!(is_link_to(&env.claude(slug), &env.agents(slug)));
    snapshot(&env.agents(slug))
}

fn id(slug: &str) -> String {
    format!("skill:shared:{slug}")
}

fn disabled_dir(env: &Env, slug: &str) -> PathBuf {
    env.root().join("disabled").join(slug)
}

fn is_link_to(link: &Path, target: &Path) -> bool {
    fs::symlink_metadata(link).is_ok_and(|m| m.file_type().is_symlink())
        && fs::read_link(link).is_ok_and(|t| t == target)
}

fn row(env: &Env, slug: &str) -> local_state::LocalItem {
    local_state::get(&env.conn(), &id(slug)).unwrap().unwrap()
}

fn record(env: &Env, slug: &str) -> serde_json::Value {
    serde_json::from_str(row(env, slug).prev_value.as_deref().unwrap()).unwrap()
}

fn assert_masked(env: &Env, r: &LocalResult) {
    assert!(
        !r.message.contains(env.home.to_str().unwrap()),
        "{}",
        r.message
    );
    // (The fixture's data dir is outside its HOME; the real one is under
    // HOME, where `tilde` masks it.)
}

/// The skill is fully turned on with `tree` as its content.
fn assert_on(env: &Env, slug: &str, tree: &BTreeMap<String, String>) {
    assert_eq!(&snapshot(&env.agents(slug)), tree);
    assert!(is_link_to(&env.claude(slug), &env.agents(slug)));
    assert_eq!(
        row_origin(env, &env.agents(slug)).as_deref(),
        Some("local_managed")
    );
    assert!(!disabled_dir(env, slug).exists());
    let r = row(env, slug);
    assert_eq!(r.state, "managed");
    assert_no_asides(r.prev_value.as_deref());
}

/// A settled `managed` row's record: it names the backups and holds no
/// aside copies.
fn assert_no_asides(prev: Option<&str>) {
    let info: record::PendingInfo = serde_json::from_str(prev.expect("a managed record")).unwrap();
    assert!(info.asides.is_empty(), "{prev:?}");
    assert!(!info.backups.is_empty(), "{prev:?}");
}

/// The skill is fully turned off with `tree` as its content.
fn assert_off(env: &Env, slug: &str, tree: &BTreeMap<String, String>) {
    assert!(fs::symlink_metadata(env.agents(slug)).is_err());
    assert!(fs::symlink_metadata(env.claude(slug)).is_err());
    assert_eq!(row_origin(env, &env.agents(slug)), None);
    assert_eq!(&snapshot(&disabled_dir(env, slug)), tree);
    assert_eq!(row(env, slug).state, "disabled");
    assert!(record(env, slug).get("op").is_none());
}

/// The skill is removed; its backup holds `tree`.
fn assert_removed(env: &Env, slug: &str, tree: &BTreeMap<String, String>) {
    assert!(fs::symlink_metadata(env.agents(slug)).is_err());
    assert!(fs::symlink_metadata(env.claude(slug)).is_err());
    assert!(!disabled_dir(env, slug).exists());
    assert_eq!(row_origin(env, &env.agents(slug)), None);
    let r = row(env, slug);
    assert_eq!(r.state, "removed");
    assert_eq!(r.original_paths, vec![env.claude(slug).to_string_lossy()]);
    let rec = record(env, slug);
    assert!(rec.get("op").is_none());
    assert_eq!(rec["schema"], 1);
    let backup = PathBuf::from(rec["removed_backup"].as_str().unwrap());
    assert!(backup.starts_with(env.root().join("restore-backups")));
    assert_eq!(&snapshot(&backup), tree);
}

fn adopted_backups(env: &Env) -> Vec<PathBuf> {
    env.journal()
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|e| e.source == scenery_core::restore_journal::JournalSource::Adopted)
        .map(|e| PathBuf::from(e.backup_path.unwrap()))
        .collect()
}

#[test]
fn disable_hides_the_skill_from_every_client() {
    let env = Env::new();
    let tree = managed(&env, "a");
    let backups = adopted_backups(&env);
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert_masked(&env, &r);
    assert_off(&env, "a", &tree);
    assert_eq!(row(&env, "a").original_paths.len(), 1);
    // No backup needed: nothing was destroyed.
    assert_eq!(adopted_backups(&env), backups);
}

#[test]
fn enable_puts_it_back_and_relinks() {
    let env = Env::new();
    let tree = managed(&env, "a");
    disable_skill(&env.state, &env.home, &id("a"));
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_masked(&env, &r);
    assert_on(&env, "a", &tree);
    // A fresh marker row with the tree hash of what is there now.
    let th: String = env
        .conn()
        .query_row(
            "SELECT tree_hash FROM managed_path_markers WHERE path = ?1",
            [env.agents("a").to_string_lossy().to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(th, tests::hash(&env.agents("a")));
}

#[test]
fn disable_then_enable_is_byte_identical() {
    let env = Env::new();
    managed(&env, "a");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        fs::set_permissions(
            env.agents("a").join("scripts/run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink("SKILL.md", env.agents("a").join("alias.md")).unwrap();
        fs::write(env.agents("a").join(".env"), "SECRET=1").unwrap();
    }
    let before = snapshot(&env.agents("a"));
    disable_skill(&env.state, &env.home, &id("a"));
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_eq!(snapshot(&env.agents("a")), before);
}

#[test]
fn enable_conflicts_when_the_path_is_taken() {
    let env = Env::new();
    let tree = managed(&env, "a");
    disable_skill(&env.state, &env.home, &id("a"));

    // Something new at the canonical path.
    skill(&env.agents("a"), "someone else's");
    let theirs = snapshot(&env.agents("a"));
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Conflict, "{}", r.message);
    assert_masked(&env, &r);
    assert_eq!(snapshot(&env.agents("a")), theirs);
    assert_eq!(snapshot(&disabled_dir(&env, "a")), tree);
    assert_eq!(row(&env, "a").state, "disabled");
    scenery_core::fs_retry::remove_dir_all(&env.agents("a")).unwrap();

    // Something new at the Claude Code path.
    skill(&env.claude("a"), "claude's own");
    let theirs = snapshot(&env.claude("a"));
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Conflict, "{}", r.message);
    assert_eq!(snapshot(&env.claude("a")), theirs);
    assert!(!env.agents("a").exists());
    assert_off_except_claude(&env, "a", &tree);
}

fn assert_off_except_claude(env: &Env, slug: &str, tree: &BTreeMap<String, String>) {
    assert_eq!(&snapshot(&disabled_dir(env, slug)), tree);
    assert_eq!(row(env, slug).state, "disabled");
    assert_eq!(row_origin(env, &env.agents(slug)), None);
}

#[test]
fn remove_backs_up_then_deletes() {
    let env = Env::new();
    let tree = managed(&env, "a");
    let before = adopted_backups(&env);
    let r = remove_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_masked(&env, &r);
    assert_removed(&env, "a", &tree);
    // One new journal entry; manage's original backups are kept as they are.
    let after = adopted_backups(&env);
    assert_eq!(after.len(), before.len() + 1);
    for b in &before {
        assert!(b.exists());
    }
}

#[test]
fn remove_a_disabled_skill() {
    let env = Env::new();
    let tree = managed(&env, "a");
    disable_skill(&env.state, &env.home, &id("a"));
    let r = remove_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_removed(&env, "a", &tree);
}

#[test]
fn wrong_state_is_not_found() {
    let env = Env::new();
    skill(&env.agents("u"), "unmanaged");
    let before = snapshot(&env.home);
    for id in [
        "skill:shared:u",
        "skill:claude-code:u",
        "plugin:claude-code:p@m",
        "mcp:cursor:gh",
        "skill:shared:../x",
        "nonsense",
    ] {
        for f in [disable_skill, enable_skill, remove_skill] {
            let r = f(&env.state, &env.home, id);
            assert_eq!(r.result, LocalOutcome::NotFound, "{id}: {}", r.message);
        }
    }
    assert_eq!(snapshot(&env.home), before);

    let tree = managed(&env, "a");
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::NotFound, "{}", r.message);
    assert_on(&env, "a", &tree);
    disable_skill(&env.state, &env.home, &id("a"));
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::NotFound, "{}", r.message);
    remove_skill(&env.state, &env.home, &id("a"));
    for f in [disable_skill, enable_skill, remove_skill] {
        let r = f(&env.state, &env.home, &id("a"));
        assert_eq!(r.result, LocalOutcome::NotFound, "{}", r.message);
    }
    assert_removed(&env, "a", &tree);
}

#[test]
fn disable_never_removes_a_real_directory_at_the_link_path() {
    let env = Env::new();
    let tree = managed(&env, "a");
    // The user replaced Scenery's link with a real folder of their own.
    fs::remove_file(env.claude("a")).unwrap();
    skill(&env.claude("a"), "my own copy");
    let theirs = snapshot(&env.claude("a"));
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert_eq!(snapshot(&env.claude("a")), theirs);
    assert_eq!(snapshot(&disabled_dir(&env, "a")), tree);
    assert!(!env.agents("a").exists());
    drop(env); // releases the env lock for the next fixture

    // A link to somewhere else is not Scenery's either.
    let env = Env::new();
    managed(&env, "b");
    fs::remove_file(env.claude("b")).unwrap();
    let other = env.home.join("code/b");
    skill(&other, "elsewhere");
    std::os::unix::fs::symlink(&other, env.claude("b")).unwrap();
    let r = disable_skill(&env.state, &env.home, &id("b"));
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert!(is_link_to(&env.claude("b"), &other));
}

#[test]
fn disable_fails_when_the_turned_off_path_is_taken() {
    let env = Env::new();
    let tree = managed(&env, "a");
    fs::create_dir_all(disabled_dir(&env, "a")).unwrap();
    fs::write(disabled_dir(&env, "a").join("x"), "x").unwrap();
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_masked(&env, &r);
    assert_eq!(snapshot(&env.agents("a")), tree);
    assert!(is_link_to(&env.claude("a"), &env.agents("a")));
    assert_eq!(row(&env, "a").state, "managed");
    assert_no_asides(row(&env, "a").prev_value.as_deref());
    assert_eq!(fs::read(disabled_dir(&env, "a").join("x")).unwrap(), b"x");
}

fn edit_after_backup(p: &Path) {
    fs::write(p.join("notes.md"), "edited during the backup").unwrap();
}

#[test]
fn remove_aborts_if_tree_changes_during_backup() {
    let env = Env::new();
    managed(&env, "a");
    let hooks = OpHooks {
        after_backup: edit_after_backup,
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("a"), &hooks, remove::remove);
    assert_eq!(r.result, LocalOutcome::Changed, "{}", r.message);
    assert_masked(&env, &r);
    assert_eq!(
        fs::read(env.agents("a").join("notes.md")).unwrap(),
        b"edited during the backup"
    );
    assert_on(&env, "a", &snapshot(&env.agents("a")));
}

#[test]
fn remove_keeps_edited_content_in_the_backup() {
    let env = Env::new();
    managed(&env, "a");
    fs::write(env.agents("a").join("notes.md"), "edited after manage").unwrap();
    fs::write(env.agents("a").join("new.md"), "new file").unwrap();
    let edited = snapshot(&env.agents("a"));
    let r = remove_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert_removed(&env, "a", &edited);
}

#[test]
fn disable_finishes_a_partial_cross_device_move_from_the_complete_copy() {
    let env = Env::new();
    let tree = managed(&env, "a");
    let hooks = OpHooks {
        base: Hooks {
            rename: |_, _| Err(io::Error::from_raw_os_error(18)),
            remove_dir: |p| {
                fs::remove_file(p.join("notes.md"))?;
                Err(io::Error::other("injected removal failure"))
            },
            ..Hooks::real()
        },
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("a"), &hooks, toggle::disable);
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert_off(&env, "a", &tree);
}

#[test]
fn cross_device_turn_off_and_on_copy_and_verify() {
    let env = Env::new();
    let tree = managed(&env, "a");
    let hooks = OpHooks {
        base: Hooks {
            rename: |_, _| Err(io::Error::from_raw_os_error(18)),
            ..Hooks::real()
        },
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("a"), &hooks, toggle::disable);
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert_off(&env, "a", &tree);
    let r = run_command(&env.state, &env.home, &id("a"), &hooks, toggle::enable);
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_on(&env, "a", &tree);
}

#[test]
fn enable_rolls_back_when_only_a_copy_could_be_made_for_claude() {
    let env = Env::new();
    let tree = managed(&env, "a");
    disable_skill(&env.state, &env.home, &id("a"));
    let hooks = OpHooks {
        base: Hooks {
            link: |canonical, link| {
                scenery_core::safe_copy::copy_tree(canonical, link)?;
                Ok(LinkMode::Copy)
            },
            ..Hooks::real()
        },
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("a"), &hooks, toggle::enable);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_masked(&env, &r);
    assert_off(&env, "a", &tree);
}

#[test]
fn a_row_with_unvalidated_paths_is_refused_and_nothing_changes() {
    let env = Env::new();
    managed(&env, "a");
    let mut item = row(&env, "a");
    item.canonical_path = Some(env.home.join("code/a").to_string_lossy().to_string());
    local_state::upsert(&env.conn(), &item).unwrap();
    let before = snapshot(&env.home);
    for f in [disable_skill, remove_skill] {
        let r = f(&env.state, &env.home, &id("a"));
        assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
        assert_masked(&env, &r);
    }
    assert_eq!(snapshot(&env.home), before);

    let mut item = row(&env, "a");
    item.canonical_path = Some(env.agents("a").to_string_lossy().to_string());
    item.original_paths = vec![env.home.join("code/a").to_string_lossy().to_string()];
    local_state::upsert(&env.conn(), &item).unwrap();
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_eq!(snapshot(&env.home), before);
}

#[test]
fn a_pending_manage_that_cannot_be_recovered_blocks_the_slug() {
    let env = Env::new();
    let tree = managed(&env, "a");
    let mut item = row(&env, "a");
    item.state = "pending".into();
    item.prev_value = Some("{not json".into());
    local_state::upsert(&env.conn(), &item).unwrap();
    let before = snapshot(&env.home);
    let r = disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(snapshot(&env.agents("a")), tree);
}

#[test]
fn a_managed_rows_aside_record_survives_disable_and_enable() {
    let env = Env::new();
    let tree = managed(&env, "a");
    // A record recover_pending cannot parse as an aside record is kept as is.
    let aside = r#"{"kept":"by manage"}"#.to_string();
    let mut item = row(&env, "a");
    item.prev_value = Some(aside.clone());
    local_state::upsert(&env.conn(), &item).unwrap();
    disable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(record(&env, "a")["manage_record"], aside.as_str());
    let r = enable_skill(&env.state, &env.home, &id("a"));
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_eq!(row(&env, "a").prev_value, Some(aside));
    assert_eq!(snapshot(&env.agents("a")), tree);
}

// ── Stop points ─────────────────────────────────────────────────────────────

static OP_CRASH_AT: AtomicUsize = AtomicUsize::new(usize::MAX);
const OP_STAGES: [OpStage; 8] = [
    OpStage::AfterBackup,
    OpStage::AfterIntent,
    OpStage::AfterUnlink,
    OpStage::AfterMove,
    OpStage::AfterDelete,
    OpStage::AfterMarker,
    OpStage::AfterLinkRecorded,
    OpStage::AfterLink,
];

fn crash_hooks() -> OpHooks {
    OpHooks {
        crash: |st| {
            OP_STAGES.iter().position(|s| *s == st) == Some(OP_CRASH_AT.load(Ordering::SeqCst))
        },
        ..OpHooks::real()
    }
}

/// Run `act` with a stop at `stage`; `false` if the operation never reached it.
fn stop_at(env: &Env, slug: &str, stage: OpStage, act: ops::Act) -> bool {
    let n = OP_STAGES.iter().position(|s| *s == stage).unwrap();
    OP_CRASH_AT.store(n, Ordering::SeqCst);
    let r = run_command(&env.state, &env.home, &id(slug), &crash_hooks(), act);
    OP_CRASH_AT.store(usize::MAX, Ordering::SeqCst);
    r.message == "simulated crash"
}

/// What the next command's recovery does (it holds the lock in real use).
fn next_command_recovery(env: &Env) -> Vec<LocalResult> {
    let conn = env.conn();
    recover_ops(&env.state, &env.home, &conn, &OpHooks::real())
}

#[test]
fn a_stop_at_any_step_of_disable_leaves_it_on_or_off() {
    for stage in OP_STAGES {
        let env = Env::new();
        let tree = managed(&env, "a");
        if !stop_at(&env, "a", stage, toggle::disable) {
            continue;
        }
        let rec = next_command_recovery(&env);
        assert_eq!(rec.len(), 1, "{stage:?}: {rec:?}");
        match rec[0].result {
            LocalOutcome::Managed => assert_on(&env, "a", &tree),
            LocalOutcome::Disabled => assert_off(&env, "a", &tree),
            _ => panic!("{stage:?}: {rec:?}"),
        }
        // Moves happen at the commit point: before it, on; after it, off.
        let off = matches!(stage, OpStage::AfterMove | OpStage::AfterMarker);
        assert_eq!(rec[0].result == LocalOutcome::Disabled, off, "{stage:?}");
        // The next real command works.
        let r = if off {
            enable_skill(&env.state, &env.home, &id("a"))
        } else {
            disable_skill(&env.state, &env.home, &id("a"))
        };
        assert!(
            matches!(r.result, LocalOutcome::Enabled | LocalOutcome::Disabled),
            "{stage:?}: {r:?}"
        );
    }
}

#[test]
fn a_stop_at_any_step_of_enable_leaves_it_off() {
    for stage in OP_STAGES {
        let env = Env::new();
        let tree = managed(&env, "a");
        disable_skill(&env.state, &env.home, &id("a"));
        if !stop_at(&env, "a", stage, toggle::enable) {
            continue;
        }
        let rec = next_command_recovery(&env);
        assert_eq!(rec.len(), 1, "{stage:?}: {rec:?}");
        assert_eq!(rec[0].result, LocalOutcome::Disabled, "{stage:?}: {rec:?}");
        assert_off(&env, "a", &tree);
        let r = enable_skill(&env.state, &env.home, &id("a"));
        assert_eq!(r.result, LocalOutcome::Enabled, "{stage:?}: {r:?}");
        assert_on(&env, "a", &tree);
    }
}

#[test]
fn a_stop_at_any_step_of_remove_leaves_it_whole_or_removed() {
    for from_disabled in [false, true] {
        for stage in OP_STAGES {
            let env = Env::new();
            let tree = managed(&env, "a");
            if from_disabled {
                disable_skill(&env.state, &env.home, &id("a"));
            }
            if !stop_at(&env, "a", stage, remove::remove) {
                continue;
            }
            let rec = next_command_recovery(&env);
            let reached = rec.first().map(|r| r.result.clone());
            match reached {
                // A stop before the record: nothing to recover.
                None => assert_eq!(stage, OpStage::AfterBackup),
                Some(LocalOutcome::Removed) => assert_removed(&env, "a", &tree),
                Some(LocalOutcome::Managed) => assert_on(&env, "a", &tree),
                Some(LocalOutcome::Disabled) => assert_off(&env, "a", &tree),
                other => panic!("{stage:?}: {other:?} {rec:?}"),
            }
            let gone = matches!(stage, OpStage::AfterDelete | OpStage::AfterMarker);
            assert_eq!(
                reached == Some(LocalOutcome::Removed),
                gone,
                "{stage:?} {from_disabled}"
            );
            if reached != Some(LocalOutcome::Removed) {
                let state = row(&env, "a").state;
                assert_eq!(state, if from_disabled { "disabled" } else { "managed" });
                let r = remove_skill(&env.state, &env.home, &id("a"));
                assert_eq!(r.result, LocalOutcome::Removed, "{stage:?}: {r:?}");
                assert_removed(&env, "a", &tree);
            }
        }
    }
}

#[test]
fn a_deletion_cut_short_is_finished_by_the_next_command() {
    let env = Env::new();
    let tree = managed(&env, "a");
    assert!(stop_at(&env, "a", OpStage::AfterUnlink, remove::remove));
    // Half of the tree is already gone.
    scenery_core::fs_retry::remove_dir_all(&env.agents("a").join("scripts")).unwrap();
    let rec = next_command_recovery(&env);
    assert_eq!(rec[0].result, LocalOutcome::Removed, "{rec:?}");
    assert_removed(&env, "a", &tree);
}

#[test]
fn a_tree_edited_after_a_stopped_remove_is_kept() {
    let env = Env::new();
    managed(&env, "a");
    assert!(stop_at(&env, "a", OpStage::AfterUnlink, remove::remove));
    fs::write(env.agents("a").join("new.md"), "new").unwrap();
    let edited = snapshot(&env.agents("a"));
    let rec = next_command_recovery(&env);
    assert_eq!(rec[0].result, LocalOutcome::Managed, "{rec:?}");
    assert_on(&env, "a", &edited);
}

// ── Manage never takes over a turned-off slug (fix round 1) ─────────────────

#[test]
fn manage_refuses_a_fresh_copy_of_a_turned_off_skill() {
    let env = Env::new();
    let tree = managed(&env, "d");
    disable_skill(&env.state, &env.home, &id("d"));
    // A fresh `d` appears in Claude Code's folder.
    skill(&env.claude("d"), "a fresh d");
    let fresh = snapshot(&env.claude("d"));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "d",
        &[env.src("skill:claude:d", &env.claude("d"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert!(r.message.contains("Turn it on"), "{}", r.message);
    assert_eq!(row(&env, "d").state, "disabled");
    assert_eq!(snapshot(&disabled_dir(&env, "d")), tree);
    assert_eq!(snapshot(&env.claude("d")), fresh);
    assert!(fs::symlink_metadata(env.agents("d")).is_err());
    assert_eq!(row_origin(&env, &env.agents("d")), None);
}

#[test]
fn manage_first_recovers_an_interrupted_operation_then_follows_the_row() {
    // Stopped after the move: recovery finishes turning off, manage refuses.
    let env = Env::new();
    let tree = managed(&env, "a");
    assert!(stop_at(&env, "a", OpStage::AfterMove, toggle::disable));
    skill(&env.claude("a"), "a fresh a");
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "a",
        &[env.src("skill:claude:a", &env.claude("a"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(row(&env, "a").state, "disabled");
    assert!(record(&env, "a").get("op").is_none());
    assert_eq!(snapshot(&disabled_dir(&env, "a")), tree);
    drop(env);

    // Stopped before the move: recovery undoes it, the skill is managed again.
    let env = Env::new();
    let tree = managed(&env, "a");
    assert!(stop_at(&env, "a", OpStage::AfterUnlink, toggle::disable));
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "a",
        &[env.src("skill:shared:a", &env.agents("a"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_on(&env, "a", &tree);
    drop(env);

    // An interrupted remove past its delete is finished; manage then works.
    let env = Env::new();
    managed(&env, "a");
    assert!(stop_at(&env, "a", OpStage::AfterDelete, remove::remove));
    skill(&env.claude("a"), "a fresh a");
    let r = only(manage_skill(
        &env.state,
        &env.home,
        "a",
        &[env.src("skill:claude:a", &env.claude("a"))],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    assert_eq!(row(&env, "a").state, "managed");
    assert_eq!(
        fs::read(env.agents("a").join("SKILL.md")).unwrap(),
        b"a fresh a"
    );
}
