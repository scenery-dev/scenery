//! Three-way answer to "is Scenery here?": nothing, free mode, or a full runner.
//!
//! Looks at files only: agent plist/unit files and a read-only peek at
//! `state.db`. Runs no program, touches no keychain, writes nothing.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

/// What Scenery state exists on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerPresence {
    /// No agent installed and no `state.db`.
    None,
    /// `state.db` exists, with no agent installed and no signed-in session.
    FreeMode,
    /// An agent is installed (with or without `state.db`), or `state.db`
    /// holds at least one session row.
    FullRunner,
}

/// Checked in this order:
/// 1. any Scenery agent file (pkg plist `/Library/LaunchAgents/dev.scenery.agent.plist`,
///    user plist `~/Library/LaunchAgents/dev.scenery.agent.plist`, a brew
///    service plist, the Linux systemd units or autostart entry): FullRunner,
///    whether or not `state.db` exists (a freshly installed runner has none
///    yet);
/// 2. no `state.db`: None;
/// 3. `state.db` with an `auth_tokens` row, or one that cannot be read:
///    FullRunner (the safe answer: free-mode writes refuse); else FreeMode.
pub fn detect(root_dir: &Path, home: &Path) -> RunnerPresence {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    detect_in(
        root_dir,
        home,
        Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
        xdg.as_deref(),
    )
}

/// [`detect`] with the pkg plist path and `$XDG_CONFIG_HOME` injected.
/// `state.db` is opened read-only.
pub(crate) fn detect_in(
    root_dir: &Path,
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> RunnerPresence {
    detect_with(
        root_dir,
        home,
        system_plist,
        xdg_config_home,
        Peek::ReadOnly,
    )
}

/// [`detect_in`] for `scenery scan` and `scenery status`, whose contract is to
/// create or change nothing: `state.db` is opened with
/// [`scenery_core::state::open_read_only_no_new_files`] (plain read-only with
/// a 100 ms busy timeout, immutable only when no `-wal` file exists), so no
/// journal, `-wal` or `-shm` file is created and a peek honors a writing
/// daemon's lock. A peek that fails answers FullRunner, the safe side.
pub(crate) fn detect_in_immutable(
    root_dir: &Path,
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> RunnerPresence {
    detect_with(
        root_dir,
        home,
        system_plist,
        xdg_config_home,
        Peek::Immutable,
    )
}

#[derive(Clone, Copy)]
enum Peek {
    ReadOnly,
    Immutable,
}

fn detect_with(
    root_dir: &Path,
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
    peek: Peek,
) -> RunnerPresence {
    if agent_installed(home, system_plist, xdg_config_home) {
        return RunnerPresence::FullRunner;
    }
    let state_db = root_dir.join("state.db");
    if !state_db.exists() {
        return RunnerPresence::None;
    }
    if has_session_or_unreadable(&state_db, peek) {
        RunnerPresence::FullRunner
    } else {
        RunnerPresence::FreeMode
    }
}

/// Any Scenery agent file (ours, the pkg's or a brew one). Files only.
pub(crate) fn agent_installed(
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> bool {
    own_agent_installed(home, xdg_config_home)
        || foreign_agent_installed(home, system_plist, xdg_config_home)
}

/// The per-user agent `scenery daemon install` writes (macOS
/// `dev.scenery.agent.plist`; Linux its systemd unit or autostart entry).
fn own_agent_installed(home: &Path, xdg_config_home: Option<&Path>) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = xdg_config_home;
        home.join("Library")
            .join("LaunchAgents")
            .join(super::macos::PLIST_FILENAME)
            .exists()
    }
    #[cfg(target_os = "linux")]
    {
        use super::linux::{DESKTOP_FILENAME, SERVICE_NAME};
        linux_agent_files(home, xdg_config_home, &[SERVICE_NAME], DESKTOP_FILENAME)
            .iter()
            .any(|p| p.exists())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, xdg_config_home);
        false
    }
}

/// An agent `scenery daemon uninstall` does not own: the pkg's system agent
/// or a `brew services` one. Files only.
pub(crate) fn foreign_agent_installed(
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> bool {
    if system_plist.exists() {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = xdg_config_home;
        let dir = home.join("Library").join("LaunchAgents");
        super::macos::BREW_PLIST_FILENAMES
            .iter()
            .any(|f| dir.join(f).exists())
    }
    #[cfg(target_os = "linux")]
    {
        use super::linux::BREW_SERVICE_NAME;
        linux_agent_files(home, xdg_config_home, &[BREW_SERVICE_NAME], "")
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == BREW_SERVICE_NAME))
            .any(|p| p.exists())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, xdg_config_home);
        false
    }
}

/// Which kind of agent installed Scenery here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallKind {
    Pkg,
    Brew,
    UserAgent,
}

/// First match: the pkg's system plist, then a brew service, then the
/// per-user agent `scenery daemon install` writes. Files only.
pub(crate) fn install_kind(
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> Option<InstallKind> {
    if system_plist.exists() {
        return Some(InstallKind::Pkg);
    }
    if foreign_agent_installed(home, system_plist, xdg_config_home) {
        return Some(InstallKind::Brew);
    }
    own_agent_installed(home, xdg_config_home).then_some(InstallKind::UserAgent)
}

/// The agent file behind `kind` (for `scenery doctor` to name). Files only;
/// `None` when the file cannot be found (it was just removed).
pub(crate) fn install_agent_path(
    kind: InstallKind,
    home: &Path,
    system_plist: &Path,
    xdg_config_home: Option<&Path>,
) -> Option<std::path::PathBuf> {
    if kind == InstallKind::Pkg {
        return Some(system_plist.to_path_buf());
    }
    #[cfg(target_os = "macos")]
    {
        let _ = xdg_config_home;
        let dir = home.join("Library").join("LaunchAgents");
        let names: Vec<&str> = match kind {
            InstallKind::Brew => super::macos::BREW_PLIST_FILENAMES.to_vec(),
            _ => vec![super::macos::PLIST_FILENAME],
        };
        names.iter().map(|n| dir.join(n)).find(|p| p.exists())
    }
    #[cfg(target_os = "linux")]
    {
        use super::linux::{BREW_SERVICE_NAME, DESKTOP_FILENAME, SERVICE_NAME};
        let files = if kind == InstallKind::Brew {
            linux_agent_files(home, xdg_config_home, &[BREW_SERVICE_NAME], "")
        } else {
            linux_agent_files(home, xdg_config_home, &[SERVICE_NAME], DESKTOP_FILENAME)
        };
        files.into_iter().find(|p| {
            p.exists()
                && (kind != InstallKind::Brew
                    || p.file_name().is_some_and(|n| n == BREW_SERVICE_NAME))
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, xdg_config_home);
        None
    }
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
fn has_session_or_unreadable(state_db: &Path, peek: Peek) -> bool {
    let opened = match peek {
        Peek::ReadOnly => Connection::open_with_flags(
            state_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ),
        Peek::Immutable => scenery_core::state::open_read_only_no_new_files(state_db),
    };
    let rows = opened.and_then(|c| {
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
