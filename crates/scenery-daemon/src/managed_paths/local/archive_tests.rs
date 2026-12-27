//! Tests for the Archive and Add back. Every test runs in a temporary HOME
//! and data dir (the `Env` of `tests.rs`); nothing touches the real home.
#![allow(clippy::unwrap_used)]

#[cfg(unix)]
use super::super::tests::snapshot;
use super::super::tests::{only, skill, Env};
use super::super::*;
use super::{archive_items, restore_one, ArchiveItem};

fn id(slug: &str) -> String {
    format!("skill:shared:{slug}")
}

fn manage(env: &Env, slug: &str, path: &Path) {
    let r = only(manage_skill(
        &env.state,
        &env.home,
        slug,
        &[env.src(&format!("skill:claude-code:{slug}"), path)],
        None,
    ));
    assert_eq!(r.result, LocalOutcome::Managed, "{}", r.message);
}

fn remove(env: &Env, slug: &str) {
    let r = remove_skill(&env.state, &env.home, &id(slug));
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
}

fn archive(env: &Env) -> Vec<ArchiveItem> {
    archive_items(&env.conn(), &env.root(), &env.home).unwrap()
}

#[cfg(unix)]
/// A Claude-only skill, managed, edited in its shared copy, then removed.
/// Returns the edited tree (without Scenery's sidecar).
fn removed_skill(env: &Env, slug: &str) -> std::collections::BTreeMap<String, String> {
    skill(&env.claude(slug), &format!("body of {slug}"));
    manage(env, slug, &env.claude(slug));
    fs::write(env.agents(slug).join("edit.md"), "my edit").unwrap();
    let mut tree = snapshot(&env.agents(slug));
    tree.remove(SIDECAR);
    remove(env, slug);
    tree
}

#[cfg(unix)]
fn plain(p: &Path) -> std::collections::BTreeMap<String, String> {
    let mut t = snapshot(p);
    t.remove(SIDECAR);
    t
}

fn rows(env: &Env) -> Vec<local_state::LocalItem> {
    local_state::list(&env.conn()).unwrap()
}

#[cfg(unix)]
#[test]
fn a_removed_skill_is_listed_with_its_backup() {
    let env = Env::new();
    removed_skill(&env, "notes");
    let items = archive(&env);
    assert_eq!(items.len(), 1, "{items:?}");
    let it = &items[0];
    assert_eq!(it.id, "skill:shared:notes");
    assert_eq!(it.kind, "skill");
    assert_eq!(it.name, "notes");
    assert!(it.removed_at.is_some());
    // The test's data folder is outside its home, so the path is not masked.
    assert!(it.backup.ends_with("/notes"), "{}", it.backup);
}

#[test]
fn managed_skills_are_not_listed() {
    let env = Env::new();
    skill(&env.claude("notes"), "body");
    manage(&env, "notes", &env.claude("notes"));
    assert!(archive(&env).is_empty());
}

#[cfg(unix)]
#[test]
fn a_row_whose_backup_was_deleted_is_not_listed_and_not_restored() {
    let env = Env::new();
    removed_skill(&env, "notes");
    let backup = env
        .home
        .join(archive(&env)[0].backup.trim_start_matches("~/"));
    scenery_core::fs_retry::remove_dir_all(&backup).unwrap();
    assert!(archive(&env).is_empty());
    let r = restore_one(&env.state, &env.home, &id("notes"), false);
    assert_eq!(r.result, LocalOutcome::NotFound, "{}", r.message);
}

#[cfg(unix)]
#[test]
fn add_back_manages_the_skill_again() {
    let env = Env::new();
    let tree = removed_skill(&env, "notes");
    let backup = env
        .home
        .join(archive(&env)[0].backup.trim_start_matches("~/"));
    let r = restore_one(&env.state, &env.home, &id("notes"), false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert_eq!(plain(&env.agents("notes")), tree);
    assert!(fs::read_to_string(env.agents("notes").join(SIDECAR))
        .unwrap()
        .contains("local_managed"));
    let link = fs::read_link(env.claude("notes")).unwrap();
    assert!(link.ends_with(".agents/skills/notes"), "{link:?}");
    let all = rows(&env);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].state, "managed");
    assert_eq!(
        all[0].original_paths,
        vec![env.claude("notes").to_string_lossy().to_string()]
    );
    assert!(archive(&env).is_empty());
    // The removed tree's backup was used up, with its journal entry.
    assert!(!backup.exists());
    let key = backup.to_string_lossy().to_string();
    assert!(!env
        .journal()
        .read_all()
        .unwrap()
        .iter()
        .any(|e| e.backup_path.as_deref() == Some(key.as_str())));
}

#[cfg(unix)]
#[test]
fn add_back_refuses_when_the_name_is_managed_again() {
    let env = Env::new();
    removed_skill(&env, "notes");
    skill(&env.claude("notes"), "a new notes");
    manage(&env, "notes", &env.claude("notes"));
    let stash = archive(&env);
    assert_eq!(stash.len(), 1, "{stash:?}");
    assert!(stash[0].id.starts_with("removed:notes:"));
    let before_home = snapshot(&env.home);
    let before_data = snapshot(&env.root());
    let before_rows = format!("{:?}", rows(&env));
    let r = restore_one(&env.state, &env.home, &stash[0].id, false);
    assert_eq!(r.result, LocalOutcome::NameTaken, "{}", r.message);
    assert_eq!(snapshot(&env.home), before_home);
    assert_eq!(snapshot(&env.root()), before_data);
    assert_eq!(format!("{:?}", rows(&env)), before_rows);
}

#[cfg(unix)]
#[test]
fn add_back_refuses_when_a_folder_sits_at_the_path() {
    let env = Env::new();
    removed_skill(&env, "notes");
    skill(&env.claude("notes"), "someone else's notes");
    let before = snapshot(&env.home);
    let r = restore_one(&env.state, &env.home, &id("notes"), false);
    assert_eq!(r.result, LocalOutcome::NameTaken, "{}", r.message);
    assert!(
        r.message.contains("~/.claude/skills/notes"),
        "{}",
        r.message
    );
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(archive(&env).len(), 1);
}

#[cfg(unix)]
#[test]
fn whole_restore_after_add_back_returns_the_original_once() {
    let env = Env::new();
    let tree = removed_skill(&env, "notes");
    let r = restore_one(&env.state, &env.home, &id("notes"), false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    let rep = restore_all(&env.state, &env.home);
    assert_eq!(rep.results.len(), 1, "{:?}", rep.results);
    assert_eq!(
        rep.results[0].result,
        LocalOutcome::Restored,
        "{:?}",
        rep.results
    );
    assert!(rep.set_aside.is_empty(), "{:?}", rep.set_aside);
    assert_eq!(snapshot(&env.claude("notes")), tree);
    assert!(!env.agents("notes").exists());
    assert!(!env.home.join("Scenery-restored").exists());
    assert!(rows(&env).is_empty());
}

#[cfg(unix)]
#[test]
fn add_back_finishes_a_run_cut_short_after_the_copy() {
    let env = Env::new();
    let tree = removed_skill(&env, "notes");
    // A run that died after putting the copy back: the original holds it.
    let backup = env
        .home
        .join(archive(&env)[0].backup.trim_start_matches("~/"));
    scenery_core::safe_copy::copy_tree(&backup, &env.claude("notes")).unwrap();
    fs::remove_file(env.claude("notes").join(SIDECAR)).unwrap();
    let r = restore_one(&env.state, &env.home, &id("notes"), false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert_eq!(plain(&env.agents("notes")), tree);
}

#[cfg(unix)]
#[test]
fn under_a_runner_the_tree_only_goes_back_to_its_path() {
    let env = Env::new();
    let tree = removed_skill(&env, "notes");
    let r = restore_one(&env.state, &env.home, &id("notes"), true);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert_eq!(snapshot(&env.claude("notes")), tree);
    assert!(!env.agents("notes").exists());
    assert!(rows(&env).is_empty());
    assert!(archive(&env).is_empty());
}

#[test]
fn an_unknown_id_is_not_found() {
    let env = Env::new();
    let r = restore_one(&env.state, &env.home, "removed:x:y", false);
    assert_eq!(r.result, LocalOutcome::NotFound);
}
