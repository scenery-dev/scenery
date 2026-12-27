//! Tests for restore. Every test runs in a temporary HOME and data dir (the
//! `Env` of `tests.rs`); nothing touches the real home.
#![allow(clippy::unwrap_used)]

use super::ops::{run_command, OpHooks, OpStage};
use super::restore::{restore_all_with, RestoreHooks};
#[cfg(unix)]
use super::tests::snapshot;
use super::tests::{only, skill, Env};
use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

type Tree = BTreeMap<String, String>;

fn pi(env: &Env, slug: &str) -> PathBuf {
    env.home.join(".pi/agent/skills").join(slug)
}

fn id(slug: &str) -> String {
    format!("skill:shared:{slug}")
}

#[cfg(unix)]
/// The tree without Scenery's sidecar.
fn plain(p: &Path) -> Tree {
    let mut t = snapshot(p);
    t.remove(SIDECAR);
    t
}

fn manage(env: &Env, slug: &str, paths: &[PathBuf]) {
    let sources: Vec<SkillSource> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| env.src(&format!("skill:src{i}:{slug}"), p))
        .collect();
    for r in manage_skill(&env.state, &env.home, slug, &sources, None) {
        assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
    }
}

#[cfg(unix)]
/// A Claude-only skill, managed, then edited in its shared copy.
fn managed_and_edited(env: &Env, slug: &str) -> Tree {
    skill(&env.claude(slug), &format!("body of {slug}"));
    fs::create_dir_all(env.claude(slug).join("scripts")).unwrap();
    fs::write(env.claude(slug).join("scripts/run.sh"), "echo hi\n").unwrap();
    manage(env, slug, &[env.claude(slug)]);
    fs::write(env.agents(slug).join("notes.md"), format!("edited {slug}")).unwrap();
    plain(&env.agents(slug))
}

fn restore(env: &Env) -> RestoreReport {
    restore_all(&env.state, &env.home)
}

fn assert_all_restored(rep: &RestoreReport) {
    for r in &rep.results {
        assert_eq!(r.result, LocalOutcome::Restored, "{r:?}");
    }
}

fn is_symlink(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir())
}

fn rows(env: &Env) -> Vec<local_state::LocalItem> {
    local_state::list(&env.conn()).unwrap()
}

fn local_markers(env: &Env) -> i64 {
    env.conn()
        .query_row(
            "SELECT COUNT(*) FROM managed_path_markers WHERE origin = 'local_managed'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// Every Scenery sidecar (origin `local_managed`) under `dir`.
fn sidecars(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if is_symlink(&p) {
            continue;
        }
        if p.is_dir() {
            out.extend(sidecars(&p));
        } else if e.file_name() == SIDECAR
            && fs::read_to_string(&p).is_ok_and(|t| t.contains("local_managed"))
        {
            out.push(p);
        }
    }
    out
}

#[cfg(unix)]
/// Folders under `~/Scenery-restored` whose tree equals `tree`.
fn kept_copies(env: &Env, tree: &Tree) -> usize {
    fs::read_dir(env.home.join("Scenery-restored"))
        .map(|rd| rd.flatten().filter(|e| &plain(&e.path()) == tree).count())
        .unwrap_or(0)
}

/// Nothing of Scenery's is left: no rows, no marker rows, no sidecars, no
/// turned-off copies, no asides.
fn assert_clean(env: &Env) {
    assert!(rows(env).is_empty(), "{:?}", rows(env));
    assert_eq!(local_markers(env), 0);
    assert!(sidecars(&env.home).is_empty(), "{:?}", sidecars(&env.home));
    for d in ["disabled", "asides", "restore-staging"] {
        let p = env.root().join(d);
        let n = fs::read_dir(&p).map(|rd| rd.count()).unwrap_or(0);
        assert_eq!(n, 0, "{d} is not empty");
    }
}

#[cfg(unix)]
/// A Claude-only skill that ships its own `.scenery-managed.json`, managed
/// (Scenery's sidecar replaces it), then edited. Returns what restore must
/// put back: the edited tree plus the user's own sidecar.
fn own_sidecar_managed_and_edited(env: &Env, slug: &str) -> Tree {
    skill(&env.claude(slug), &format!("body of {slug}"));
    fs::write(
        env.claude(slug).join(SIDECAR),
        format!("{slug}'s own sidecar"),
    )
    .unwrap();
    let theirs = snapshot(&env.claude(slug))[SIDECAR].clone();
    manage(env, slug, &[env.claude(slug)]);
    assert!(fs::read_to_string(env.agents(slug).join(SIDECAR))
        .unwrap()
        .contains("local_managed"));
    fs::write(env.agents(slug).join("notes.md"), format!("edited {slug}")).unwrap();
    let mut t = plain(&env.agents(slug));
    t.insert(SIDECAR.to_string(), theirs);
    t
}

// ── Behavior ────────────────────────────────────────────────────────────────

#[cfg(unix)]
#[test]
fn restore_returns_edited_content_to_original_paths() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "b");
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 1, "{:?}", rep.results);
    assert_all_restored(&rep);
    assert!(!rep.results[0].message.contains(env.home.to_str().unwrap()));
    assert!(is_real_dir(&env.claude("b")));
    assert_eq!(snapshot(&env.claude("b")), edited);
    assert!(fs::symlink_metadata(env.agents("b")).is_err());
    assert!(rep.set_aside.is_empty());
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_collapsed_skill_returns_to_both_paths() {
    let env = Env::new();
    skill(&env.claude("c"), "same");
    skill(&pi(&env, "c"), "same");
    manage(&env, "c", &[env.claude("c"), pi(&env, "c")]);
    fs::write(env.agents("c").join("new.md"), "added later").unwrap();
    let edited = plain(&env.agents("c"));
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("c")), edited);
    assert_eq!(snapshot(&pi(&env, "c")), edited);
    assert!(fs::symlink_metadata(env.agents("c")).is_err());
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_in_place_skill_keeps_the_shared_copy_and_fills_the_claude_path() {
    let env = Env::new();
    skill(&env.agents("e"), "same");
    skill(&env.claude("e"), "same");
    manage(&env, "e", &[env.agents("e"), env.claude("e")]);
    assert!(is_symlink(&env.claude("e")));
    let tree = plain(&env.agents("e"));
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.agents("e")), tree);
    assert!(is_real_dir(&env.claude("e")));
    assert_eq!(snapshot(&env.claude("e")), tree);
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_disabled_skill() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "d");
    let r = disable_skill(&env.state, &env.home, &id("d"));
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("d")), edited);
    assert!(fs::symlink_metadata(env.agents("d")).is_err());
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_removed_skill_from_backup() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "r");
    let r = remove_skill(&env.state, &env.home, &id("r"));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    assert!(fs::symlink_metadata(env.claude("r")).is_err());
    let rep = restore(&env);
    assert_all_restored(&rep);
    // The content as it was when it was removed, edits included.
    assert_eq!(snapshot(&env.claude("r")), edited);
    assert!(fs::symlink_metadata(env.agents("r")).is_err());
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_only_acts_on_rows_not_stray_journal_entries() {
    let env = Env::new();
    managed_and_edited(&env, "s");
    // A remove aborted as `Changed` leaves a backup and journal entry and
    // no `removed` row.
    let hooks = OpHooks {
        after_backup: |p| fs::write(p.join("late.md"), "late").unwrap(),
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("s"), &hooks, remove::remove);
    assert_eq!(r.result, LocalOutcome::Changed, "{}", r.message);
    let current = plain(&env.agents("s"));
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 1, "{:?}", rep.results);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("s")), current);
    assert!(fs::read_dir(env.home.join("Scenery-restored")).is_err());
    assert_clean(&env);
}

#[test]
fn restore_turns_plugins_back_on() {
    let env = Env::new();
    let claude = env.home.join(".claude");
    fs::create_dir_all(claude.join("plugins")).unwrap();
    fs::write(
        claude.join("plugins/installed_plugins.json"),
        r#"{"version":2,"plugins":{"demo@acme":[{"scope":"user"}]}}"#,
    )
    .unwrap();
    let original = "{\n  \"enabledPlugins\": {\n    \"demo@acme\": true\n  }\n}\n";
    fs::write(claude.join("settings.json"), original).unwrap();
    let r = set_plugin_enabled(&env.state, &env.home, "plugin:claude-code:demo@acme", false);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 1, "{:?}", rep.results);
    assert_all_restored(&rep);
    assert_eq!(
        fs::read_to_string(claude.join("settings.json")).unwrap(),
        original
    );
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_never_overwrites_a_recreated_original() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "n");
    // The user made a new `n` in Claude Code's folder in place of the link.
    fs::remove_file(env.claude("n")).unwrap();
    skill(&env.claude("n"), "a brand new n");
    let theirs = snapshot(&env.claude("n"));
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("n")), theirs);
    assert_eq!(rep.set_aside, vec!["~/Scenery-restored/n".to_string()]);
    assert_eq!(snapshot(&env.home.join("Scenery-restored/n")), edited);
    assert!(rep.results[0].message.contains("~/Scenery-restored/n"));
    assert!(fs::symlink_metadata(env.agents("n")).is_err());
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_puts_back_the_users_own_sidecar() {
    let env = Env::new();
    let expected = own_sidecar_managed_and_edited(&env, "q");
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("q")), expected);
    assert_eq!(
        fs::read(env.claude("q").join(SIDECAR)).unwrap(),
        b"q's own sidecar"
    );
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn a_removed_or_set_aside_skill_gets_the_users_own_sidecar_back() {
    // Removed, then restored from the removal backup.
    let env = Env::new();
    let expected = own_sidecar_managed_and_edited(&env, "q");
    remove_skill(&env.state, &env.home, &id("q"));
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("q")), expected);
    assert_clean(&env);
    drop(env);

    // The original path is taken: the kept copy stands in for it.
    let env = Env::new();
    let expected = own_sidecar_managed_and_edited(&env, "q");
    fs::remove_file(env.claude("q")).unwrap();
    skill(&env.claude("q"), "someone else's q");
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.home.join("Scenery-restored/q")), expected);
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_leaves_unrelated_marker_dirs_alone() {
    let env = Env::new();
    // A skill that ships its own sidecar, never managed.
    skill(&env.agents("u"), "unmanaged");
    fs::write(
        env.agents("u").join(SIDECAR),
        r#"{"origin":"local_managed"}"#,
    )
    .unwrap();
    skill(&env.claude("v"), "unmanaged too");
    fs::write(env.claude("v").join(SIDECAR), "theirs").unwrap();
    let before = snapshot(&env.home);
    let rep = restore(&env);
    assert!(rep.results.is_empty(), "{:?}", rep.results);
    assert_eq!(snapshot(&env.home), before);
}

#[cfg(unix)]
#[test]
fn restore_falls_back_to_the_backup_when_the_current_copy_is_gone() {
    let env = Env::new();
    skill(&env.claude("g"), "original g");
    let original = snapshot(&env.claude("g"));
    manage(&env, "g", &[env.claude("g")]);
    // The shared copy vanished (deleted by hand).
    remove_tree(&env.agents("g")).unwrap();
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("g")), original);
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn an_unusable_row_is_failed_and_left_alone() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "x");
    let mut item = local_state::get(&env.conn(), &id("x")).unwrap().unwrap();
    item.original_paths = vec![env.home.join("code/x").to_string_lossy().to_string()];
    local_state::upsert(&env.conn(), &item).unwrap();
    let before = snapshot(&env.home);
    let rep = restore(&env);
    let r = only(rep.results);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(!r.message.contains(env.home.to_str().unwrap()));
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(plain(&env.agents("x")), edited);
    assert_eq!(rows(&env).len(), 1);
}

#[test]
fn a_stray_turned_off_copy_without_a_row_fails_the_restore() {
    let env = Env::new();
    let stray = env.root().join("disabled/z");
    skill(&stray, "only copy");
    let rep = restore(&env);
    let r = only(rep.results);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_eq!(r.id, id("z"));
    assert_eq!(fs::read(stray.join("SKILL.md")).unwrap(), b"only copy");
}

#[cfg(unix)]
#[test]
fn restore_first_finishes_an_interrupted_turn_off() {
    let env = Env::new();
    let edited = managed_and_edited(&env, "t");
    let hooks = OpHooks {
        crash: |st| st == OpStage::AfterMove,
        ..OpHooks::real()
    };
    let r = run_command(&env.state, &env.home, &id("t"), &hooks, toggle::disable);
    assert_eq!(r.message, "simulated crash");
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(snapshot(&env.claude("t")), edited);
    assert_clean(&env);
}

#[cfg(unix)]
#[test]
fn restore_refuses_while_another_command_holds_the_lock() {
    let env = Env::new();
    managed_and_edited(&env, "l");
    let held = try_lock_skill_removal(env.state.db_path.as_std_path())
        .unwrap()
        .unwrap();
    let before = snapshot(&env.home);
    let rep = restore(&env);
    assert_eq!(only(rep.results).result, LocalOutcome::Failed);
    assert_eq!(snapshot(&env.home), before);
    drop(held);
}

// ── Stop points ─────────────────────────────────────────────────────────────

static CALLS: AtomicUsize = AtomicUsize::new(0);
static STOP_AT: AtomicUsize = AtomicUsize::new(usize::MAX);

fn crash_hooks() -> RestoreHooks {
    RestoreHooks {
        crash: |_| CALLS.fetch_add(1, Ordering::SeqCst) == STOP_AT.load(Ordering::SeqCst),
        ..RestoreHooks::real()
    }
}

#[cfg(unix)]
/// Five skills in every shape restore handles. Returns what each original
/// path must hold afterwards, and the trees that must be kept exactly once
/// under `~/Scenery-restored`.
fn scenario(env: &Env) -> (Vec<(PathBuf, Tree)>, Vec<Tree>) {
    // `a` ships its own sidecar, which manage replaces with Scenery's.
    let a = own_sidecar_managed_and_edited(env, "a");

    // Collapsed from two folders; the second one recreated by the user.
    skill(&env.claude("b"), "bee");
    skill(&pi(env, "b"), "bee");
    manage(env, "b", &[env.claude("b"), pi(env, "b")]);
    fs::write(env.agents("b").join("notes.md"), "edited b").unwrap();
    let b = plain(&env.agents("b"));
    skill(&pi(env, "b"), "the user's new b");
    let theirs_b = snapshot(&pi(env, "b"));

    let c = managed_and_edited(env, "c");
    disable_skill(&env.state, &env.home, &id("c"));

    let d = managed_and_edited(env, "d");
    remove_skill(&env.state, &env.home, &id("d"));

    skill(&env.agents("e"), "e");
    skill(&env.claude("e"), "e");
    for p in [env.agents("e"), env.claude("e")] {
        fs::write(p.join(SIDECAR), "e's own").unwrap();
    }
    let e = snapshot(&env.agents("e"));
    manage(env, "e", &[env.agents("e"), env.claude("e")]);

    let expect = vec![
        (env.claude("a"), a),
        (env.claude("b"), b.clone()),
        (pi(env, "b"), theirs_b),
        (env.claude("c"), c),
        (env.claude("d"), d),
        (env.agents("e"), e.clone()),
        (env.claude("e"), e),
    ];
    (expect, vec![b])
}

#[cfg(unix)]
#[test]
fn a_restore_stopped_at_any_step_finishes_on_the_next_run_with_nothing_lost() {
    let mut stop = 0;
    loop {
        let env = Env::new();
        let (expect, kept) = scenario(&env);
        CALLS.store(0, Ordering::SeqCst);
        STOP_AT.store(stop, Ordering::SeqCst);
        let first = restore_all_with(&env.state, &env.home, &crash_hooks());
        STOP_AT.store(usize::MAX, Ordering::SeqCst);
        let crashed = first.results.iter().any(|r| r.message == "simulated crash");

        let rep = restore(&env);
        assert_all_restored(&rep);
        for (path, tree) in &expect {
            assert!(is_real_dir(path), "stop {stop}: {}", path.display());
            assert_eq!(&snapshot(path), tree, "stop {stop}: {}", path.display());
        }
        for slug in ["a", "b", "c", "d"] {
            assert!(
                fs::symlink_metadata(env.agents(slug)).is_err(),
                "stop {stop}"
            );
        }
        for tree in &kept {
            assert_eq!(kept_copies(&env, tree), 1, "stop {stop}");
        }
        let n = fs::read_dir(env.home.join("Scenery-restored"))
            .unwrap()
            .count();
        assert_eq!(n, kept.len(), "stop {stop}");
        assert_clean(&env);
        if !crashed {
            assert!(stop > 5, "the scenario has more than five stop points");
            break;
        }
        stop += 1;
    }
}

#[cfg(unix)]
#[test]
fn a_cross_device_restore_copies_and_verifies() {
    let env = Env::new();
    let (expect, kept) = scenario(&env);
    let hooks = RestoreHooks {
        base: Hooks {
            rename: |_, _| Err(io::Error::from_raw_os_error(18)),
            ..Hooks::real()
        },
        ..RestoreHooks::real()
    };
    let rep = restore_all_with(&env.state, &env.home, &hooks);
    assert_all_restored(&rep);
    for (path, tree) in &expect {
        assert_eq!(&snapshot(path), tree, "{}", path.display());
    }
    for tree in &kept {
        assert_eq!(kept_copies(&env, tree), 1);
    }
    assert_clean(&env);
}

// ── Final review C1: a removed skill survives managing its name again ─────────

static C1_CRASH_AT: std::sync::Mutex<Option<Stage>> = std::sync::Mutex::new(None);

fn c1_hooks() -> Hooks {
    Hooks {
        crash: |st| *C1_CRASH_AT.lock().unwrap() == Some(st),
        ..Hooks::real()
    }
}

#[cfg(unix)]
/// `x` from `~/.claude/skills` managed, edited and removed; then a new `x`
/// in `~/.agents/skills`. Returns (old content, new content).
fn removed_then_new(env: &Env) -> (Tree, Tree) {
    let old = managed_and_edited(env, "x");
    let r = remove_skill(&env.state, &env.home, &id("x"));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    skill(&env.agents("x"), "the new x");
    (old, plain(&env.agents("x")))
}

#[cfg(unix)]
/// Folders under HOME (outside the data dir) holding exactly `tree`.
fn copies(env: &Env, tree: &Tree) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for c in [env.claude("x"), env.agents("x")] {
        if is_real_dir(&c) && &plain(&c) == tree {
            out.push(c);
        }
    }
    if let Ok(rd) = fs::read_dir(env.home.join("Scenery-restored")) {
        for e in rd.flatten() {
            if &plain(&e.path()) == tree {
                out.push(e.path());
            }
        }
    }
    out
}

#[cfg(unix)]
#[test]
fn managing_a_removed_name_keeps_the_removed_skill_restorable() {
    let env = Env::new();
    let (old, new) = removed_then_new(&env);
    manage(&env, "x", &[env.agents("x")]);
    let stashed: Vec<_> = rows(&env).into_iter().filter(|r| r.id != id("x")).collect();
    assert_eq!(stashed.len(), 1, "{stashed:?}");
    let rep = restore(&env);
    assert_all_restored(&rep);
    assert_eq!(copies(&env, &old), vec![env.claude("x")]);
    assert_eq!(copies(&env, &new), vec![env.agents("x")]);
    assert_clean(&env);
}

#[cfg(unix)]
/// A crash at any point between stashing the removed record and the end of
/// the manage, then restore: nothing is lost.
#[test]
fn a_crash_after_stashing_the_removed_record_loses_nothing() {
    for stage in [
        Stage::AfterStash,
        Stage::AfterBackups,
        Stage::AfterPendingRow,
        Stage::AfterSwap,
        Stage::AfterCommit,
        Stage::AfterMarkerRow,
        Stage::AfterLink,
        Stage::AfterManaged,
    ] {
        let env = Env::new();
        let (old, new) = removed_then_new(&env);
        *C1_CRASH_AT.lock().unwrap() = Some(stage);
        let r = manage::manage_skill_with(
            &env.state,
            &env.home,
            "x",
            &[env.src("skill:shared:x", &env.agents("x"))],
            None,
            &c1_hooks(),
        );
        *C1_CRASH_AT.lock().unwrap() = None;
        assert_eq!(only(r).result, LocalOutcome::Failed, "{stage:?}");
        let rep = restore(&env);
        assert_all_restored(&rep);
        assert_eq!(copies(&env, &old).len(), 1, "{stage:?}: old lost");
        assert_eq!(copies(&env, &new), vec![env.agents("x")], "{stage:?}");
        assert_clean(&env);
    }
}

// ── market installs ─────────────────────────────────────────────────────────

use super::market_install_tests::{install as market_install, item_id, update_to};

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_deletes_unedited_market_skill() {
    let env = Env::new();
    let (r, _, _) = market_install(&env, "x", "v1");
    assert_eq!(
        r.result,
        crate::market::MarketOutcome::Installed,
        "{}",
        r.message
    );
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 1, "{rep:?}");
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert!(rep.results[0].message.contains("o/r"), "{rep:?}");
    assert!(!env.agents("x").exists());
    assert!(fs::symlink_metadata(env.claude("x")).is_err());
    assert!(!env.home.join("Scenery-restored").exists());
    assert!(rep.set_aside.is_empty());
    assert!(rows(&env).is_empty());
    assert_eq!(local_markers(&env), 0);
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_sets_aside_edited_market_skill() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    fs::write(env.agents("x").join("mine.md"), "my edit").unwrap();
    let rep = restore(&env);
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert!(
        rep.results[0].message.contains("Scenery-restored"),
        "{rep:?}"
    );
    assert_eq!(
        fs::read_to_string(env.home.join("Scenery-restored/x/mine.md")).unwrap(),
        "my edit"
    );
    assert_eq!(rep.set_aside.len(), 1, "{rep:?}");
    assert!(!env.agents("x").exists());
    assert!(rows(&env).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn restore_handles_a_turned_off_market_skill() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    assert_eq!(
        only(vec![disable_skill(&env.state, &env.home, &id("x"))]).result,
        LocalOutcome::Disabled
    );
    let rep = restore(&env);
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert!(!env.root().join("disabled/x").exists());
    assert!(!env.home.join("Scenery-restored").exists());
    assert!(rows(&env).is_empty());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_drops_removed_market_rows_and_their_backups() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    update_to(&env, "b", "x", "v2");
    uninstall_market_skill(&env.state, &env.home, &item_id("x"));
    // Install it again: the removed record moves to a stash row.
    market_install(&env, "x", "v1");
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 2, "{rep:?}");
    for r in &rep.results {
        assert_eq!(r.result, LocalOutcome::Removed, "{r:?}");
    }
    assert!(rows(&env).is_empty());
    assert!(!env.home.join("Scenery-restored").exists());
    assert!(!env.agents("x").exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn restore_mixes_market_and_managed_skills() {
    let env = Env::new();
    skill(&env.claude("own"), "mine");
    manage(&env, "own", &[env.claude("own")]);
    market_install(&env, "x", "v1");
    let rep = restore(&env);
    assert_eq!(rep.results.len(), 2, "{rep:?}");
    let by = |id_: &str| rep.results.iter().find(|r| r.id == id_).unwrap();
    assert_eq!(by(&id("own")).result, LocalOutcome::Restored);
    assert_eq!(by(&id("x")).result, LocalOutcome::Removed);
    assert!(is_real_dir(&env.claude("own")));
    assert!(!env.agents("x").exists());
    assert!(rows(&env).is_empty());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_after_an_update_crash_leaves_no_edited_copy() {
    // The update died after its commit: the row still names the old version,
    // the tree is the new one. That is not the user's edit.
    let env = Env::new();
    market_install(&env, "x", "v1");
    super::market_install_tests::crashing_update_for_restore(&env);
    let rep = restore(&env);
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert!(!env.home.join("Scenery-restored").exists(), "{rep:?}");
    assert!(rep.set_aside.is_empty());
}

// A market skill's files that the dropping survey leaves out are still the
// user's: they are never deleted by restore.

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_keeps_a_hidden_file_the_user_added_to_a_market_skill() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    fs::write(env.agents("x").join(".env"), "TOKEN=1").unwrap();
    let rep = restore(&env);
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert_eq!(rep.set_aside.len(), 1, "{rep:?}");
    assert_eq!(
        fs::read_to_string(env.home.join("Scenery-restored/x/.env")).unwrap(),
        "TOKEN=1"
    );
    assert!(!env.agents("x").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_keeps_a_hidden_folder_the_user_added_to_a_market_skill() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    fs::create_dir_all(env.agents("x").join(".notes")).unwrap();
    fs::write(env.agents("x").join(".notes/todo.md"), "buy milk").unwrap();
    let rep = restore(&env);
    assert_eq!(rep.set_aside.len(), 1, "{rep:?}");
    assert_eq!(
        fs::read_to_string(env.home.join("Scenery-restored/x/.notes/todo.md")).unwrap(),
        "buy milk"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn restore_keeps_the_edits_an_update_promised_to_keep() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    fs::write(env.agents("x").join("mine.md"), "my edit").unwrap();
    let r = update_to(&env, "b", "x", "v2");
    assert_eq!(
        r.result,
        crate::market::MarketOutcome::Updated,
        "{}",
        r.message
    );
    let backups: Vec<String> = super::backups_named_by(&rows(&env)[0]).unwrap();
    assert_eq!(backups.len(), 1);
    let rep = restore(&env);
    assert_eq!(rep.results[0].result, LocalOutcome::Removed, "{rep:?}");
    assert_eq!(
        fs::read_to_string(env.home.join("Scenery-restored/x-edits/mine.md")).unwrap(),
        "my edit"
    );
    assert!(
        rep.set_aside.iter().any(|s| s.contains("x-edits")),
        "{rep:?}"
    );
    assert!(!Path::new(&backups[0]).exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn restore_keeps_the_edits_an_uninstall_promised_to_keep() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    fs::write(env.agents("x").join("mine.md"), "my edit").unwrap();
    uninstall_market_skill(&env.state, &env.home, &item_id("x"));
    let rep = restore(&env);
    assert_eq!(
        fs::read_to_string(env.home.join("Scenery-restored/x-edits/mine.md")).unwrap(),
        "my edit",
        "{rep:?}"
    );
    assert!(rows(&env).is_empty());
}

#[test]
fn restore_purges_backups_that_hold_nothing_of_the_users() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    update_to(&env, "b", "x", "v2");
    uninstall_market_skill(&env.state, &env.home, &item_id("x"));
    let rep = restore(&env);
    assert!(!env.home.join("Scenery-restored").exists(), "{rep:?}");
    assert!(rep.set_aside.is_empty(), "{rep:?}");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn restore_removes_the_skill_folders_an_install_created() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    assert!(env.home.join(".agents/skills").is_dir());
    restore(&env);
    assert!(!env.home.join(".agents/skills").exists());
    assert!(!env.home.join(".claude/skills").exists());
}

#[test]
fn restore_leaves_a_skills_folder_that_still_holds_something() {
    let env = Env::new();
    market_install(&env, "x", "v1");
    skill(&env.agents("other"), "mine");
    restore(&env);
    assert!(env.agents("other").is_dir());
}

// ── Marketplace plugins ──────────────────────────────────────────────────────

mod plugins {
    use super::super::market_install_tests as skills;
    use super::super::market_plugin::{install_with, PluginHooks};
    use super::*;
    use crate::market::adapters::claude::{StepHook, KEEP_MARK};
    use crate::market::adapters::proof_fixture as fx;
    use crate::market::plugin::plugin_hash;
    use crate::market::{MarketOutcome, MarketResult};

    pub(super) const MARKET: &str = fx::MARKETPLACE;
    const M: &str = MARKET;
    const OTHER_M: &str = "scn-someone-else-repo";

    fn put(p: &Path, body: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    pub(super) struct World {
        pub(super) env: Env,
        snap: PathBuf,
        other: PathBuf,
    }

    impl World {
        /// A home with the named client folders, the proof repo, and a second
        /// repo (`someone/else-repo`, plugin `other-plug`).
        fn new(clients: &[&str]) -> Self {
            let env = Env::new();
            for c in clients {
                fs::create_dir_all(env.home.join(c)).unwrap();
            }
            let base = env.root().parent().unwrap().to_path_buf();
            let snap = base.join("psnap");
            fs::create_dir_all(&snap).unwrap();
            fx::write(&snap);
            let other = base.join("osnap");
            put(
                &other.join(".claude-plugin/marketplace.json"),
                r#"{"name":"else-repo","owner":{"name":"Else"},"plugins":[{"name":"other-plug","source":"./plugins/other-plug","description":"Another plugin"}]}"#,
            );
            put(
                &other.join("plugins/other-plug/.claude-plugin/plugin.json"),
                r#"{"name":"other-plug","version":"2.0.0"}"#,
            );
            put(
                &other.join("plugins/other-plug/skills/other-skill/SKILL.md"),
                "---\nname: other-skill\ndescription: d\n---\n\nSay other.\n",
            );
            put(
                &other.join("plugins/other-plug/commands/other-cmd.md"),
                "---\ndescription: c\n---\n\nSay other.\n",
            );
            Self { env, snap, other }
        }

        fn install_from(&self, snap: &Path, owner: &str, repo: &str, name: &str) -> MarketResult {
            let d = fx::describe_plugin_in(snap, owner, repo, name);
            let h = plugin_hash(snap, &d).unwrap();
            let r = install_with(
                &self.env.state,
                &self.env.home,
                &PluginRequest {
                    desc: &d,
                    snapshot: snap,
                    expected_hash: &h,
                    accept_findings: false,
                },
                &PluginHooks::real(),
            );
            assert_eq!(r.result, MarketOutcome::Installed, "{}", r.message);
            r
        }

        pub(super) fn install(&self, name: &str) -> MarketResult {
            self.install_from(&self.snap, fx::OWNER, fx::REPO, name)
        }

        fn install_other(&self) -> MarketResult {
            self.install_from(&self.other, "someone", "else-repo", "other-plug")
        }

        fn claude(&self, rel: &str) -> PathBuf {
            self.env.home.join(".claude").join(rel)
        }

        fn restore(&self) -> RestoreReport {
            restore_all(&self.env.state, &self.env.home)
        }

        fn result<'a>(&self, rep: &'a RestoreReport, id: &str) -> &'a LocalResult {
            rep.results
                .iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("no result for {id}: {:?}", rep.results))
        }
    }

    pub(super) fn world_for_noise() -> World {
        World::new(&[".claude", ".codex"])
    }

    fn pid(name: &str, m: &str) -> String {
        format!("plugin:shared:{name}@{m}")
    }

    /// Every file under `dir`, as text, joined.
    fn texts(dir: &Path) -> String {
        fn walk(p: &Path, out: &mut String) {
            let Ok(rd) = fs::read_dir(p) else { return };
            for e in rd.flatten() {
                let q = e.path();
                if q.is_dir() {
                    walk(&q, out);
                } else if let Ok(t) = fs::read_to_string(&q) {
                    out.push_str(&t);
                }
            }
        }
        let mut out = String::new();
        walk(dir, &mut out);
        out
    }

    fn without_restored(mut t: Tree) -> Tree {
        t.retain(|k, _| k != "Scenery-restored" && !k.starts_with("Scenery-restored/"));
        t
    }

    fn user_claude_home(w: &World) {
        put(
            &w.claude("settings.json"),
            "{\n    \"theme\" : \"dark\" ,\n  \"enabledPlugins\": {\"theirs@their-market\": true}\n}\n",
        );
        put(
            &w.claude("plugins/known_marketplaces.json"),
            "{ \"their-market\" : {\"source\":{\"source\":\"github\",\"repo\":\"a/b\"}} }\n",
        );
        put(
            &w.claude("plugins/installed_plugins.json"),
            &format!(
                "{{\n \"version\" : 2,\n \"plugins\" : {{ \"theirs@their-market\": [{{\"scope\":\"user\",\"installPath\":\"{}\"}}] }}\n}}\n",
                w.claude("plugins/cache/their-market/theirs/1.0.0").display()
            ),
        );
        put(
            &w.claude("plugins/cache/their-market/theirs/1.0.0/.claude-plugin/plugin.json"),
            r#"{"name":"theirs","version":"1.0.0"}"#,
        );
        put(
            &w.env.home.join(".agents/skills/my-own/SKILL.md"),
            "---\nname: my-own\ndescription: mine\n---\n\nMine.\n",
        );
        put(&w.env.home.join(".codex/config.toml"), "model = \"x\"\n");
    }

    #[cfg(unix)]
    #[test]
    fn restore_removes_market_plugin_from_every_client() {
        let w = World::new(&[".codex"]);
        put(&w.claude("settings.json"), "{\n  \"theme\": \"dark\"\n}\n");
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        assert_ne!(snapshot(&w.env.home), before);
        let rep = w.restore();
        for r in &rep.results {
            assert_ne!(r.result, LocalOutcome::Failed, "{r:?}");
        }
        let r = w.result(&rep, &pid("scn-proof", M));
        assert_eq!(r.result, LocalOutcome::Removed, "{r:?}");
        assert_eq!(
            r.message,
            "Installed from scenery-proof/proof-repo; removed from every client."
        );
        assert_eq!(
            w.result(&rep, "skill:shared:proof-skill").result,
            LocalOutcome::Removed
        );
        assert_eq!(snapshot(&w.env.home), before);
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
    }

    fn codex_agent(w: &World) -> PathBuf {
        w.env.home.join(".codex/agents/proof-agent.toml")
    }

    #[cfg(unix)]
    #[test]
    fn restore_removes_codex_parts_and_sets_aside_edits() {
        let w = World::new(&[".claude", ".codex"]);
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        assert!(codex_agent(&w).is_file());
        let mut text = fs::read_to_string(codex_agent(&w)).unwrap();
        text.push_str("# my note\n");
        fs::write(codex_agent(&w), &text).unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(
            w.result(&rep, &pid("scn-proof", M)).result,
            LocalOutcome::Removed
        );
        assert!(!codex_agent(&w).exists());
        assert!(!w.env.home.join(".codex/agents").exists());
        assert!(!w.env.agents("scn-proof-proof-cmd").exists());
        // The edited agent is kept whole, and listed.
        assert!(
            texts(&w.env.home.join("Scenery-restored")).contains(&text),
            "{:?}",
            rep.set_aside
        );
        assert!(!rep.set_aside.is_empty());
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        assert!(!w.env.root().join("market/plugins").exists());
        assert_eq!(
            without_restored(snapshot(&w.env.home)),
            without_restored(before)
        );
    }

    #[cfg(unix)]
    #[test]
    fn restore_of_disabled_plugin_removes_parked_parts() {
        let w = World::new(&[".claude", ".codex"]);
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        let id = pid("scn-proof", M);
        let off = set_market_plugin_enabled(&w.env.state, &w.env.home, &id, false);
        assert_eq!(off.result, LocalOutcome::Off, "{}", off.message);
        assert!(!codex_agent(&w).exists());
        // The user edits the parked copy while the plugin is off.
        let installs = super::market_plugin::market_plugin_installs(&w.env.conn());
        let agent_copy = installs[0]
            .record
            .clients
            .iter()
            .flat_map(|c| c.parked.iter())
            .map(|p| PathBuf::from(&p.at))
            .find(|p| p.extension().is_some_and(|x| x == "toml"))
            .unwrap();
        let mut text = fs::read_to_string(&agent_copy).unwrap();
        text.push_str("# edited while off\n");
        fs::write(&agent_copy, &text).unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert!(
            texts(&w.env.home.join("Scenery-restored")).contains(&text),
            "{:?}",
            rep.set_aside
        );
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        assert!(!w.env.root().join("market/plugins").exists());
        assert_eq!(
            without_restored(snapshot(&w.env.home)),
            without_restored(before)
        );
    }

    #[cfg(unix)]
    #[test]
    fn restore_with_four_clients_leaves_the_home_as_it_was() {
        let w = World::new(&[".claude", ".codex", ".cursor", ".gemini"]);
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        for p in [
            ".codex/agents/proof-agent.toml",
            ".cursor/commands/proof-cmd.md",
            ".cursor/agents/proof-agent.md",
            ".gemini/commands/scn-proof/proof-cmd.toml",
            ".gemini/agents/proof-agent.md",
        ] {
            assert!(w.env.home.join(p).is_file(), "{p}");
        }
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(snapshot(&w.env.home), before);
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
    }

    #[cfg(unix)]
    #[test]
    fn restore_after_a_part_folder_was_deleted_by_hand() {
        let w = World::new(&[".codex"]);
        put(&w.claude("settings.json"), "{\n  \"theme\": \"dark\"\n}\n");
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        scenery_core::fs_retry::remove_dir_all(&w.env.agents("proof-skill")).unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(
            w.result(&rep, &pid("scn-proof", M)).result,
            LocalOutcome::Removed
        );
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        let mut now = snapshot(&w.env.home);
        now.retain(|k, _| !k.starts_with(".agents"));
        let mut was = before;
        was.retain(|k, _| !k.starts_with(".agents"));
        assert_eq!(now, was);
    }

    #[cfg(unix)]
    #[test]
    fn restore_creates_no_file_that_was_absent_and_deletes_files_it_created() {
        let w = World::new(&[".claude", ".codex"]);
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        w.install("scn-proof-root");
        assert!(w.claude("settings.json").is_file(), "the install made it");
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(snapshot(&w.env.home), before);
        for gone in [
            w.claude("settings.json"),
            w.claude("plugins"),
            w.env.home.join(".agents"),
            w.env.home.join("Scenery-restored"),
        ] {
            assert!(!gone.exists(), "{} was left behind", gone.display());
        }
        assert!(rows(&w.env).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn restore_sets_aside_edited_plugin_folder() {
        let w = World::new(&[".codex"]);
        put(&w.claude("settings.json"), "{\n  \"theme\": \"dark\"\n}\n");
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        let cache = w.claude(&format!(
            "plugins/cache/{M}/scn-proof/1.0.0/skills/proof-skill/SKILL.md"
        ));
        fs::write(&cache, "my edit of the cache\n").unwrap();
        fs::write(w.env.agents("proof-skill").join("SKILL.md"), "my edit\n").unwrap();
        let rep = w.restore();
        let r = w.result(&rep, &pid("scn-proof", M));
        assert_eq!(r.result, LocalOutcome::Removed, "{r:?}");
        assert_eq!(
            without_restored(snapshot(&w.env.home)),
            without_restored(before)
        );
        let kept = texts(&w.env.home.join("Scenery-restored"));
        assert!(kept.contains("my edit of the cache"), "{kept}");
        assert!(kept.contains("my edit\n"), "{kept}");
        assert!(
            rep.set_aside.len() >= 2
                && rep
                    .set_aside
                    .iter()
                    .all(|p| p.starts_with("~/Scenery-restored/")),
            "{:?}",
            rep.set_aside
        );
        for p in &rep.set_aside {
            assert!(
                !p.contains(w.env.home.to_str().unwrap()),
                "unmasked path {p}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn restore_with_settings_now_symlinked_fails_that_plugin_and_keeps_data() {
        let w = World::new(&[".codex"]);
        put(&w.claude("settings.json"), "{\n  \"theme\": \"dark\"\n}\n");
        w.install("scn-proof");
        // The user moved settings.json elsewhere and linked to it.
        let moved = w.env.home.join("elsewhere.json");
        scenery_core::fs_retry::rename(&w.claude("settings.json"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, w.claude("settings.json")).unwrap();
        let bytes = fs::read(&moved).unwrap();
        let rep = w.restore();
        let r = w.result(&rep, &pid("scn-proof", M));
        assert_eq!(r.result, LocalOutcome::Failed, "{r:?}");
        assert_eq!(fs::read(&moved).unwrap(), bytes, "written through the link");
        assert!(is_symlink(&w.claude("settings.json")));
        let ids: Vec<String> = rows(&w.env).into_iter().map(|r| r.id).collect();
        assert!(ids.contains(&pid("scn-proof", M)), "{ids:?}");
        assert!(ids.contains(&"ledger:claude-code".to_string()), "{ids:?}");
        assert!(ids.contains(&format!("marketplace:{M}")), "{ids:?}");
    }

    #[cfg(unix)]
    #[test]
    fn restore_disabled_market_plugin() {
        let w = World::new(&[".claude", ".codex"]);
        put(&w.claude("settings.json"), "{\n  \"theme\": \"dark\"\n}\n");
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        let off = set_market_plugin_enabled(&w.env.state, &w.env.home, &pid("scn-proof", M), false);
        assert_eq!(off.result, LocalOutcome::Off, "{}", off.message);
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(snapshot(&w.env.home), before);
        assert!(rows(&w.env).is_empty());
        assert!(!w.env.root().join("disabled").join("proof-skill").exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_undoes_an_interrupted_install() {
        let w = World::new(&[".claude", ".codex"]);
        let before = snapshot(&w.env.home);
        let d = fx::describe_plugin(&w.snap, "scn-proof");
        let h = plugin_hash(&w.snap, &d).unwrap();
        let mut hooks = PluginHooks::real();
        hooks.claude.after_step = Box::new(|s| {
            if s == 2 {
                StepHook::Crash
            } else {
                StepHook::Go
            }
        });
        let r = install_with(
            &w.env.state,
            &w.env.home,
            &PluginRequest {
                desc: &d,
                snapshot: &w.snap,
                expected_hash: &h,
                accept_findings: false,
            },
            &hooks,
        );
        assert_eq!(r.result, MarketOutcome::Failed);
        assert_ne!(snapshot(&w.env.home), before);
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(snapshot(&w.env.home), before);
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
    }

    // Windows: paths come out with backslash separators (Files plan).
    #[cfg(unix)]
    #[test]
    fn restore_moves_kept_scratch_folders_and_removes_the_scratch_folder() {
        let w = World::new(&[".claude"]);
        let kept = w.env.root().join("market/plugin-tmp/old-abc");
        put(&kept.join("SKILL.md"), "the user's edit\n");
        put(&kept.join(KEEP_MARK), "");
        put(
            &w.env.root().join("market/plugin-tmp/plugin-zzz/x"),
            "junk\n",
        );
        w.install("scn-proof-root");
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert!(!w.env.root().join("market/plugin-tmp").exists());
        let moved = texts(&w.env.home.join("Scenery-restored"));
        assert!(moved.contains("the user's edit"), "{moved}");
        assert!(
            rep.set_aside
                .iter()
                .any(|p| p.starts_with("~/Scenery-restored/")),
            "{:?}",
            rep.set_aside
        );
    }

    /// The home the acceptance tests start from, and the sequence of commands.
    fn busy_sequence(w: &World) {
        w.install("scn-proof");
        w.install("scn-proof-root");
        w.install_other();
        let (r, _, _) = skills::install(&w.env, "solo", "body");
        assert_eq!(r.result, MarketOutcome::Installed, "{}", r.message);
        let off =
            set_market_plugin_enabled(&w.env.state, &w.env.home, &pid("scn-proof-root", M), false);
        assert_eq!(off.result, LocalOutcome::Off, "{}", off.message);
        // Update scn-proof to new content.
        put(
            &w.snap.join("plugins/scn-proof/skills/proof-skill/SKILL.md"),
            "---\nname: proof-skill\ndescription: A proof skill.\n---\n\nSay proof two.\n",
        );
        let d = fx::describe_plugin(&w.snap, "scn-proof");
        let h = plugin_hash(&w.snap, &d).unwrap();
        let r = update_market_plugin(
            &w.env.state,
            &w.env.home,
            &PluginRequest {
                desc: &d,
                snapshot: &w.snap,
                expected_hash: &h,
                accept_findings: false,
            },
        );
        assert_eq!(r.result, MarketOutcome::Updated, "{}", r.message);
    }

    /// The four config files, with the user's own entries in them.
    fn config_files(w: &World) -> Vec<(PathBuf, &'static str)> {
        vec![
            (
                w.env.home.join(".codex/config.toml"),
                "model = \"gpt\"\n\n[mcp_servers.mine]\ncommand = \"x\"\n",
            ),
            (
                w.env.home.join(".codex/hooks.json"),
                "{\n  \"hooks\": {\"Stop\": []}\n}\n",
            ),
            (
                w.env.home.join(".cursor/mcp.json"),
                "{\n  \"mcpServers\": {\n    \"mine\": {\"command\": \"x\"}\n  }\n}\n",
            ),
            (
                w.env.home.join(".gemini/settings.json"),
                "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\"mine\": {\"command\": \"x\"}}\n}\n",
            ),
        ]
    }

    #[cfg(unix)]
    #[test]
    fn restore_reverses_every_config_edit_and_sets_aside_edited() {
        let w = World::new(&[".claude", ".codex", ".cursor", ".gemini"]);
        for (p, body) in config_files(&w) {
            put(&p, body);
        }
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        let cursor = w.env.home.join(".cursor/mcp.json");
        assert!(fs::read_to_string(&cursor).unwrap().contains("scn-proof"));
        // The user edits the entry Scenery wrote in Cursor.
        let edited = fs::read_to_string(&cursor)
            .unwrap()
            .replace("\"node\"", "\"bun\"");
        fs::write(&cursor, edited).unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        // Every config file is as the user had it; their version of the edited
        // entry is kept, named, and `~`-masked.
        assert_eq!(
            without_restored(snapshot(&w.env.home)),
            without_restored(before)
        );
        let kept = texts(&w.env.home.join("Scenery-restored"));
        assert!(kept.contains("bun"), "{kept}");
        assert!(!rep.set_aside.is_empty(), "{:?}", rep.set_aside);
        let report = serde_json::to_string(&rep).unwrap();
        assert!(!report.contains(w.env.home.to_str().unwrap()), "{report}");
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
    }

    #[cfg(unix)]
    /// Two parts clients whose config cannot all be taken out: the record
    /// keeps, for each, only what is still in its files.
    #[test]
    fn restore_failing_in_two_clients_keeps_each_ones_remaining_edits_only() {
        let w = World::new(&[".claude", ".codex", ".cursor"]);
        // Cursor takes hooks only from a Cursor hook file the plugin ships.
        put(
            &w.snap.join("plugins/scn-proof/.cursor-plugin/plugin.json"),
            r#"{"name":"scn-proof","hooks":{"hooks":{"sessionStart":[{"command":"echo hi"}]}}}"#,
        );
        w.install("scn-proof");
        let edits = |w: &World, c: crate::market::adapters::ClientId| {
            super::super::market_plugin::market_plugin_installs(&w.env.conn())[0]
                .record
                .clients
                .iter()
                .find(|x| x.client == c)
                .unwrap()
                .edits
                .len()
        };
        use crate::market::adapters::ClientId;
        assert_eq!(edits(&w, ClientId::Cursor), 2, "a hook and a server");
        assert_eq!(edits(&w, ClientId::Codex), 3);
        // Cursor: mcp.json becomes a link (its server cannot be taken out);
        // Codex: config.toml is rewritten so the table cannot be cut safely.
        let mcp = w.env.home.join(".cursor/mcp.json");
        let copy = w.env.home.join(".cursor/real-mcp.json");
        scenery_core::fs_retry::rename(&mcp, &copy).unwrap();
        std::os::unix::fs::symlink(&copy, &mcp).unwrap();
        fs::write(
            w.env.home.join(".codex/config.toml"),
            "[mcp_servers.scn-proof-proof-mcp.env]\nK = \"v\"\n\n[mcp_servers.scn-proof-proof-mcp]\ncommand = \"node\"\n",
        )
        .unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().any(|r| r.result == LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(edits(&w, ClientId::Cursor), 1, "only the server is left");
        assert_eq!(edits(&w, ClientId::Codex), 1, "only the table is left");
    }

    #[test]
    fn restore_of_disabled_plugin_drops_off_edits_without_touching_files() {
        let w = World::new(&[".claude", ".codex", ".cursor", ".gemini"]);
        for (p, body) in config_files(&w) {
            put(&p, body);
        }
        w.install("scn-proof");
        let off = set_market_plugin_enabled(&w.env.state, &w.env.home, &pid("scn-proof", M), false);
        assert_eq!(off.result, LocalOutcome::Off, "{}", off.message);
        // While the plugin is off the user changes the files themselves, and
        // even takes the name Scenery's entry had.
        let mut now: Vec<(PathBuf, String)> = Vec::new();
        for (p, body) in config_files(&w) {
            let mut text = body.to_string();
            if p.ends_with("config.toml") {
                text.push_str("\n[mcp_servers.scn-proof-proof-mcp]\ncommand = \"mine\"\n");
            }
            fs::write(&p, &text).unwrap();
            now.push((p, text));
        }
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        for (p, text) in now {
            assert_eq!(fs::read_to_string(&p).unwrap(), text, "{}", p.display());
        }
        assert!(!w.env.home.join("Scenery-restored").exists());
        assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
    }

    #[cfg(unix)]
    #[test]
    fn acceptance_restore_returns_a_busy_home_byte_for_byte() {
        let w = World::new(&[]);
        user_claude_home(&w);
        let before = snapshot(&w.env.home);
        busy_sequence(&w);
        assert_ne!(snapshot(&w.env.home), before);
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(snapshot(&w.env.home), before);
        assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
        assert!(rows(&w.env).is_empty(), "{:?}", rows(&w.env));
        assert!(!w.env.root().join("market/plugin-tmp").exists());
        assert!(!w
            .env
            .root()
            .join("disabled")
            .join("proof-skill-root")
            .exists());
        let _ = OTHER_M;
    }

    #[cfg(unix)]
    #[test]
    fn acceptance_restore_sets_edited_copies_aside_and_names_them() {
        let w = World::new(&[]);
        user_claude_home(&w);
        let before = snapshot(&w.env.home);
        busy_sequence(&w);
        fs::write(
            w.env.agents("proof-skill").join("SKILL.md"),
            "edited skill\n",
        )
        .unwrap();
        let cache = w.claude(&format!(
            "plugins/cache/{M}/scn-proof/1.0.0/skills/proof-skill/SKILL.md"
        ));
        fs::write(&cache, "edited cache file\n").unwrap();
        let rep = w.restore();
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert_eq!(
            without_restored(snapshot(&w.env.home)),
            without_restored(before)
        );
        let kept = texts(&w.env.home.join("Scenery-restored"));
        for needle in ["edited skill", "edited cache file"] {
            assert!(kept.contains(needle), "{needle}: {kept}");
        }
        assert!(rep.set_aside.len() >= 2, "{:?}", rep.set_aside);
        let report = serde_json::to_string(&rep).unwrap();
        assert!(!report.contains(w.env.home.to_str().unwrap()), "{report}");
        assert!(rows(&w.env).is_empty());
    }
}

mod finder_noise {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn restore_after_a_finder_visit_ends_byte_identical_with_nothing_set_aside() {
        let w = super::plugins::world_for_noise();
        let before = snapshot(&w.env.home);
        w.install("scn-proof");
        for d in [
            format!(
                ".claude/plugins/cache/{}/scn-proof/1.0.0",
                super::plugins::MARKET
            ),
            format!(
                ".claude/plugins/marketplaces/{}/plugins/scn-proof",
                super::plugins::MARKET
            ),
            ".agents/skills/proof-skill".to_string(),
        ] {
            fs::write(w.env.home.join(d).join(".DS_Store"), "finder").unwrap();
        }
        let rep = restore_all(&w.env.state, &w.env.home);
        assert!(
            rep.results.iter().all(|r| r.result != LocalOutcome::Failed),
            "{:?}",
            rep.results
        );
        assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
        assert_eq!(snapshot(&w.env.home), before);
    }
}
