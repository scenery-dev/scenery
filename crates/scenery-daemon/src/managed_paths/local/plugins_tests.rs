//! Tests for plugin off and on. Every test runs in a temporary HOME and data
//! dir (the `Env` of `tests.rs`); nothing touches the real home.
#![allow(clippy::unwrap_used)]

use super::plugins::set_enabled_with;
use super::tests::Env;
use super::*;
use serde_json::{json, Value};

const ID: &str = "plugin:claude-code:demo@acme";
const KEY: &str = "demo@acme";

fn settings(env: &Env) -> PathBuf {
    env.home.join(".claude/settings.json")
}

fn setup(env: &Env, enabled_plugins: Value) {
    let claude = env.home.join(".claude");
    fs::create_dir_all(claude.join("plugins")).unwrap();
    fs::write(
        claude.join("plugins/installed_plugins.json"),
        json!({"version": 2, "plugins": {KEY: [{"scope": "user"}], "x@claude-plugins-official": [{}]}})
            .to_string(),
    )
    .unwrap();
    fs::write(
        settings(env),
        serde_json::to_string_pretty(&json!({
            "model": "opus", "hooks": {"a": [1, 2]}, "enabledPlugins": enabled_plugins
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}

fn read(env: &Env) -> Value {
    serde_json::from_str(&fs::read_to_string(settings(env)).unwrap()).unwrap()
}

fn set(env: &Env, id: &str, on: bool) -> LocalResult {
    set_plugin_enabled(&env.state, &env.home, id, on)
}

fn prev(env: &Env) -> Option<String> {
    local_state::get(&env.conn(), ID)
        .unwrap()
        .and_then(|r| r.prev_value)
}

#[test]
fn off_sets_false_and_records_previous() {
    let env = Env::new();
    setup(&env, json!({KEY: true, "other@m": true}));
    let r = set(&env, ID, false);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(false));
    assert_eq!(read(&env)["enabledPlugins"]["other@m"], json!(true));
    let row = local_state::get(&env.conn(), ID).unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.kind.as_str()), ("off", "plugin"));
    assert_eq!(row.prev_value.as_deref(), Some("true"));
}

#[test]
fn on_restores_true() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    set(&env, ID, false);
    let r = set(&env, ID, true);
    assert_eq!(r.result, LocalOutcome::On, "{}", r.message);
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(true));
    assert!(local_state::get(&env.conn(), ID).unwrap().is_none());
}

#[test]
fn on_removes_key_that_was_absent() {
    let env = Env::new();
    setup(&env, json!({"other@m": true}));
    set(&env, ID, false);
    assert_eq!(prev(&env).as_deref(), Some("absent"));
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(false));
    assert_eq!(set(&env, ID, true).result, LocalOutcome::On);
    assert!(read(&env)["enabledPlugins"].get(KEY).is_none());
    assert_eq!(read(&env)["enabledPlugins"]["other@m"], json!(true));
}

#[test]
fn second_off_keeps_the_first_previous_value() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    set(&env, ID, false);
    let r = set(&env, ID, false);
    assert_eq!(r.result, LocalOutcome::Off);
    assert_eq!(prev(&env).as_deref(), Some("true"));
    set(&env, ID, true);
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(true));
}

#[test]
fn other_keys_are_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    setup(&env, json!({KEY: true, "o@m": false}));
    fs::set_permissions(settings(&env), fs::Permissions::from_mode(0o600)).unwrap();
    let before = read(&env);
    set(&env, ID, false);
    let mut after = read(&env);
    after["enabledPlugins"][KEY] = json!(true);
    assert_eq!(before, after);
    let mode = fs::metadata(settings(&env)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(fs::read_to_string(settings(&env)).unwrap().ends_with('\n'));
    let names: Vec<_> = fs::read_dir(env.home.join(".claude"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.contains("tmp")), "{names:?}");
}

#[test]
fn protected_marketplace_is_refused() {
    let env = Env::new();
    setup(&env, json!({"x@claude-plugins-official": true}));
    let before = fs::read(settings(&env)).unwrap();
    let r = set(&env, "plugin:claude-code:x@claude-plugins-official", false);
    assert_eq!(r.result, LocalOutcome::Protected);
    assert_eq!(fs::read(settings(&env)).unwrap(), before);
}

#[test]
fn other_clients_are_unsupported() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    for id in ["plugin:codex:demo@acme", "plugin:cursor:demo"] {
        assert_eq!(set(&env, id, false).result, LocalOutcome::Unsupported);
    }
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(true));
}

#[test]
fn unknown_plugin_and_symlinked_settings() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    let r = set(&env, "plugin:claude-code:nope@acme", false);
    assert_eq!(r.result, LocalOutcome::NotFound);
    assert_eq!(set(&env, ID, true).result, LocalOutcome::NotFound);
    let real = env.home.join("real.json");
    fs::rename(settings(&env), &real).unwrap();
    std::os::unix::fs::symlink(&real, settings(&env)).unwrap();
    let before = fs::read(&real).unwrap();
    assert_eq!(set(&env, ID, false).result, LocalOutcome::Unsupported);
    assert_eq!(fs::read(&real).unwrap(), before);
}

#[test]
fn unparseable_settings_fails_without_writing() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    fs::write(settings(&env), "{ not json").unwrap();
    let r = set(&env, ID, false);
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(fs::read_to_string(settings(&env)).unwrap(), "{ not json");
    assert!(local_state::get(&env.conn(), ID).unwrap().is_none());
    // A non-object `enabledPlugins` fails the same way.
    fs::write(settings(&env), r#"{"enabledPlugins": []}"#).unwrap();
    assert_eq!(set(&env, ID, false).result, LocalOutcome::Failed);
    fs::write(settings(&env), "{}").unwrap();
    assert_eq!(set(&env, ID, false).result, LocalOutcome::Failed);
    assert_eq!(fs::read_to_string(settings(&env)).unwrap(), "{}");
}

#[test]
fn concurrent_settings_change_is_not_lost() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let hook = |p: &Path| {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            let mut v: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
            v["addedByHook"] = json!("kept");
            fs::write(p, serde_json::to_string(&v).unwrap()).unwrap();
        }
    };
    let r = set_enabled_with(&env.state, &env.home, ID, false, &hook);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);
    assert_eq!(read(&env)["addedByHook"], json!("kept"));
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(false));
}

#[test]
fn a_file_that_never_settles_fails_with_nothing_written() {
    let env = Env::new();
    setup(&env, json!({KEY: true}));
    let n = std::sync::atomic::AtomicUsize::new(0);
    let hook = |p: &Path| {
        let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut v: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        v[format!("k{i}")] = json!(i);
        fs::write(p, serde_json::to_string(&v).unwrap()).unwrap();
    };
    let r = set_enabled_with(&env.state, &env.home, ID, false, &hook);
    assert_eq!(r.result, LocalOutcome::Failed);
    assert_eq!(read(&env)["enabledPlugins"][KEY], json!(true));
    assert!(local_state::get(&env.conn(), ID).unwrap().is_none());
}
