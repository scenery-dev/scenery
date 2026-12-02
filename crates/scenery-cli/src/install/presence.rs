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
pub fn detect(root_dir: &Path, home: &Path) -> RunnerPresence {
    detect_in(
        root_dir,
        home,
        Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
    )
}

fn detect_in(root_dir: &Path, home: &Path, system_plist: &Path) -> RunnerPresence {
    let state_db = root_dir.join("state.db");
    if !state_db.exists() {
        return RunnerPresence::None;
    }
    if agent_installed(home, system_plist) || has_session_or_unreadable(&state_db) {
        RunnerPresence::FullRunner
    } else {
        RunnerPresence::FreeMode
    }
}

fn agent_installed(home: &Path, system_plist: &Path) -> bool {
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
        use super::linux::{BREW_SERVICE_NAME, SERVICE_NAME};
        let dir = home.join(".config").join("systemd").join("user");
        if dir.join(SERVICE_NAME).exists() || dir.join(BREW_SERVICE_NAME).exists() {
            return true;
        }
    }
    let _ = home;
    false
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
