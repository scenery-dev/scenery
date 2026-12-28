//! Platform gating for code paths a later plan implements on Windows.
//!
//! A command that has no Windows implementation yet fails with
//! [`WINDOWS_NOT_READY`] instead of doing less than it does on Unix.

/// The single message for a Windows code path that a later plan implements.
pub const WINDOWS_NOT_READY: &str =
    "this command is not available on Windows yet in this build of Scenery";

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows, `Ok(())` elsewhere.
///
/// `what` names the path being refused; it is logged, never shown in place
/// of the message.
#[cfg(windows)]
pub fn require_unix_for_now(what: &str) -> anyhow::Result<()> {
    tracing::debug!(what, "refusing a path not built for Windows yet");
    Err(anyhow::anyhow!(WINDOWS_NOT_READY))
}

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows, `Ok(())` elsewhere.
#[cfg(not(windows))]
pub fn require_unix_for_now(_what: &str) -> anyhow::Result<()> {
    Ok(())
}

/// Refusal when the token user is `S-1-5-18` (LocalSystem).
pub const RUNS_AS_SYSTEM: &str =
    "Scenery runs as the signed-in user, not as SYSTEM. Start it from that user's session.";

/// Refusal when the process runs in session 0 without the opt-in.
pub const IN_SESSION_0: &str = "Scenery needs a signed-in desktop session and does not run in session 0 (a service or an SSH login). Start it from the user's desktop.";

/// The environment variable that lets a session-0 process run. Honoured in
/// every build and logged at `warn`; it never lets SYSTEM run.
pub const ALLOW_SESSION_0_ENV: &str = "SCENERY_ALLOW_SESSION_0";

/// Refusal when the process token is elevated (an administrator window)
/// without the opt-in: every MCP server the daemon starts would run with
/// administrator rights.
pub const RUNS_ELEVATED: &str = "Scenery does not run from an administrator window. Close it and start Scenery from a normal window.";

/// The environment variable that lets an elevated process run. Honoured in
/// every build and logged at `warn`; it never lets SYSTEM run.
pub const ALLOW_ELEVATED_ENV: &str = "SCENERY_ALLOW_ELEVATED";

/// The facts [`refusal_for`] decides on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunContext {
    pub is_system: bool,
    pub session_id: u32,
    pub allow_session_0: bool,
    pub elevated: bool,
    pub allow_elevated: bool,
}

/// Pure rule, testable everywhere. SYSTEM is always refused (checked first,
/// no opt-in); session 0 and an elevated token unless allowed.
pub fn refusal_for(ctx: RunContext) -> Option<&'static str> {
    if ctx.is_system {
        return Some(RUNS_AS_SYSTEM);
    }
    if ctx.session_id == 0 && !ctx.allow_session_0 {
        return Some(IN_SESSION_0);
    }
    if ctx.elevated && !ctx.allow_elevated {
        return Some(RUNS_ELEVATED);
    }
    None
}

/// Windows: the process token is elevated. A failed query counts as
/// elevated, so the refusal fails closed. Unix: false.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    match scenery_ipc::windows_security::current_token_elevated() {
        Ok(elevated) => elevated,
        Err(e) => {
            tracing::warn!(error = %e, "could not read the token elevation; treating it as elevated");
            true
        }
    }
}

/// Windows: the process token is elevated. Unix: false.
#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Windows: the token user is `S-1-5-18`. Unix: false.
///
/// A failed token query counts as SYSTEM, so the refusal fails closed.
#[cfg(windows)]
pub fn is_system_account() -> bool {
    match scenery_ipc::windows_security::current_user_sid_string() {
        Ok(sid) => sid == "S-1-5-18",
        Err(e) => {
            tracing::warn!(error = %e, "could not read the token user; treating it as SYSTEM");
            true
        }
    }
}

/// Windows: the token user is `S-1-5-18`. Unix: false.
#[cfg(not(windows))]
pub fn is_system_account() -> bool {
    false
}

/// Windows: [`refusal_for`] on the token user, the current process's session,
/// the token's elevation and the two opt-ins (`SCENERY_ALLOW_SESSION_0` and
/// `SCENERY_ALLOW_ELEVATED`, each exactly `"1"`). Unix: `None`.
#[cfg(windows)]
pub fn service_context_refusal() -> Option<&'static str> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    let is_system = is_system_account();
    let mut session_id: u32 = 0;
    // SAFETY: GetCurrentProcessId has no preconditions; session_id is a valid
    // out pointer for the duration of the call.
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
    if ok == 0 {
        // Unknown session: treat it as session 0 so the opt-in still decides.
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "could not read the session id; treating it as session 0"
        );
        session_id = 0;
    }
    let ctx = RunContext {
        is_system,
        session_id,
        allow_session_0: std::env::var(ALLOW_SESSION_0_ENV).is_ok_and(|v| v == "1"),
        elevated: !is_system && is_elevated(),
        allow_elevated: std::env::var(ALLOW_ELEVATED_ENV).is_ok_and(|v| v == "1"),
    };
    let refusal = refusal_for(ctx);
    if refusal.is_none() && session_id == 0 {
        tracing::warn!("running in session 0 by explicit opt-in ({ALLOW_SESSION_0_ENV}=1)");
    }
    if refusal.is_none() && ctx.elevated {
        tracing::warn!("running elevated by explicit opt-in ({ALLOW_ELEVATED_ENV}=1)");
    }
    refusal
}

/// Windows: [`refusal_for`] on the token user, session and opt-in. Unix: `None`.
#[cfg(not(windows))]
pub fn service_context_refusal() -> Option<&'static str> {
    None
}

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows until the Files plan's path
/// masking lands; `Ok(())` elsewhere.
///
/// Callers keep the data queued and retry later: nothing is dropped or
/// marked sent because of this error.
#[cfg(windows)]
pub fn require_path_masking_ready(what: &str) -> anyhow::Result<()> {
    tracing::debug!(what, "holding an upload that carries local paths");
    Err(anyhow::anyhow!(WINDOWS_NOT_READY))
}

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows, `Ok(())` elsewhere.
#[cfg(not(windows))]
pub fn require_path_masking_ready(_what: &str) -> anyhow::Result<()> {
    Ok(())
}

/// Whether `e` is (or wraps) a platform hold: the [`WINDOWS_NOT_READY`] text
/// of [`require_path_masking_ready`] or [`require_package_ready`], or a
/// [`PlatformNotReady`] from [`require_client_files_ready`] or
/// [`require_client_config_ready`]. A caller logs it as "held, retried later"
/// instead of as a failure.
pub fn is_platform_hold(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|c| c.is::<PlatformNotReady>() || c.to_string() == WINDOWS_NOT_READY)
}

/// The hold [`require_client_files_ready`] and [`require_client_config_ready`]
/// return on Windows. Displays as [`WINDOWS_NOT_READY`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformNotReady;

impl std::fmt::Display for PlatformNotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(WINDOWS_NOT_READY)
    }
}

impl std::error::Error for PlatformNotReady {}

/// `Err(PlatformNotReady)` on Windows until the Files and Clients plans land;
/// `Ok(())` elsewhere.
///
/// Gates every daemon entry point that works on files outside Scenery's own
/// data folder (AI-client folders and configs: skill, MCP and plugin
/// install, removal, repair, migration, drift and discovery scans) or sends
/// what such work produces. A held entry point does nothing and records
/// nothing as done, so its work is still pending when the gate opens. `what`
/// names the entry point; the first hold of each `what` in a process is
/// logged at `warn`, later ones at `debug`, so a periodic caller does not
/// warn every tick.
#[cfg(windows)]
pub fn require_client_files_ready(what: &'static str) -> Result<(), PlatformNotReady> {
    if first_client_files_hold(what) {
        tracing::warn!(
            entry_point = what,
            "{WINDOWS_NOT_READY}: client file work is held (Files and Clients plans)"
        );
    } else {
        tracing::debug!(entry_point = what, "client file work held");
    }
    Err(PlatformNotReady)
}

/// `Ok(())`: every platform but Windows does its client file work.
#[cfg(not(windows))]
pub fn require_client_files_ready(_what: &'static str) -> Result<(), PlatformNotReady> {
    Ok(())
}

/// `Err(PlatformNotReady)` on Windows until the Clients plan; `Ok(())`
/// elsewhere.
///
/// Holds every write of a client config file (`~/.claude.json` and every
/// other MCP config, Claude Code's `settings.json` and plugin files), the MCP
/// and plugin events, and the legacy `uninstall_claude_skills` clean-up. A
/// held step does nothing and records nothing as done. Same warn-once rule as
/// [`require_client_files_ready`].
#[cfg(windows)]
pub fn require_client_config_ready(what: &'static str) -> Result<(), PlatformNotReady> {
    if first_client_files_hold(what) {
        tracing::warn!(
            entry_point = what,
            "{WINDOWS_NOT_READY}: client config work is held (Clients plan)"
        );
    } else {
        tracing::debug!(entry_point = what, "client config work held");
    }
    Err(PlatformNotReady)
}

/// `Ok(())`: every platform but Windows edits client configs.
#[cfg(not(windows))]
pub fn require_client_config_ready(_what: &'static str) -> Result<(), PlatformNotReady> {
    Ok(())
}

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows until the Package plan;
/// `Ok(())` elsewhere. Holds `scenery uninstall`.
#[cfg(windows)]
pub fn require_package_ready(what: &'static str) -> anyhow::Result<()> {
    tracing::debug!(what, "holding a path the Package plan builds");
    Err(anyhow::anyhow!(WINDOWS_NOT_READY))
}

/// `Ok(())` on every platform but Windows.
#[cfg(not(windows))]
pub fn require_package_ready(_what: &'static str) -> anyhow::Result<()> {
    Ok(())
}

/// The refusal of a command Windows never offers.
pub const NOT_OFFERED_ON_WINDOWS: &str = "This command is not offered on Windows. Scenery on Windows is managed from the Scenery portal and the tray icon.";

/// `Err(anyhow!(NOT_OFFERED_ON_WINDOWS))` on Windows, for good; `Ok(())`
/// elsewhere. `command` is logged, never shown in place of the message.
#[cfg(windows)]
pub fn not_offered_on_windows(command: &str) -> anyhow::Result<()> {
    tracing::debug!(command, "refusing a command not offered on Windows");
    Err(anyhow::anyhow!(NOT_OFFERED_ON_WINDOWS))
}

/// `Ok(())` on every platform but Windows.
#[cfg(not(windows))]
pub fn not_offered_on_windows(_command: &str) -> anyhow::Result<()> {
    Ok(())
}

/// True the first time `what` is held in this process.
#[cfg(windows)]
fn first_client_files_hold(what: &'static str) -> bool {
    use std::collections::BTreeSet;
    use std::sync::{Mutex, OnceLock};
    static HELD: OnceLock<Mutex<BTreeSet<&'static str>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .map(|mut set| set.insert(what))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(is_system: bool, session_id: u32, allow_session_0: bool) -> RunContext {
        RunContext {
            is_system,
            session_id,
            allow_session_0,
            elevated: false,
            allow_elevated: false,
        }
    }

    #[test]
    fn system_is_refused_even_with_opt_in() {
        let mut c = ctx(true, 1, true);
        c.elevated = true;
        c.allow_elevated = true;
        assert_eq!(refusal_for(c), Some(RUNS_AS_SYSTEM));
    }

    #[test]
    fn session_0_is_refused_without_opt_in() {
        assert_eq!(refusal_for(ctx(false, 0, false)), Some(IN_SESSION_0));
    }

    #[test]
    fn session_0_is_allowed_with_opt_in() {
        assert_eq!(refusal_for(ctx(false, 0, true)), None);
    }

    #[test]
    fn desktop_session_is_allowed() {
        assert_eq!(refusal_for(ctx(false, 2, false)), None);
    }

    #[test]
    fn elevated_is_refused_without_opt_in() {
        let mut c = ctx(false, 2, false);
        c.elevated = true;
        assert_eq!(refusal_for(c), Some(RUNS_ELEVATED));
        c.allow_elevated = true;
        assert_eq!(refusal_for(c), None);
    }

    #[test]
    fn session_0_opt_in_does_not_allow_elevated() {
        let mut c = ctx(false, 0, true);
        c.elevated = true;
        assert_eq!(refusal_for(c), Some(RUNS_ELEVATED));
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_has_no_service_refusal_and_no_hold() {
        assert_eq!(service_context_refusal(), None);
        assert!(!is_system_account());
        assert!(!is_elevated());
        assert!(require_path_masking_ready("audit").is_ok());
        assert_eq!(require_client_files_ready("drift scanner"), Ok(()));
        assert_eq!(
            require_client_config_ready("start-up MCP entry push"),
            Ok(())
        );
        assert!(require_package_ready("uninstall").is_ok());
        assert!(not_offered_on_windows("local").is_ok());
    }

    #[test]
    fn a_platform_hold_is_recognised_through_context() {
        let held = anyhow::Error::new(PlatformNotReady).context("pusher: push_mcp");
        assert!(is_platform_hold(&held));
        let text = anyhow::anyhow!(WINDOWS_NOT_READY).context("audit upload");
        assert!(is_platform_hold(&text));
        assert!(!is_platform_hold(&anyhow::anyhow!("disk full")));
    }

    #[cfg(windows)]
    #[test]
    fn new_gates_refuse_on_windows() {
        assert!(require_client_config_ready("t").is_err());
        assert!(require_package_ready("t")
            .unwrap_err()
            .to_string()
            .contains(WINDOWS_NOT_READY));
        assert_eq!(
            not_offered_on_windows("local").unwrap_err().to_string(),
            NOT_OFFERED_ON_WINDOWS
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_holds_client_file_work_and_warns_once_per_entry_point() {
        assert_eq!(
            require_client_files_ready("test entry point"),
            Err(PlatformNotReady)
        );
        assert!(!first_client_files_hold("test entry point"));
        assert!(first_client_files_hold("another test entry point"));
        let e = anyhow::Error::new(PlatformNotReady);
        assert!(is_platform_hold(&e));
        assert_eq!(PlatformNotReady.to_string(), WINDOWS_NOT_READY);
    }
}
