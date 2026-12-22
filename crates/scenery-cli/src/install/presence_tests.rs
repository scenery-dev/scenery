use super::*;
use std::fs;
use std::path::PathBuf;

struct Fx {
    _t: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    sys: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("data");
    let home = t.path().join("home");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&home).unwrap();
    let sys = t.path().join("sys-plist-absent");
    Fx {
        _t: t,
        root,
        home,
        sys,
    }
}

fn make_db(f: &Fx, token_rows: usize) {
    let c = Connection::open(f.root.join("state.db")).unwrap();
    c.execute_batch("CREATE TABLE auth_tokens (registry TEXT PRIMARY KEY);")
        .unwrap();
    for i in 0..token_rows {
        c.execute("INSERT INTO auth_tokens VALUES (?1)", [format!("r{i}")])
            .unwrap();
    }
}

// Windows: only the agent-file tests use it (Package plan).
#[cfg(unix)]
fn agent_dir(f: &Fx) -> PathBuf {
    #[cfg(target_os = "macos")]
    let d = f.home.join("Library").join("LaunchAgents");
    #[cfg(not(target_os = "macos"))]
    let d = f.home.join(".config").join("systemd").join("user");
    fs::create_dir_all(&d).unwrap();
    d
}

fn run(f: &Fx) -> RunnerPresence {
    detect_in(&f.root, &f.home, &f.sys, None)
}

#[test]
fn no_state_db_is_none() {
    let f = fx();
    assert_eq!(run(&f), RunnerPresence::None);
}

#[test]
fn state_db_without_session_or_agent_is_free_mode() {
    let f = fx();
    make_db(&f, 0);
    assert_eq!(run(&f), RunnerPresence::FreeMode);
}

#[test]
fn auth_tokens_row_is_full_runner() {
    let f = fx();
    make_db(&f, 1);
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn user_plist_is_full_runner() {
    let f = fx();
    make_db(&f, 0);
    #[cfg(target_os = "macos")]
    let name = crate::install::macos::PLIST_FILENAME;
    #[cfg(not(target_os = "macos"))]
    let name = "scenery.service";
    fs::write(agent_dir(&f).join(name), "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn brew_plist_is_full_runner() {
    let f = fx();
    make_db(&f, 0);
    #[cfg(target_os = "macos")]
    let name = "sh.brew.scenery.plist";
    #[cfg(not(target_os = "macos"))]
    let name = "sh.brew.scenery.service";
    fs::write(agent_dir(&f).join(name), "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

// Agent files are checked before `state.db`: a freshly installed runner
// (agent, no `state.db` yet) is a full runner.

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn user_plist_without_state_db_is_full_runner() {
    let f = fx();
    #[cfg(target_os = "macos")]
    let name = crate::install::macos::PLIST_FILENAME;
    #[cfg(not(target_os = "macos"))]
    let name = "scenery.service";
    fs::write(agent_dir(&f).join(name), "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
    assert!(!f.root.join("state.db").exists());
}

#[test]
fn pkg_plist_without_state_db_is_full_runner() {
    let f = fx();
    fs::write(&f.sys, "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
    assert!(!f.root.join("state.db").exists());
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn brew_plist_without_state_db_is_full_runner() {
    let f = fx();
    #[cfg(target_os = "macos")]
    let name = "sh.brew.scenery.plist";
    #[cfg(not(target_os = "macos"))]
    let name = "sh.brew.scenery.service";
    fs::write(agent_dir(&f).join(name), "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
    assert!(!f.root.join("state.db").exists());
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn foreign_agent_is_pkg_or_brew_only() {
    let f = fx();
    assert!(!foreign_agent_installed(&f.home, &f.sys, None));
    #[cfg(target_os = "macos")]
    let own = crate::install::macos::PLIST_FILENAME;
    #[cfg(not(target_os = "macos"))]
    let own = "scenery.service";
    fs::write(agent_dir(&f).join(own), "x").unwrap();
    assert!(
        !foreign_agent_installed(&f.home, &f.sys, None),
        "the per-user agent is ours"
    );
    #[cfg(target_os = "macos")]
    let brew = "homebrew.mxcl.scenery.plist";
    #[cfg(not(target_os = "macos"))]
    let brew = "sh.brew.scenery.service";
    fs::write(agent_dir(&f).join(brew), "x").unwrap();
    assert!(foreign_agent_installed(&f.home, &f.sys, None));
    fs::remove_file(agent_dir(&f).join(brew)).unwrap();
    fs::write(&f.sys, "x").unwrap();
    assert!(foreign_agent_installed(&f.home, &f.sys, None));
}

/// The immutable peek reads the same answer and leaves no journal, `-wal`
/// or `-shm` file and no changed byte or mtime beside `state.db`.
#[test]
fn immutable_peek_matches_and_writes_nothing() {
    let f = fx();
    make_db(&f, 0);
    let before = listing(&f.root);
    assert_eq!(
        detect_in_immutable(&f.root, &f.home, &f.sys, None),
        RunnerPresence::FreeMode
    );
    assert_eq!(before, listing(&f.root));
    let c = Connection::open(f.root.join("state.db")).unwrap();
    c.execute("INSERT INTO auth_tokens VALUES ('r')", [])
        .unwrap();
    drop(c);
    let before = listing(&f.root);
    assert_eq!(
        detect_in_immutable(&f.root, &f.home, &f.sys, None),
        RunnerPresence::FullRunner
    );
    assert_eq!(before, listing(&f.root));
}

#[test]
fn system_plist_is_full_runner() {
    let f = fx();
    make_db(&f, 0);
    fs::write(&f.sys, "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

#[test]
fn unreadable_state_db_is_full_runner() {
    let f = fx();
    fs::write(f.root.join("state.db"), b"not a sqlite database at all").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

fn listing(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            (e.path(), m.len(), m.modified().unwrap())
        })
        .collect();
    v.sort();
    v
}

#[test]
fn detect_writes_nothing() {
    let f = fx();
    make_db(&f, 1);
    let before = listing(&f.root);
    let _ = run(&f);
    let _ = run(&f);
    assert_eq!(before, listing(&f.root));
}

// Windows: agent files and presence differ on Windows (Package plan).
#[cfg(unix)]
#[test]
fn linux_agent_files_cover_units_autostart_and_xdg() {
    let home = Path::new("/h");
    let xdg = Path::new("/x");
    let v = linux_agent_files(home, Some(xdg), &["a.service", "b.service"], "a.desktop");
    for p in [
        "/h/.config/systemd/user/a.service",
        "/h/.config/systemd/user/b.service",
        "/h/.config/autostart/a.desktop",
        "/x/systemd/user/a.service",
        "/x/autostart/a.desktop",
    ] {
        assert!(v.contains(&PathBuf::from(p)), "missing {p}");
    }
    // A relative XDG_CONFIG_HOME is ignored, as `dirs` ignores it.
    let v = linux_agent_files(home, Some(Path::new("rel")), &["a.service"], "a.desktop");
    assert_eq!(v.len(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn autostart_desktop_file_is_full_runner() {
    let f = fx();
    make_db(&f, 0);
    let d = f.home.join(".config").join("autostart");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("scenery.desktop"), "x").unwrap();
    assert_eq!(run(&f), RunnerPresence::FullRunner);
}

#[cfg(target_os = "linux")]
#[test]
fn unit_under_xdg_config_home_is_full_runner() {
    let f = fx();
    make_db(&f, 0);
    let xdg = f.home.join("alt-config");
    let d = xdg.join("systemd").join("user");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("scenery.service"), "x").unwrap();
    assert_eq!(
        detect_in(&f.root, &f.home, &f.sys, Some(&xdg)),
        RunnerPresence::FullRunner
    );
    assert_eq!(run(&f), RunnerPresence::FreeMode);
}
