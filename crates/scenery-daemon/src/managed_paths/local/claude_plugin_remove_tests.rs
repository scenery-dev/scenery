//! Tests for removing a Claude Code plugin in free mode. Every test runs in a
//! temporary HOME and data dir (the `Env` of `tests.rs`).
#![allow(clippy::unwrap_used)]

use super::super::tests::Env;
use super::super::{
    archive_items, backups_named_by, restore_all, set_plugin_enabled, LocalOutcome,
};
use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const ID: &str = "plugin:claude-code:demo@acme";
const KEY: &str = "demo@acme";

fn installed(env: &Env) -> PathBuf {
    env.home.join(".claude/plugins/installed_plugins.json")
}

fn settings(env: &Env) -> PathBuf {
    env.home.join(".claude/settings.json")
}

fn cache(env: &Env) -> PathBuf {
    env.home.join(".claude/plugins/cache/acme/demo/1.2.0")
}

fn entry(env: &Env, scope: &str) -> Value {
    json!({
        "scope": scope,
        "installPath": cache(env).to_string_lossy(),
        "version": "1.2.0",
        "installedAt": "2026-12-01T10:00:00.000Z",
        "gitCommitSha": "abc123",
        "isLocal": false
    })
}

/// A Claude Code home with plugin `demo@acme` (a tree with an executable,
/// an inner symlink and a private folder), another plugin, a marketplace,
/// and `enabledPlugins` set as given (`None`: no key for it).
fn setup(env: &Env, enabled: Option<Value>) {
    let c = cache(env);
    fs::create_dir_all(c.join(".claude-plugin")).unwrap();
    fs::create_dir_all(c.join("scripts")).unwrap();
    fs::create_dir_all(c.join("private")).unwrap();
    fs::write(c.join(".claude-plugin/plugin.json"), r#"{"name":"demo"}"#).unwrap();
    fs::write(c.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    fs::set_permissions(c.join("scripts/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(c.join("private/notes.txt"), "secret-ish\n").unwrap();
    fs::set_permissions(c.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink("scripts/run.sh", c.join("run")).unwrap();
    let mp = env.home.join(".claude/plugins/marketplaces/acme");
    fs::create_dir_all(&mp).unwrap();
    fs::write(mp.join("marketplace.json"), "{}").unwrap();
    fs::write(
        env.home.join(".claude/plugins/known_marketplaces.json"),
        "{\"acme\": {\"source\": \"x\"}}\n",
    )
    .unwrap();
    let file = json!({
        "version": 2,
        "plugins": {
            "other@acme": [{"scope": "user", "installPath": "/nowhere", "version": "1"}],
            KEY: [entry(env, "user")]
        }
    });
    fs::write(
        installed(env),
        serde_json::to_string_pretty(&file).unwrap() + "\n",
    )
    .unwrap();
    let mut ep = serde_json::Map::new();
    ep.insert("other@acme".into(), json!(true));
    if let Some(v) = enabled {
        ep.insert(KEY.into(), v);
    }
    fs::write(
        settings(env),
        serde_json::to_string_pretty(&json!({"model": "opus", "enabledPlugins": ep})).unwrap()
            + "\n",
    )
    .unwrap();
}

fn json_of(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

fn rows(env: &Env) -> Vec<LocalItem> {
    local_state::list(&env.conn()).unwrap()
}

fn archive(env: &Env) -> Vec<super::super::ArchiveItem> {
    archive_items(&env.conn(), &env.root(), &env.home).unwrap()
}

fn backups_exist(env: &Env) -> bool {
    fs::read_dir(env.root().join("restore-backups"))
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false)
}

/// A copy of the plugin's tree to compare with later (modes kept).
fn snapshot(env: &Env) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let dest = t.path().join("tree");
    copy_tree(&cache(env), &dest).unwrap();
    sync_dir_modes(&cache(env), &dest);
    assert!(tree_equal(&cache(env), &dest, None, true));
    t
}

/// Every file Claude Code reads, byte for byte, and the tree.
struct Before {
    installed: Vec<u8>,
    settings: Vec<u8>,
    known: Vec<u8>,
    tree: tempfile::TempDir,
}

fn before(env: &Env) -> Before {
    Before {
        installed: fs::read(installed(env)).unwrap(),
        settings: fs::read(settings(env)).unwrap(),
        known: fs::read(env.home.join(".claude/plugins/known_marketplaces.json")).unwrap(),
        tree: snapshot(env),
    }
}

fn assert_unchanged(env: &Env, b: &Before) {
    assert_eq!(fs::read(installed(env)).unwrap(), b.installed);
    assert_eq!(fs::read(settings(env)).unwrap(), b.settings);
    assert!(tree_equal(
        &cache(env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert!(rows(env).is_empty(), "a row was left: {:?}", rows(env));
    assert!(!backups_exist(env), "a backup was left");
}

fn remove_it(env: &Env) -> LocalResult {
    remove(&env.state, &env.home, ID)
}

fn archived_id(env: &Env) -> String {
    let a = archive(env);
    assert_eq!(a.len(), 1, "{a:?}");
    a[0].id.clone()
}

#[test]
fn remove_archives_then_takes_out_all_three_pieces() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    // Gone from Claude Code: the entry, the setting and the cache folder.
    let inst = json_of(&installed(&env));
    assert!(inst["plugins"].get(KEY).is_none());
    assert!(inst["plugins"].get("other@acme").is_some());
    assert_eq!(inst["version"], json!(2));
    let set = json_of(&settings(&env));
    assert!(set["enabledPlugins"].get(KEY).is_none());
    assert_eq!(set["enabledPlugins"]["other@acme"], json!(true));
    assert_eq!(set["model"], json!("opus"));
    assert!(!cache(&env).exists());
    // The marketplace is untouched.
    assert_eq!(
        fs::read(env.home.join(".claude/plugins/known_marketplaces.json")).unwrap(),
        b.known
    );
    assert!(env
        .home
        .join(".claude/plugins/marketplaces/acme/marketplace.json")
        .exists());
    // In the Archive, as a plugin, with a full copy of its tree.
    let a = archive(&env);
    assert_eq!(a.len(), 1);
    assert_eq!((a[0].kind.as_str(), a[0].name.as_str()), ("plugin", "demo"));
    assert!(a[0].id.starts_with("removed-plugin:demo@acme:"));
    let row = local_state::get(&env.conn(), &a[0].id).unwrap().unwrap();
    let named = backups_named_by(&row).unwrap();
    assert_eq!(named.len(), 1);
    assert!(tree_equal(
        Path::new(&named[0]),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    // The backup is a free-mode journal entry.
    let journal = RestoreJournal::for_state(&env.state).read_all().unwrap();
    assert!(journal
        .iter()
        .any(|e| e.backup_path.as_deref() == Some(named[0].as_str())
            && super::super::is_local_entry(e)));
}

#[test]
fn restore_one_puts_everything_back_exactly() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let entry_before = json_of(&installed(&env))["plugins"][KEY].clone();
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    // The tree: every file, mode and link.
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert!(fs::symlink_metadata(cache(&env).join("run"))
        .unwrap()
        .file_type()
        .is_symlink());
    let mode = fs::metadata(cache(&env).join("scripts/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    // Both JSON values.
    assert_eq!(json_of(&installed(&env))["plugins"][KEY], entry_before);
    assert_eq!(json_of(&settings(&env))["enabledPlugins"][KEY], json!(true));
    assert_eq!(
        json_of(&settings(&env)),
        serde_json::from_slice::<Value>(&b.settings).unwrap()
    );
    assert_eq!(
        json_of(&installed(&env)),
        serde_json::from_slice::<Value>(&b.installed).unwrap()
    );
    // Out of the Archive; the backup is gone.
    assert!(archive(&env).is_empty());
    assert!(rows(&env).is_empty());
    assert!(!backups_exist(&env));
}

#[test]
fn an_absent_setting_stays_absent() {
    let env = Env::new();
    setup(&env, None);
    let b = before(&env);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    // The file had nothing to remove for it.
    assert_eq!(fs::read(settings(&env)).unwrap(), b.settings);
    let id = archived_id(&env);
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert_eq!(fs::read(settings(&env)).unwrap(), b.settings);
}

#[test]
fn unparseable_installed_plugins_changes_nothing() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    fs::write(installed(&env), "{\"plugins\": {,}").unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("Nothing was changed"), "{}", r.message);
    assert_unchanged(&env, &b);
    assert!(preflight(&env.home, ID).is_some());
}

#[test]
fn unparseable_settings_changes_nothing() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    fs::write(
        settings(&env),
        "{\n  // a comment\n  \"enabledPlugins\": {}\n}\n",
    )
    .unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_unchanged(&env, &b);
}

#[test]
fn a_symlinked_settings_file_changes_nothing() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let real = env.home.join("dotfiles-settings.json");
    scenery_core::fs_retry::rename(&settings(&env), &real).unwrap();
    std::os::unix::fs::symlink(&real, settings(&env)).unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_unchanged(&env, &b);
}

#[test]
fn an_install_path_outside_the_cache_is_refused() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let elsewhere = env.home.join("work/demo");
    fs::create_dir_all(&elsewhere).unwrap();
    for path in [
        elsewhere.to_string_lossy().to_string(),
        // Lexically inside, but climbs out.
        format!("{}/../../../../../work/demo", cache(&env).display()),
        // Another plugin's folder in the same marketplace.
        env.home
            .join(".claude/plugins/cache/acme/other")
            .to_string_lossy()
            .to_string(),
    ] {
        let mut e = entry(&env, "user");
        e["installPath"] = json!(path);
        let mut file = json_of(&installed(&env));
        file["plugins"][KEY] = json!([e]);
        fs::write(installed(&env), file.to_string()).unwrap();
        let b = before(&env);
        let r = remove_it(&env);
        assert_eq!(r.result, LocalOutcome::Unsupported, "{path}: {}", r.message);
        assert_unchanged(&env, &b);
        assert!(elsewhere.exists());
    }
}

#[test]
fn a_cache_folder_linked_elsewhere_is_refused() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    // The plugin's name folder is a link out of the cache.
    let outside = env.home.join("outside");
    fs::create_dir_all(outside.join("1.2.0")).unwrap();
    scenery_core::fs_retry::remove_dir_all(&env.home.join(".claude/plugins/cache/acme/demo"))
        .unwrap();
    std::os::unix::fs::symlink(&outside, env.home.join(".claude/plugins/cache/acme/demo")).unwrap();
    let inst = fs::read(installed(&env)).unwrap();
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Unsupported, "{}", r.message);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert!(outside.join("1.2.0").exists());
    assert!(rows(&env).is_empty());
}

#[test]
fn path_traversal_in_the_id_is_refused() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    for id in [
        "plugin:claude-code:..@acme",
        "plugin:claude-code:demo@..",
        "plugin:claude-code:a/b@acme",
    ] {
        let r = remove(&env.state, &env.home, id);
        assert_eq!(r.result, LocalOutcome::NotFound, "{id}: {}", r.message);
    }
    assert_unchanged(&env, &b);
}

#[test]
fn the_official_marketplace_is_never_touched() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let off = env
        .home
        .join(".claude/plugins/cache/claude-plugins-official/x/1");
    fs::create_dir_all(&off).unwrap();
    let mut file = json_of(&installed(&env));
    file["plugins"]["x@claude-plugins-official"] =
        json!([{"scope": "user", "installPath": off.to_string_lossy()}]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let b = before(&env);
    let id = "plugin:claude-code:x@claude-plugins-official";
    assert_eq!(
        preflight(&env.home, id).unwrap().result,
        LocalOutcome::Protected
    );
    let r = remove(&env.state, &env.home, id);
    assert_eq!(r.result, LocalOutcome::Protected, "{}", r.message);
    assert!(off.exists());
    assert_unchanged(&env, &b);
}

#[test]
fn a_project_scope_entry_is_refused() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let mut project = entry(&env, "project");
    project["projectPath"] = json!("/Users/x/code/app");
    let mut file = json_of(&installed(&env));
    file["plugins"][KEY] = json!([entry(&env, "user"), project]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Unsupported, "{}", r.message);
    assert!(r.message.contains("project"), "{}", r.message);
    assert_unchanged(&env, &b);
}

#[test]
fn a_plugin_installed_again_is_not_overwritten_by_undo() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    // Claude Code installs it again (a newer copy).
    fs::create_dir_all(cache(&env)).unwrap();
    fs::write(cache(&env).join("new.txt"), "new").unwrap();
    let mut file = json_of(&installed(&env));
    let mut e = entry(&env, "user");
    e["version"] = json!("1.3.0");
    file["plugins"][KEY] = json!([e]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let inst = fs::read(installed(&env)).unwrap();
    let set = fs::read(settings(&env)).unwrap();
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::NameTaken, "{}", r.message);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert_eq!(fs::read(settings(&env)).unwrap(), set);
    assert_eq!(
        fs::read_to_string(cache(&env).join("new.txt")).unwrap(),
        "new"
    );
    assert!(!cache(&env).join("scripts").exists());
    // Still in the Archive.
    assert_eq!(archived_id(&env), id);
}

#[test]
fn a_cache_folder_in_use_is_not_overwritten_by_undo() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    fs::create_dir_all(cache(&env)).unwrap();
    fs::write(cache(&env).join("mine.txt"), "mine").unwrap();
    let inst = fs::read(installed(&env)).unwrap();
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::NameTaken, "{}", r.message);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert_eq!(
        fs::read_to_string(cache(&env).join("mine.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn turned_off_then_removed_comes_back_turned_off_with_its_record() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let off = set_plugin_enabled(&env.state, &env.home, ID, false);
    assert_eq!(off.result, LocalOutcome::Off, "{}", off.message);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    // The turned-off record is folded into the removed one.
    assert!(local_state::get(&env.conn(), ID).unwrap().is_none());
    let id = archived_id(&env);
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert_eq!(
        json_of(&settings(&env))["enabledPlugins"][KEY],
        json!(false)
    );
    let row = local_state::get(&env.conn(), ID).unwrap().unwrap();
    assert_eq!((row.kind.as_str(), row.state.as_str()), ("plugin", "off"));
    assert_eq!(row.prev_value.as_deref(), Some("true"));
    // Turn on still restores the value from before Scenery.
    let on = set_plugin_enabled(&env.state, &env.home, ID, true);
    assert_eq!(on.result, LocalOutcome::On, "{}", on.message);
    assert_eq!(json_of(&settings(&env))["enabledPlugins"][KEY], json!(true));
}

#[test]
fn whole_mac_restore_puts_a_removed_plugin_back_as_before_scenery() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    assert_eq!(
        set_plugin_enabled(&env.state, &env.home, ID, false).result,
        LocalOutcome::Off
    );
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let report = restore_all(&env.state, &env.home);
    assert!(
        report
            .results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{:?}",
        report.results
    );
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(
        json_of(&installed(&env)),
        serde_json::from_slice::<Value>(&b.installed).unwrap()
    );
    // The setting from before Scenery turned it off; no record is left.
    assert_eq!(
        json_of(&settings(&env)),
        serde_json::from_slice::<Value>(&b.settings).unwrap()
    );
    assert!(rows(&env).is_empty(), "{:?}", rows(&env));
}

#[test]
fn whole_mac_restore_keeps_a_copy_when_the_plugin_was_installed_again() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    // The user installs it again with Claude Code (a newer copy, same path).
    let (inst, set, mine) = reinstall(&env);
    let report = restore_all(&env.state, &env.home);
    let r = report.results.iter().find(|r| r.id == id).unwrap();
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    // The live install is untouched.
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert_eq!(fs::read(settings(&env)).unwrap(), set);
    assert_eq!(
        fs::read_to_string(cache(&env).join("new.txt")).unwrap(),
        mine
    );
    // Scenery's copy is kept, named in the report, with the entry it had.
    let kept = env.home.join("Scenery-restored/demo-plugin");
    assert_eq!(
        report.set_aside,
        vec!["~/Scenery-restored/demo-plugin".to_string()]
    );
    assert!(
        r.message.contains("~/Scenery-restored/demo-plugin"),
        "{}",
        r.message
    );
    assert!(tree_equal(
        &kept.join("1.2.0"),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    let entry = json_of(&kept.join("claude-code-entry.json"));
    assert_eq!(entry["key"], json!(KEY));
    assert_eq!(entry["enabledPlugins"], json!(true));
    assert!(rows(&env).is_empty(), "{:?}", rows(&env));
    // A second restore has nothing left to do.
    let again = restore_all(&env.state, &env.home);
    assert!(
        again
            .results
            .iter()
            .all(|r| r.result != LocalOutcome::Failed),
        "{:?}",
        again.results
    );
}

/// Claude Code installs `demo@acme` again (a newer entry, the same path, a
/// new file). Returns the installed and settings bytes and the new file.
fn reinstall(env: &Env) -> (Vec<u8>, Vec<u8>, String) {
    fs::create_dir_all(cache(env)).unwrap();
    fs::write(cache(env).join("new.txt"), "mine").unwrap();
    let mut file = json_of(&installed(env));
    let mut e = entry(env, "user");
    e["installedAt"] = json!("2026-12-20T10:00:00.000Z");
    file["plugins"][KEY] = json!([e]);
    fs::write(installed(env), file.to_string()).unwrap();
    let mut set = json_of(&settings(env));
    set["enabledPlugins"][KEY] = json!(true);
    fs::write(settings(env), set.to_string()).unwrap();
    (
        fs::read(installed(env)).unwrap(),
        fs::read(settings(env)).unwrap(),
        "mine".into(),
    )
}

fn with_fault<T>(f: Fault, run: impl FnOnce() -> T) -> T {
    FAULT.with(|c| c.set(Some(f)));
    let out = run();
    FAULT.with(|c| c.set(None));
    out
}

fn row_state(env: &Env) -> Vec<String> {
    rows(env)
        .into_iter()
        .filter(|r| r.kind == REMOVED_PLUGIN_KIND)
        .map(|r| r.state)
        .collect()
}

#[test]
fn a_reinstall_after_a_crash_is_never_touched_by_the_finishing_command() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    // As if the process died after the entry came out and before the cache
    // folder went: the row is `removing`, the folder is still there.
    let mut row = local_state::get(&env.conn(), &id).unwrap().unwrap();
    row.state = REMOVING.into();
    local_state::upsert(&env.conn(), &row).unwrap();
    // The user then installs it again with Claude Code: same path, same files.
    let (inst, set, _) = reinstall(&env);
    fs::remove_file(cache(&env).join("new.txt")).unwrap();
    let backup = PathBuf::from(&backups_named_by(&row).unwrap()[0]);
    copy_tree(&backup, &cache(&env)).unwrap();
    sync_dir_modes(&backup, &cache(&env));
    // Any later command finishes the old removal: nothing of the new install
    // is touched, the old copy stays in the Archive.
    let r = remove(&env.state, &env.home, "plugin:claude-code:nope@acme");
    assert_eq!(r.result, LocalOutcome::NotFound);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert_eq!(fs::read(settings(&env)).unwrap(), set);
    assert!(
        tree_equal(&cache(&env), &backup, None, true),
        "the live folder was deleted"
    );
    assert_eq!(row_state(&env), vec![REMOVED.to_string()]);
    assert!(backup.exists());
    // Add back will not overwrite the new install.
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::NameTaken, "{}", r.message);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
}

#[test]
fn a_reinstall_during_remove_is_left_alone() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let r = with_fault(Fault::ReinstallBeforeCache, || remove_it(&env));
    assert_eq!(r.result, LocalOutcome::Changed, "{}", r.message);
    // The new install's folder (the same path) was not deleted.
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(
        json_of(&installed(&env))["plugins"][KEY][0]["version"],
        json!("again")
    );
    // The old copy is in the Archive.
    assert_eq!(row_state(&env), vec![REMOVED.to_string()]);
    assert_eq!(archive(&env).len(), 1);
}

#[test]
fn a_failure_before_anything_changed_drops_the_record_and_backups() {
    let env = Env::new();
    // No setting to remove, so the failure after the settings step has
    // changed nothing.
    setup(&env, None);
    let b = before(&env);
    let r = with_fault(Fault::FailAfterSettings, || remove_it(&env));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("Nothing was changed"), "{}", r.message);
    assert_unchanged(&env, &b);
}

#[test]
fn a_failure_mid_removal_is_rolled_back() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let r = with_fault(Fault::FailBeforeCache, || remove_it(&env));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("Nothing was changed"), "{}", r.message);
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(
        json_of(&installed(&env)),
        serde_json::from_slice::<Value>(&b.installed).unwrap()
    );
    assert_eq!(
        json_of(&settings(&env)),
        serde_json::from_slice::<Value>(&b.settings).unwrap()
    );
    assert!(rows(&env).is_empty());
    assert!(!backups_exist(&env));
}

#[test]
fn a_failed_rollback_keeps_the_row_removing_never_removed() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let r = with_fault(Fault::FailBeforeCacheBreakingSettings, || remove_it(&env));
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("stopped part-way"), "{}", r.message);
    assert_eq!(row_state(&env), vec![REMOVING.to_string()]);
    assert!(archive(&env).is_empty(), "never listed as removed");
    // The next command cannot finish it either (settings.json is not JSON):
    // the row stays `removing`, and Remove of the same plugin says so.
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert!(r.message.contains("could not be finished"), "{}", r.message);
    assert_eq!(row_state(&env), vec![REMOVING.to_string()]);
    // Once the file is readable again, the next command finishes it.
    fs::write(settings(&env), "{\"enabledPlugins\": {}}\n").unwrap();
    let r = remove(&env.state, &env.home, "plugin:claude-code:nope@acme");
    assert_eq!(r.result, LocalOutcome::NotFound);
    assert_eq!(row_state(&env), vec![REMOVED.to_string()]);
    assert!(!cache(&env).exists());
    assert!(json_of(&installed(&env))["plugins"].get(KEY).is_none());
}

#[test]
fn a_crash_after_the_settings_edit_is_finished_by_the_next_command() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let r = with_fault(Fault::CrashAfterSettings, || remove_it(&env));
    assert_eq!(r.result, LocalOutcome::Failed);
    // Died between the two edits.
    assert!(json_of(&settings(&env))["enabledPlugins"]
        .get(KEY)
        .is_none());
    assert!(json_of(&installed(&env))["plugins"].get(KEY).is_some());
    assert!(cache(&env).exists());
    assert_eq!(row_state(&env), vec![REMOVING.to_string()]);
    // An unrelated command finishes it.
    let r = remove(&env.state, &env.home, "plugin:claude-code:nope@acme");
    assert_eq!(r.result, LocalOutcome::NotFound);
    assert!(json_of(&installed(&env))["plugins"].get(KEY).is_none());
    assert!(!cache(&env).exists());
    assert_eq!(row_state(&env), vec![REMOVED.to_string()]);
    // And it comes back whole.
    let id = archived_id(&env);
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(
        json_of(&settings(&env)),
        serde_json::from_slice::<Value>(&b.settings).unwrap()
    );
}

#[test]
fn a_symlinked_installed_plugins_file_changes_nothing() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let real = env.home.join("dotfiles-installed.json");
    scenery_core::fs_retry::rename(&installed(&env), &real).unwrap();
    std::os::unix::fs::symlink(&real, installed(&env)).unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_unchanged(&env, &b);
    assert!(fs::symlink_metadata(installed(&env))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn several_entries_for_one_key_are_removed_and_added_back_together() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let old = env.home.join(".claude/plugins/cache/acme/demo/1.1.0");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("old.txt"), "old").unwrap();
    let mut second = entry(&env, "user");
    second["installPath"] = json!(old.to_string_lossy());
    let mut file = json_of(&installed(&env));
    file["plugins"][KEY] = json!([entry(&env, "user"), second]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let b = before(&env);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    assert!(!cache(&env).exists() && !old.exists());
    let id = archived_id(&env);
    let row = local_state::get(&env.conn(), &id).unwrap().unwrap();
    assert_eq!(backups_named_by(&row).unwrap().len(), 2);
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(fs::read_to_string(old.join("old.txt")).unwrap(), "old");
    assert_eq!(
        json_of(&installed(&env))["plugins"][KEY],
        file["plugins"][KEY]
    );
}

#[test]
fn a_cache_folder_another_key_also_uses_is_refused() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let mut file = json_of(&installed(&env));
    file["plugins"]["alias@acme"] =
        json!([{"scope": "user", "installPath": cache(&env).to_string_lossy()}]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let b = before(&env);
    let r = remove_it(&env);
    assert_eq!(r.result, LocalOutcome::Unsupported, "{}", r.message);
    assert_unchanged(&env, &b);
}

#[test]
fn the_inventory_says_which_claude_code_plugins_remove_would_take() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let mut project = entry(&env, "project");
    project["projectPath"] = json!("/Users/x/app");
    project["installPath"] = json!(env
        .home
        .join(".claude/plugins/cache/acme/proj/1")
        .to_string_lossy());
    let mut file = json_of(&installed(&env));
    file["plugins"]["proj@acme"] = json!([project]);
    file["plugins"]["x@claude-plugins-official"] = json!([{"scope": "user", "installPath": "/x"}]);
    fs::write(installed(&env), file.to_string()).unwrap();
    let items = crate::managed_paths::inventory_plugins::collect(&env.home);
    let removable = |id: &str| items.iter().find(|i| i.id == id).unwrap().removable;
    assert_eq!(removable(ID), Some(true));
    // Its files are outside its own cache folder, a project install, protected.
    assert_eq!(removable("plugin:claude-code:other@acme"), Some(false));
    assert_eq!(removable("plugin:claude-code:proj@acme"), Some(false));
    assert_eq!(
        removable("plugin:claude-code:x@claude-plugins-official"),
        Some(false)
    );
}

#[test]
fn an_interrupted_removal_is_finished_by_the_next_command() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    // As if the process died after the record was written and before
    // anything was taken out: the files are all still there.
    fs::write(installed(&env), &b.installed).unwrap();
    fs::write(settings(&env), &b.settings).unwrap();
    copy_tree(&b.tree.path().join("tree"), &cache(&env)).unwrap();
    sync_dir_modes(&b.tree.path().join("tree"), &cache(&env));
    let mut row = local_state::get(&env.conn(), &id).unwrap().unwrap();
    row.state = REMOVING.into();
    local_state::upsert(&env.conn(), &row).unwrap();
    // Not listed while in flight.
    assert!(archive(&env).is_empty());
    // The next command (any one) finishes it: everything is out now.
    let r = remove(&env.state, &env.home, "plugin:claude-code:nope@acme");
    assert_eq!(r.result, LocalOutcome::NotFound);
    assert!(!cache(&env).exists());
    assert!(json_of(&installed(&env))["plugins"].get(KEY).is_none());
    assert!(json_of(&settings(&env))["enabledPlugins"]
        .get(KEY)
        .is_none());
    assert_eq!(row_state(&env), vec![REMOVED.to_string()]);
    assert_eq!(archived_id(&env), id);
    // Then Add back puts it back.
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
    assert_eq!(
        json_of(&installed(&env)),
        serde_json::from_slice::<Value>(&b.installed).unwrap()
    );
    assert!(rows(&env).is_empty());
}

#[test]
fn a_removal_cut_short_in_the_cache_folder_is_restored_from_the_backup() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    // Part of the folder is still there (the delete stopped part-way).
    fs::create_dir_all(cache(&env).join("scripts")).unwrap();
    fs::write(cache(&env).join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Restored, "{}", r.message);
    assert!(tree_equal(
        &cache(&env),
        &b.tree.path().join("tree"),
        None,
        true
    ));
}

#[test]
fn undo_with_unparseable_settings_changes_nothing() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    assert_eq!(remove_it(&env).result, LocalOutcome::Removed);
    let id = archived_id(&env);
    fs::write(settings(&env), "not json").unwrap();
    let inst = fs::read(installed(&env)).unwrap();
    let r = super::super::restore_one(&env.state, &env.home, &id, false);
    assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);
    assert_eq!(fs::read(installed(&env)).unwrap(), inst);
    assert!(!cache(&env).exists());
    assert_eq!(fs::read_to_string(settings(&env)).unwrap(), "not json");
    assert_eq!(archived_id(&env), id);
}

#[test]
fn a_plugin_claude_code_does_not_list_is_not_found() {
    let env = Env::new();
    setup(&env, Some(json!(true)));
    let b = before(&env);
    let r = remove(&env.state, &env.home, "plugin:claude-code:nope@acme");
    assert_eq!(r.result, LocalOutcome::NotFound, "{}", r.message);
    assert_unchanged(&env, &b);
}
