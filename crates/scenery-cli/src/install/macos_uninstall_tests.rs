//! `scenery daemon uninstall` removes only the per-user agent and keeps every
//! free-mode item. Fixture HOME, a recording fake `launchctl`: the real
//! launchd is never asked anything.
#![allow(clippy::unwrap_used)]

use super::{
    remove_legacy_agent, stand_down_files, uninstall_with, AgentRemoval, BREW_PLIST_FILENAMES,
    LABEL, PLIST_FILENAME,
};
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::local::{
    manage_skill, set_plugin_enabled, LocalOutcome, SkillSource,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const UID: u32 = 501;

/// (relative path -> kind, mode, bytes or link target) for every path
/// under `root`, skipping any path that starts with one of `skip`.
fn tree(root: &Path, skip: &[&Path]) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, skip: &[&Path], out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if skip.iter().any(|s| p.starts_with(s)) {
                continue;
            }
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            let mode = m.permissions().mode() & 0o7777;
            if m.file_type().is_symlink() {
                out.insert(rel, format!("link {:?}", fs::read_link(&p).unwrap()));
            } else if m.is_dir() {
                out.insert(rel, format!("dir {mode:o}"));
                walk(base, &p, skip, out);
            } else {
                out.insert(rel, format!("file {mode:o} {:?}", fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, skip, &mut out);
    out
}

/// Every row of the tables free mode writes, plus the paid ones a daemon
/// would write first.
fn rows(state: &AppState) -> BTreeMap<String, Vec<String>> {
    let conn = rusqlite::Connection::open(state.db_path.as_std_path()).unwrap();
    let mut out = BTreeMap::new();
    for table in [
        "local_items",
        "managed_path_markers",
        "installed_skills",
        "auth_tokens",
        "auto_manage_attempts",
    ] {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let n = stmt.column_count();
        let mut all: Vec<String> = stmt
            .query_map([], |r| {
                let mut cols = Vec::with_capacity(n);
                for i in 0..n {
                    cols.push(format!("{:?}", r.get::<_, rusqlite::types::Value>(i)?));
                }
                Ok(cols.join("|"))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        all.sort();
        out.insert(table.to_string(), all);
    }
    out
}

/// Free-mode data in `home`: a managed skill, a plugin turned off, and an
/// MCP entry in `~/.claude.json` and `~/.cursor/mcp.json`.
fn free_mode_data(state: &AppState, home: &Path) {
    let dir = home.join(".claude/skills/alpha");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: alpha\ndescription: test\n---\nbody\n",
    )
    .unwrap();
    let r = manage_skill(
        state,
        home,
        "alpha",
        &[SkillSource {
            id: "skill:claude-code:alpha".into(),
            path: dir,
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    let claude = home.join(".claude");
    let plugin = claude.join("plugins/marketplaces/acme/plugins/demo");
    fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"demo plugin"}"#,
    )
    .unwrap();
    fs::write(
        claude.join("plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {"demo@acme": [{
            "scope": "user", "installPath": plugin.to_string_lossy()
        }]}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        claude.join("settings.json"),
        r#"{"enabledPlugins":{"demo@acme":true}}"#,
    )
    .unwrap();
    let r = set_plugin_enabled(state, home, "plugin:claude-code:demo@acme", false);
    assert_eq!(r.result, LocalOutcome::Off, "{}", r.message);
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","some-server"]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(home.join(".cursor")).unwrap();
    fs::write(home.join(".cursor/mcp.json"), "{}").unwrap();
}

fn agents_dir(home: &Path) -> PathBuf {
    let d = home.join("Library/LaunchAgents");
    fs::create_dir_all(&d).unwrap();
    d
}

/// The fake `launchctl`: records every argv, succeeds.
struct FakeLaunchctl(RefCell<Vec<Vec<String>>>);

impl FakeLaunchctl {
    fn new() -> Self {
        Self(RefCell::new(Vec::new()))
    }
    fn call(&self, args: &[&str]) -> anyhow::Result<()> {
        self.0
            .borrow_mut()
            .push(args.iter().map(|a| (*a).to_string()).collect());
        Ok(())
    }
    fn calls(&self) -> Vec<Vec<String>> {
        self.0.borrow().clone()
    }
}

#[test]
fn daemon_uninstall_keeps_free_mode_state() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let root = home.join("Library/Application Support/Scenery");
    let state =
        AppState::bootstrap_in(camino::Utf8PathBuf::from_path_buf(root.clone()).unwrap()).unwrap();
    free_mode_data(&state, &home);
    let plist = agents_dir(&home).join(PLIST_FILENAME);
    fs::write(&plist, "<plist/>").unwrap();
    let brew = agents_dir(&home).join(BREW_PLIST_FILENAMES[0]);
    fs::write(&brew, "<plist brew/>").unwrap();
    let db_before = fs::read(root.join("state.db")).unwrap();
    let rows_before = rows(&state);
    let mut want = tree(&home, &[]);
    want.remove(
        &plist
            .strip_prefix(&home)
            .unwrap()
            .to_string_lossy()
            .to_string(),
    );

    let fake = FakeLaunchctl::new();
    let got = uninstall_with(
        &plist,
        false,
        true,
        UID,
        &|a| fake.call(a),
        &mut std::io::sink(),
    )
    .unwrap();

    assert_eq!(got, AgentRemoval::Removed);
    assert!(!plist.exists(), "the per-user plist is gone");
    assert_eq!(
        fake.calls(),
        vec![vec![
            "bootout".to_string(),
            format!("gui/{UID}/dev.scenery.agent")
        ]]
    );
    assert_eq!(tree(&home, &[]), want, "every other path is identical");
    assert_eq!(fs::read(&brew).unwrap(), b"<plist brew/>");
    assert_eq!(fs::read(root.join("state.db")).unwrap(), db_before);
    assert_eq!(rows(&state), rows_before);
}

#[test]
fn daemon_uninstall_with_nothing_installed() {
    let t = tempfile::tempdir().unwrap();
    let plist = t.path().join("Library/LaunchAgents").join(PLIST_FILENAME);
    let fake = FakeLaunchctl::new();
    let mut out = Vec::new();
    let got = uninstall_with(&plist, false, false, UID, &|a| fake.call(a), &mut out).unwrap();
    assert_eq!(got, AgentRemoval::NothingToRemove);
    assert!(fake.calls().is_empty(), "launchctl is not called");
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("nothing to remove"));
}

/// The pre-2.9 per-user agent `com.scenery.agent`: booted out and its plist
/// deleted, our own and brew's plists untouched.
#[test]
fn legacy_agent_present_is_booted_out_and_removed() {
    let t = tempfile::tempdir().unwrap();
    let dir = agents_dir(t.path());
    let legacy = dir.join("com.scenery.agent.plist");
    fs::write(&legacy, "<plist old/>").unwrap();
    let ours = dir.join(PLIST_FILENAME);
    fs::write(&ours, "<plist/>").unwrap();
    let brew = dir.join(BREW_PLIST_FILENAMES[0]);
    fs::write(&brew, "<plist brew/>").unwrap();
    let fake = FakeLaunchctl::new();

    assert!(remove_legacy_agent(t.path(), UID, &|a| fake.call(a)));

    assert_eq!(
        fake.calls(),
        vec![vec![
            "bootout".to_string(),
            format!("gui/{UID}/com.scenery.agent")
        ]]
    );
    assert!(!legacy.exists(), "the old plist is gone");
    assert_eq!(fs::read(&ours).unwrap(), b"<plist/>");
    assert_eq!(fs::read(&brew).unwrap(), b"<plist brew/>");
}

/// A bootout that fails (the old job is not loaded) still deletes the plist.
#[test]
fn legacy_agent_not_loaded_still_removes_the_plist() {
    let t = tempfile::tempdir().unwrap();
    let legacy = agents_dir(t.path()).join("com.scenery.agent.plist");
    fs::write(&legacy, "<plist old/>").unwrap();
    let failing = |_: &[&str]| -> anyhow::Result<()> {
        anyhow::bail!("launchctl bootout failed (exit 3): Could not find service")
    };
    assert!(remove_legacy_agent(t.path(), UID, &failing));
    assert!(!legacy.exists());
}

/// No old plist: launchctl is never asked anything.
#[test]
fn legacy_agent_absent_makes_no_launchctl_call() {
    let t = tempfile::tempdir().unwrap();
    agents_dir(t.path());
    let fake = FakeLaunchctl::new();
    assert!(!remove_legacy_agent(t.path(), UID, &|a| fake.call(a)));
    assert!(fake.calls().is_empty(), "launchctl is not called");
}

#[test]
fn label_matches_the_pkg() {
    assert_eq!(LABEL, scenery_core::pkg_mode::SYSTEM_AGENT_LABEL);
    assert_eq!(PLIST_FILENAME, "dev.scenery.agent.plist");
}

/// With no per-user plist, a loaded `dev.scenery.agent` is the pkg's own job:
/// `daemon uninstall` must not boot it out.
#[test]
fn uninstall_never_boots_out_the_pkg_agent() {
    let t = tempfile::tempdir().unwrap();
    let plist = t.path().join("Library/LaunchAgents").join(PLIST_FILENAME);
    let fake = FakeLaunchctl::new();
    let got = uninstall_with(
        &plist,
        false,
        true,
        UID,
        &|a| fake.call(a),
        &mut std::io::sink(),
    )
    .unwrap();
    assert_eq!(got, AgentRemoval::NothingToRemove);
    assert!(fake.calls().is_empty(), "launchctl is not called");
}

/// Our plist and the pkg's both exist: the label's job is the pkg's, so only
/// our plist goes and nothing is booted out.
#[test]
fn uninstall_with_pkg_plist_present_never_boots_out() {
    let t = tempfile::tempdir().unwrap();
    let plist = agents_dir(t.path()).join(PLIST_FILENAME);
    fs::write(&plist, "<plist/>").unwrap();
    let fake = FakeLaunchctl::new();
    let got = uninstall_with(
        &plist,
        true,
        true,
        UID,
        &|a| fake.call(a),
        &mut std::io::sink(),
    )
    .unwrap();
    assert_eq!(got, AgentRemoval::Removed);
    assert!(!plist.exists());
    assert!(fake.calls().is_empty(), "no bootout recorded");
}

#[test]
fn stand_down_removes_only_our_user_plist() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    assert!(stand_down_files(home).is_empty(), "nothing to remove yet");
    let dir = agents_dir(home);
    fs::write(dir.join("dev.scenery.agent.plist"), "<plist/>").unwrap();
    fs::write(dir.join("sh.brew.scenery.plist"), "<plist brew/>").unwrap();
    assert_eq!(
        stand_down_files(home),
        vec![dir.join("dev.scenery.agent.plist")]
    );
}

/// Sets `HOME` (and turns the keychain off) for the test; restores both.
struct HomeEnv {
    prev_home: Option<std::ffi::OsString>,
    prev_keychain: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HomeEnv {
    fn set(home: &Path) -> Self {
        let lock = crate::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("HOME");
        let prev_keychain = std::env::var_os("SCENERY_DISABLE_KEYCHAIN");
        std::env::set_var("HOME", home);
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        Self {
            prev_home,
            prev_keychain,
            _lock: lock,
        }
    }
}

impl Drop for HomeEnv {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        match self.prev_keychain.take() {
            Some(v) => std::env::set_var("SCENERY_DISABLE_KEYCHAIN", v),
            None => std::env::remove_var("SCENERY_DISABLE_KEYCHAIN"),
        }
    }
}

/// The Mac app's Enable-then-cancel path: `scenery daemon install` wrote the
/// per-user agent, its daemon started and was never paired (start-up file
/// work, a discoveries pass, a drift cycle, two wire passes), then sign-in
/// was cancelled and `scenery daemon uninstall` ran. Nothing outside the
/// runner's own data folder was created or changed (no file under
/// `~/.agents`, `~/.claude` or any client config), the free-mode rows are
/// untouched, and the Mac is back to free mode.
#[test]
fn enable_then_cancel_leaves_only_the_data_folder() {
    use scenery_daemon::managed_paths::{discoveries, startup_file_work, DriftScanner};
    use std::sync::{Arc, Mutex};

    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let _env = HomeEnv::set(&home);
    let state = AppState::bootstrap().unwrap();
    let root = state.root_dir.as_std_path().to_path_buf();
    assert!(root.starts_with(&home));
    free_mode_data(&state, &home);
    assert!(scenery_daemon::managed_paths::never_paired(&state));

    let plist = agents_dir(&home).join(PLIST_FILENAME);
    fs::write(&plist, "<plist/>").unwrap(); // what `daemon install` writes
                                            // After the removal: everything as it was, minus the plist
                                            // (`~/Library/LaunchAgents` itself stays, as with any agent removal).
    let mut before = tree(&home, &[&root]);
    before.remove("Library/LaunchAgents/dev.scenery.agent.plist");
    let rows_before = rows(&state);

    let url = "http://127.0.0.1:9".to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        startup_file_work(&state, &url, Arc::new(Mutex::new(None))).await;
        let shared = Arc::new(state.clone());
        let uploaded = discoveries::run_once(Arc::clone(&shared), url.clone())
            .await
            .unwrap();
        assert_eq!(uploaded, 0);
        let stats = DriftScanner::new(Arc::clone(&shared), url.clone())
            .unwrap()
            .run_cycle()
            .await
            .unwrap();
        assert_eq!(stats.scanned, 0);
    });
    for _ in 0..2 {
        let wired = scenery_daemon::wire_tick(
            &home,
            &home,
            scenery_mcp::wire::WirePolicy::FirstTimeOnly,
            &state,
            None,
        );
        assert!(wired.is_empty(), "wired {wired:?}");
    }

    let fake = FakeLaunchctl::new();
    let got = uninstall_with(
        &plist,
        false,
        true,
        UID,
        &|a| fake.call(a),
        &mut std::io::sink(),
    )
    .unwrap();
    assert_eq!(got, AgentRemoval::Removed);

    assert_eq!(
        tree(&home, &[&root]),
        before,
        "HOME outside the data folder changed"
    );
    assert!(!home.join(".agents/skills/authoring-with-scenery").exists());
    assert!(!home.join(".claude/.scenery-backup").exists());
    assert_eq!(rows(&state), rows_before, "free-mode state changed");
    assert_eq!(
        crate::install::presence::detect_in(&root, &home, &t.path().join("no-system-plist"), None),
        crate::install::RunnerPresence::FreeMode
    );
}
