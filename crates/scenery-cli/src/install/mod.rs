//! Platform-appropriate daemon install/uninstall handlers.
//!
//! Provides four public entry points used by the CLI handlers:
//! - [`install`] — writes the auto-start unit and starts the daemon now.
//! - [`uninstall`] — stops the daemon and removes the auto-start unit.
//! - [`ensure_installed`] — idempotent; installs only when not already installed.
//! - [`status`] — returns [`InstallStatus`] for `doctor` reporting.
//!
//! Platform dispatch happens inside each function via `#[cfg]`; callers see a
//! single cross-platform API. Windows is deferred — the seam is clean because
//! the cfg gates are per-function, not wrapping the whole module.

use anyhow::Result;

#[cfg(target_os = "macos")]
pub mod macos;

pub mod presence;
pub use presence::RunnerPresence;

#[cfg(target_os = "linux")]
pub mod linux;

/// Escape hatch for the `HOME`-override gate in [`install`]: set to any
/// non-empty value to skip the check.
///
/// The gate exists to catch Homebrew's `post_install` sandbox (see
/// `home_is_overridden`'s docs), but a handful of setups deliberately run
/// with `HOME` pointed away from the invoking user's passwd entry —
/// containers that set `HOME` themselves, or a deliberate `sudo -u other`
/// install on behalf of a service account. Those are legitimate; this var
/// lets them opt out of the gate explicitly rather than silently disabling
/// it.
#[cfg(unix)]
pub const ALLOW_HOME_MISMATCH_ENV: &str = "SCN_ALLOW_HOME_MISMATCH";

// ── Public types ──────────────────────────────────────────────────────────────

/// Result of [`status`], consumed by the `doctor` command.
// No service manager is wired up on Windows yet, so only `NotInstalled` is
// built there.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStatus {
    /// No auto-start unit file found.
    NotInstalled,
    /// Unit file is present but the daemon socket is not reachable.
    InstalledNotRunning {
        /// Absolute path to the unit file (plist or .service).
        unit_path: String,
    },
    /// Unit file is present and the daemon socket is reachable.
    InstalledAndRunning {
        /// Absolute path to the unit file (plist or .service).
        unit_path: String,
    },
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Whether `install`/`ensure_installed` should proceed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InstallDecision {
    Proceed,
    RefusePkgManaged,
}

pub(crate) fn install_decision(pkg_managed: bool) -> InstallDecision {
    if pkg_managed {
        InstallDecision::RefusePkgManaged
    } else {
        InstallDecision::Proceed
    }
}

/// Printed when the pkg manages the daemon; no per-user agent is installed.
#[cfg(target_os = "macos")]
pub use macos::PKG_MANAGED_INSTALL_MSG;

/// Install the platform auto-start unit and start the daemon immediately.
///
/// Idempotent: if the unit is already installed and running this is a no-op
/// (prints a notice and returns `Ok`). If it is installed but not running, the
/// daemon is restarted.
pub fn install() -> Result<()> {
    if install_decision(scenery_core::pkg_mode::is_pkg_managed())
        == InstallDecision::RefusePkgManaged
    {
        #[cfg(target_os = "macos")]
        println!("{PKG_MANAGED_INSTALL_MSG}");
        return Ok(());
    }

    // Refuse to "install" into an overridden HOME (Homebrew `post_install`
    // sandbox, most commonly). Both platform installers below resolve their
    // unit path from HOME — macOS via `dirs::home_dir()`, Linux via
    // `dirs::config_dir()` — so writing the unit into a HOME that isn't this
    // user's real home writes it somewhere the service manager never reads,
    // then reports success on a unit that's about to vanish. Only `install`
    // is gated: `uninstall`/`status`/`restart` don't write anything into
    // HOME that matters here, and `ensure_installed` calls `install` so it
    // inherits this for free.
    check_home_not_overridden()?;

    #[cfg(target_os = "macos")]
    return macos::install();

    #[cfg(target_os = "linux")]
    return linux::install();

    // Windows: start at sign-in is the installer's job (a later plan).
    #[cfg(windows)]
    return Err(anyhow::anyhow!(scenery_core::platform::WINDOWS_NOT_READY));

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    anyhow::bail!(
        "scenery daemon install is not yet supported on this platform \
         (macOS and Linux only)"
    )
}

/// What [`uninstall`] did.
// Never built on Windows yet: `uninstall` always fails there.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRemoval {
    Removed,
    NothingToRemove,
}

/// Removes only the per-user agent `scenery daemon install` created
/// (macOS `~/Library/LaunchAgents/dev.scenery.agent.plist`, Linux its systemd
/// unit or autostart entry) and stops the daemon it runs. Never the pkg or
/// brew agent, never state. Prints its progress lines to stdout.
pub fn uninstall() -> Result<AgentRemoval> {
    uninstall_to(&mut std::io::stdout())
}

/// [`uninstall`] with its progress lines written to `out` (`io::sink()` for
/// `scenery daemon uninstall --json`, whose stdout is the JSON only).
pub fn uninstall_to(out: &mut dyn std::io::Write) -> Result<AgentRemoval> {
    #[cfg(target_os = "macos")]
    return macos::uninstall_to(out);

    #[cfg(target_os = "linux")]
    return linux::uninstall_to(out);

    // Windows: start at sign-in is the installer's job (a later plan).
    #[cfg(windows)]
    {
        let _ = out;
        Err(anyhow::anyhow!(scenery_core::platform::WINDOWS_NOT_READY))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = out;
        anyhow::bail!(
            "scenery daemon uninstall is not yet supported on this platform \
             (macOS and Linux only)"
        )
    }
}

/// Stop and deregister `brew services`' own unit for this formula
/// (`sh.brew.scenery` / `homebrew.mxcl.scenery` on macOS, `sh.brew.scenery.service` on Linux), which
/// [`uninstall`] does not touch. Returns whether there was anything to stop.
pub fn stop_brew_service() -> Result<bool> {
    #[cfg(target_os = "macos")]
    return macos::stop_brew_service();

    #[cfg(target_os = "linux")]
    return linux::stop_brew_service();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(false)
}

/// Whether the agent's job is loaded (macOS: `launchctl print`; Linux has no
/// separate load step, so `true`).
// Windows restarts without an agent (`daemon_restart::decide_windows`).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn agent_loaded() -> bool {
    #[cfg(target_os = "macos")]
    return macos::agent_loaded();

    #[cfg(not(target_os = "macos"))]
    true
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn macos_restart_with_for_tests(
    plan: &crate::daemon_restart::RestartPlan,
    launchctl: &dyn Fn(&[&str]) -> Result<()>,
) -> Result<()> {
    macos::restart_with(plan, launchctl)
}

/// Restart the daemon in place: kills the running process and starts a fresh
/// one without rewriting the unit file. Useful for picking up a new auth
/// token, env vars, or to recover from a stuck state. `plan` says which
/// `launchctl` calls on macOS; Linux restarts its systemd user unit.
// Windows restarts without an agent (`daemon_restart::decide_windows`).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn restart_agent(plan: &crate::daemon_restart::RestartPlan) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::restart_with(plan, &macos::run_launchctl)
    }

    #[cfg(target_os = "linux")]
    {
        let _ = plan;
        linux::restart()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = plan;
        anyhow::bail!(
            "scenery daemon restart is not yet supported on this platform \
             (macOS and Linux only)"
        )
    }
}

/// Idempotent install: install only when the unit is not already present.
///
/// Used by `mcp setup` to provision the daemon transparently. Never errors if
/// the daemon is already running.
pub fn ensure_installed() -> Result<()> {
    if install_decision(scenery_core::pkg_mode::is_pkg_managed())
        == InstallDecision::RefusePkgManaged
    {
        #[cfg(target_os = "macos")]
        println!("{PKG_MANAGED_INSTALL_MSG}");
        return Ok(());
    }
    // Runs before the status check on purpose: after a `brew upgrade` race
    // our own duplicate unit can be the one running the daemon, so status()
    // says "installed and running" and install() — where this check also
    // lives — would never be reached.
    #[cfg(target_os = "linux")]
    if linux::reconcile_competing_manager()? {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if macos::reconcile_competing_manager()? {
        return Ok(());
    }

    match status()? {
        InstallStatus::NotInstalled => {
            install()?;
        }
        InstallStatus::InstalledNotRunning { .. } => {
            // Unit exists but daemon is not up — attempt a start.
            install()?;
        }
        InstallStatus::InstalledAndRunning { .. } => {
            // Already good. Nothing to do.
        }
    }
    Ok(())
}

/// Return the current install and running state of the daemon agent.
pub fn status() -> Result<InstallStatus> {
    #[cfg(target_os = "macos")]
    return macos::status();

    #[cfg(target_os = "linux")]
    return linux::status();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(InstallStatus::NotInstalled)
}

// ── HOME-override guard ──────────────────────────────────────────────────────
//
// Homebrew's `post_install` runs with HOME pointed at a throwaway sandbox
// directory it deletes seconds later. Both platform installers resolve their
// unit path from HOME (`dirs::config_dir()` on Linux, `dirs::home_dir()` on
// macOS), so a real `daemon install` under that sandbox wrote the systemd
// unit into a tree that no longer existed by the time anything went looking
// for it — while printing "Wrote systemd user unit: …" and "Systemd user
// unit enabled and started" right after. The second line wasn't a lie:
// `systemctl --user` keys off XDG_RUNTIME_DIR, not HOME, so it genuinely
// started whatever unit already happened to be registered. The first line
// was: the file it just wrote was never in a place systemd (or Launchd) will
// ever read again. Net effect, live on a real `brew upgrade`: Homebrew never
// installed a working auto-start unit, while reporting that it did. This
// guard turns that into a hard error before any file gets written, rather
// than a print-and-continue.

/// Pure decision: has `HOME` been overridden away from the current user's
/// real home directory?
///
/// `env_home` is the raw `HOME` environment variable; `passwd_home` is the
/// `pw_dir` field from the password database entry for the current uid (see
/// [`passwd_home_dir`]) — a lookup that does not go through `HOME` at all,
/// so it reflects the *real* home directory regardless of what the process
/// environment claims.
///
/// - Both `Some` and they differ (after trimming a single trailing `/` from
///   each, so `/home/x` and `/home/x/` count as equal) → `true`.
/// - Either side is `None`, or they're equal → `false`. This is deliberately
///   conservative: when we can't determine the real home (odd NSS setup, no
///   `HOME` set at all), we must not block the install on a guess.
///
/// Compares the raw strings only — does not canonicalize. A symlinked home
/// directory must not be treated as an override just because one path is a
/// symlink and the other its target; the caller may canonicalize both sides
/// first (see `check_home_not_overridden`) when it can do so without
/// failing, and fall back to these raw values otherwise.
#[cfg(unix)]
pub(crate) fn home_is_overridden(env_home: Option<&str>, passwd_home: Option<&str>) -> bool {
    match (env_home, passwd_home) {
        (Some(env), Some(passwd)) => {
            env.strip_suffix('/').unwrap_or(env) != passwd.strip_suffix('/').unwrap_or(passwd)
        }
        _ => false,
    }
}

/// Look up the current user's home directory from the password database
/// (`getpwuid(getuid())`), independent of the `HOME` environment variable —
/// this is the "ground truth" [`home_is_overridden`] compares `HOME`
/// against.
///
/// Returns `None` when the uid has no passwd entry or its `pw_dir` is null
/// (both effectively "unknown," not "overridden" — see
/// `home_is_overridden`'s conservative-fallback rule).
#[cfg(unix)]
pub(crate) fn passwd_home_dir() -> Option<String> {
    // SAFETY: getuid() cannot fail. getpwuid() returns either a null
    // pointer or a pointer to a struct passwd owned by libc (static/TLS
    // storage) that stays valid until the next passwd-database call on this
    // thread; nothing else in this block calls into libc's passwd/group
    // APIs, and the CStr is copied into an owned String before the block
    // ends, so nothing borrowed from it escapes.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            return None;
        }
        let pw_dir = (*pw).pw_dir;
        if pw_dir.is_null() {
            return None;
        }
        Some(
            std::ffi::CStr::from_ptr(pw_dir)
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Gate for [`install`]: refuse to proceed when `HOME` has been overridden
/// away from the real home directory, unless [`ALLOW_HOME_MISMATCH_ENV`] is
/// set.
#[cfg(unix)]
fn check_home_not_overridden() -> Result<()> {
    if std::env::var_os(ALLOW_HOME_MISMATCH_ENV).is_some_and(|v| !v.is_empty()) {
        return Ok(());
    }

    let env_home = std::env::var("HOME").ok();
    let passwd_home = passwd_home_dir();

    // Prefer comparing canonical forms so a symlinked home (e.g. macOS's
    // /Users -> /System/Volumes/Data/Users) isn't mistaken for an override.
    // Only use the canonical forms when *both* sides resolve — a HOME that
    // doesn't exist (the Homebrew sandbox case, or just a typo) must still
    // be compared, not silently ignored because canonicalize() errored.
    let canonical = match (&env_home, &passwd_home) {
        (Some(e), Some(p)) => match (
            scenery_core::path_key::canonical(std::path::Path::new(e)),
            scenery_core::path_key::canonical(std::path::Path::new(p)),
        ) {
            (Ok(e), Ok(p)) => Some((
                e.to_string_lossy().into_owned(),
                p.to_string_lossy().into_owned(),
            )),
            _ => None,
        },
        _ => None,
    };
    let (cmp_env, cmp_passwd): (Option<&str>, Option<&str>) = match &canonical {
        Some((e, p)) => (Some(e.as_str()), Some(p.as_str())),
        None => (env_home.as_deref(), passwd_home.as_deref()),
    };

    if home_is_overridden(cmp_env, cmp_passwd) {
        anyhow::bail!(
            "refusing to install: HOME is {} but this user's home is {}. \
             The auto-start unit would be written somewhere the service \
             manager never reads, so the install would silently do \
             nothing. Re-run with the correct HOME, or set \
             {ALLOW_HOME_MISMATCH_ENV}=1 to override.",
            env_home.unwrap_or_default(),
            passwd_home.unwrap_or_default(),
        );
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_home_not_overridden() -> Result<()> {
    Ok(())
}

// ── Shared helpers ────────────────────────────────────────────────────────────

/// Return the binary path that should be written into the auto-start unit.
///
/// When the current executable lives inside a Homebrew Cellar directory (e.g.
/// `/opt/homebrew/Cellar/scenery/1.0.45/bin/scenery` or
/// `/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.45/bin/scenery`),
/// rewrite to the unversioned symlink directory so that `brew upgrade`
/// automatically picks up the new binary without re-running `daemon install`.
///
/// For any other install location (manual, cargo install, etc.) the
/// `std::env::current_exe()` result is returned unchanged.
#[cfg(unix)]
pub(crate) fn resolve_daemon_bin_path() -> Result<std::path::PathBuf> {
    use anyhow::Context;
    let exe = std::env::current_exe().context("failed to resolve current binary path")?;
    Ok(scenery_core::binary_path::rewrite_homebrew_cellar_to_symlink(&exe))
}

/// Probe, **instantaneously**, whether the daemon Unix socket at
/// `socket_path` is currently accepting connections.
///
/// This is a *single-shot* blocking connect (`scenery_ipc::blocking`) — it
/// does not wait or retry. `timeout_ms` is **not** a wait budget: it only sets a read timeout
/// on the stream *after* a successful connect (so a later read on that
/// stream doesn't block forever). On the failure path — nothing listening
/// yet, which is the common case right after a service start — `timeout_ms`
/// has no effect whatsoever and this returns `false` immediately.
///
/// Callers that need to wait for the socket to come up (e.g. right after
/// starting the daemon) must poll this in a loop — see [`wait_for_socket`].
/// This raw probe is what `status()` on both platforms wants: an honest
/// instantaneous read of "is anything there right now."
pub(crate) fn socket_is_reachable(socket_path: &str, timeout_ms: u64) -> bool {
    let Ok(endpoint) = scenery_ipc::Endpoint::from_override(socket_path) else {
        return false;
    };
    // The timeout becomes the stream's read/write timeout after a successful
    // connect; it is not applied to the connect itself.
    scenery_ipc::blocking::Stream::connect(&endpoint, std::time::Duration::from_millis(timeout_ms))
        .is_ok()
}

/// Poll [`socket_is_reachable`] on a short interval until `socket_path`
/// accepts a connection or `timeout` elapses.
///
/// Unlike `socket_is_reachable`'s `timeout_ms` parameter (a post-connect
/// read timeout, not a wait — see its doc comment), this is a real bounded
/// wait: it is what install paths need right after starting the daemon,
/// where the socket is not expected to exist yet for at least a few hundred
/// milliseconds (tokio init + `state.db` open + bind).
// Both `linux.rs` and `macos.rs` call this outside of the `#[cfg(test)]`
// module below (macOS: waiting for Homebrew's job to come up after a
// bootstrap/kickstart recovery — see `macos::install`'s competing-manager
// guard).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn wait_for_socket(socket_path: &str, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if socket_is_reachable(socket_path, 200) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// ── Linux systemd decision logic (pure; lives here so `cargo test` can reach ──
// ── it — `linux.rs` is `#[cfg(target_os = "linux")]` and does not compile on ──
// ── the macOS host this is developed on). ──────────────────────────────────

/// Coarse state of the `scenery.service` systemd user unit, as read
/// from `systemctl --user show <unit> -p ActiveState -p SubState`.
///
/// `AutoRestart` is its own variant (not folded into `Activating`) because it
/// is the state that matters most here: `SubState=auto-restart` is reported
/// with `ActiveState=activating`, but it means systemd is mid-crash-loop on
/// the unit, not freshly starting it — a materially different situation for
/// [`unit_is_healthy`] and for the diagnostic message `install_systemd`
/// prints when the unit never comes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum SystemdState {
    /// `ActiveState=active` (and not auto-restarting).
    Active,
    /// `ActiveState=activating`, genuinely starting up (not auto-restart).
    Activating,
    /// `SubState=auto-restart` — systemd is between crash-loop restarts.
    AutoRestart,
    /// `ActiveState=failed`.
    Failed,
    /// `ActiveState=inactive` (or `dead`) — unit is not running at all.
    Inactive,
    /// Anything else, or the state could not be determined (systemctl
    /// missing, unit absent, unparseable output).
    Unknown,
}

/// Given the raw contents of `/proc/<pid>/cgroup`, report whether that
/// process belongs to the named systemd unit (e.g.
/// `"scenery.service"`).
///
/// Handles the cgroup v2 single-line shape:
/// `0::/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service`
/// as well as cgroup v1's multi-line `N:controller:/path` form. A unit name
/// only counts as a match when it is a **complete path segment** (bounded by
/// `/` or end-of-line) — a plain substring search would be fooled by, e.g.,
/// a sibling unit or a user-chosen path component that happens to contain
/// the service name as infix text.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn cgroup_is_service(cgroup_file_contents: &str, service_name: &str) -> bool {
    cgroup_file_contents
        .lines()
        .any(|line| line.split('/').any(|segment| segment == service_name))
}

// ── Competing-service-manager detection (pure; shared by both platform ───────
// ── installers, same reason as the block above: `mcp setup`/`daemon install` ─
// ── must never write and enable `scenery.service` (or the macOS ────
// ── LaunchAgent) when a *different* service-manager entry — most commonly ───
// ── `brew services` (`sh.brew.scenery.service` on Linux, ────────────────
// ── `homebrew.mxcl.scenery` on macOS) — is already running a healthy ─────
// ── daemon. Two such units both `Restart=always`/`KeepAlive: true` on the ───
// ── same single-instance socket lock is a permanent crash-restart loop for ──
// ── whichever one loses the race: it can never acquire the lock, so it ──────
// ── exits 1, systemd/launchd brings it right back, forever. ──────────────────

/// Given the raw contents of `/proc/<pid>/cgroup`, return the name of the
/// systemd unit that *directly* owns the process — i.e. the **final** path
/// segment on a line, when that segment itself ends in `.service` — or
/// `None` if the process's immediate cgroup leaf is something else (most
/// commonly a `.scope`, e.g. a bare login-session process, or a `.slice`).
///
/// Deliberately checks only the trailing segment, not "any segment" like
/// [`cgroup_is_service`]: every cgroup path under `systemd --user` has
/// `user@<uid>.service` as an *ancestor* slice member (the user manager
/// itself), so scanning every segment for anything ending in `.service`
/// would misreport a plain terminal shell — cgrouped under
/// `.../user@1000.service/app.slice/vte-spawn-abc.scope` — as being "owned"
/// by `user@1000.service`. Only the leaf segment tells us which unit (if
/// any) actually started this specific process.
///
/// Unlike `cgroup_is_service` (which tests membership in one *named* unit),
/// this extracts whichever unit the process actually belongs to, so a caller
/// can compare it against "is this unit ours?" without knowing the other
/// unit's name in advance — exactly what's needed to recognize an unknown
/// competing manager (e.g. `sh.brew.scenery.service`) rather than only a
/// specific one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn cgroup_owning_service(cgroup_file_contents: &str) -> Option<String> {
    cgroup_file_contents.lines().find_map(|line| {
        let last_segment = line.rsplit('/').find(|s| !s.is_empty())?;
        if last_segment.ends_with(".service") {
            Some(last_segment.to_string())
        } else {
            None
        }
    })
}

/// Given the raw value of a systemd unit's `ExecStart=` directive (e.g.
/// `/home/linuxbrew/.linuxbrew/opt/scenery/bin/scenery daemon run
/// --foreground`), report whether it runs `scenery daemon run`.
///
/// Matches **positionally** on the whitespace-split command line, mirroring
/// [`cmdline_is_daemon_run`]'s argv-position matching and for the same
/// reason: the first token's file-name component must be exactly
/// `scenery`, the second exactly `daemon`, the third exactly `run`.
/// Trailing args (`--foreground`, etc.) are ignored. This deliberately
/// excludes `daemon install`/`daemon restart` (a competing *installer*
/// invocation, not a competing *running* daemon) and tolerates both a bare
/// name and an absolute path in the first token.
///
/// A plain substring search (`contains("scenery") && contains("daemon")
/// && contains("run")`) would be fooled by an unrelated unit whose
/// `ExecStart` happens to mention those words in some other order or
/// position — the same class of bug `cmdline_is_daemon_run`'s doc comment
/// describes for `/proc/<pid>/cmdline` matching.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn exec_start_is_daemon_run(exec_start: &str) -> bool {
    let tokens = split_exec_start(exec_start);
    let mut tokens = tokens.iter().map(String::as_str);
    let Some(argv0) = tokens.next() else {
        return false;
    };
    // systemd allows special-executable prefixes before the path
    // (`-`, `@`, `+`, `!`, `!!`, `:`); they aren't part of the program name.
    let argv0 = argv0.trim_start_matches(['-', '@', '+', '!', ':']);
    let argv0_name = std::path::Path::new(argv0)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(argv0);
    if argv0_name != "scenery" {
        return false;
    }
    tokens.next() == Some("daemon") && tokens.next() == Some("run")
}

/// Split an `ExecStart=` value into argv the way systemd does for the cases
/// we care about: whitespace separates words, and single or double quotes
/// group a word (and are removed). `brew services` quotes every element,
/// e.g. `"/home/linuxbrew/.../scenery" "daemon" "run" "--foreground"`.
/// A leading exec prefix stays attached to the first word, as in systemd.
fn split_exec_start(exec_start: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in exec_start.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                in_word = true;
            }
            None if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            None => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Tolerantly extract the value of a unit file's `ExecStart=` directive.
///
/// Returns `None` when the file has no such line — never an error; an
/// unparseable or unexpected unit (not one of ours or Homebrew's) is simply
/// not a daemon-run candidate, not a failure.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_exec_start_from_unit_file(unit_file_contents: &str) -> Option<String> {
    for line in unit_file_contents.lines() {
        if let Some(value) = line.trim().strip_prefix("ExecStart=") {
            return Some(value.to_string());
        }
    }
    None
}

/// Coarse classification of a systemd unit's **installed** state, as read
/// from `systemctl --user show -p UnitFileState <unit>` — independent of
/// whether the unit is currently *running* ([`SystemdState`], which answers
/// a different question). This is the signal that survives the gap the
/// `find_other_owning_daemon_unit` fix below closes: a unit can be
/// momentarily `Inactive` (mid-restart, just upgraded) while still being the
/// thing that owns the daemon, because it will come back — `UnitFileState`
/// doesn't flicker the way `ActiveState` does.
///
/// Every value systemd can report collapses to one of these seven; anything
/// unrecognized (a future systemd value, unparseable `show` output, or the
/// property simply absent) becomes [`UnitFileState::Other`], which
/// [`unit_file_state_counts_as_owner`] conservatively treats as *not*
/// enabled — "cannot tell" must never be mistaken for "this unit owns it."
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum UnitFileState {
    /// Enabled persistently (survives reboot) — the normal `brew services
    /// start` / `systemctl --user enable` outcome.
    Enabled,
    /// Enabled for this boot/session only.
    EnabledRuntime,
    /// Symlinked into the unit search path without a full `[Install]`
    /// enable (e.g. `systemctl --user link`).
    Linked,
    /// Same as `Linked`, runtime-only.
    LinkedRuntime,
    /// Explicitly disabled — the user (or a prior uninstall) turned this
    /// unit off. Must NOT count as ownership: a disabled competing unit is
    /// exactly the box where *our* unit is legitimately needed.
    Disabled,
    /// Masked — symlinked to `/dev/null`, refuses to start at all. Same
    /// non-ownership treatment as `Disabled`.
    Masked,
    /// Anything else, including "couldn't determine" — see the enum doc
    /// comment's conservative-fallback rule.
    Other,
}

/// Parse a raw `UnitFileState=` value (as it appears after the `=` in
/// `systemctl --user show -p UnitFileState <unit>` output, already
/// trimmed of the key and surrounding whitespace) into a [`UnitFileState`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_unit_file_state(raw: &str) -> UnitFileState {
    match raw.trim() {
        "enabled" => UnitFileState::Enabled,
        "enabled-runtime" => UnitFileState::EnabledRuntime,
        "linked" => UnitFileState::Linked,
        "linked-runtime" => UnitFileState::LinkedRuntime,
        "disabled" => UnitFileState::Disabled,
        "masked" | "masked-runtime" => UnitFileState::Masked,
        _ => UnitFileState::Other,
    }
}

/// Does this [`UnitFileState`] count as "installed and enabled" for the
/// purposes of daemon ownership? `Enabled`/`EnabledRuntime`/`Linked`/
/// `LinkedRuntime` do; `Disabled`/`Masked`/`Other` do not. See
/// [`find_other_owning_daemon_unit`] for how this combines with
/// [`SystemdState`] to decide ownership overall.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn unit_file_state_counts_as_owner(state: UnitFileState) -> bool {
    matches!(
        state,
        UnitFileState::Enabled
            | UnitFileState::EnabledRuntime
            | UnitFileState::Linked
            | UnitFileState::LinkedRuntime
    )
}

/// Pure decision: among `candidates` — every other `*.service` file found in
/// the systemd user directory (`(unit_name, raw_file_contents)`), gathered
/// by the caller via plain file reads, **not** including `our_unit_name` —
/// find the first one that (a) runs `scenery daemon run` per its
/// `ExecStart=` directive and (b) **owns** the daemon per the
/// caller-injected `unit_info_of` lookup (real implementation:
/// `systemctl --user show -p ActiveState -p SubState -p UnitFileState
/// <unit>`; tests inject a fixed map/stub — this function never shells out
/// itself).
///
/// A candidate "owns" the daemon when it is reported `Active`, **or** its
/// `UnitFileState` counts as enabled per [`unit_file_state_counts_as_owner`]
/// — not `Active` alone, as an earlier version of this function (then named
/// `find_other_active_daemon_unit`) required.
///
/// That `Active`-only rule had a live gap: a `brew upgrade` replaces the
/// binary and the *running* brew-managed unit exits to restart onto it.
/// During that gap it is briefly `Inactive` — enabled the whole time, about
/// to come right back — but a second process (ours, from a stale prior
/// install) can win the single-instance socket-lock race in that window and
/// end up holding the socket while brew's unit settles into
/// `inactive (dead)`, *still enabled*. An `Active`-only check sees no
/// `Active` competing unit at that instant and lets the install proceed,
/// permanently installing a second unit alongside a package-manager-owned
/// one it should have deferred to. Treating "enabled" as ownership too
/// closes that gap: a package manager's service, once installed and
/// enabled, owns the daemon even while it is momentarily down for its own
/// restart — ours must step aside and (per the caller) help it back up
/// rather than compete with it.
///
/// A unit that is both `Disabled`/`Masked` *and* not `Active` genuinely owns
/// nothing — that is exactly the box that still needs
/// `scenery.service` to make the daemon run at all, not one where
/// something else already has it covered.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn find_other_owning_daemon_unit<F>(
    our_unit_name: &str,
    candidates: &[(String, String)],
    mut unit_info_of: F,
) -> Option<String>
where
    F: FnMut(&str) -> (Option<SystemdState>, UnitFileState),
{
    for (name, contents) in candidates {
        if name == our_unit_name {
            continue;
        }
        let Some(exec_start) = parse_exec_start_from_unit_file(contents) else {
            continue;
        };
        if !exec_start_is_daemon_run(&exec_start) {
            continue;
        }
        let (active_state, unit_file_state) = unit_info_of(name);
        let owns_it = active_state == Some(SystemdState::Active)
            || unit_file_state_counts_as_owner(unit_file_state);
        if owns_it {
            return Some(name.clone());
        }
    }
    None
}

/// Pure decision: once a competing unit has been determined to own the
/// daemon (see [`find_other_owning_daemon_unit`]), should the installer run
/// `systemctl --user start <other>` on it?
///
/// Only when it isn't already `Active` — this is specifically the upgrade-
/// race repair: the competing unit is enabled (hence "owns it") but not
/// currently running, most commonly because it's mid-restart or because a
/// stray from a previous buggy install won the socket race out from under
/// it (see `find_other_owning_daemon_unit`'s doc comment for the live
/// incident). Starting an already-`Active` unit would be a harmless no-op
/// in practice, but skipping it keeps the self-heal's behavior — and its
/// printed output — limited to exactly what was needed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn should_start_other_unit(other_active: Option<SystemdState>) -> bool {
    other_active != Some(SystemdState::Active)
}

/// Pure decision: should the installer remove its *own* auto-start unit
/// (`scenery.service` / `dev.scenery.agent.plist`)?
///
/// Only when the daemon is confirmed managed elsewhere (`managed_elsewhere`)
/// AND our own unit actually has something to remove (it exists on disk, or
/// is enabled/loaded with the service manager — either one, independently,
/// since a half-finished prior install can have one without the other).
/// When the daemon is *not* managed elsewhere, our own unit must be left
/// alone even if present — that's the box that genuinely needs it.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub(crate) fn should_remove_our_unit(
    managed_elsewhere: bool,
    our_unit_exists: bool,
    our_unit_enabled_or_loaded: bool,
) -> bool {
    managed_elsewhere && (our_unit_exists || our_unit_enabled_or_loaded)
}

/// Given the raw, NUL-separated `/proc/<pid>/cmdline` bytes of a process,
/// report whether it is a `scenery daemon run` invocation (with or
/// without trailing args such as `--foreground`).
///
/// Matches **positionally on argv**, not by substring: `argv[0]`'s basename
/// must be exactly `scenery` (argv[0] may be a bare name or an absolute
/// path, e.g. `/home/linuxbrew/.linuxbrew/bin/scenery`), `argv[1]` must
/// be exactly `daemon`, and `argv[2]` must be exactly `run`. Trailing args
/// are ignored.
///
/// This is a hard requirement, not a style preference: an earlier version
/// of both `reap_stray_daemons` and `kill_daemon_process` matched by
/// substring against the whole cmdline blob (`contains("scenery") &&
/// contains("daemon") && contains("run"/"foreground")`), and that killed an
/// innocent process during live verification — a `bash -c …` shell whose
/// command line happened to mention `scenery`, `daemon`, and
/// `/run/user/1000/bus` nowhere near each other. Positional argv matching
/// cannot be fooled by unrelated tokens elsewhere on the line, and it also
/// naturally excludes `scenery daemon install`/`restart` (the CLI
/// invocation doing the reaping/killing itself), since `argv[2]` there is
/// `install`/`restart`, not `run`.
///
/// Canonical implementation now lives in `scenery_daemon::daemon_takeover`
/// (this CLI already depends on that crate for `daemon run` itself) so
/// daemon startup's automatic-takeover verification and this installer's
/// stray-reaping use the exact same matcher — not two copies.
#[cfg_attr(not(target_os = "linux"), allow(unused_imports))]
pub(crate) use scenery_daemon::daemon_takeover::cmdline_is_daemon_run;

/// Pure decision: is a running daemon process executing a stale binary?
///
/// This is the `brew upgrade` follow-on to the `auto-restart` bug above: on
/// Linux a running process keeps executing its binary's inode after the file
/// backing it is replaced or removed, so `systemctl --user show` can report
/// `MainPID` unchanged and `NRestarts=0` — genuinely `Active`, genuinely
/// healthy by every check that came before this one — while the process is
/// still serving last release's code. Verified live going 1.0.91 → 1.0.92:
/// `MainPID` never changed, but `readlink /proc/<pid>/exe` still showed the
/// 1.0.91 Cellar path marked `(deleted)`.
///
/// `exe_target` is the raw `readlink /proc/<pid>/exe` result (may carry the
/// kernel's `" (deleted)"` suffix). `canonical_expected` is the canonical
/// form of the binary path the unit *should* be running, or `None` when the
/// caller could not determine it.
///
/// - `exe_target` ends with `" (deleted)"` → stale, unconditionally. This is
///   the common case: Homebrew has already removed the old Cellar directory,
///   so the kernel appends this marker to the magic-symlink target.
/// - Otherwise, stale when `canonical_expected` is `Some` and differs from
///   `exe_target`. This catches the case where Homebrew hasn't cleaned up
///   the old Cellar directory yet — the link carries no `(deleted)` marker,
///   but still resolves to the *previous* version's still-present path.
/// - `canonical_expected` is `None` → **never** stale. Be conservative: when
///   we can't determine what "current" should be, we must not force a
///   restart on a guess.
///
/// **Caller trap, pinned by test below:** the rendered unit's `ExecStart`
/// holds the *unversioned* Homebrew symlink (`resolve_daemon_bin_path`'s
/// rewrite target, e.g. `/home/linuxbrew/.linuxbrew/bin/scenery`), while
/// `/proc/<pid>/exe` is a magic symlink the kernel always resolves through
/// to the *real* target (e.g.
/// `…/Cellar/scenery/1.0.92/bin/scenery`). Comparing `ExecStart`'s raw
/// text against `exe_target` would therefore mismatch on **every** healthy
/// install — the unversioned symlink text is never equal to what
/// `/proc/.../exe` reports, healthy or not — and turn this into a restart
/// loop on every single `daemon install`. The caller MUST
/// `std::fs::canonicalize()` the resolved binary path first and pass that
/// canonical form as `canonical_expected`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn exe_is_stale(exe_target: &str, canonical_expected: Option<&str>) -> bool {
    if exe_target.ends_with(" (deleted)") {
        return true;
    }
    match canonical_expected {
        Some(expected) => exe_target != expected,
        None => false,
    }
}

/// Pure decision: is the systemd-managed daemon actually healthy, i.e. is it
/// safe to treat `daemon install` as a no-op ("already installed and up to
/// date")?
///
/// This is deliberately strict — `Active`, a reachable socket, and *not*
/// running a stale binary (see [`exe_is_stale`]), nothing looser. An earlier
/// version of the installer's idempotency guard only checked "unit exists,
/// is enabled, ExecStart matches the current binary" and returned early on
/// that alone, without ever asking whether the unit was actually running.
/// That let a box stuck in `SubState=auto-restart` (e.g. because a stray
/// daemon left over from an older, buggy install — see
/// `reap_stray_daemons`'s docs — is holding the socket) report "no changes
/// made" on every subsequent `daemon install`,
/// forever, because the early return fired *before* the stray-reaping and
/// restart logic ever ran. `Activating` is deliberately excluded too: an
/// in-progress start is not yet a settled "healthy," and treating it as good
/// enough would risk the same silent no-op if it never actually finishes.
///
/// `exe_stale` folds in the `brew upgrade` case: a unit can be genuinely
/// `Active` with a live socket while the running process is still executing
/// last release's binary from a deleted inode (see [`exe_is_stale`]'s doc
/// for the live incident). That is a form of unhealthy too — it must fall
/// through to the same repair path as `auto-restart`, not early-return "no
/// changes made," or every release's fixes silently fail to take effect on
/// upgrade until something else restarts the service.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn unit_is_healthy(
    state: Option<SystemdState>,
    socket_up: bool,
    exe_stale: bool,
) -> bool {
    state == Some(SystemdState::Active) && socket_up && !exe_stale
}

/// The current user's daemon socket (`scenery_ipc::Endpoint::for_current_user`)
/// without bootstrapping AppState (avoids creating state dirs just for a
/// status check). Empty when there is no data folder; an empty path never
/// connects, so every probe then reads "not running".
pub(crate) fn daemon_socket_path() -> String {
    scenery_ipc::Endpoint::for_current_user()
        .map(|endpoint| endpoint.to_string())
        .unwrap_or_default()
}

/// Execute a [`scenery_daemon::daemon_takeover::Verdict::TakeOver`]
/// against `pid`: SIGTERM, bounded wait, guarded SIGKILL — the exact same
/// sequence and timeouts daemon startup uses (see
/// `scenery_daemon::daemon_takeover_signal`'s module docs), shared here
/// so both platform installers (`linux.rs`'s `reap_stray_daemons`,
/// `macos.rs`'s pre-bootstrap reap) execute a takeover identically rather
/// than each hand-rolling their own SIGTERM/SIGKILL dance.
#[cfg(unix)]
pub(crate) fn take_over_verified_pid(
    pid: u32,
) -> scenery_daemon::daemon_takeover_signal::TakeoverResult {
    use scenery_daemon::process_probe::ProcessInspector;

    let fingerprint = scenery_daemon::process_probe::SystemProcessOps
        .identity(pid)
        .unwrap_or_default();
    let mut io = scenery_daemon::daemon_takeover_signal::SystemTakeoverIo::new(
        pid,
        fingerprint,
        &scenery_daemon::process_probe::SystemProcessOps,
        &scenery_daemon::process_probe::SystemProcessOps,
    );
    scenery_daemon::daemon_takeover_signal::execute_takeover(
        &mut io,
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(2),
        std::time::Duration::from_millis(200),
    )
}

/// Probe `socket_path` for a live peer, verify it with the exact same rules
/// as daemon startup's automatic takeover
/// (`scenery_daemon::daemon_takeover::verify_pid`), and take over only a
/// verified-stale holder. Best-effort and silent-safe: returns `false` with
/// no side effects when nothing is listening or the holder can't be
/// verified as stale (the normal "refuse, name the pid" diagnostics at each
/// call site are unaffected either way).
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn reap_stray_daemon_via_socket(socket_path: &str) -> bool {
    let Ok(endpoint) = scenery_ipc::Endpoint::from_override(socket_path) else {
        return false;
    };
    let our_pid = std::process::id();
    let Ok(our_version) = semver::Version::parse(env!("CARGO_PKG_VERSION")) else {
        return false;
    };

    let (peer, version) = scenery_daemon::peer_handshake::connect_and_probe(
        &endpoint,
        std::time::Duration::from_millis(500),
    );
    let Some(pid) = peer.pid else {
        return false; // nothing listening — nothing to reap
    };

    let verdict = scenery_daemon::daemon_takeover::verify_pid(
        &scenery_daemon::process_probe::SystemProcessOps,
        pid,
        our_pid,
        &our_version,
        version,
    );

    match verdict {
        scenery_daemon::daemon_takeover::Verdict::Refuse(reason) => {
            println!("Not touching the process holding the Scenery daemon socket: {reason}.");
            false
        }
        scenery_daemon::daemon_takeover::Verdict::TakeOver { pid, reason } => {
            println!(
                "Stopping a verified stale Scenery daemon (pid {pid}, {reason:?}) so \
                 this install can take ownership of the socket."
            );
            let result = take_over_verified_pid(pid);
            println!("Takeover sequence for pid {pid} finished: {result:?}");
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        cgroup_is_service, cgroup_owning_service, cmdline_is_daemon_run, exe_is_stale,
        exec_start_is_daemon_run, find_other_owning_daemon_unit, install_decision,
        parse_exec_start_from_unit_file, parse_unit_file_state, should_remove_our_unit,
        should_start_other_unit, unit_file_state_counts_as_owner, unit_is_healthy, InstallDecision,
        SystemdState, UnitFileState,
    };
    // `home_is_overridden` is Unix-only (it compares HOME with the passwd entry).
    #[cfg(unix)]
    use super::home_is_overridden;

    #[test]
    fn install_refuses_when_pkg_managed() {
        assert_eq!(install_decision(true), InstallDecision::RefusePkgManaged);
        assert_eq!(install_decision(false), InstallDecision::Proceed);
    }

    // ── home_is_overridden ─────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn home_equal_paths_is_not_overridden() {
        assert!(!home_is_overridden(
            Some("/home/testhost"),
            Some("/home/testhost")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn home_trailing_slash_difference_is_not_overridden() {
        // A single trailing slash is not a meaningful difference.
        assert!(!home_is_overridden(
            Some("/home/testhost/"),
            Some("/home/testhost")
        ));
        assert!(!home_is_overridden(
            Some("/home/testhost"),
            Some("/home/testhost/")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn home_genuine_mismatch_is_overridden() {
        // The live Homebrew post_install repro.
        assert!(home_is_overridden(
            Some("/var/tmp/s-7l6HKUXr/scenery-postinstall-abc"),
            Some("/home/testhost")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn home_env_none_is_conservatively_not_overridden() {
        assert!(!home_is_overridden(None, Some("/home/testhost")));
    }

    #[cfg(unix)]
    #[test]
    fn home_passwd_none_is_conservatively_not_overridden() {
        assert!(!home_is_overridden(
            Some("/var/tmp/s-7l6HKUXr/whatever"),
            None
        ));
    }

    #[cfg(unix)]
    #[test]
    fn home_both_none_is_not_overridden() {
        assert!(!home_is_overridden(None, None));
    }

    #[cfg(unix)]
    #[test]
    fn home_both_empty_strings_are_equal_so_not_overridden() {
        assert!(!home_is_overridden(Some(""), Some("")));
    }

    // ── cgroup_is_service ──────────────────────────────────────────────────

    #[test]
    fn cgroup_v2_single_line_matches_our_unit() {
        let contents =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service\n";
        assert!(cgroup_is_service(contents, "scenery.service"));
    }

    #[test]
    fn cgroup_v1_multi_line_matches_our_unit() {
        let contents = "\
12:pids:/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service
11:memory:/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service
1:name=systemd:/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service
";
        assert!(cgroup_is_service(contents, "scenery.service"));
    }

    #[test]
    fn cgroup_of_a_different_unit_does_not_match() {
        let contents =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/some-other.service\n";
        assert!(!cgroup_is_service(contents, "scenery.service"));
    }

    #[test]
    fn cgroup_process_outside_any_service_scope_does_not_match() {
        // e.g. a stray spawned directly in the login session scope, not a
        // systemd unit at all.
        let contents = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.gnome.Terminal.slice/vte-spawn-abc.scope\n";
        assert!(!cgroup_is_service(contents, "scenery.service"));
    }

    #[test]
    fn cgroup_substring_inside_an_unrelated_segment_does_not_match() {
        // The unit name appears only as *infix text* inside a longer, unrelated
        // path segment — must not be treated as a match.
        let contents = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/not-scenery.service-backup.scope\n";
        assert!(!cgroup_is_service(contents, "scenery.service"));
    }

    // ── cmdline_is_daemon_run ───────────────────────────────────────────────
    //
    // Regression coverage for the live incident: substring matching against
    // the raw cmdline blob killed an innocent `bash -c …` shell whose
    // command line happened to contain "scenery", "daemon", and
    // "/run/user/1000/bus" as unrelated tokens.

    #[test]
    fn does_not_match_the_shell_that_actually_got_killed() {
        // The real false positive: a bash process whose full command line
        // mentions "scenery", "daemon" and "/run/user/1000/bus" as
        // separate, unrelated substrings — none of them in argv[0..3]
        // position.
        let cmdline = b"bash\0-c\0echo scenery daemon status > /run/user/1000/bus\0".to_vec();
        assert!(!cmdline_is_daemon_run(&cmdline));
    }

    #[test]
    fn matches_absolute_path_daemon_run_with_foreground_flag() {
        let cmdline =
            b"/home/linuxbrew/.linuxbrew/bin/scenery\0daemon\0run\0--foreground\0".to_vec();
        assert!(cmdline_is_daemon_run(&cmdline));
    }

    #[test]
    fn matches_bare_name_daemon_run_with_no_trailing_args() {
        let cmdline = b"scenery\0daemon\0run\0".to_vec();
        assert!(cmdline_is_daemon_run(&cmdline));
    }

    #[test]
    fn does_not_match_daemon_install_the_installing_process_itself() {
        let cmdline = b"scenery\0daemon\0install\0".to_vec();
        assert!(!cmdline_is_daemon_run(&cmdline));
    }

    #[test]
    fn does_not_match_daemon_restart() {
        let cmdline = b"scenery\0daemon\0restart\0".to_vec();
        assert!(!cmdline_is_daemon_run(&cmdline));
    }

    #[test]
    fn does_not_match_similarly_named_binaries() {
        for argv0 in ["not-scenery", "sceneryd", "scenery-old", "scn-old"] {
            let cmdline = format!("{argv0}\0daemon\0run\0").into_bytes();
            assert!(
                !cmdline_is_daemon_run(&cmdline),
                "argv0={argv0} must not match"
            );
        }
    }

    #[test]
    fn empty_malformed_or_short_cmdlines_do_not_match_and_do_not_panic() {
        let cases: &[&[u8]] = &[
            b"",
            b"scenery\0",
            b"scenery\0daemon\0",
            b"\0\0\0",
            b"scenery",
        ];
        for raw in cases {
            assert!(!cmdline_is_daemon_run(raw), "raw={raw:?}");
        }
    }

    // ── unit_is_healthy ────────────────────────────────────────────────────
    //
    // Regression coverage for the idempotency-guard bug: a unit stuck in
    // `auto-restart` with the socket down must never be reported healthy,
    // even though it "exists, is enabled, and has the right ExecStart."

    #[test]
    fn healthy_only_when_active_and_socket_up_and_exe_not_stale() {
        assert!(unit_is_healthy(Some(SystemdState::Active), true, false));
    }

    #[test]
    fn not_healthy_when_active_but_socket_down() {
        assert!(!unit_is_healthy(Some(SystemdState::Active), false, false));
    }

    #[test]
    fn not_healthy_when_auto_restarting_even_if_socket_momentarily_up() {
        // This is the exact bad state from the live repro: MainPID=0,
        // SubState=auto-restart. A momentarily-reachable socket (e.g. a
        // stray about to be reaped) must not paper over it.
        assert!(!unit_is_healthy(
            Some(SystemdState::AutoRestart),
            true,
            false
        ));
    }

    #[test]
    fn not_healthy_when_activating() {
        // In-progress start is not yet a settled "healthy."
        assert!(!unit_is_healthy(
            Some(SystemdState::Activating),
            true,
            false
        ));
    }

    #[test]
    fn not_healthy_when_failed_or_inactive_or_unknown_or_none() {
        for state in [
            Some(SystemdState::Failed),
            Some(SystemdState::Inactive),
            Some(SystemdState::Unknown),
            None,
        ] {
            assert!(!unit_is_healthy(state, true, false), "state={state:?}");
            assert!(!unit_is_healthy(state, false, false), "state={state:?}");
        }
    }

    #[test]
    fn not_healthy_when_active_and_socket_up_but_exe_is_stale() {
        // The `brew upgrade` bug this module fixes: Active, socket up,
        // MainPID unchanged, NRestarts=0 — every prior check says "healthy"
        // — but the running process is still executing last release's
        // binary from a deleted inode. Must fall through to repair, not
        // early-return "no changes made."
        assert!(!unit_is_healthy(Some(SystemdState::Active), true, true));
    }

    // ── exe_is_stale ────────────────────────────────────────────────────────
    //
    // Regression coverage for the `brew upgrade` stale-exe bug: verified live
    // on Linux immediately after 1.0.91 -> 1.0.92, where `MainPID` never
    // changed and `NRestarts=0`, but `readlink /proc/<pid>/exe` still showed
    // the 1.0.91 Cellar path marked "(deleted)".

    #[test]
    fn deleted_marker_is_always_stale_regardless_of_canonical_expected() {
        let exe_target = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.91/bin/scenery (deleted)";
        assert!(exe_is_stale(exe_target, None));
        assert!(exe_is_stale(
            exe_target,
            Some("/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.92/bin/scenery")
        ));
    }

    #[test]
    fn healthy_install_canonical_expected_equals_exe_target_is_not_stale() {
        let path = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.92/bin/scenery";
        assert!(!exe_is_stale(path, Some(path)));
    }

    #[test]
    fn old_cellar_dir_still_present_differing_paths_no_deleted_marker_is_stale() {
        // Homebrew does not always clean up the old Cellar directory
        // immediately, so the link can point at a still-present old-version
        // path with no "(deleted)" marker at all.
        let exe_target = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.91/bin/scenery";
        let canonical_expected = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.92/bin/scenery";
        assert!(exe_is_stale(exe_target, Some(canonical_expected)));
    }

    #[test]
    fn none_expected_is_never_stale_conservative_fallback() {
        // Cannot determine the expected path (e.g. canonicalize failed) —
        // must not force a restart on a guess, even though exe_target here
        // looks like an old version.
        let exe_target = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.91/bin/scenery";
        assert!(!exe_is_stale(exe_target, None));
    }

    #[test]
    fn symlink_trap_raw_execstart_would_mismatch_but_canonical_form_matches() {
        // ExecStart in the rendered unit holds the *unversioned* Homebrew
        // symlink; /proc/<pid>/exe (a magic symlink) always resolves through
        // to the *real* Cellar target. Comparing the raw ExecStart text
        // against exe_target — the bug this test pins against — would
        // incorrectly report every healthy install as stale:
        let raw_exec_start = "/home/linuxbrew/.linuxbrew/bin/scenery";
        let exe_target = "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.92/bin/scenery";
        assert!(
            exe_is_stale(exe_target, Some(raw_exec_start)),
            "sanity check: the raw ExecStart symlink text does not equal the \
             resolved exe target, so comparing it raw would (wrongly) read \
             as stale"
        );

        // The fix: canonicalize the resolved binary path first — what
        // `std::fs::canonicalize(bin_path)` produces at the real call site
        // in linux.rs. For a healthy install that canonical form equals
        // exe_target exactly (canonicalizing the symlink resolves to the
        // same real Cellar path the kernel reports), so it must NOT be
        // reported stale.
        let canonical_expected = exe_target;
        assert!(!exe_is_stale(exe_target, Some(canonical_expected)));
    }

    // `rewrite_homebrew_cellar_to_symlink`'s own unit tests moved with it to
    // `scenery_core::binary_path` — see that module.

    // ── cgroup_owning_service ───────────────────────────────────────────────

    #[test]
    fn cgroup_owning_service_extracts_brew_unit() {
        let contents =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/sh.brew.scenery.service\n";
        assert_eq!(
            cgroup_owning_service(contents),
            Some("sh.brew.scenery.service".to_string())
        );
    }

    #[test]
    fn cgroup_owning_service_extracts_our_own_unit() {
        let contents =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/scenery.service\n";
        assert_eq!(
            cgroup_owning_service(contents),
            Some("scenery.service".to_string())
        );
    }

    #[test]
    fn cgroup_owning_service_none_when_no_service_scope() {
        let contents = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.gnome.Terminal.slice/vte-spawn-abc.scope\n";
        assert_eq!(cgroup_owning_service(contents), None);
    }

    #[test]
    fn cgroup_owning_service_does_not_mistake_the_user_manager_ancestor_for_the_owner() {
        // Every `systemd --user` cgroup path carries `user@<uid>.service` as
        // an ANCESTOR slice member (the user manager itself) — a naive "any
        // segment ending in .service" scan would misreport this plain
        // terminal shell as owned by `user@1000.service`. Only the trailing
        // leaf segment counts.
        let contents = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.gnome.Terminal.slice/vte-spawn-xyz.scope\n";
        assert_ne!(
            cgroup_owning_service(contents),
            Some("user@1000.service".to_string())
        );
        assert_eq!(cgroup_owning_service(contents), None);
    }

    // ── exec_start_is_daemon_run ────────────────────────────────────────────

    #[test]
    fn exec_start_matches_brew_opt_path_with_foreground_flag() {
        assert!(exec_start_is_daemon_run(
            "/home/linuxbrew/.linuxbrew/opt/scenery/bin/scenery daemon run --foreground"
        ));
    }

    #[test]
    fn exec_start_matches_bare_name_no_trailing_args() {
        assert!(exec_start_is_daemon_run("scenery daemon run"));
    }

    /// The exact line `brew services` writes on Linux (verified on testhost
    /// 2026-10-16): every argv element double-quoted. Before this test the
    /// matcher split on whitespace and compared `"daemon"` with its quotes,
    /// so brew's real unit was never recognised.
    #[test]
    fn exec_start_matches_brew_services_fully_quoted_line() {
        assert!(exec_start_is_daemon_run(
            r#""/home/linuxbrew/.linuxbrew/opt/scenery/bin/scenery" "daemon" "run" "--foreground""#
        ));
    }

    #[test]
    fn exec_start_matches_single_quoted_and_mixed_quoting() {
        assert!(exec_start_is_daemon_run(
            "'/usr/local/bin/scenery' daemon 'run'"
        ));
        assert!(exec_start_is_daemon_run(
            r#""/opt/Vector Hawk/bin/scenery" daemon run"#
        ));
    }

    #[test]
    fn exec_start_matches_with_systemd_exec_prefixes() {
        assert!(exec_start_is_daemon_run("-/usr/bin/scenery daemon run"));
        assert!(exec_start_is_daemon_run(
            r#"+"/usr/bin/scenery" "daemon" "run""#
        ));
    }

    #[test]
    fn exec_start_quoted_daemon_install_still_does_not_match() {
        assert!(!exec_start_is_daemon_run(
            r#""/home/linuxbrew/.linuxbrew/bin/scenery" "daemon" "install""#
        ));
    }

    #[test]
    fn exec_start_does_not_match_daemon_install() {
        assert!(!exec_start_is_daemon_run(
            "/home/linuxbrew/.linuxbrew/bin/scenery daemon install"
        ));
    }

    #[test]
    fn exec_start_does_not_match_unrelated_command() {
        assert!(!exec_start_is_daemon_run(
            "/bin/sh -c 'echo scenery daemon run'"
        ));
    }

    #[test]
    fn exec_start_empty_does_not_match_and_does_not_panic() {
        assert!(!exec_start_is_daemon_run(""));
    }

    // ── parse_exec_start_from_unit_file ─────────────────────────────────────

    #[test]
    fn parse_exec_start_extracts_the_value() {
        let unit = "[Unit]\nDescription=x\n\n[Service]\nExecStart=/opt/scenery/bin/scenery daemon run --foreground\nRestart=always\n";
        assert_eq!(
            parse_exec_start_from_unit_file(unit),
            Some("/opt/scenery/bin/scenery daemon run --foreground".to_string())
        );
    }

    #[test]
    fn parse_exec_start_none_when_absent() {
        let unit = "[Unit]\nDescription=x\n\n[Service]\nType=simple\n";
        assert_eq!(parse_exec_start_from_unit_file(unit), None);
    }

    // ── parse_unit_file_state / unit_file_state_counts_as_owner ─────────────

    #[test]
    fn parses_known_unit_file_states() {
        assert_eq!(parse_unit_file_state("enabled"), UnitFileState::Enabled);
        assert_eq!(
            parse_unit_file_state("enabled-runtime"),
            UnitFileState::EnabledRuntime
        );
        assert_eq!(parse_unit_file_state("linked"), UnitFileState::Linked);
        assert_eq!(
            parse_unit_file_state("linked-runtime"),
            UnitFileState::LinkedRuntime
        );
        assert_eq!(parse_unit_file_state("disabled"), UnitFileState::Disabled);
        assert_eq!(parse_unit_file_state("masked"), UnitFileState::Masked);
        assert_eq!(
            parse_unit_file_state("masked-runtime"),
            UnitFileState::Masked
        );
    }

    #[test]
    fn unparseable_or_unknown_unit_file_state_is_other() {
        for raw in ["static", "generated", "transient", "invalid", "", "  "] {
            assert_eq!(
                parse_unit_file_state(raw),
                UnitFileState::Other,
                "raw={raw:?}"
            );
        }
    }

    #[test]
    fn enabled_variants_count_as_owner_disabled_and_masked_do_not() {
        for state in [
            UnitFileState::Enabled,
            UnitFileState::EnabledRuntime,
            UnitFileState::Linked,
            UnitFileState::LinkedRuntime,
        ] {
            assert!(unit_file_state_counts_as_owner(state), "state={state:?}");
        }
        for state in [
            UnitFileState::Disabled,
            UnitFileState::Masked,
            UnitFileState::Other,
        ] {
            assert!(!unit_file_state_counts_as_owner(state), "state={state:?}");
        }
    }

    // ── find_other_owning_daemon_unit ───────────────────────────────────────
    //
    // Original regression this pins: testhost, 2026-10-13. `brew services`
    // owns `sh.brew.scenery.service`, healthy and Active; `mcp setup`
    // must recognize it and never install/enable a second, competing
    // `scenery.service` that can never win the single-instance
    // socket lock and crash-loops forever.
    //
    // Follow-on regression (also pinned here): testhost, brew upgrade
    // race. `brew upgrade` replaces the binary and brew's managed unit
    // exits to restart onto it; in that gap OUR unit won the socket-lock
    // race, so ours ended up running the daemon while brew's unit — still
    // *enabled* the whole time — settled into `inactive (dead)`. An
    // `Active`-only ownership check missed this: brew's unit wasn't Active
    // at the moment `mcp setup` ran, so the old check let the duplicate
    // install stand. Ownership must also follow from "installed and
    // enabled", not just "currently running" — see this function's doc
    // comment for the full rationale.

    #[test]
    fn active_brew_unit_is_the_owner() {
        let candidates = vec![(
            "sh.brew.scenery.service".to_string(),
            "[Service]\nExecStart=/home/linuxbrew/.linuxbrew/opt/scenery/bin/scenery daemon run --foreground\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |name| {
            assert_eq!(name, "sh.brew.scenery.service");
            (Some(SystemdState::Active), UnitFileState::Enabled)
        });
        assert_eq!(result, Some("sh.brew.scenery.service".to_string()));
    }

    #[test]
    fn enabled_but_inactive_brew_unit_is_still_the_owner() {
        // The upgrade-race repro: brew's unit is momentarily Inactive (mid
        // restart) but remains enabled the whole time. Must still be
        // recognized as the owner so our unit self-heals away rather than
        // standing as a permanent duplicate.
        let candidates = vec![(
            "sh.brew.scenery.service".to_string(),
            "[Service]\nExecStart=/home/linuxbrew/.linuxbrew/opt/scenery/bin/scenery daemon run --foreground\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
            (Some(SystemdState::Inactive), UnitFileState::Enabled)
        });
        assert_eq!(result, Some("sh.brew.scenery.service".to_string()));
    }

    #[test]
    fn disabled_matching_unit_is_not_the_owner() {
        // The user (or a prior uninstall) explicitly disabled brew's unit —
        // that is exactly the box where our own unit is legitimately
        // needed, so it must not be suppressed.
        let candidates = vec![(
            "sh.brew.scenery.service".to_string(),
            "[Service]\nExecStart=/opt/scenery/bin/scenery daemon run --foreground\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
            (Some(SystemdState::Inactive), UnitFileState::Disabled)
        });
        assert_eq!(result, None);
    }

    #[test]
    fn masked_matching_unit_is_not_the_owner() {
        let candidates = vec![(
            "sh.brew.scenery.service".to_string(),
            "[Service]\nExecStart=/opt/scenery/bin/scenery daemon run --foreground\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
            (Some(SystemdState::Inactive), UnitFileState::Masked)
        });
        assert_eq!(result, None);
    }

    #[test]
    fn inactive_and_disabled_or_unknown_is_never_the_owner() {
        for state in [
            Some(SystemdState::Failed),
            Some(SystemdState::Inactive),
            Some(SystemdState::AutoRestart),
            Some(SystemdState::Activating),
            Some(SystemdState::Unknown),
            None,
        ] {
            let candidates = vec![(
                "sh.brew.scenery.service".to_string(),
                "[Service]\nExecStart=/opt/scenery/bin/scenery daemon run --foreground\n"
                    .to_string(),
            )];
            let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
                (state, UnitFileState::Other)
            });
            assert_eq!(
                result, None,
                "state={state:?} with no enabled unit-file-state must not be treated as managed"
            );
        }
    }

    #[test]
    fn ignores_our_own_unit_name_even_if_it_matches() {
        let candidates = vec![(
            "scenery.service".to_string(),
            "[Service]\nExecStart=/opt/scenery/bin/scenery daemon run --foreground\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
            panic!("unit_info_of must never be consulted for our own unit")
        });
        assert_eq!(result, None);
    }

    #[test]
    fn ignores_an_unrelated_unit_even_if_active_and_enabled() {
        let candidates = vec![(
            "some-other-app.service".to_string(),
            "[Service]\nExecStart=/usr/bin/some-other-app --flag\n".to_string(),
        )];
        let result = find_other_owning_daemon_unit("scenery.service", &candidates, |_| {
            (Some(SystemdState::Active), UnitFileState::Enabled)
        });
        assert_eq!(result, None);
    }

    #[test]
    fn empty_candidate_list_is_none() {
        let result = find_other_owning_daemon_unit("scenery.service", &[], |_| {
            panic!("unit_info_of must never be called with no candidates")
        });
        assert_eq!(result, None);
    }

    // ── should_start_other_unit ──────────────────────────────────────────────

    #[test]
    fn should_not_start_an_already_active_other_unit() {
        assert!(!should_start_other_unit(Some(SystemdState::Active)));
    }

    #[test]
    fn should_start_an_other_unit_that_is_not_active() {
        for state in [
            Some(SystemdState::Inactive),
            Some(SystemdState::Failed),
            Some(SystemdState::AutoRestart),
            Some(SystemdState::Activating),
            Some(SystemdState::Unknown),
            None,
        ] {
            assert!(should_start_other_unit(state), "state={state:?}");
        }
    }

    // ── should_remove_our_unit ───────────────────────────────────────────────

    #[test]
    fn removes_stale_unit_when_managed_elsewhere_and_unit_exists() {
        assert!(should_remove_our_unit(true, true, false));
        assert!(should_remove_our_unit(true, false, true));
        assert!(should_remove_our_unit(true, true, true));
    }

    #[test]
    fn leaves_nothing_to_remove_when_managed_elsewhere_but_nothing_present() {
        assert!(!should_remove_our_unit(true, false, false));
    }

    #[test]
    fn never_removes_our_unit_when_not_managed_elsewhere() {
        assert!(!should_remove_our_unit(false, true, true));
    }
}
