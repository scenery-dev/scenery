#![allow(clippy::unwrap_used)]

use super::*;
use std::cell::Cell;
use std::fs;

struct Fx {
    _t: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    sys: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let root = t.path().join("data");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&root).unwrap();
    let sys = t.path().join("no-system-plist");
    Fx {
        _t: t,
        home,
        root,
        sys,
    }
}

fn env<'a>(f: &Fx, euid: u32, remove: &'a dyn Fn() -> Result<AgentRemoval>) -> RemoveAgentEnv<'a> {
    RemoveAgentEnv {
        euid,
        home: Some(f.home.clone()),
        root: Some(f.root.clone()),
        system_plist: f.sys.clone(),
        xdg_config_home: None,
        remove,
    }
}

fn run(e: &RemoveAgentEnv) -> (i32, serde_json::Value) {
    let mut out = Vec::new();
    let code = run_json(e, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1, "one JSON line: {text}");
    (code, serde_json::from_str(&text).unwrap())
}

fn free_mode_db(f: &Fx) {
    let c = rusqlite::Connection::open(f.root.join("state.db")).unwrap();
    c.execute_batch("CREATE TABLE auth_tokens (registry_url TEXT PRIMARY KEY);")
        .unwrap();
}

#[test]
fn daemon_uninstall_json_shape() {
    let f = fx();
    free_mode_db(&f);
    let removed = || Ok(AgentRemoval::Removed);
    let (code, v) = run(&env(&f, 501, &removed));
    assert_eq!(code, 0);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "remove_agent");
    assert_eq!(v["removed"], true);
    assert_eq!(v["presence"], "free_mode", "presence is read after removal");
    assert!(v["message"].as_str().unwrap().ends_with('.'));
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys.len(),
        5,
        "exactly schema, command, removed, presence, message: {keys:?}"
    );

    let nothing = || Ok(AgentRemoval::NothingToRemove);
    fs::remove_file(f.root.join("state.db")).unwrap();
    let (code, v) = run(&env(&f, 501, &nothing));
    assert_eq!(code, 0);
    assert_eq!(v["removed"], false);
    assert_eq!(v["presence"], "none");
}

#[test]
fn daemon_uninstall_refuses_root() {
    let f = fx();
    let calls = Cell::new(0);
    let remove = || {
        calls.set(calls.get() + 1);
        Ok(AgentRemoval::Removed)
    };
    let (code, v) = run(&env(&f, 0, &remove));
    assert_eq!(code, 2);
    assert_eq!(calls.get(), 0, "nothing is called as root");
    assert_eq!(v["removed"], false);
    assert_eq!(v["command"], "remove_agent");
}

#[test]
fn daemon_uninstall_refuses_a_pkg_or_brew_agent_it_does_not_own() {
    let f = fx();
    fs::write(&f.sys, "x").unwrap();
    let nothing = || Ok(AgentRemoval::NothingToRemove);
    let (code, v) = run(&env(&f, 501, &nothing));
    assert_eq!(code, 2);
    assert_eq!(v["removed"], false);
    assert_eq!(v["presence"], "full_runner");
    assert!(f.sys.exists(), "the pkg agent is never touched");

    // Our own agent removed beside a brew one: removed, exit 0.
    let removed = || Ok(AgentRemoval::Removed);
    let (code, v) = run(&env(&f, 501, &removed));
    assert_eq!(code, 0);
    assert_eq!(v["removed"], true);
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn daemon_uninstall_failure_exits_1_with_home_masked() {
    let f = fx();
    let home = f.home.clone();
    let fail = move || -> Result<AgentRemoval> {
        anyhow::bail!(
            "failed to remove plist: {}",
            home.join("Library/LaunchAgents/dev.scenery.agent.plist")
                .display()
        )
    };
    let (code, v) = run(&env(&f, 501, &fail));
    assert_eq!(code, 1);
    assert_eq!(v["removed"], false);
    let msg = v["message"].as_str().unwrap();
    assert!(msg.contains("~/Library/LaunchAgents"), "{msg}");
    assert!(!msg.contains(&f.home.display().to_string()), "{msg}");
}

#[test]
fn daemon_uninstall_without_a_home_still_prints_json() {
    let f = fx();
    let calls = Cell::new(0);
    let remove = || {
        calls.set(calls.get() + 1);
        Ok(AgentRemoval::Removed)
    };
    let mut e = env(&f, 501, &remove);
    e.home = None;
    let (code, v) = run(&e);
    assert_eq!(code, 1);
    assert_eq!(v["removed"], false);
    assert_eq!(v["command"], "remove_agent");
    assert_eq!(v["presence"], "full_runner");
    assert_eq!(calls.get(), 0);
    // Root is refused first, even without a home.
    let (code, _) = run(&env(&f, 0, &remove));
    assert_eq!(code, 2);
    let mut e = env(&f, 0, &remove);
    e.root = None;
    let (code, v) = run(&e);
    assert_eq!(code, 2);
    assert_eq!(v["removed"], false);
}
