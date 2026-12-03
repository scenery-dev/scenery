//! Three-way answer to "is Scenery here?": nothing, free mode, or a full runner.
//!
//! Looks at files only: agent plist/unit files and a read-only peek at
//! `state.db`. Runs no program, touches no keychain, writes nothing.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

/// What Scenery state exists on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerPresence {
    /// No `state.db`.
    None,
    /// `state.db` exists, with no agent installed and no signed-in session.
    FreeMode,
    /// An agent is installed, or `state.db` holds at least one session row.
    FullRunner,
}

/// FullRunner: any Scenery agent is installed (pkg plist
/// `/Library/LaunchAgents/dev.scenery.agent.plist`, user plist
/// `~/Library/LaunchAgents/com.scenery.agent.plist`, a brew service plist, or
/// the Linux systemd unit), or `state.db` has at least one `auth_tokens` row.
/// FreeMode: `state.db` exists and none of the above. None: no `state.db`.
///
/// A `state.db` that cannot be read counts as FullRunner, the safe answer
/// (free-mode writes refuse).
// The `scenery local` commands (Task 7) call this; uninstall injects the
// system plist path through `detect_in`.
#[allow(dead_code)]
pub fn detect(root_dir: &Path, home: &Path) -> RunnerPresence {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    detect_in(
        root_dir,
        home,
        Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
        xdg.as_deref(),
    )
}

pub(crate) fn detect_in(
    root_dir: &Path,
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> RunnerPresence {
    let state_db = root_dir.join("state.db");
    if !state_db.exists() {
        return RunnerPresence::None;
    }
    if agent_installed(home, system_plist, xdg_config_home) || has_session_or_unreadable(&state_db)
    {
        RunnerPresence::FullRunner
    } else {
        RunnerPresence::FreeMode
    }
}

fn agent_installed(home: &Path, system_plist: &Path, xdg_config_home: Option<&Path>) -> bool {
    if system_plist.exists() {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use super::macos::{BREW_PLIST_FILENAMES, PLIST_FILENAME};
        let dir = home.join("Library").join("LaunchAgents");
        if dir.join(PLIST_FILENAME).exists()
            || BREW_PLIST_FILENAMES.iter().any(|f| dir.join(f).exists())
        {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    {
        use super::linux::{BREW_SERVICE_NAME, DESKTOP_FILENAME, SERVICE_NAME};
        if linux_agent_files(
            home,
            xdg_config_home,
            &[SERVICE_NAME, BREW_SERVICE_NAME],
            DESKTOP_FILENAME,
        )
        .iter()
        .any(|p| p.exists())
        {
            return true;
        }
    }
    let _ = (home, xdg_config_home);
    false
}

/// Every file whose presence means a Linux agent is installed: the systemd
/// user units and the XDG autostart entry, under `home/.config` and, when set
/// and absolute, `$XDG_CONFIG_HOME` (which `dirs::config_dir()` honors at
/// install time). Pure so it is testable on any platform.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_agent_files(
    home: &Path,
    xdg_config_home: Option<&Path>,
    unit_names: &[&str],
    desktop_name: &str,
) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![home.join(".config")];
    if let Some(x) = xdg_config_home.filter(|x| x.is_absolute()) {
        dirs.push(x.to_path_buf());
    }
    let mut out = Vec::new();
    for d in dirs {
        for n in unit_names {
            out.push(d.join("systemd").join("user").join(n));
        }
        out.push(d.join("autostart").join(desktop_name));
    }
    out
}

/// True when `auth_tokens` has a row, or the db cannot be read at all.
fn has_session_or_unreadable(state_db: &Path) -> bool {
    let rows = Connection::open_with_flags(
        state_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .and_then(|c| {
        c.busy_timeout(std::time::Duration::from_millis(100))?;
        c.query_row("SELECT COUNT(*) FROM auth_tokens", [], |r| {
            r.get::<_, i64>(0)
        })
    });
    match rows {
        Ok(n) => n > 0,
        Err(_) => true,
    }
}

#[cfg(test)]
#[path = "presence_tests.rs"]
mod presence_tests;
