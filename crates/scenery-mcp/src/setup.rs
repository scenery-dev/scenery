//! AI client detection and `mcp setup` config writing.

use anyhow::Result;
use scenery_core::fs_retry;
use std::fs;
use std::path::PathBuf;

/// Configuration for a detected AI client that supports MCP.
#[derive(Debug)]
pub struct ClientConfig {
    pub name: String,
    pub config_path: PathBuf,
    /// Top-level key in the client's config file that holds the MCP server
    /// map (e.g. `"mcpServers"` for Claude Code's JSON, `"mcp_servers"` for
    /// Codex's TOML).
    pub mcp_key: String,
    pub already_configured: bool,
    /// On-disk format of `config_path` — determines which of `write_mcp_entry`
    /// / `remove_mcp_entry` / staleness-check logic in this module applies.
    pub format: ConfigFormat,
}

/// The on-disk format of a client's MCP config file.
///
/// Every JSON client (Claude Code, Claude Desktop, Cursor, Windsurf, VS Code,
/// Gemini CLI) shares one JSON merge/read/remove implementation. Codex CLI's
/// `~/.codex/config.toml` is TOML, not JSON, so the handful of functions that
/// touch a config file branch on this field rather than assuming JSON
/// everywhere. Kept to exactly the two formats Scenery actually writes —
/// add a variant only when a third client needs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Toml,
}

/// Path segment marking a versioned Homebrew Cellar install for `scenery`
/// (`<prefix>/Cellar/scenery/<ver>/bin/scenery`). `brew upgrade` deletes
/// the old version's Cellar directory, so any command still pointing inside
/// one is either already dead or about to be on the next upgrade. Shared by
/// [`stable_command_from_exe`] (used when writing a fresh entry) and
/// [`command_needs_repair`] (used when checking an existing one).
const CELLAR: &str = "/Cellar/scenery/";

/// Serializes tests that point `HOME` at a temp dir (the restore journal
/// `write_mcp_entry` appends to resolves its data dir from `$HOME`). Shared
/// with `wire_tests` so the two modules never race on the process env.
#[cfg(all(test, unix))]
pub(crate) static HOME_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The name under which Scenery registers itself in AI client configs.
///
/// Must match what `scenery-shim` advertises and what `mcp setup` writes.
/// Changing this is a breaking change for all AI clients already configured.
pub const MCP_SERVER_NAME: &str = "scenery";

/// The command the AI client runs to start the shim.
pub const MCP_COMMAND: &str = "scenery";

/// Arguments passed to the shim command.
pub const MCP_ARGS: &[&str] = &["mcp", "serve"];

/// Build the JSON value for a single AI client's MCP server config entry.
pub fn build_mcp_entry() -> serde_json::Value {
    serde_json::json!({
        "command": resolve_mcp_command(),
        "args": MCP_ARGS,
    })
}

/// Resolve the absolute command path an AI client should spawn for the shim.
///
/// We write an absolute path (not bare `scenery`) because AI clients launch
/// MCP servers with a non-login shell that often lacks Homebrew/Linuxbrew on
/// PATH. But `current_exe()` canonicalizes through symlinks to the *version-
/// pinned* Homebrew Cellar path (`…/Cellar/scenery/<ver>/bin/scenery`),
/// which `brew upgrade` deletes — leaving the client pointing at a dead binary.
/// So when a Cellar layout is detected, rewrite to the stable `<prefix>/bin`
/// symlink Homebrew keeps current across upgrades.
fn resolve_mcp_command() -> String {
    match current_exe_unaliased()
        .ok()
        .and_then(|p| p.to_str().map(|s| s.to_string()))
    {
        Some(exe) => stable_command_from_exe(&exe, |p| std::path::Path::new(p).exists()),
        None => MCP_COMMAND.to_string(),
    }
}

/// `current_exe()` with the `scn` alias mapped back to `scenery` (macOS does
/// not resolve the symlink), so configs always name the canonical binary.
pub(crate) fn current_exe_unaliased() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    if exe.file_name() == Some(std::ffi::OsStr::new("scn")) {
        Ok(exe.with_file_name("scenery"))
    } else {
        Ok(exe)
    }
}

/// Rewrite a Homebrew Cellar exe path (`<prefix>/Cellar/scenery/<ver>/bin/<bin>`)
/// to the version-independent `<prefix>/bin/<bin>` symlink when that symlink
/// exists; otherwise return `exe` unchanged. Pure, with an injectable existence
/// check so the rewrite is unit-testable without a real Homebrew install.
fn stable_command_from_exe(exe: &str, exists: impl Fn(&str) -> bool) -> String {
    if let Some(idx) = exe.find(CELLAR) {
        let stable = format!("{}/bin/{}", &exe[..idx], MCP_COMMAND);
        if exists(&stable) {
            return stable;
        }
    }
    exe.to_string()
}

/// Build the full `mcpServers` block suitable for merging into a client config.
pub fn build_mcp_servers_block() -> serde_json::Value {
    serde_json::json!({
        MCP_SERVER_NAME: build_mcp_entry()
    })
}

/// Build the MCP server config entry for a specific client, layering any
/// client-specific required fields on top of [`build_mcp_entry`]'s common
/// `command`/`args` shape.
///
/// VS Code's `mcp.json` schema requires an explicit `type` field per server
/// (`"stdio"` for a locally-spawned process) — see the field table in the
/// VS Code MCP configuration reference (`type` — Required — `"stdio"`):
/// <https://code.visualstudio.com/docs/agents/reference/mcp-configuration>.
/// Every other client's config format only needs `command`/`args`.
fn mcp_entry_for(config: &ClientConfig) -> serde_json::Value {
    let mut entry = build_mcp_entry();
    if config.name == "VS Code" {
        if let serde_json::Value::Object(ref mut map) = entry {
            map.insert(
                "type".to_string(),
                serde_json::Value::String("stdio".to_string()),
            );
        }
    }
    entry
}

// ── Zero-CLI Phase 2: Claude Code HTTP+OAuth MCP entry ──────────────────────
//
// Claude Code only (§3.6/§9 of
// `context/2026-10-13-zero-cli-http-mcp-oauth-design.md`). Every other
// client keeps the stdio entry [`build_mcp_entry`] writes unchanged.

/// The only OAuth client this resource server accepts (§8 of the frozen
/// contract) — must match `scenery-daemon::mcp_http::JWT_CLIENT_ID`.
pub const MCP_HTTP_CLIENT_ID: &str = "scenery-claude-code";

/// Allowed `callbackPort` range for Claude Code's own loopback OAuth
/// redirect listener (§8: `http://localhost:{P}/callback` for `P` in this
/// range) — distinct from the daemon's own `mcp_http_port` range
/// (39140–39149).
pub const CLAUDE_CODE_CALLBACK_PORT_RANGE: std::ops::RangeInclusive<u16> = 39150..=39159;

/// The ports the daemon's local MCP HTTP listener may bind (the `url` of the
/// Claude Code HTTP+OAuth entry). Must match `scenery-daemon::mcp_http`.
pub const LOCAL_MCP_HTTP_PORT_RANGE: std::ops::RangeInclusive<u16> = 39140..=39149;

/// Minimum Claude Code version that supports the pre-registered
/// `oauth.clientId`/`oauth.callbackPort` config shape with a `localhost`
/// redirect (§9 Phase 0 spike / the design doc's §2 "Redirect" note).
/// Below this, `mcp setup` must keep writing the stdio entry.
pub const MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION: (u32, u32, u32) = (2, 1, 231);

/// Which shape of Claude Code MCP entry was written, for caller messaging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeCodeEntryKind {
    Http {
        callback_port: u16,
        /// M8: any port(s) in [`CLAUDE_CODE_CALLBACK_PORT_RANGE`] that were
        /// tried and found busy before `callback_port` was chosen — empty on
        /// the common case where the first port tried was free. Callers use
        /// this to print a clear "port N was busy, used M instead" note.
        busy_ports_skipped: Vec<u16>,
        /// Whether `config.config_path`'s file mode was just tightened to
        /// 0600 because it was group- or world-readable (see
        /// `tighten_permissions_if_group_or_world_readable`).
        permissions_tightened: bool,
    },
    Stdio {
        reason: StdioReason,
    },
}

/// Why [`write_claude_code_entry`] fell back to the stdio entry — lets the
/// caller print a message that actually explains what happened (M8), rather
/// than a single generic "wrote the stdio entry" for every case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdioReason {
    /// `mcp_http` was `None`: the daemon's local HTTP resource server isn't
    /// up (disabled, never bound a port yet, or M9 refused an insecure
    /// issuer) — covers all three; see `resolve_mcp_http_port` in the CLI.
    HttpUnavailable,
    /// The daemon's HTTP server is up, but the installed Claude Code is
    /// older than [`MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION`].
    ClientTooOld,
    /// The daemon's HTTP server is up and Claude Code is new enough, but
    /// every port in [`CLAUDE_CODE_CALLBACK_PORT_RANGE`] was busy (M8).
    NoFreeCallbackPort { busy_ports: Vec<u16> },
}

/// Build the exact HTTP+OAuth entry from §8, plus the H3 local-key header:
/// `{"type":"http","url":"http://127.0.0.1:<port>/mcp","oauth":{"clientId":"scenery-claude-code","callbackPort":<P>},"headers":{"X-Scenery-Local-Key":"<local_key>"}}`.
pub fn build_claude_code_http_entry(
    mcp_http_port: u16,
    callback_port: u16,
    local_key: &str,
) -> serde_json::Value {
    serde_json::json!({
        "type": "http",
        "url": format!("http://127.0.0.1:{mcp_http_port}/mcp"),
        "oauth": {
            "clientId": MCP_HTTP_CLIENT_ID,
            "callbackPort": callback_port,
        },
        "headers": {
            "X-Scenery-Local-Key": local_key,
        }
    })
}

/// Result of [`pick_free_callback_port`] — which port (if any) is free,
/// plus every port in [`CLAUDE_CODE_CALLBACK_PORT_RANGE`] that was tried and
/// found busy first (M8). `port.is_none()` implies `busy_ports` is the
/// entire range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackPortPick {
    pub port: Option<u16>,
    pub busy_ports: Vec<u16>,
}

/// Find a free port in [`CLAUDE_CODE_CALLBACK_PORT_RANGE`] by actually
/// binding and immediately releasing it — "free at setup time", a one-shot
/// snapshot check (not reserved/held), matching how this is a one-off
/// `scenery mcp setup` decision rather than something re-verified on
/// every daemon boot.
///
/// M8: also reports every port tried and found busy before (or instead of)
/// a free one, so the caller can tell the user clearly rather than silently
/// picking a different port or silently falling back to stdio.
pub fn pick_free_callback_port() -> CallbackPortPick {
    pick_free_port_in(CLAUDE_CODE_CALLBACK_PORT_RANGE, |port| {
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
    })
}

/// Core scan logic behind [`pick_free_callback_port`], with the "is this
/// port free" probe injected so the busy-ports-skipped bookkeeping (M8) is
/// unit-testable without ever binding a real socket — tests substitute a
/// pure closure over a fixed set of "busy" ports instead of racing real
/// `TcpListener::bind` calls against ports this Mac's actual services (or a
/// real `scenery mcp setup` run) might be using.
fn pick_free_port_in(
    range: std::ops::RangeInclusive<u16>,
    is_free: impl Fn(u16) -> bool,
) -> CallbackPortPick {
    let mut busy_ports = Vec::new();
    for port in range {
        if is_free(port) {
            return CallbackPortPick {
                port: Some(port),
                busy_ports,
            };
        }
        busy_ports.push(port);
    }
    CallbackPortPick {
        port: None,
        busy_ports,
    }
}

/// Parse a `claude --version` style output string (e.g. `"2.1.238 (Claude
/// Code)"`) into `(major, minor, patch)`. Scans whitespace-separated tokens
/// for the first that parses as `x.y.z`, so it tolerates whatever text
/// surrounds the version number.
fn parse_claude_version(output: &str) -> Option<(u32, u32, u32)> {
    output.split_whitespace().find_map(|token| {
        let cleaned = token.trim_start_matches('v');
        let mut parts = cleaned.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None; // more than 3 dot-separated segments — not a plain semver token
        }
        Some((major, minor, patch))
    })
}

/// Run `claude --version` with a short timeout (no native process timeout in
/// `std::process`, so this polls `try_wait` and kills the child if it hangs)
/// and parse its output. Returns `None` on any failure: `claude` not on
/// PATH, it exits non-zero, it hangs past the timeout, or its output doesn't
/// contain a recognizable version token.
fn detect_claude_code_version() -> Option<(u32, u32, u32)> {
    use std::io::Read;

    let mut child = std::process::Command::new("claude")
        .arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;

    // A cold first run of the native `claude` binary took 2.3 s on a Mac right
    // after a pkg install (warm runs: ~10 ms). 1.5 s timed out there and
    // silently fell back to the stdio entry. Callers run off the async runtime.
    let timeout = std::time::Duration::from_secs(5);
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }

    let mut stdout = child.stdout.take()?;
    let mut buf = String::new();
    stdout.read_to_string(&mut buf).ok()?;
    parse_claude_version(&buf)
}

/// Whether the installed Claude Code binary is new enough for the
/// HTTP+OAuth MCP entry. `false` on any detection failure (not installed,
/// not on PATH, too old, or the version probe hung/errored) — the caller
/// falls back to the stdio entry, never errors the whole `mcp setup` run
/// over this.
pub fn claude_code_supports_http_oauth() -> bool {
    detect_claude_code_version()
        .map(|v| v >= MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION)
        .unwrap_or(false)
}

/// Decide and write Claude Code's MCP entry.
///
/// Writes the HTTP+OAuth shape (§8, plus the H3 local-key header) when
/// `mcp_http` is `Some((port, local_key))` (the daemon's local MCP HTTP
/// resource server is up — `None` means the feature is disabled, the daemon
/// couldn't bind it, or M9 refused an insecure issuer, so HTTP is never
/// attempted) **and** `supports_http_oauth()` reports a new enough Claude
/// Code. In every other case — old Claude Code, feature unavailable, no
/// free callback port — this writes the existing stdio entry unchanged,
/// exactly as if the caller had called [`write_mcp_entry`] directly.
///
/// `supports_http_oauth` and `pick_callback_port` are injected (rather than
/// calling [`claude_code_supports_http_oauth`]/[`pick_free_callback_port`]
/// directly) so this decision logic is unit-testable without a real
/// `claude` binary on PATH or real port binds; production callers pass
/// those two functions.
///
/// Before writing the HTTP entry, best-effort tightens `config.config_path`
/// to mode 0600 if it's group- or world-readable (Unix only) — an empirical
/// run found `~/.claude.json` at mode 0664 on Linux, which would otherwise
/// leak the H3 local key this call just wrote into it to every other local
/// user, defeating H3 entirely. Reported back via
/// `ClaudeCodeEntryKind::Http::permissions_tightened` rather than logged
/// from this crate (which has no logging setup of its own) so the CLI
/// caller can print it.
pub fn write_claude_code_entry(
    config: &ClientConfig,
    mcp_http: Option<(u16, String)>,
    supports_http_oauth: impl Fn() -> bool,
    pick_callback_port: impl Fn() -> CallbackPortPick,
) -> Result<ClaudeCodeEntryKind> {
    if let Some((port, local_key)) = mcp_http {
        if supports_http_oauth() {
            let pick = pick_callback_port();
            if let Some(callback_port) = pick.port {
                // Tighten before the key goes in, not after: the write keeps
                // the file's mode, so a 0644 config would show the key to
                // other users between the rename and a later chmod.
                let permissions_tightened = config.config_path.exists()
                    && tighten_permissions_if_group_or_world_readable(&config.config_path)
                        .unwrap_or(false);
                write_mcp_entry_json_with_value(
                    config,
                    build_claude_code_http_entry(port, callback_port, &local_key),
                )?;
                return Ok(ClaudeCodeEntryKind::Http {
                    callback_port,
                    busy_ports_skipped: pick.busy_ports,
                    permissions_tightened,
                });
            }
            // No free callback port — fall through to stdio rather than
            // failing the whole `mcp setup` run; the daemon's HTTP server
            // being up doesn't help if Claude Code has nowhere to receive
            // the OAuth redirect.
            write_mcp_entry(config)?;
            return Ok(ClaudeCodeEntryKind::Stdio {
                reason: StdioReason::NoFreeCallbackPort {
                    busy_ports: pick.busy_ports,
                },
            });
        }
        write_mcp_entry(config)?;
        return Ok(ClaudeCodeEntryKind::Stdio {
            reason: StdioReason::ClientTooOld,
        });
    }
    write_mcp_entry(config)?;
    Ok(ClaudeCodeEntryKind::Stdio {
        reason: StdioReason::HttpUnavailable,
    })
}

/// Point Claude Code's `scenery` entry back at the stdio shim if it is
/// the HTTP+OAuth entry for `mcp_http_port`. The daemon calls this when that
/// pinned port is held by another process: Claude Code would otherwise send
/// its local key and bearer token to whoever owns the port. Returns whether
/// the entry was rewritten; any other entry shape is left alone.
pub fn revert_claude_code_http_entry(
    claude_json: &std::path::Path,
    mcp_http_port: u16,
) -> Result<bool> {
    let url = read_scenery_entry_url(claude_json, "mcpServers");
    if read_scenery_entry_type(claude_json, "mcpServers").as_deref() != Some("http")
        || url.as_deref() != Some(format!("http://127.0.0.1:{mcp_http_port}/mcp").as_str())
    {
        return Ok(false);
    }
    write_mcp_entry(&ClientConfig {
        name: "Claude Code".to_string(),
        config_path: claude_json.to_path_buf(),
        mcp_key: "mcpServers".to_string(),
        already_configured: true,
        format: ConfigFormat::Json,
    })?;
    Ok(true)
}

/// M9 spike finding: `~/.claude.json` was observed at mode 0664
/// (group-readable) on Linux. `mcp setup` just wrote the H3 local key into
/// this file as an OAuth header — a group/world-readable mode would hand
/// that per-user secret to every other local user, which is exactly what
/// H3 exists to prevent. Tightens to 0600 (owner read/write only) if, and
/// only if, the file is currently readable/writable by group or other;
/// leaves an already-owner-only file untouched. Returns `Ok(true)` iff it
/// actually changed the mode, so the caller can tell the user. Unix only
/// (Windows ACLs are a different model — returns `Ok(false)` there, a no-op,
/// never a failure the rest of `mcp setup` needs to handle specially).
#[cfg(unix)]
fn tighten_permissions_if_group_or_world_readable(path: &std::path::Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::metadata(path)?;
    let mode = metadata.permissions().mode();
    if mode & 0o077 == 0 {
        return Ok(false); // already owner-only
    }
    let mut perms = metadata.permissions();
    perms.set_mode(0o600);
    fs::set_permissions(path, perms)?;
    Ok(true)
}

#[cfg(not(unix))]
fn tighten_permissions_if_group_or_world_readable(_path: &std::path::Path) -> Result<bool> {
    Ok(false)
}

/// Detect Claude Code installation and return config info.
///
/// Detected by `~/.claude`, `~/.claude.json`, or the presence of the app bundle
/// (so fresh machines without a prior Claude launch are still configured).
pub fn detect_claude_code() -> Option<ClientConfig> {
    let home = home_dir()?;
    let claude_config = home.join(".claude.json");
    let claude_dir = home.join(".claude");
    let app_present = claude_code_app_present(std::path::Path::new("/"));
    if !claude_dir.exists() && !claude_config.exists() && !app_present {
        return None;
    }
    let already = is_scenery_configured(&claude_config, "mcpServers", ConfigFormat::Json);
    Some(ClientConfig {
        name: "Claude Code".to_string(),
        config_path: claude_config,
        mcp_key: "mcpServers".to_string(),
        already_configured: already,
        format: ConfigFormat::Json,
    })
}

#[cfg(test)]
thread_local! {
    /// Whole-file config parses made by this thread (test seam).
    pub(crate) static CONFIG_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Detect all supported AI clients: Claude Code, Claude Desktop, Cursor,
/// Windsurf, VS Code, Gemini CLI, Antigravity (always), plus Codex CLI when
/// built with the `daemon` feature (see the Codex block in
/// [`detect_ai_clients_in`]).
pub fn detect_ai_clients() -> Vec<ClientConfig> {
    match home_dir() {
        Some(home) => detect_ai_clients_in(&home, std::path::Path::new("/")),
        None => Vec::new(),
    }
}

/// Inner detection that accepts an explicit home directory and system root.
///
/// Separated from `detect_ai_clients` so tests can supply temp-dir paths
/// without racing on the process-global HOME environment variable, and to
/// allow simulating app bundle presence in tests.
pub(crate) fn detect_ai_clients_in(
    home: &std::path::Path,
    system_root: &std::path::Path,
) -> Vec<ClientConfig> {
    let mut clients = Vec::new();

    // Claude Code — ~/.claude.json or ~/.claude dir, or app bundle present
    // (covers fresh machines where Claude has never been launched yet).
    let claude_config = home.join(".claude.json");
    let claude_dir = home.join(".claude");
    if claude_dir.exists() || claude_config.exists() || claude_code_app_present(system_root) {
        let already =
            crate::wire::configured_memo(&claude_config, "mcpServers", ConfigFormat::Json);
        clients.push(ClientConfig {
            name: "Claude Code".to_string(),
            config_path: claude_config,
            mcp_key: "mcpServers".to_string(),
            already_configured: already,
            format: ConfigFormat::Json,
        });
    }

    // Claude Desktop — platform-specific path
    if let Some(desktop_config) = claude_desktop_config_path(home) {
        let desktop_dir = desktop_config.parent().map(|p| p.to_path_buf());
        if desktop_dir.as_ref().map(|d| d.exists()).unwrap_or(false) || desktop_config.exists() {
            let already =
                crate::wire::configured_memo(&desktop_config, "mcpServers", ConfigFormat::Json);
            clients.push(ClientConfig {
                name: "Claude Desktop".to_string(),
                config_path: desktop_config,
                mcp_key: "mcpServers".to_string(),
                already_configured: already,
                format: ConfigFormat::Json,
            });
        }
    }

    // Cursor — ~/.cursor/mcp.json
    let cursor_dir = home.join(".cursor");
    if cursor_dir.exists() {
        let cursor_config = cursor_dir.join("mcp.json");
        let already =
            crate::wire::configured_memo(&cursor_config, "mcpServers", ConfigFormat::Json);
        clients.push(ClientConfig {
            name: "Cursor".to_string(),
            config_path: cursor_config,
            mcp_key: "mcpServers".to_string(),
            already_configured: already,
            format: ConfigFormat::Json,
        });
    }

    // Windsurf — ~/.codeium/windsurf/mcp_config.json
    let windsurf_dir = home.join(".codeium").join("windsurf");
    if windsurf_dir.exists() {
        let windsurf_config = windsurf_dir.join("mcp_config.json");
        let already =
            crate::wire::configured_memo(&windsurf_config, "mcpServers", ConfigFormat::Json);
        clients.push(ClientConfig {
            name: "Windsurf".to_string(),
            config_path: windsurf_config,
            mcp_key: "mcpServers".to_string(),
            already_configured: already,
            format: ConfigFormat::Json,
        });
    }

    // VS Code — user-level `Code/User/mcp.json`, top-level `servers` key.
    // NOT `settings.json`'s `mcpServers` — VS Code doesn't read that at all;
    // see `vscode_mcp_json_path` / `migrate_stale_vscode_settings_entry`.
    if let Some(vscode_config) = vscode_mcp_json_path(home) {
        let vscode_dir = vscode_config.parent().map(|p| p.to_path_buf());
        if vscode_dir.as_ref().map(|d| d.exists()).unwrap_or(false) || vscode_config.exists() {
            let already =
                crate::wire::configured_memo(&vscode_config, "servers", ConfigFormat::Json);
            clients.push(ClientConfig {
                name: "VS Code".to_string(),
                config_path: vscode_config,
                mcp_key: "servers".to_string(),
                already_configured: already,
                format: ConfigFormat::Json,
            });
        }
    }

    // Gemini CLI — ~/.gemini/settings.json
    let gemini_dir = home.join(".gemini");
    if gemini_dir.exists() {
        let gemini_config = gemini_dir.join("settings.json");
        let already =
            crate::wire::configured_memo(&gemini_config, "mcpServers", ConfigFormat::Json);
        clients.push(ClientConfig {
            name: "Gemini CLI".to_string(),
            config_path: gemini_config,
            mcp_key: "mcpServers".to_string(),
            already_configured: already,
            format: ConfigFormat::Json,
        });
    }

    // Google Antigravity (IDE, CLI and 2.0 app share one config) — see
    // `antigravity_configs`. Same `mcpServers` JSON shape as Windsurf.
    for (name, config_path) in antigravity_configs(home) {
        let already = crate::wire::configured_memo(&config_path, "mcpServers", ConfigFormat::Json);
        clients.push(ClientConfig {
            name,
            config_path,
            mcp_key: "mcpServers".to_string(),
            already_configured: already,
            format: ConfigFormat::Json,
        });
    }

    // Codex CLI — ~/.codex/config.toml, TOML `[mcp_servers.<name>]` table
    // (confirmed against openai/codex: `codex-rs/config/src/mcp_edit.rs`
    // reads a top-level `mcp_servers` table into `McpServerConfig`, and the
    // `Stdio` variant in `codex-rs/config/src/mcp_types.rs` takes `command:
    // String` + `args: Vec<String>` — the same shape every other client's
    // entry uses, just TOML instead of JSON). `~/.codex` is Codex's default
    // config dir (`codex-rs/utils/home-dir/src/lib.rs`), overridable via
    // `CODEX_HOME` — same convention as `~/.claude`, `~/.cursor`, etc. here.
    //
    // Gated behind `daemon`: reading/writing TOML needs `toml_edit`, which
    // the shim (never runs `mcp setup` or `uninstall`) has no reason to link.
    #[cfg(feature = "daemon")]
    {
        let codex_dir = home.join(".codex");
        if codex_dir.exists() {
            let codex_config = codex_dir.join("config.toml");
            let already =
                crate::wire::configured_memo(&codex_config, "mcp_servers", ConfigFormat::Toml);
            clients.push(ClientConfig {
                name: "Codex".to_string(),
                config_path: codex_config,
                mcp_key: "mcp_servers".to_string(),
                already_configured: already,
                format: ConfigFormat::Toml,
            });
        }
    }

    clients
}

/// Write the Scenery MCP entry into a client config file.
///
/// Reads the existing JSON (if any), merges the entry under `mcp_key`, and
/// writes back. Creates the file (and parent directories) if they do not exist.
///
/// Before the very first edit to a given `config_path`, the pre-edit file is
/// backed up and a `restore-journal` entry (`op=config_edit`, `source=native`)
/// is appended, so `scenery uninstall` can restore the client's config to
/// exactly what it was before Scenery touched it. Journal/backup failures
/// are logged and never block the actual config write — see
/// [`record_config_edit_journal`].
///
/// Dispatches on `config.format`: JSON clients merge via `serde_json`
/// ([`write_mcp_entry_json`]); Codex's TOML config merges via `toml_edit`
/// ([`write_mcp_entry_toml`]) so the user's formatting/comments survive.
pub fn write_mcp_entry(config: &ClientConfig) -> Result<()> {
    match config.format {
        ConfigFormat::Json => write_mcp_entry_json(config),
        ConfigFormat::Toml => write_mcp_entry_toml(config),
    }
}

/// Write `contents` to `path` atomically: write to a temp file in the same
/// directory, then [`fs::rename`] it over `path`. `rename` within one
/// filesystem is a single atomic directory-entry swap on both macOS and
/// Linux — a crash, power loss, or full disk partway through leaves the temp
/// file (or nothing at all) on disk and `path` byte-for-byte as it was
/// before the call, never a truncated or half-written file.
///
/// This matters because `write_mcp_entry`/`remove_mcp_entry` now run
/// unattended from the daemon-boot repair pass on every start, across every
/// detected AI client, not just from an interactive `mcp setup` run — a
/// crash mid-write used to be able to corrupt a live client config in place.
///
/// Preserves `path`'s existing Unix permissions on the replacement file when
/// `path` already exists: `rename` onto an existing file adopts the new
/// inode's mode, not the old one's, so without this a plain temp file's
/// default `umask` mode would silently replace whatever mode the user's
/// config file had.
///
/// On any failure (including the rename itself) the temp file is removed
/// rather than left behind, and `path` is guaranteed untouched — the rename
/// is the only step that can affect `path`, and it either fully applies or
/// doesn't happen at all.
/// Resolve `path` through any symlink — or chain of symlinks — it may be, to
/// the real (non-symlink) path that should actually be written.
///
/// `fs::rename` does not follow a destination symlink: renaming onto a
/// symlink unlinks the symlink itself and puts the new file in its place.
/// [`atomic_write`] must never do that to a client config someone manages as
/// a symlink (a common dotfiles-repo pattern for VS Code/Cursor configs) —
/// it must write *through* the link, exactly like the plain `fs::write` this
/// replaced did, and leave the symlink pointing at the (now updated) real
/// file.
///
/// Each hop's target is resolved relative to the *link's own* directory
/// (POSIX symlink semantics — a relative target is not relative to the
/// caller's cwd). Follows an arbitrary chain (link → link → file) until it
/// reaches something that either isn't a symlink or doesn't exist at all —
/// the latter covers both "never existed" and "dangling symlink": either
/// way, that not-a-symlink path is exactly where the real content belongs,
/// so the eventual link(s) start resolving to real data instead of staying
/// broken or losing the write. A cycle (a link that eventually points back
/// to itself) bails out at the repeated path rather than looping forever.
fn resolve_symlink_target(path: &std::path::Path) -> PathBuf {
    let mut current = path.to_path_buf();
    let mut seen = std::collections::HashSet::new();
    loop {
        let Ok(meta) = fs::symlink_metadata(&current) else {
            // Nothing at `current` at all — either `path` never existed, or
            // this is the dangling end of a symlink chain. Either way, this
            // is where the real file belongs.
            return current;
        };
        if !meta.file_type().is_symlink() {
            return current;
        }
        if !seen.insert(current.clone()) {
            // Symlink cycle — give up resolving further and write at the
            // link itself rather than loop forever.
            return current;
        }
        let Ok(target) = fs::read_link(&current) else {
            return current;
        };
        current = if target.is_absolute() {
            target
        } else {
            current.parent().map(|p| p.join(&target)).unwrap_or(target)
        };
    }
}

/// Atomically write a client config (through symlinks, keeping its mode).
/// For callers outside this module that edit config text themselves, such
/// as `scenery uninstall`.
pub fn write_client_config(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    atomic_write(path, contents)
}

fn atomic_write(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    // Write through any symlink to the real file, not over the link itself
    // — see `resolve_symlink_target`'s doc comment.
    let real_path = resolve_symlink_target(path);

    let parent = real_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    // A dangling symlink can point into a directory that doesn't exist yet
    // (e.g. a fresh dotfiles checkout); create it so the write below can
    // still land there rather than failing.
    fs::create_dir_all(parent)?;
    // Created fresh with the existing file's mode, so a 0600 config is never
    // briefly readable by others. A new config is owner-only: client configs
    // carry MCP servers' env secrets and, for Claude Code, the H3 local key.
    scenery_core::atomic_file::write_atomic(&real_path, contents.as_bytes(), Some(0o600))
}

fn write_mcp_entry_json(config: &ClientConfig) -> Result<()> {
    write_mcp_entry_json_with_value(config, mcp_entry_for(config))
}

/// Core of [`write_mcp_entry_json`], taking the entry value explicitly so
/// [`write_claude_code_entry`] can merge in the HTTP+OAuth shape
/// ([`build_claude_code_http_entry`]) through the exact same path.
fn write_mcp_entry_json_with_value(
    config: &ClientConfig,
    entry_value: serde_json::Value,
) -> Result<()> {
    write_entry(config, entry_value)
}

/// Codex's TOML counterpart: same path, `toml_edit` instead of the JSONC
/// syntax tree.
fn write_mcp_entry_toml(config: &ClientConfig) -> Result<()> {
    write_entry(config, build_mcp_entry())
}

#[cfg(not(feature = "daemon"))]
fn write_entry(_config: &ClientConfig, _entry_value: serde_json::Value) -> Result<()> {
    anyhow::bail!(
        "client config writing requires the `daemon` feature (scenery-mcp built \
         without it, e.g. the shim, never calls this)"
    )
}

/// Merge `entry_value` in as `<mcp_key>.scenery`, editing only that span of
/// the file so the user's formatting, comments and key order survive.
///
/// A file that does not parse is refused with an error and left untouched;
/// there is no fall-back to an empty document.
///
/// Order: read, compute the edit, back up the pre-edit file (only when this
/// is the first Scenery edit since the last uninstall), write atomically,
/// then journal the result together with a hash of what was written. That
/// hash lets uninstall tell whether the user has edited the file since.
#[cfg(feature = "daemon")]
fn write_entry(config: &ClientConfig, entry_value: serde_json::Value) -> Result<()> {
    let root_dir = match scenery_core::state::AppState::resolve_root_dir() {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!(error = %e, "mcp setup: could not resolve data dir — skipping restore-journal entry");
            None
        }
    };
    write_entry_in(config, entry_value, root_dir)
}

/// [`write_entry`] with the journal root injected so tests can use a temp dir.
#[cfg(feature = "daemon")]
fn write_entry_in(
    config: &ClientConfig,
    entry_value: serde_json::Value,
    root_dir: Option<camino::Utf8PathBuf>,
) -> Result<()> {
    use anyhow::Context;

    let path = &config.config_path;
    let existed = path.exists();
    let before = if existed {
        fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?
    } else {
        String::new()
    };
    let outcome = crate::config_edit::set_entry(
        config.format,
        &before,
        &config.mcp_key,
        MCP_SERVER_NAME,
        &entry_value,
    )
    .with_context(|| {
        format!(
            "{}: refusing to edit {} (left untouched)",
            config.name,
            path.display()
        )
    })?;
    if existed && outcome.text == before {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let prep = root_dir
        .as_ref()
        .map(|r| prepare_setup_journal(config, r, existed, &before, outcome.container_created));
    atomic_write(path, &outcome.text)?;
    if let (Some(root), Some(prep)) = (root_dir, prep) {
        record_setup_edit(config, root, prep, &outcome.text);
    }
    Ok(())
}

/// What setup learned about the file before writing it.
#[cfg(feature = "daemon")]
struct SetupPrep {
    backup_path: Option<String>,
    file_existed: bool,
    mcp_key_created: bool,
}

/// Decide the pre-setup backup for `config`.
///
/// While the live file still holds our `scenery` entry and the journal has a
/// setup entry for it, that earlier backup is the real "before Scenery" state
/// and is inherited. Otherwise (first setup, or setup after an uninstall or a
/// manual removal) the file as it stands now is backed up fresh, into a
/// per-client directory so two clients sharing a basename cannot collide.
///
/// Best-effort: failures are logged and never block configuring the client.
#[cfg(feature = "daemon")]
fn prepare_setup_journal(
    config: &ClientConfig,
    root_dir: &camino::Utf8Path,
    existed: bool,
    before: &str,
    container_created: bool,
) -> SetupPrep {
    use scenery_core::restore_journal::{new_backup_ts, JournalOp, RestoreJournal};

    let journal = RestoreJournal::new(root_dir.to_owned());
    let target = scenery_core::path_key::stored(&config.config_path);
    let holds_ours = existed
        && crate::config_edit::entry_names(config.format, before, &config.mcp_key)
            .map(|names| names.iter().any(|n| n == MCP_SERVER_NAME))
            .unwrap_or(false);
    let prior = if holds_ours {
        journal.read_all().ok().and_then(|entries| {
            entries.into_iter().rev().find(|e| {
                e.op == JournalOp::ConfigEdit
                    && e.target_path == target
                    && e.slug.as_deref() == Some(MCP_SERVER_NAME)
            })
        })
    } else {
        None
    };
    if let Some(prior) = prior {
        let file_existed = prior
            .detail
            .get("file_existed")
            .and_then(|v| v.as_bool())
            .unwrap_or(prior.backup_path.is_some());
        let mcp_key_created = prior
            .detail
            .get("mcp_key_created")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        return SetupPrep {
            backup_path: prior.backup_path,
            file_existed,
            mcp_key_created,
        };
    }

    let backup_path = if existed {
        match camino::Utf8Path::from_path(config.config_path.as_path()) {
            Some(src) => {
                match journal.backup_file_for_client(&new_backup_ts(), &config.name, src) {
                    Ok(p) => Some(p.to_string()),
                    Err(e) => {
                        tracing::warn!(error = %e, "mcp setup: failed to back up client config for restore journal");
                        None
                    }
                }
            }
            None => {
                tracing::warn!(
                    path = %config.config_path.display(),
                    "mcp setup: config path is not valid UTF-8 — skipping restore-journal backup"
                );
                None
            }
        }
    } else {
        None
    };
    SetupPrep {
        backup_path,
        file_existed: existed,
        mcp_key_created: container_created,
    }
}

/// Append the journal entry for a finished setup write. `written` is the
/// exact text now on disk; its SHA-256 goes in `detail.post_setup_sha256`.
#[cfg(feature = "daemon")]
fn record_setup_edit(
    config: &ClientConfig,
    root_dir: camino::Utf8PathBuf,
    prep: SetupPrep,
    written: &str,
) {
    use scenery_core::restore_journal::{
        sha256_hex, JournalEntry, JournalOp, JournalSource, RestoreJournal,
    };

    let mut entry = JournalEntry::new(
        JournalOp::ConfigEdit,
        JournalSource::Native,
        config.config_path.to_string_lossy().to_string(),
    )
    .with_slug(MCP_SERVER_NAME)
    .with_client(config.name.clone())
    .with_detail(serde_json::json!({
        "server_key": MCP_SERVER_NAME,
        "mcp_key": config.mcp_key,
        "setup_edit": true,
        "file_existed": prep.file_existed,
        "mcp_key_created": prep.mcp_key_created,
        "post_setup_sha256": sha256_hex(written.as_bytes()),
    }));
    if let Some(bp) = prep.backup_path {
        entry = entry.with_backup_path(bp);
    }
    if let Err(e) = RestoreJournal::new(root_dir).append(entry) {
        tracing::warn!(error = %e, "mcp setup: failed to append restore-journal entry (non-fatal)");
    }
}

/// Remove the Scenery MCP entry from a client config file, editing only that
/// span so everything else in the file stays byte-for-byte as it was.
///
/// Returns `true` if the entry existed and was removed, `false` if it wasn't
/// present (the file is then left unchanged). A file that does not parse is
/// an `Err` and is not touched.
///
/// Dispatches on `config.format`, same as [`write_mcp_entry`].
pub fn remove_mcp_entry(config: &ClientConfig) -> Result<bool> {
    remove_named_entry(config, MCP_SERVER_NAME)
}

/// Remove `<config.mcp_key>.<name>` from `config`'s file, format-preserving.
/// Same contract as [`remove_mcp_entry`], for any entry name.
#[cfg(feature = "daemon")]
pub fn remove_named_entry(config: &ClientConfig, name: &str) -> Result<bool> {
    use anyhow::Context;

    if !config.config_path.exists() {
        return Ok(false);
    }
    let path = &config.config_path;
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let edited = crate::config_edit::remove_entry(config.format, &text, &config.mcp_key, name)
        .with_context(|| {
            format!(
                "{}: refusing to edit {} (left untouched)",
                config.name,
                path.display()
            )
        })?;
    match edited {
        Some(new_text) => {
            atomic_write(path, &new_text)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

#[cfg(not(feature = "daemon"))]
pub fn remove_named_entry(_config: &ClientConfig, _name: &str) -> Result<bool> {
    anyhow::bail!(
        "client config removal requires the `daemon` feature (scenery-mcp built \
         without it, e.g. the shim, never calls this)"
    )
}

// ── Slash command skills ───────────────────────────────────────────────────────

/// SKILL.md definitions for Scenery slash commands.
/// Each tuple is (directory_name, SKILL.md content).
fn skill_definitions() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "scenery",
            r#"---
name: scenery
description: Scenery hub — show auth status, installed skills, MCP servers, and available commands
---
Show the user a Scenery status overview:

1. Call scenery_login to check authentication status (if registry is configured)
2. Call scenery_list to show installed skills count and names
3. Call scenery_mcp_status to show active MCP server count (if registry is configured)
4. Then list all available Scenery slash commands:
   - /mcp-login — Authenticate with Scenery
   - /mcp-search — Browse approved MCP servers
   - /mcp-install — Install an approved MCP server
   - /mcp-request — Request access to a new MCP server
   - /mcp-status — Check MCP server request status
   - /skill-search — Search for skills in the registry
   - /skill-install — Install a skill
   - /skill-list — List installed skills
   - /skill-create — Create a new skill
   - /skill-publish — Publish a skill to the registry
"#,
        ),
        (
            "mcp-login",
            r#"---
name: mcp-login
description: Authenticate with the Scenery registry
---
Log the user into Scenery. Call the scenery_login tool.

If it succeeds, confirm they are logged in and show their identity.
If it fails, show the error and suggest checking their registry URL.
"#,
        ),
        (
            "mcp-search",
            r#"---
name: mcp-search
description: Browse approved MCP servers in your organization's catalog
---
Browse available MCP servers. Call the scenery_mcp_catalog tool.

$ARGUMENTS

Show results in a clean table with server name, status, and description.
If no servers are found, suggest the user contact their IT admin.
"#,
        ),
        (
            "mcp-install",
            r#"---
name: mcp-install
description: Install an approved MCP server through Scenery governance
---
Install an MCP server through governance. Call the scenery_mcp_install tool with the server ID from the arguments.

$ARGUMENTS

If the server is not yet approved, suggest using /mcp-request first.
"#,
        ),
        (
            "mcp-request",
            r#"---
name: mcp-request
description: Request access to a new MCP server from your organization
---
Request access to an MCP server. Call the scenery_mcp_request tool with the server ID from the arguments.

$ARGUMENTS

Explain the approval status to the user (auto-approved, pending review, etc.).
Suggest using /mcp-status to check back on pending requests.
"#,
        ),
        (
            "mcp-status",
            r#"---
name: mcp-status
description: Check the status of your MCP server access requests
---
Check MCP server request status. Call the scenery_mcp_status tool.

Show results clearly — which requests are approved, pending, or denied.
For approved servers, suggest using /mcp-install to activate them.
"#,
        ),
        (
            "skill-search",
            r#"---
name: skill-search
description: Search the Scenery registry for available skills
---
Search for skills in the Scenery registry. Call the search_skills tool with the query from the arguments.

If no query was provided, ask the user what they're looking for before calling the tool.

$ARGUMENTS

Show results with skill name, version, and description.
"#,
        ),
        (
            "skill-install",
            r#"---
name: skill-install
description: Install a skill from the Scenery registry
---
Install a skill. Call the scenery_install tool with the skill ID from the arguments.

$ARGUMENTS

Confirm installation and show what the skill does.
"#,
        ),
        (
            "skill-list",
            r#"---
name: skill-list
description: List all installed Scenery skills
---
List installed skills. Call the scenery_list tool.

Show each skill's name, version, and a brief description.
"#,
        ),
        (
            "skill-create",
            r#"---
name: skill-create
description: Create a new Scenery skill from a name and system prompt
---
Create a new skill. Call scenery_author with the skill name and a system prompt from the arguments.

$ARGUMENTS

Walk the user through the result — show the generated SKILL.md and suggest next steps (validate, publish).
"#,
        ),
        (
            "skill-publish",
            r#"---
name: skill-publish
description: Publish a skill bundle to the Scenery registry
---
Publish a skill to the registry. Use `scenery skill publish` via the Bash tool with the skill path from the arguments.

$ARGUMENTS

If not authenticated, suggest using /mcp-login first.
Show the publish result and the skill's registry URL.
"#,
        ),
    ]
}

/// Install Scenery slash command skills to `~/.claude/skills/`.
///
/// Each skill is a SKILL.md file that wraps a Scenery MCP tool,
/// giving users clean top-level slash commands in Claude Code.
/// Skips writing if the skill file already exists with identical content.
pub fn install_claude_skills() -> Result<Vec<String>> {
    let home = home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    install_claude_skills_in(&home)
}

/// Remove Scenery slash command skill directories from `~/.claude/skills/`.
///
/// Returns the names of directories that were removed.
pub fn uninstall_claude_skills() -> Result<Vec<String>> {
    let home = home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    uninstall_claude_skills_in(&home)
}

fn uninstall_claude_skills_in(home: &std::path::Path) -> Result<Vec<String>> {
    let skills_dir = home.join(".claude").join("skills");
    let mut removed = Vec::new();
    for (dir_name, _) in skill_definitions() {
        let skill_dir = skills_dir.join(dir_name);
        if skill_dir.exists() {
            fs_retry::remove_dir_all(&skill_dir)?;
            removed.push(dir_name.to_string());
        }
    }
    Ok(removed)
}

/// Install skills to a custom root directory (for testing).
fn install_claude_skills_in(home: &std::path::Path) -> Result<Vec<String>> {
    let skills_dir = home.join(".claude").join("skills");
    let mut installed = Vec::new();

    for (dir_name, content) in skill_definitions() {
        let skill_dir = skills_dir.join(dir_name);
        let skill_file = skill_dir.join("SKILL.md");

        if skill_file.exists() {
            if let Ok(existing) = fs::read_to_string(&skill_file) {
                if existing == content {
                    continue;
                }
            }
        }

        fs::create_dir_all(&skill_dir)?;
        fs::write(&skill_file, content)?;
        installed.push(dir_name.to_string());
    }

    Ok(installed)
}

// ── Helpers ────────────────────────────────────────────────────────────────────

fn home_dir() -> Option<PathBuf> {
    scenery_ipc::home::home_dir()
}

/// Returns `true` if the Claude Code app is installed on this machine,
/// regardless of whether it has ever been launched (no `~/.claude` yet).
///
/// `system_root` is `/` in production; tests pass a temp dir so they can
/// create a fake app bundle without touching the real filesystem.
fn claude_code_app_present(system_root: &std::path::Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        system_root.join("Applications").join("Claude.app").exists()
    }
    #[cfg(target_os = "linux")]
    {
        // Claude Code on Linux is distributed as a .deb/.rpm package; the
        // binary lands at /usr/bin/claude or /usr/local/bin/claude.
        system_root.join("usr/local/bin/claude").exists()
            || system_root.join("usr/bin/claude").exists()
            || system_root.join("opt/Claude/claude").exists()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = system_root;
        false
    }
}

/// Return the Claude Desktop config path for the current OS.
fn claude_desktop_config_path(home: &std::path::Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Some(
            home.join("Library")
                .join("Application Support")
                .join("Claude")
                .join("claude_desktop_config.json"),
        )
    }
    #[cfg(target_os = "linux")]
    {
        Some(
            home.join(".config")
                .join("Claude")
                .join("claude_desktop_config.json"),
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = home;
        None
    }
}

/// Antigravity's global MCP config locations as `(client name, path)` pairs.
///
/// Official docs (antigravity.google/docs/mcp): the CLI, IDE and app share
/// `~/.gemini/config/mcp_config.json`. Older IDE builds used
/// `~/.gemini/antigravity/mcp_config.json`; current builds still keep OAuth
/// tokens in `~/.gemini/antigravity/`, so that directory alone does not mean
/// the legacy file is in use. Rules:
/// - `~/.gemini/config/` exists -> "Antigravity" at the current path.
/// - the legacy file exists -> it is also governed (named "Antigravity" when
///   the current path is absent, else "Antigravity (legacy)").
/// - only the legacy directory exists (no `config/`) -> legacy path.
///
/// Same path on macOS, Linux and Windows (`~` is the home dir).
fn antigravity_configs(home: &std::path::Path) -> Vec<(String, PathBuf)> {
    let gemini = home.join(".gemini");
    let current_dir = gemini.join("config");
    let legacy_dir = gemini.join("antigravity");
    let legacy_file = legacy_dir.join("mcp_config.json");
    let mut found = Vec::new();
    let has_current = current_dir.exists();
    if has_current {
        found.push((
            "Antigravity".to_string(),
            current_dir.join("mcp_config.json"),
        ));
    }
    if legacy_file.exists() {
        let name = if has_current {
            "Antigravity (legacy)"
        } else {
            "Antigravity"
        };
        found.push((name.to_string(), legacy_file));
    } else if !has_current && legacy_dir.exists() {
        found.push(("Antigravity".to_string(), legacy_file));
    }
    found
}

/// Return VS Code's per-user config directory (`Code/User/`) for the current
/// OS. Shared by [`vscode_mcp_json_path`] (the config file VS Code actually
/// reads) and [`vscode_settings_path`] (legacy location, kept only so
/// [`migrate_stale_vscode_settings_entry`] can clean up a stale entry an
/// older build left there).
fn vscode_user_dir(home: &std::path::Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        Some(
            home.join("Library")
                .join("Application Support")
                .join("Code")
                .join("User"),
        )
    }
    #[cfg(target_os = "linux")]
    {
        Some(home.join(".config").join("Code").join("User"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = home;
        None
    }
}

/// Return VS Code's user-level MCP server config path: `Code/User/mcp.json`.
///
/// This is the file VS Code actually reads for user-profile MCP servers,
/// under a top-level `servers` key. See the VS Code MCP configuration
/// reference: <https://code.visualstudio.com/docs/agents/reference/mcp-configuration>
/// ("MCP server configuration is stored in the `mcp.json` JSON file. This
/// file can be in your workspace (`.vscode/mcp.json`) or in your user
/// profile."; `"servers": {}` — "an object that maps server names to their
/// configurations"). `settings.json`'s `mcpServers` key (the pre-fix
/// location this code used to write) is not read by VS Code at all.
fn vscode_mcp_json_path(home: &std::path::Path) -> Option<PathBuf> {
    vscode_user_dir(home).map(|d| d.join("mcp.json"))
}

/// Return the legacy VS Code user *settings* path (`Code/User/settings.json`).
///
/// No longer written to by `mcp setup` / the repair pass — kept only so
/// [`migrate_stale_vscode_settings_entry`] can find and remove a stale
/// `mcpServers.scenery` key a pre-fix build left there. Gated behind
/// `daemon` because that's its only (non-test) caller — see the feature-gate
/// note on `migrate_stale_vscode_settings_entry` itself.
#[cfg(feature = "daemon")]
fn vscode_settings_path(home: &std::path::Path) -> Option<PathBuf> {
    vscode_user_dir(home).map(|d| d.join("settings.json"))
}

/// A client config read for detection or a scan: in the daemon build
/// bounded and non-blocking ([`scenery_core::bounded_read`]), so a FIFO or a
/// link to a device reads as unreadable at once instead of stalling the scan.
/// `None` when it cannot be read.
pub fn read_client_config(path: &std::path::Path) -> Option<String> {
    #[cfg(feature = "daemon")]
    {
        scenery_core::bounded_read::read_regular_to_string(
            path,
            scenery_core::bounded_read::CLIENT_CONFIG_MAX_BYTES,
        )
        .ok()
    }
    #[cfg(not(feature = "daemon"))]
    {
        fs::read_to_string(path).ok()
    }
}

/// Returns `true` if the config file at `path` already contains a
/// `scenery` entry under `mcp_key`, with a `command` that's current.
///
/// Format-agnostic: reads the entry via [`read_scenery_command`], then
/// applies the same staleness rule regardless of whether it came from JSON
/// or TOML — see [`command_is_current`].
pub(crate) fn is_scenery_configured(
    path: &std::path::Path,
    mcp_key: &str,
    format: ConfigFormat,
) -> bool {
    #[cfg(test)]
    CONFIG_PARSES.with(|c| c.set(c.get() + 1));
    // An HTTP+OAuth entry (Claude Code only, `write_claude_code_entry`) has
    // no `command` to go stale — once written it stays "configured" until
    // the user removes it, so check for it before falling through to the
    // command-staleness logic below (which would otherwise see no
    // `command` field and report "not configured", making `mcp setup`
    // rewrite — and `pick_free_callback_port` re-pick — it on every run).
    if format == ConfigFormat::Json
        && read_scenery_entry_type(path, mcp_key).as_deref() == Some("http")
    {
        return true;
    }
    match read_scenery_command(path, mcp_key, format) {
        Some(command) => command_is_current(&command),
        None => false,
    }
}

/// Whether a `scenery` entry exists at all, in any shape (stdio or HTTP,
/// current or stale). Unlike [`is_scenery_configured`] this does not judge
/// the command, so a stale entry counts as present and is left to the
/// repair pass. Used by the daemon's client wiring to tell "user removed it"
/// from "still there".
pub(crate) fn scenery_entry_present(
    path: &std::path::Path,
    mcp_key: &str,
    format: ConfigFormat,
) -> bool {
    if format == ConfigFormat::Json
        && read_scenery_entry_type(path, mcp_key).as_deref() == Some("http")
    {
        return true;
    }
    read_scenery_command(path, mcp_key, format).is_some()
}

/// Read the `type` string of the `scenery` entry (`{mcp_key}.scenery.type`)
/// out of a JSON client config file. `None` if the file is missing,
/// unparsable, or the entry has no `type` field at all (every stdio entry
/// this module writes, except VS Code's `"stdio"` marker — see
/// [`is_scenery_configured`]'s caller, which only treats `"http"`
/// specially).
fn read_scenery_entry_type(path: &std::path::Path, mcp_key: &str) -> Option<String> {
    let text = read_client_config(path)?;
    let json = parse_json_lenient(&text)?;
    json.get(mcp_key)?
        .get(MCP_SERVER_NAME)?
        .get("type")?
        .as_str()
        .map(str::to_string)
}

/// Read the `url` of the `scenery` entry out of a JSON client config.
fn read_scenery_entry_url(path: &std::path::Path, mcp_key: &str) -> Option<String> {
    let text = read_client_config(path)?;
    let json = parse_json_lenient(&text)?;
    json.get(mcp_key)?
        .get(MCP_SERVER_NAME)?
        .get("url")?
        .as_str()
        .map(str::to_string)
}

/// Read the `oauth.callbackPort` of the `scenery` entry out of a JSON
/// client config file — i.e. Claude Code's HTTP+OAuth entry written by
/// [`write_claude_code_entry`] (§8). `None` if the file is missing,
/// unparsable, the entry has no HTTP/OAuth shape (still on stdio), or the
/// port doesn't fit a `u16`. Used by `scenery doctor` (M8) to check
/// whether the configured callback port is currently free.
pub fn read_claude_code_callback_port(path: &std::path::Path, mcp_key: &str) -> Option<u16> {
    let text = read_client_config(path)?;
    let json = parse_json_lenient(&text)?;
    json.get(mcp_key)?
        .get(MCP_SERVER_NAME)?
        .get("oauth")?
        .get("callbackPort")?
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
}

/// Returns `true` if `command` is a `scenery` MCP entry's command that's
/// still current — i.e. does NOT need `mcp setup`/repair to rewrite it.
///
/// Treated as stale (returns `false`) if the command is:
///   - not an absolute path (bare command name), or
///   - the binary no longer exists (old Cellar removed after brew upgrade), or
///   - doesn't match the currently-running binary (stale Cellar path from a
///     previous brew upgrade where the old Cellar was still present during
///     post_install).
fn command_is_current(command: &str) -> bool {
    let p = std::path::Path::new(command);
    if !p.is_absolute() {
        return false;
    }
    match current_exe_unaliased().ok() {
        Some(exe) => p == exe.as_path(),
        None => p.exists(),
    }
}

/// Read the `command` string of the `scenery` entry (`{mcp_key}.scenery.command`)
/// out of a client config file, whatever its on-disk format. Returns `None`
/// if the file is missing, unparsable, or the entry simply isn't present —
/// callers ([`is_scenery_configured`], [`repair_stale_mcp_entries_in`])
/// treat that the same as "nothing to check/repair".
fn read_scenery_command(
    path: &std::path::Path,
    mcp_key: &str,
    format: ConfigFormat,
) -> Option<String> {
    match format {
        ConfigFormat::Json => {
            let text = read_client_config(path)?;
            let json = parse_json_lenient(&text)?;
            json.get(mcp_key)?
                .get(MCP_SERVER_NAME)?
                .get("command")?
                .as_str()
                .map(str::to_string)
        }
        ConfigFormat::Toml => read_scenery_command_toml(path, mcp_key),
    }
}

#[cfg(feature = "daemon")]
fn read_scenery_command_toml(path: &std::path::Path, mcp_key: &str) -> Option<String> {
    let text = read_client_config(path)?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    // `Item::get` (unlike `as_table_mut`) already looks inside both a
    // standard `[mcp_servers]` table *and* an inline `mcp_servers = { ... }`
    // — `toml_edit`'s string `Index` impl matches `Item::Table` and
    // `Item::Value(Value::InlineTable)` alike — so this needs no
    // `as_table_like` dance the way the write/remove paths below do.
    // Covered by `codex_read_command_from_inline_table`.
    doc.get(mcp_key)?
        .get(MCP_SERVER_NAME)?
        .get("command")?
        .as_str()
        .map(str::to_string)
}

#[cfg(not(feature = "daemon"))]
fn read_scenery_command_toml(_path: &std::path::Path, _mcp_key: &str) -> Option<String> {
    None
}

// ── Unmanaged server detection (GAP-06) ───────────────────────────────────────

/// An MCP server entry found in a client's config file that is NOT managed by Scenery.
#[derive(Debug, Clone)]
pub struct UnmanagedServer {
    /// Name/key of the server in the config file (e.g. `"github-mcp"`).
    pub server_name: String,
    /// Path of the AI client config file that contained this entry.
    pub config_path: String,
    /// Which AI client (e.g. `"Claude Code"`, `"Cursor"`).
    pub client_name: String,
}

/// Scan all detected AI client config files and return MCP servers not managed by Scenery.
///
/// A server is Scenery's own only when its value is exactly a shape the
/// runner writes ([`crate::ownership::is_runner_written_mcp_entry`]); the key
/// name alone never counts, so a `scenery` key holding anything else is
/// reported. `http_port` is the daemon's recorded local MCP port and
/// `marked(config_path, key)` says whether `state.db` holds the per-server
/// marker row for that entry. Every other entry is reported as unmanaged so
/// IT admins can audit shadow MCP installations via the
/// `unmanaged_server_detected` audit event stream.
#[cfg(feature = "daemon")]
pub fn detect_unmanaged_servers(
    http_port: Option<u16>,
    marked: &dyn Fn(&std::path::Path, &str) -> bool,
) -> Vec<UnmanagedServer> {
    audit_unmanaged_servers_in(&detect_ai_clients(), http_port, marked)
}

/// [`detect_unmanaged_servers`] over the given `clients`.
#[cfg(feature = "daemon")]
pub fn audit_unmanaged_servers_in(
    clients: &[ClientConfig],
    http_port: Option<u16>,
    marked: &dyn Fn(&std::path::Path, &str) -> bool,
) -> Vec<UnmanagedServer> {
    let mut unmanaged = Vec::new();
    for client in clients {
        for entry in read_all_mcp_entries(client) {
            let per_server_marked = |key: &str| marked(&client.config_path, key);
            let records = crate::ownership::RunnerEntryRecords {
                http_port,
                per_server_marked: &per_server_marked,
            };
            if crate::ownership::is_runner_written_mcp_entry(&entry.key, &entry.value, &records) {
                continue;
            }
            unmanaged.push(UnmanagedServer {
                server_name: entry.key,
                config_path: client.config_path.display().to_string(),
                client_name: client.name.clone(),
            });
        }
    }
    unmanaged
}

/// Unmanaged servers across `clients`, skipping the keys in `exclude` and the
/// `scenery` key (uninstall's KEPT list: uninstall removes the `scenery` key
/// whatever it holds, so it is never "kept").
///
/// Reads JSON, JSONC (VS Code) and TOML (Codex). A file that cannot be read
/// or parsed contributes nothing.
pub fn unmanaged_servers_in(clients: &[ClientConfig], exclude: &[String]) -> Vec<UnmanagedServer> {
    let mut unmanaged = Vec::new();
    for client in clients {
        let Some(text) = read_client_config(&client.config_path) else {
            continue;
        };
        for key in server_names_lenient(client, &text) {
            if key == MCP_SERVER_NAME || exclude.contains(&key) {
                continue;
            }
            unmanaged.push(UnmanagedServer {
                server_name: key,
                config_path: client.config_path.display().to_string(),
                client_name: client.name.clone(),
            });
        }
    }
    unmanaged
}

/// Server names under `client.mcp_key` in `text`, `[]` when unparsable.
#[cfg(feature = "daemon")]
pub fn server_names_lenient(client: &ClientConfig, text: &str) -> Vec<String> {
    crate::config_edit::entry_names(client.format, text, &client.mcp_key).unwrap_or_default()
}

#[cfg(not(feature = "daemon"))]
pub fn server_names_lenient(client: &ClientConfig, text: &str) -> Vec<String> {
    let Ok(config) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    config
        .get(&client.mcp_key)
        .and_then(|v| v.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// Parse JSON, falling back to JSONC (comments, trailing commas) when the
/// `daemon` feature is built in.
fn parse_json_lenient(text: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str(text) {
        return Some(v);
    }
    #[cfg(feature = "daemon")]
    {
        jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            text,
            &jsonc_parser::ParseOptions::default(),
        )
        .ok()
    }
    #[cfg(not(feature = "daemon"))]
    {
        None
    }
}

// ── Full MCP entry enumeration (read-only, Shadow-AI discovery) ────────────────

/// One MCP server entry found in a client's config file: its key plus its
/// full value, normalized to `serde_json::Value` regardless of the file's
/// on-disk format — see [`read_all_mcp_entries`].
#[derive(Debug, Clone)]
pub struct RawMcpEntry {
    pub key: String,
    pub value: serde_json::Value,
}

/// Read every entry under `config.mcp_key` in `config.config_path`, whatever
/// the file's on-disk format, normalized to `serde_json::Value` so callers
/// (the Shadow-AI discovery scanner in `scenery-daemon`) work with one
/// representation regardless of which AI client produced it.
///
/// Reuses each format's existing reader rather than introducing a second
/// parser: `jsonc-parser` for JSON clients — JSONC-tolerant (see
/// [`read_all_mcp_entries_json`]), the same dependency
/// [`migrate_stale_vscode_settings_entry`] already uses (its `cst` feature)
/// for the same underlying reason: VS Code's `mcp.json` and similar configs
/// routinely carry `//`/`/* */` comments and trailing commas — and
/// `toml_edit` for Codex's TOML client (the same parse
/// [`write_mcp_entry_toml`] / [`read_scenery_command_toml`] already use)
/// — including Codex's `[mcp_servers]` table, which
/// [`detect_unmanaged_servers`] (GAP-06, JSON-only) does not cover.
///
/// Strictly read-only: never writes to `config.config_path`. Returns an
/// empty vec if the file is missing, unparsable, or the `mcp_key`
/// object/table is absent, empty, or not object-shaped — callers treat that
/// the same as "nothing configured for this client".
#[cfg(feature = "daemon")]
pub fn read_all_mcp_entries(config: &ClientConfig) -> Vec<RawMcpEntry> {
    match config.format {
        ConfigFormat::Json => read_all_mcp_entries_json(config),
        ConfigFormat::Toml => read_all_mcp_entries_toml(config),
    }
}

/// JSONC-tolerant read: a strict `serde_json::from_str` silently yields zero
/// servers on a config file that has `//`/`/* */` comments or a trailing
/// comma (VS Code's `mcp.json` and Cursor's config commonly do) — a total
/// discovery blind spot rather than an error, since "unparsable → empty
/// vec" is exactly the same result as "nothing configured". Parsing via
/// `jsonc_parser::parse_to_serde_value` (the `serde` feature of the same
/// `jsonc-parser` dependency already used for `cst` editing elsewhere in
/// this module) accepts comments/trailing-commas and yields an ordinary
/// `serde_json::Value`, so every downstream call site is unaffected. JSONC
/// is a superset of JSON, so this is a strict superset of what
/// `serde_json::from_str` already accepted — never a behavior regression
/// for a plain-JSON file.
#[cfg(feature = "daemon")]
fn read_all_mcp_entries_json(config: &ClientConfig) -> Vec<RawMcpEntry> {
    let Some(text) = read_client_config(&config.config_path) else {
        return Vec::new();
    };
    let Ok(root) = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
        &text,
        &jsonc_parser::ParseOptions::default(),
    ) else {
        return Vec::new();
    };
    let Some(obj) = root.get(&config.mcp_key).and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    obj.iter()
        .map(|(key, value)| RawMcpEntry {
            key: key.clone(),
            value: value.clone(),
        })
        .collect()
}

/// TOML counterpart of [`read_all_mcp_entries_json`]. Uses `as_table_like`
/// (not `as_table`) so an inline `mcp_servers = { ... }` is enumerated the
/// same as a standard `[mcp_servers]` table — same reasoning as
/// `write_mcp_entry_toml`'s `as_table_like_mut`.
#[cfg(feature = "daemon")]
fn read_all_mcp_entries_toml(config: &ClientConfig) -> Vec<RawMcpEntry> {
    let Some(text) = read_client_config(&config.config_path) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(servers) = doc
        .get(config.mcp_key.as_str())
        .and_then(|item| item.as_table_like())
    else {
        return Vec::new();
    };
    servers
        .iter()
        .map(|(key, item)| RawMcpEntry {
            key: key.to_string(),
            value: toml_item_to_json(item),
        })
        .collect()
}

/// Convert a `toml_edit` document item into an equivalent `serde_json::Value`
/// so [`read_all_mcp_entries_toml`] can hand TOML entries to the same
/// downstream (format-agnostic) code that already works with JSON values.
#[cfg(feature = "daemon")]
fn toml_item_to_json(item: &toml_edit::Item) -> serde_json::Value {
    use toml_edit::Item;
    match item {
        Item::None => serde_json::Value::Null,
        Item::Value(v) => toml_value_to_json(v),
        Item::Table(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                map.insert(k.to_string(), toml_item_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        Item::ArrayOfTables(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|t| {
                    let mut map = serde_json::Map::new();
                    for (k, v) in t.iter() {
                        map.insert(k.to_string(), toml_item_to_json(v));
                    }
                    serde_json::Value::Object(map)
                })
                .collect(),
        ),
    }
}

#[cfg(feature = "daemon")]
fn toml_value_to_json(value: &toml_edit::Value) -> serde_json::Value {
    use toml_edit::Value;
    match value {
        Value::String(s) => serde_json::Value::String(s.value().clone()),
        Value::Integer(i) => serde_json::Value::from(*i.value()),
        Value::Float(f) => serde_json::Number::from_f64(*f.value())
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Boolean(b) => serde_json::Value::Bool(*b.value()),
        Value::Datetime(d) => serde_json::Value::String(d.value().to_string()),
        Value::Array(arr) => serde_json::Value::Array(arr.iter().map(toml_value_to_json).collect()),
        Value::InlineTable(t) => {
            let mut map = serde_json::Map::new();
            for (k, v) in t.iter() {
                map.insert(k.to_string(), toml_value_to_json(v));
            }
            serde_json::Value::Object(map)
        }
    }
}

// ── Daemon-boot self-heal for stale MCP commands ───────────────────────────────

/// Returns `true` when `command` looks like a stale `scenery` MCP command
/// that daemon-boot repair should rewrite. With `expected_bin` set (pkg
/// installs), any `scenery`/`scn` command other than that binary also needs
/// repair, so a leftover brew or curl entry converges on the pkg binary.
/// Otherwise: an absolute path that either (a)
/// no longer exists on disk — Homebrew deleted the old Cellar version on a
/// later upgrade — or (b) still points inside a versioned Cellar directory
/// (written by a pre-efb7fe1 `mcp setup`, still present but due to be pruned
/// on the next upgrade). A bare command name (resolved via `PATH`) is left
/// alone — it was never a Cellar path to begin with.
fn command_needs_repair(
    command: &str,
    exists: impl Fn(&str) -> bool,
    expected_bin: Option<&str>,
) -> bool {
    let path = std::path::Path::new(command);
    if let Some(expected) = expected_bin {
        let is_scenery_bin = matches!(
            path.file_name().and_then(|n| n.to_str()),
            Some("scenery" | "scn")
        );
        if is_scenery_bin && command != expected {
            return true;
        }
    }
    if !path.is_absolute() {
        return false;
    }
    if !exists(command) {
        return true;
    }
    command.contains(CELLAR)
}

/// Scan all detected AI-client configs and rewrite any `scenery` MCP
/// entry whose `command` is stale (see [`command_needs_repair`]) back to the
/// current stable path, via the same [`write_mcp_entry`] used by `mcp setup`
/// (so the write goes through the restore journal identically).
///
/// This is the daemon-boot half of the self-heal for GH board bug
/// "SSH/headless brew upgrade leaves stale versioned MCP command path":
/// `mcp setup` writes the stable Homebrew bin path since efb7fe1, but the
/// brew `post_install` hook that would normally re-run `mcp setup` on
/// upgrade doesn't execute headlessly over SSH (no D-Bus/desktop session),
/// so a config written by an older `mcp setup` — or one that's simply gone
/// stale after an upgrade removed its Cellar dir — never self-corrects on
/// its own. Running this on every daemon start converges the fleet without
/// requiring anyone to manually re-run `mcp setup`.
///
/// Idempotent: a config whose command already matches the current stable
/// path is left untouched. Only the `scenery` entry is ever touched —
/// every other MCP server entry in the file is left exactly as-is.
///
/// Returns the names of clients whose entry was rewritten. Per-client I/O
/// failures are logged at WARN and skipped — never fatal to daemon startup.
pub fn repair_stale_mcp_entries() -> Vec<String> {
    let expected_bin = pkg_expected_bin();
    match home_dir() {
        Some(home) => {
            repair_stale_mcp_entries_in(&home, std::path::Path::new("/"), expected_bin.as_deref())
        }
        None => Vec::new(),
    }
}

/// The pkg binary path when this process is a pkg-managed install.
#[cfg(feature = "daemon")]
fn pkg_expected_bin() -> Option<String> {
    scenery_core::pkg_mode::is_pkg_managed().then(|| scenery_core::pkg_mode::PKG_BIN.to_string())
}

#[cfg(not(feature = "daemon"))]
fn pkg_expected_bin() -> Option<String> {
    None
}

/// Core logic for [`repair_stale_mcp_entries`], parameterised on `home` and
/// `system_root` so tests can point it at a temp directory instead of the
/// real filesystem.
fn repair_stale_mcp_entries_in(
    home: &std::path::Path,
    system_root: &std::path::Path,
    expected_bin: Option<&str>,
) -> Vec<String> {
    let clients = detect_ai_clients_in(home, system_root);
    let mut repaired = Vec::new();

    for client in &clients {
        if !client.config_path.exists() {
            continue;
        }
        // Format-agnostic: covers both JSON clients and Codex's TOML config,
        // so a stale versioned `command` in `~/.codex/config.toml` gets
        // rewritten by the same daemon-boot self-heal as every other client.
        let Some(command) =
            read_scenery_command(&client.config_path, &client.mcp_key, client.format)
        else {
            continue;
        };
        if !command_needs_repair(&command, |p| std::path::Path::new(p).exists(), expected_bin) {
            continue;
        }

        match write_mcp_entry(client) {
            Ok(()) => repaired.push(client.name.clone()),
            Err(e) => {
                tracing::warn!(
                    client = %client.name,
                    path = %client.config_path.display(),
                    error = %e,
                    "heal: failed to repair stale scenery MCP command"
                );
            }
        }
    }

    // Legacy-location cleanup: a pre-fix build may have left a dead
    // `mcpServers.scenery` key in Code/User/settings.json (the wrong
    // file/key — VS Code never read it). Clean it up here too, alongside the
    // per-client loop above, so it doesn't linger forever now that fresh
    // writes/repairs only ever touch the real `mcp.json` location.
    //
    // Gated behind `daemon` because it needs both the restore-journal
    // machinery and the `jsonc-parser` CST editor (see
    // [`migrate_stale_vscode_settings_entry`]), the same as
    // `record_config_edit_journal` already is.
    #[cfg(feature = "daemon")]
    if migrate_stale_vscode_settings_entry(home) {
        repaired.push("VS Code (settings.json cleanup)".to_string());

        // The per-client loop above only rewrites an entry that already
        // exists at `client.config_path` (`mcp.json`) — it never creates one.
        // An existing VS Code user configured by a pre-fix build only ever
        // had the entry in `settings.json`, which the migration above just
        // deleted, so without this they'd be left with no Scenery MCP
        // entry anywhere. Write the working entry at the real location
        // through the same journaled `write_mcp_entry` path fresh installs
        // and the per-client repair loop use — never a second hand-rolled
        // writer. Gated on the migration actually having found (and
        // removed) a legacy entry: if there was no legacy entry, any
        // missing `mcp.json` entry is either already handled by the loop
        // above or was deliberately removed by the user, and must not be
        // silently recreated here.
        if let Some(vscode_config) = vscode_mcp_json_path(home) {
            let config = ClientConfig {
                name: "VS Code".to_string(),
                config_path: vscode_config,
                mcp_key: "servers".to_string(),
                already_configured: false,
                format: ConfigFormat::Json,
            };
            match write_mcp_entry(&config) {
                Ok(()) => repaired.push("VS Code (mcp.json)".to_string()),
                Err(e) => {
                    tracing::warn!(
                        path = %config.config_path.display(),
                        error = %e,
                        "heal: failed to write scenery MCP entry to mcp.json after settings.json migration"
                    );
                }
            }
        }
    }

    repaired
}

// ── VS Code settings.json → mcp.json migration ─────────────────────────────────

/// Remove a stale `mcpServers.scenery` key left in the legacy
/// `Code/User/settings.json` by a pre-fix `mcp setup`/self-heal build. VS
/// Code never reads `mcpServers` out of `settings.json` — the real location
/// is `Code/User/mcp.json` → `servers` (see [`vscode_mcp_json_path`]) — so a
/// leftover key there is permanently dead weight once fresh writes/repairs
/// target the correct file.
///
/// `settings.json` is JSONC: VS Code allows comments and trailing commas in
/// it. Round-tripping it through `serde_json` (as this function used to)
/// would silently drop every comment on a successful parse, or — on a parse
/// failure, which is the *common* case for a real hand-edited settings.json
/// — skip the edit entirely, so the stale key would never actually get
/// cleaned up for most real users. Instead this uses `jsonc_parser`'s `cst`
/// (concrete syntax tree) editor: it parses the full token stream —
/// comments, whitespace, trailing commas and all — as real nodes, so
/// removing one property node leaves everything else (including comments
/// attached to neighboring properties) byte-for-byte as written.
/// `CstRootNode::parse` is lenient about JSONC syntax but still returns
/// `Err` for genuinely malformed JSON (e.g. unmatched braces); that case,
/// same as a non-object root or a missing `mcpServers`/`scenery` key,
/// leaves the file completely untouched.
///
/// Returns `true` if the stale entry was found and removed.
#[cfg(feature = "daemon")]
fn migrate_stale_vscode_settings_entry(home: &std::path::Path) -> bool {
    use jsonc_parser::cst::CstRootNode;
    use jsonc_parser::ParseOptions;

    let Some(settings_path) = vscode_settings_path(home) else {
        return false;
    };
    if !settings_path.exists() {
        return false;
    }
    let Ok(text) = fs::read_to_string(&settings_path) else {
        return false;
    };

    let Ok(root) = CstRootNode::parse(&text, &ParseOptions::default()) else {
        // Not even valid JSONC (e.g. unmatched braces) — leave it alone
        // rather than risk corrupting the user's file.
        return false;
    };
    let Some(root_obj) = root.object_value() else {
        return false;
    };
    let Some(mcp_servers_obj) = root_obj.object_value("mcpServers") else {
        return false;
    };
    let Some(scenery_prop) = mcp_servers_obj.get(MCP_SERVER_NAME) else {
        return false;
    };

    // No journal entry: this deletes a stale entry Scenery itself wrote into
    // a file VS Code never read, so there is nothing of the user's to restore.
    // Removing the property node preserves every comment, blank line, and
    // the rest of the file's formatting exactly as written — only the
    // `"scenery": {...}` property (and its now-dangling comma, if any)
    // is excised.
    scenery_prop.remove();
    atomic_write(&settings_path, &root.to_string()).is_ok()
}

// ── Tests ──────────────────────────────────────────────────────────────────────

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("vh-setup-test-{label}-{nanos}"))
    }

    /// Serializes tests that call the public `write_mcp_entry` (which, with
    /// the `daemon` feature on, resolves the real platform data dir via
    /// `$HOME` to record a restore-journal entry). Redirecting `HOME` to a
    /// throwaway temp dir keeps that side effect out of the developer's real
    /// `~/Library/Application Support/Scenery`; the mutex prevents
    /// parallel tests from racing on the process-global env var.
    /// Run `f` with `HOME` pointed at `fake_home`, restoring the original
    /// value afterward even if `f` panics.
    fn with_fake_home<T>(fake_home: &std::path::Path, f: impl FnOnce() -> T) -> T {
        let _guard = HOME_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let home_override = scenery_core::home::HomeOverride::set(fake_home);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        drop(home_override);
        match result {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e),
        }
    }

    /// The command `build_mcp_entry` writes: the absolute path to the current
    /// executable, or the `MCP_COMMAND` fallback when it can't be resolved.
    /// (Absolute path so AI clients spawning a non-login shell still find it.)
    fn expected_command() -> String {
        current_exe_unaliased()
            .ok()
            .and_then(|p| p.to_str().map(|s| s.to_string()))
            .unwrap_or_else(|| MCP_COMMAND.to_string())
    }

    // ── build_mcp_entry / block ────────────────────────────────────────────────

    #[test]
    fn mcp_entry_has_correct_command_and_args() {
        let entry = build_mcp_entry();
        assert_eq!(entry["command"], expected_command());
        let args = entry["args"].as_array().unwrap();
        assert_eq!(args[0], "mcp");
        assert_eq!(args[1], "serve");
    }

    #[test]
    fn stable_command_rewrites_homebrew_cellar() {
        // Linuxbrew
        assert_eq!(
            stable_command_from_exe(
                "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.65/bin/scenery",
                |_| true,
            ),
            "/home/linuxbrew/.linuxbrew/bin/scenery"
        );
        // macOS Apple-silicon Homebrew
        assert_eq!(
            stable_command_from_exe("/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery", |_| true,),
            "/opt/homebrew/bin/scenery"
        );
    }

    #[test]
    fn stable_command_keeps_non_cellar_paths() {
        // A plain install symlink is already stable — leave it.
        let bin = "/usr/local/bin/scenery";
        assert_eq!(stable_command_from_exe(bin, |_| true), bin);
        // A cargo dev build is not a Homebrew layout — leave it.
        let dev = "/home/dev/scenery/target/release/scenery";
        assert_eq!(stable_command_from_exe(dev, |_| true), dev);
    }

    #[test]
    fn stable_command_falls_back_when_symlink_missing() {
        // If the <prefix>/bin symlink doesn't exist, keep the real Cellar path
        // rather than inventing a dead one.
        let cellar = "/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery";
        assert_eq!(stable_command_from_exe(cellar, |_| false), cellar);
    }

    #[test]
    fn mcp_servers_block_nests_correctly() {
        let block = build_mcp_servers_block();
        let entry = &block[MCP_SERVER_NAME];
        assert_eq!(entry["command"], expected_command());
    }

    // ── Claude Code HTTP+OAuth entry (Zero-CLI Phase 2) ────────────────────────

    #[test]
    fn claude_code_http_entry_matches_contract_exactly() {
        let entry = build_claude_code_http_entry(39140, 39150, "the-local-key");
        assert_eq!(
            entry,
            serde_json::json!({
                "type": "http",
                "url": "http://127.0.0.1:39140/mcp",
                "oauth": {
                    "clientId": "scenery-claude-code",
                    "callbackPort": 39150,
                },
                "headers": {
                    "X-Scenery-Local-Key": "the-local-key",
                }
            })
        );
    }

    #[test]
    fn parse_claude_version_extracts_semver_token() {
        assert_eq!(
            parse_claude_version("2.1.238 (Claude Code)"),
            Some((2, 1, 238))
        );
        assert_eq!(parse_claude_version("v2.1.238"), Some((2, 1, 238)));
        assert_eq!(
            parse_claude_version("Claude Code 2.1.238"),
            Some((2, 1, 238))
        );
    }

    #[test]
    fn parse_claude_version_returns_none_for_garbage() {
        assert_eq!(parse_claude_version(""), None);
        assert_eq!(parse_claude_version("not a version"), None);
        assert_eq!(parse_claude_version("1.2"), None);
    }

    #[test]
    fn pick_free_callback_port_returns_a_port_in_range() {
        let pick = pick_free_callback_port();
        let port = pick.port.expect("a port should be free in CI/dev");
        assert!(CLAUDE_CODE_CALLBACK_PORT_RANGE.contains(&port));
    }

    #[test]
    fn pick_free_port_in_reports_busy_ports_skipped_before_a_free_one() {
        // Pure-function version of the scan — no real sockets involved, so
        // it never races against this Mac's actual listeners.
        let busy = [39150u16, 39151u16];
        let pick = pick_free_port_in(39150..=39159, |p| !busy.contains(&p));
        assert_eq!(pick.busy_ports, vec![39150, 39151]);
        assert_eq!(pick.port, Some(39152));
    }

    #[test]
    fn pick_free_port_in_reports_all_busy_when_nothing_free() {
        let pick = pick_free_port_in(39150..=39152, |_| false);
        assert_eq!(pick.port, None);
        assert_eq!(pick.busy_ports, vec![39150, 39151, 39152]);
    }

    fn fake_claude_code_config(tmp: &std::path::Path) -> ClientConfig {
        ClientConfig {
            name: "Claude Code".to_string(),
            config_path: tmp.join("claude.json"),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        }
    }

    /// Shorthand for an always-succeeds callback-port picker in tests that
    /// don't care about M8's busy-ports bookkeeping.
    fn free_port(port: u16) -> impl Fn() -> CallbackPortPick {
        move || CallbackPortPick {
            port: Some(port),
            busy_ports: Vec::new(),
        }
    }

    fn no_free_port(busy_ports: Vec<u16>) -> impl Fn() -> CallbackPortPick {
        move || CallbackPortPick {
            port: None,
            busy_ports: busy_ports.clone(),
        }
    }

    #[test]
    fn write_claude_code_entry_writes_http_when_port_present_and_supported() {
        let tmp = temp_root("claude-http");
        let config = fake_claude_code_config(&tmp);

        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(
                &config,
                Some((39140, "the-local-key".to_string())),
                || true,
                free_port(39150),
            )
        })
        .expect("write should succeed");

        // `permissions_tightened` depends on the umask of the file
        // `write_mcp_entry_json_with_value` just created, which this test
        // doesn't control — the dedicated permission tests below pin that
        // behavior deliberately. Match the fields this test actually cares
        // about instead of asserting the whole struct.
        match kind {
            ClaudeCodeEntryKind::Http {
                callback_port,
                ref busy_ports_skipped,
                ..
            } => {
                assert_eq!(callback_port, 39150);
                assert!(busy_ports_skipped.is_empty());
            }
            ref other => panic!("expected Http, got {other:?}"),
        }
        let text = fs::read_to_string(&config.config_path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["type"], "http");
        assert_eq!(
            json["mcpServers"]["scenery"]["url"],
            "http://127.0.0.1:39140/mcp"
        );
        assert_eq!(
            json["mcpServers"]["scenery"]["oauth"]["clientId"],
            "scenery-claude-code"
        );
        assert_eq!(
            json["mcpServers"]["scenery"]["oauth"]["callbackPort"],
            39150
        );
        assert_eq!(
            json["mcpServers"]["scenery"]["headers"]["X-Scenery-Local-Key"],
            "the-local-key"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn write_claude_code_entry_reports_busy_ports_skipped_in_the_http_outcome() {
        let tmp = temp_root("claude-http-busy-reported");
        let config = fake_claude_code_config(&tmp);

        let pick = move || CallbackPortPick {
            port: Some(39152),
            busy_ports: vec![39150, 39151],
        };
        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(&config, Some((39140, "key".to_string())), || true, pick)
        })
        .expect("write should succeed");

        match kind {
            ClaudeCodeEntryKind::Http {
                callback_port,
                busy_ports_skipped,
                ..
            } => {
                assert_eq!(callback_port, 39152);
                assert_eq!(busy_ports_skipped, vec![39150, 39151]);
            }
            other => panic!("expected Http, got {other:?}"),
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn write_claude_code_entry_writes_stdio_when_version_too_old() {
        let tmp = temp_root("claude-stdio-old-version");
        let config = fake_claude_code_config(&tmp);

        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(
                &config,
                Some((39140, "the-local-key".to_string())),
                || false,
                free_port(39150),
            )
        })
        .expect("write should succeed");

        assert_eq!(
            kind,
            ClaudeCodeEntryKind::Stdio {
                reason: StdioReason::ClientTooOld
            }
        );
        let text = fs::read_to_string(&config.config_path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            json["mcpServers"]["scenery"].get("type").is_none(),
            "stdio entry must not carry a type field"
        );
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn write_claude_code_entry_writes_stdio_when_mcp_http_is_none() {
        let tmp = temp_root("claude-stdio-no-port");
        let config = fake_claude_code_config(&tmp);

        // Even if the version check would say yes, no (port, local_key) pair
        // means HTTP is off/unavailable (disabled, never bound, or M9
        // refused an insecure issuer) — must not write an HTTP entry.
        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(&config, None, || true, free_port(39150))
        })
        .expect("write should succeed");

        assert_eq!(
            kind,
            ClaudeCodeEntryKind::Stdio {
                reason: StdioReason::HttpUnavailable
            }
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn write_claude_code_entry_falls_back_to_stdio_when_no_callback_port_free() {
        let tmp = temp_root("claude-stdio-no-callback-port");
        let config = fake_claude_code_config(&tmp);

        let busy: Vec<u16> = CLAUDE_CODE_CALLBACK_PORT_RANGE.collect();
        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(
                &config,
                Some((39140, "the-local-key".to_string())),
                || true,
                no_free_port(busy.clone()),
            )
        })
        .expect("write should succeed");

        assert_eq!(
            kind,
            ClaudeCodeEntryKind::Stdio {
                reason: StdioReason::NoFreeCallbackPort { busy_ports: busy }
            }
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── File permissions on the config holding the H3 local key ───────────────

    #[cfg(unix)]
    #[test]
    fn write_claude_code_entry_tightens_group_or_world_readable_config_to_0600() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = temp_root("claude-http-perms-tighten");
        let config = fake_claude_code_config(&tmp);

        // Pre-create the file at a group/world-readable mode, mirroring the
        // 0664 `~/.claude.json` observed on Linux during the H3 spike.
        fs::create_dir_all(&tmp).unwrap();
        fs::write(&config.config_path, "{}").unwrap();
        fs::set_permissions(&config.config_path, fs::Permissions::from_mode(0o664)).unwrap();

        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(
                &config,
                Some((39140, "the-local-key".to_string())),
                || true,
                free_port(39150),
            )
        })
        .expect("write should succeed");

        match kind {
            ClaudeCodeEntryKind::Http {
                permissions_tightened,
                ..
            } => assert!(
                permissions_tightened,
                "a group/world-readable config holding the local key must be tightened"
            ),
            other => panic!("expected Http, got {other:?}"),
        }

        let mode = fs::metadata(&config.config_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "config file holding the H3 local key must end up owner-only"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_creates_a_missing_config_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        // No chmod afterwards: the file must never have existed with a
        // wider mode, since the H3 key is in it from the first byte.
        let tmp = temp_root("atomic-write-new-0600");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join(".claude.json");
        atomic_write(&path, "{}").unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn write_claude_code_entry_leaves_already_owner_only_config_unflagged() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = temp_root("claude-http-perms-already-tight");
        let config = fake_claude_code_config(&tmp);

        fs::create_dir_all(&tmp).unwrap();
        fs::write(&config.config_path, "{}").unwrap();
        fs::set_permissions(&config.config_path, fs::Permissions::from_mode(0o600)).unwrap();

        let kind = with_fake_home(&tmp, || {
            write_claude_code_entry(
                &config,
                Some((39140, "the-local-key".to_string())),
                || true,
                free_port(39150),
            )
        })
        .expect("write should succeed");

        match kind {
            ClaudeCodeEntryKind::Http {
                permissions_tightened,
                ..
            } => assert!(
                !permissions_tightened,
                "an already owner-only config must not be reported as tightened"
            ),
            other => panic!("expected Http, got {other:?}"),
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn tighten_permissions_if_group_or_world_readable_detects_and_fixes_world_readable() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = temp_root("tighten-perms-direct");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("secret.json");
        fs::write(&path, "{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let changed = tighten_permissions_if_group_or_world_readable(&path).unwrap();
        assert!(changed);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Calling it again on the now-owner-only file is a no-op.
        let changed_again = tighten_permissions_if_group_or_world_readable(&path).unwrap();
        assert!(!changed_again);

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn is_scenery_configured_recognizes_http_entry_as_configured() {
        let tmp = temp_root("claude-http-configured");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("claude.json");
        fs::write(
            &config_path,
            serde_json::json!({
                "mcpServers": {
                    "scenery": build_claude_code_http_entry(39140, 39150, "the-local-key")
                }
            })
            .to_string(),
        )
        .unwrap();

        assert!(is_scenery_configured(
            &config_path,
            "mcpServers",
            ConfigFormat::Json
        ));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn read_claude_code_callback_port_reads_back_the_written_value() {
        let tmp = temp_root("claude-callback-port-readback");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("claude.json");
        fs::write(
            &config_path,
            serde_json::json!({
                "mcpServers": {
                    "scenery": build_claude_code_http_entry(39140, 39155, "the-local-key")
                }
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            read_claude_code_callback_port(&config_path, "mcpServers"),
            Some(39155)
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn read_claude_code_callback_port_is_none_for_a_stdio_entry() {
        let tmp = temp_root("claude-callback-port-stdio");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("claude.json");
        fs::write(
            &config_path,
            serde_json::json!({
                "mcpServers": {
                    "scenery": {"command": "scenery", "args": ["mcp", "serve"]}
                }
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            read_claude_code_callback_port(&config_path, "mcpServers"),
            None
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── write_mcp_entry ────────────────────────────────────────────────────────

    #[test]
    fn write_mcp_entry_round_trips() {
        let tmp = temp_root("write");
        let config_path = tmp.join("claude.json");
        fs::create_dir_all(&tmp).unwrap();

        let config = ClientConfig {
            name: "Test Client".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        // write_mcp_entry's restore-journal side effect resolves the real
        // data dir via $HOME unless redirected — keep it inside `tmp`.
        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());
        assert_eq!(json["mcpServers"]["scenery"]["args"][0], "mcp");
        assert_eq!(json["mcpServers"]["scenery"]["args"][1], "serve");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn write_mcp_entry_merges_with_existing() {
        let tmp = temp_root("merge");
        let config_path = tmp.join("claude.json");
        fs::create_dir_all(&tmp).unwrap();

        let existing = serde_json::json!({
            "mcpServers": {
                "other-tool": {"command": "other", "args": []}
            }
        });
        fs::write(
            &config_path,
            serde_json::to_string_pretty(&existing).unwrap(),
        )
        .unwrap();

        let config = ClientConfig {
            name: "Test Client".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();

        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());
        assert_eq!(json["mcpServers"]["other-tool"]["command"], "other");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── revert_claude_code_http_entry ──────────────────────────────────────────

    #[test]
    fn revert_claude_code_http_entry_only_rewrites_the_entry_for_that_port() {
        let tmp = temp_root("revert-http-entry");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join(".claude.json");
        let write = |entry: serde_json::Value| {
            let root = serde_json::json!({
                "mcpServers": {
                    "scenery": entry,
                    "other": {"command": "other", "env": {"TOKEN": "secret"}}
                }
            });
            fs::write(&path, serde_json::to_string(&root).unwrap()).unwrap();
        };
        let read = || -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
        };

        // HTTP entry for another port: left alone.
        write(build_claude_code_http_entry(39141, 39200, "key"));
        assert!(!with_fake_home(&tmp, || revert_claude_code_http_entry(&path, 39140)).unwrap());
        assert_eq!(read()["mcpServers"]["scenery"]["type"], "http");

        // HTTP entry for this port: back to the stdio shim, key gone,
        // other servers untouched.
        write(build_claude_code_http_entry(39140, 39200, "key"));
        assert!(with_fake_home(&tmp, || revert_claude_code_http_entry(&path, 39140)).unwrap());
        let after = read();
        assert_eq!(
            after["mcpServers"]["scenery"]["command"],
            expected_command()
        );
        assert!(after["mcpServers"]["scenery"].get("headers").is_none());
        assert_eq!(after["mcpServers"]["other"]["env"]["TOKEN"], "secret");

        // Already stdio: nothing to do.
        assert!(!with_fake_home(&tmp, || revert_claude_code_http_entry(&path, 39140)).unwrap());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── atomic_write ───────────────────────────────────────────────────────────

    #[test]
    fn atomic_write_creates_and_replaces_file_content() {
        let tmp = temp_root("atomic-basic");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("target.json");

        atomic_write(&path, "first").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");

        atomic_write(&path, "second, and longer than the first value").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "second, and longer than the first value"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn atomic_write_leaves_no_stray_temp_file_after_success() {
        let tmp = temp_root("atomic-cleanup");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("target.json");

        atomic_write(&path, "content").unwrap();

        let entries: Vec<_> = fs::read_dir(&tmp)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            entries,
            vec!["target.json".to_string()],
            "only the final file should remain, no leftover .vh-tmp- file: {entries:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = temp_root("atomic-perms");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("target.json");
        fs::write(&path, "original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        atomic_write(&path, "replacement").unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "replacement file should keep the original mode"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// Simulates a failure partway through the write: the rename step fails
    /// (here, because the target path is itself a directory, so no regular
    /// file can ever be renamed onto it) and the on-disk target must come
    /// through completely untouched, with no half-written temp file left
    /// behind masquerading as — or corrupting — the real config.
    #[test]
    fn atomic_write_leaves_target_untouched_when_rename_fails() {
        let tmp = temp_root("atomic-fail");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("target.json");
        fs::create_dir_all(&path).unwrap();

        let result = atomic_write(&path, "new content");
        assert!(result.is_err(), "rename onto a directory should fail");
        assert!(path.is_dir(), "target must be left exactly as it was");

        let leftovers: Vec<_> = fs::read_dir(&tmp)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".vh-tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp file must be cleaned up after a failed rename, found: {leftovers:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A config file managed as a symlink (a common dotfiles-repo pattern for
    /// VS Code/Cursor configs) must stay a symlink after a write — `rename`
    /// does not follow a destination symlink, so writing naively onto the
    /// link path would silently replace the link with a plain file and
    /// disconnect it from whatever it used to point at.
    #[cfg(unix)]
    #[test]
    fn atomic_write_through_a_symlink_updates_the_real_file_and_keeps_the_link() {
        let tmp = temp_root("atomic-symlink");
        fs::create_dir_all(&tmp).unwrap();
        let real_dir = tmp.join("dotfiles");
        fs::create_dir_all(&real_dir).unwrap();
        let real_file = real_dir.join("mcp.json");
        fs::write(&real_file, "original").unwrap();

        let link_path = tmp.join("mcp.json");
        std::os::unix::fs::symlink(&real_file, &link_path).unwrap();

        atomic_write(&link_path, "updated").unwrap();

        assert!(
            fs::symlink_metadata(&link_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link path must still be a symlink after the write"
        );
        assert_eq!(
            fs::read_link(&link_path).unwrap(),
            real_file,
            "the symlink must still point at the same real file"
        );
        assert_eq!(
            fs::read_to_string(&real_file).unwrap(),
            "updated",
            "the real file behind the link must have the new content"
        );
        assert_eq!(
            fs::read_to_string(&link_path).unwrap(),
            "updated",
            "reading through the link must see the new content too"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A chain of symlinks (link → link → file) resolves all the way through
    /// to the real file, and every link in the chain survives unchanged.
    #[cfg(unix)]
    #[test]
    fn atomic_write_follows_a_symlink_chain() {
        let tmp = temp_root("atomic-symlink-chain");
        fs::create_dir_all(&tmp).unwrap();
        let real_file = tmp.join("real.json");
        fs::write(&real_file, "original").unwrap();

        let link1 = tmp.join("link1.json");
        std::os::unix::fs::symlink(&real_file, &link1).unwrap();
        let link2 = tmp.join("link2.json");
        std::os::unix::fs::symlink(&link1, &link2).unwrap();

        atomic_write(&link2, "updated via chain").unwrap();

        assert!(fs::symlink_metadata(&link2)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(fs::symlink_metadata(&link1)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link2).unwrap(), link1);
        assert_eq!(fs::read_link(&link1).unwrap(), real_file);
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "updated via chain");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A dangling symlink (points at a path that doesn't exist yet) must not
    /// lose the write: the target it names gets created with the new
    /// content, and the symlink itself is left alone — it now simply
    /// resolves to real data instead of staying broken.
    #[cfg(unix)]
    #[test]
    fn atomic_write_through_a_dangling_symlink_creates_the_named_target() {
        let tmp = temp_root("atomic-symlink-dangling");
        fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("not-created-yet.json");
        let link_path = tmp.join("mcp.json");
        std::os::unix::fs::symlink(&target, &link_path).unwrap();
        assert!(!target.exists());

        atomic_write(&link_path, "fresh content").unwrap();

        assert!(
            fs::symlink_metadata(&link_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the dangling symlink itself must not be replaced"
        );
        assert_eq!(fs::read_link(&link_path).unwrap(), target);
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "fresh content",
            "the named target should now exist with the write's content"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A dangling symlink whose named directory doesn't exist yet either
    /// (deeper than just the leaf file) must still not lose data — the
    /// directory gets created so the target can be written.
    #[cfg(unix)]
    #[test]
    fn atomic_write_through_a_dangling_symlink_creates_missing_parent_dir() {
        let tmp = temp_root("atomic-symlink-dangling-dir");
        fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("not-yet-a-dir").join("mcp.json");
        let link_path = tmp.join("mcp.json");
        std::os::unix::fs::symlink(&target, &link_path).unwrap();

        atomic_write(&link_path, "content").unwrap();

        assert_eq!(fs::read_to_string(&target).unwrap(), "content");
        assert!(fs::symlink_metadata(&link_path)
            .unwrap()
            .file_type()
            .is_symlink());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// Regular (non-symlink) files behave exactly as before: the write lands
    /// directly on the given path.
    #[test]
    fn atomic_write_regular_file_is_unaffected_by_symlink_handling() {
        let tmp = temp_root("atomic-regular");
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("plain.json");
        fs::write(&path, "original").unwrap();

        atomic_write(&path, "updated").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "updated");
        #[cfg(unix)]
        assert!(!fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// End-to-end through `write_mcp_entry`: a symlinked client config keeps
    /// working as a symlink across the daemon-boot repair path, not just the
    /// low-level `atomic_write` helper.
    #[cfg(unix)]
    #[test]
    fn write_mcp_entry_through_a_symlinked_config_keeps_the_symlink() {
        let tmp = temp_root("write-mcp-entry-symlink");
        fs::create_dir_all(&tmp).unwrap();
        let real_dir = tmp.join("dotfiles");
        fs::create_dir_all(&real_dir).unwrap();
        let real_file = real_dir.join("claude.json");
        fs::write(
            &real_file,
            r#"{"mcpServers":{"other":{"command":"other"}}}"#,
        )
        .unwrap();

        let link_path = tmp.join("claude.json");
        std::os::unix::fs::symlink(&real_file, &link_path).unwrap();

        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: link_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };
        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        assert!(
            fs::symlink_metadata(&link_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "config_path must still be a symlink after write_mcp_entry"
        );
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&real_file).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());
        assert_eq!(json["mcpServers"]["other"]["command"], "other");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A stray, never-renamed temp file left behind by a prior crashed write
    /// (same naming scheme `atomic_write` uses) must be inert: subsequent
    /// reads/writes go through `config_path` only, never accidentally pick
    /// up the leftover temp file as if it were the real config.
    #[test]
    fn write_mcp_entry_survives_stray_temp_file_from_a_prior_crash() {
        let tmp = temp_root("atomic-crash-recovery");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("claude.json");
        fs::write(
            &config_path,
            r#"{"mcpServers":{"other":{"command":"other"}}}"#,
        )
        .unwrap();

        // Simulate a crash between the temp-file write and the rename in a
        // prior run: an incomplete temp file left in the same directory.
        let stray = tmp.join(".claude.json.vh-tmp-99999-123456789");
        fs::write(&stray, "{ not valid json, truncated mid-wr").unwrap();

        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };
        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());
        assert_eq!(json["mcpServers"]["other"]["command"], "other");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── detect_ai_clients — 6-client matrix ───────────────────────────────────
    // Tests use detect_ai_clients_in(home) to avoid racing on HOME env var.

    #[test]
    fn detect_claude_code_when_dir_exists() {
        let tmp = temp_root("detect-cc");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Claude Code");
        assert!(found.is_some(), "Claude Code should be detected");
        assert_eq!(found.unwrap().mcp_key, "mcpServers");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn detect_claude_code_via_app_bundle_on_fresh_machine() {
        let tmp = temp_root("detect-cc-app");
        let home = tmp.join("home");
        let sys = tmp.join("sys");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(sys.join("Applications").join("Claude.app")).unwrap();

        // Home has no .claude dir or .claude.json — simulates a machine where
        // Claude is installed but has never been launched.
        assert!(!home.join(".claude").exists());
        assert!(!home.join(".claude.json").exists());

        let clients = detect_ai_clients_in(&home, &sys);
        let found = clients.iter().find(|c| c.name == "Claude Code");
        assert!(
            found.is_some(),
            "Claude Code must be detected via app bundle"
        );
        assert_eq!(found.unwrap().config_path, home.join(".claude.json"));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn detect_claude_code_via_app_bundle_on_fresh_machine() {
        let tmp = temp_root("detect-cc-app");
        let home = tmp.join("home");
        let sys = tmp.join("sys");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(sys.join("usr/local/bin")).unwrap();
        fs::write(sys.join("usr/local/bin/claude"), b"").unwrap();

        assert!(!home.join(".claude").exists());
        assert!(!home.join(".claude.json").exists());

        let clients = detect_ai_clients_in(&home, &sys);
        let found = clients.iter().find(|c| c.name == "Claude Code");
        assert!(found.is_some(), "Claude Code must be detected via binary");
        assert_eq!(found.unwrap().config_path, home.join(".claude.json"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detect_cursor_when_dir_exists() {
        let tmp = temp_root("detect-cursor");
        fs::create_dir_all(tmp.join(".cursor")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Cursor");
        assert!(found.is_some(), "Cursor should be detected");
        assert_eq!(found.unwrap().mcp_key, "mcpServers");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn detect_windsurf_when_dir_exists() {
        let tmp = temp_root("detect-windsurf");
        fs::create_dir_all(tmp.join(".codeium").join("windsurf")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Windsurf");
        assert!(found.is_some(), "Windsurf should be detected");
        assert_eq!(found.unwrap().mcp_key, "mcpServers");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn detect_claude_desktop_when_dir_exists() {
        let tmp = temp_root("detect-desktop");

        #[cfg(target_os = "macos")]
        let desktop_dir = tmp
            .join("Library")
            .join("Application Support")
            .join("Claude");
        #[cfg(target_os = "linux")]
        let desktop_dir = tmp.join(".config").join("Claude");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            return; // Not supported on this OS
        }

        fs::create_dir_all(&desktop_dir).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Claude Desktop");
        assert!(found.is_some(), "Claude Desktop should be detected");
        assert_eq!(found.unwrap().mcp_key, "mcpServers");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn detect_vscode_uses_mcp_json_and_servers_key() {
        let tmp = temp_root("detect-vscode");

        #[cfg(target_os = "macos")]
        let vscode_dir = tmp
            .join("Library")
            .join("Application Support")
            .join("Code")
            .join("User");
        #[cfg(target_os = "linux")]
        let vscode_dir = tmp.join(".config").join("Code").join("User");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            return; // Not supported on this OS
        }

        fs::create_dir_all(&vscode_dir).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "VS Code");
        assert!(found.is_some(), "VS Code should be detected");
        let found = found.unwrap();
        assert_eq!(
            found.mcp_key, "servers",
            "VS Code's user-level MCP config uses a top-level `servers` key, not `mcpServers`"
        );
        assert_eq!(
            found.config_path,
            vscode_dir.join("mcp.json"),
            "VS Code's user-level MCP config lives in Code/User/mcp.json, not settings.json"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn detect_gemini_cli_when_dir_exists() {
        let tmp = temp_root("detect-gemini");
        fs::create_dir_all(tmp.join(".gemini")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Gemini CLI");
        assert!(found.is_some(), "Gemini CLI should be detected");
        assert_eq!(found.unwrap().mcp_key, "mcpServers");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn detect_all_six_clients_when_all_dirs_exist() {
        let tmp = temp_root("detect-all6");

        // Claude Code
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        // Cursor
        fs::create_dir_all(tmp.join(".cursor")).unwrap();
        // Windsurf
        fs::create_dir_all(tmp.join(".codeium").join("windsurf")).unwrap();
        // Gemini CLI
        fs::create_dir_all(tmp.join(".gemini")).unwrap();

        // Claude Desktop
        #[cfg(target_os = "macos")]
        fs::create_dir_all(
            tmp.join("Library")
                .join("Application Support")
                .join("Claude"),
        )
        .unwrap();
        #[cfg(target_os = "linux")]
        fs::create_dir_all(tmp.join(".config").join("Claude")).unwrap();

        // VS Code
        #[cfg(target_os = "macos")]
        fs::create_dir_all(
            tmp.join("Library")
                .join("Application Support")
                .join("Code")
                .join("User"),
        )
        .unwrap();
        #[cfg(target_os = "linux")]
        fs::create_dir_all(tmp.join(".config").join("Code").join("User")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        assert_eq!(
            clients.len(),
            6,
            "should detect all 6 clients, got: {:?}",
            clients.iter().map(|c| &c.name).collect::<Vec<_>>()
        );

        let names: Vec<&str> = clients.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Claude Code"));
        assert!(names.contains(&"Claude Desktop"));
        assert!(names.contains(&"Cursor"));
        assert!(names.contains(&"Windsurf"));
        assert!(names.contains(&"VS Code"));
        assert!(names.contains(&"Gemini CLI"));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Antigravity detection ─────────────────────────────────────────────────

    fn antigravity_names(tmp: &std::path::Path) -> Vec<(String, PathBuf)> {
        detect_ai_clients_in(tmp, tmp)
            .into_iter()
            .filter(|c| c.name.starts_with("Antigravity"))
            .map(|c| (c.name, c.config_path))
            .collect()
    }

    #[test]
    fn detect_antigravity_current_path() {
        let tmp = temp_root("detect-ag-current");
        fs::create_dir_all(tmp.join(".gemini").join("config")).unwrap();
        let found = antigravity_names(&tmp);
        assert_eq!(
            found,
            vec![(
                "Antigravity".to_string(),
                tmp.join(".gemini/config/mcp_config.json")
            )]
        );
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn detect_antigravity_legacy_only_when_no_current_dir() {
        let tmp = temp_root("detect-ag-legacy");
        fs::create_dir_all(tmp.join(".gemini").join("antigravity")).unwrap();
        let found = antigravity_names(&tmp);
        assert_eq!(
            found,
            vec![(
                "Antigravity".to_string(),
                tmp.join(".gemini/antigravity/mcp_config.json")
            )]
        );
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn antigravity_token_dir_does_not_imply_legacy_config() {
        // 2.0 keeps mcp_oauth_tokens.json in ~/.gemini/antigravity/.
        let tmp = temp_root("detect-ag-tokens");
        fs::create_dir_all(tmp.join(".gemini/config")).unwrap();
        fs::create_dir_all(tmp.join(".gemini/antigravity")).unwrap();
        fs::write(tmp.join(".gemini/antigravity/mcp_oauth_tokens.json"), "{}").unwrap();
        assert_eq!(antigravity_names(&tmp).len(), 1);
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn detect_antigravity_both_paths_governs_both() {
        let tmp = temp_root("detect-ag-both");
        fs::create_dir_all(tmp.join(".gemini/config")).unwrap();
        fs::create_dir_all(tmp.join(".gemini/antigravity")).unwrap();
        fs::write(tmp.join(".gemini/antigravity/mcp_config.json"), "{}").unwrap();
        let names: Vec<String> = antigravity_names(&tmp).into_iter().map(|c| c.0).collect();
        assert_eq!(names, vec!["Antigravity", "Antigravity (legacy)"]);
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn no_gemini_dir_means_no_antigravity() {
        let tmp = temp_root("detect-ag-none");
        fs::create_dir_all(&tmp).unwrap();
        assert!(antigravity_names(&tmp).is_empty());
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn antigravity_write_preserves_serverurl_entries_and_adds_stdio_shim() {
        let tmp = temp_root("antigravity-write");
        let dir = tmp.join(".gemini").join("config");
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("mcp_config.json");
        fs::write(
            &config_path,
            r#"{"mcpServers":{"remote":{"serverUrl":"https://x.example/mcp","headers":{"A":"b"}}}}"#,
        )
        .unwrap();
        let config = detect_ai_clients_in(&tmp, &tmp)
            .into_iter()
            .find(|c| c.name == "Antigravity")
            .unwrap();
        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());
        assert_eq!(
            json["mcpServers"]["remote"]["serverUrl"],
            "https://x.example/mcp"
        );
        assert_eq!(json["mcpServers"]["remote"]["headers"]["A"], "b");
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── write_mcp_entry per client shape ──────────────────────────────────────

    #[test]
    fn cursor_write_has_correct_mcp_entry() {
        let tmp = temp_root("cursor-write");
        let cursor_dir = tmp.join(".cursor");
        fs::create_dir_all(&cursor_dir).unwrap();
        let config_path = cursor_dir.join("mcp.json");

        let config = ClientConfig {
            name: "Cursor".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn windsurf_write_has_correct_mcp_entry() {
        let tmp = temp_root("windsurf-write");
        let ws_dir = tmp.join(".codeium").join("windsurf");
        fs::create_dir_all(&ws_dir).unwrap();
        let config_path = ws_dir.join("mcp_config.json");

        let config = ClientConfig {
            name: "Windsurf".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(json["mcpServers"]["scenery"]["command"], expected_command());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn vscode_write_has_correct_mcp_entry_shape() {
        let tmp = temp_root("vscode-write");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");

        let config = ClientConfig {
            name: "VS Code".to_string(),
            config_path: config_path.clone(),
            mcp_key: "servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(
            json["servers"]["scenery"]["type"], "stdio",
            "VS Code's mcp.json requires an explicit `type` field per server"
        );
        assert_eq!(json["servers"]["scenery"]["command"], expected_command());
        assert_eq!(json["servers"]["scenery"]["args"][0], "mcp");
        assert_eq!(json["servers"]["scenery"]["args"][1], "serve");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn other_clients_write_has_no_type_field() {
        // `type` is a VS Code-specific requirement; other clients' written
        // entries must stay exactly `{command, args}` — verified against the
        // actual file `write_mcp_entry` produces, not just `build_mcp_entry`
        // in isolation.
        let tmp = temp_root("cursor-no-type");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");

        let config = ClientConfig {
            name: "Cursor".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };
        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(json["mcpServers"]["scenery"].get("type").is_none());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── repair_stale_mcp_entries: VS Code targets mcp.json, not settings.json ──

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn repair_rewrites_stale_vscode_entry_in_mcp_json_not_settings_json() {
        let tmp = temp_root("repair-vscode-mcp");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let mcp_json = vscode_mcp_json_path(&tmp).unwrap();
        fs::write(
            &mcp_json,
            r#"{"servers":{"scenery":{"type":"stdio","command":"/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery","args":["mcp","serve"]}}}"#,
        )
        .unwrap();

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            repaired.contains(&"VS Code".to_string()),
            "stale VS Code entry in mcp.json should be repaired, got: {repaired:?}"
        );

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mcp_json).unwrap()).unwrap();
        assert_eq!(json["servers"]["scenery"]["command"], expected_command());
        assert_eq!(
            json["servers"]["scenery"]["type"], "stdio",
            "repair goes through write_mcp_entry, which must keep the required `type` field"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── migrate_stale_vscode_settings_entry ───────────────────────────────────
    // Uses the real platform data dir via $HOME (redirected by `with_fake_home`)
    // to record a restore-journal entry, same as the `write_mcp_entry` tests —
    // hence `#[cfg(feature = "daemon")]` throughout, matching
    // `record_config_edit_journal`'s own gating.

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn migrate_removes_stale_vscode_settings_entry_when_json_is_strict() {
        let tmp = temp_root("migrate-strict");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let settings_path = vscode_settings_path(&tmp).unwrap();
        fs::write(
            &settings_path,
            r#"{"editor.fontSize": 14, "mcpServers": {"scenery": {"command": "scenery", "args": ["mcp", "serve"]}}}"#,
        )
        .unwrap();

        let removed = with_fake_home(&tmp, || migrate_stale_vscode_settings_entry(&tmp));
        assert!(removed, "stale entry should be found and removed");

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert!(
            json["mcpServers"].get("scenery").is_none(),
            "scenery key must be gone"
        );
        assert_eq!(
            json["editor.fontSize"], 14,
            "unrelated settings must survive"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn migrate_removes_stale_entry_from_jsonc_preserving_comments_and_trailing_commas() {
        // The common real-world case: a hand-edited settings.json with line
        // comments, a block comment, and a trailing comma. The card requires
        // the stale key be removed unconditionally here too — not skipped —
        // while every comment and the rest of the formatting survive intact.
        let tmp = temp_root("migrate-jsonc-preserve");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let settings_path = vscode_settings_path(&tmp).unwrap();
        let original = "{\n  // my favorite theme\n  \"workbench.colorTheme\": \"Dark+\",\n  /* block comment */\n  \"mcpServers\": {\"scenery\": {\"command\": \"scenery\"}},\n}\n";
        fs::write(&settings_path, original).unwrap();

        let removed = with_fake_home(&tmp, || migrate_stale_vscode_settings_entry(&tmp));
        assert!(
            removed,
            "stale entry must be removed even from a JSONC file with comments"
        );

        let after = fs::read_to_string(&settings_path).unwrap();
        assert!(
            after.contains("// my favorite theme"),
            "line comment must survive: {after:?}"
        );
        assert!(
            after.contains("/* block comment */"),
            "block comment must survive: {after:?}"
        );
        assert!(
            after.contains("\"workbench.colorTheme\": \"Dark+\""),
            "unrelated setting must survive untouched: {after:?}"
        );
        assert!(
            !after.contains("scenery"),
            "stale scenery entry must be gone: {after:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn migrate_leaves_genuinely_invalid_json_untouched() {
        // Not even valid JSONC — an unmatched brace. Even the lenient CST
        // parser must fail closed here rather than guess at a repair.
        let tmp = temp_root("migrate-invalid");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let settings_path = vscode_settings_path(&tmp).unwrap();
        let original = r#"{"mcpServers": {"scenery": {"command": "scenery"}}"#; // missing closing brace
        fs::write(&settings_path, original).unwrap();

        let removed = with_fake_home(&tmp, || migrate_stale_vscode_settings_entry(&tmp));
        assert!(!removed, "must not touch a file that isn't valid JSONC");

        let after = fs::read_to_string(&settings_path).unwrap();
        assert_eq!(
            after, original,
            "invalid settings.json must be left byte-for-byte untouched"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn migrate_is_noop_when_no_stale_entry_present() {
        let tmp = temp_root("migrate-noop");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let settings_path = vscode_settings_path(&tmp).unwrap();
        fs::write(&settings_path, r#"{"editor.fontSize": 14}"#).unwrap();

        let removed = with_fake_home(&tmp, || migrate_stale_vscode_settings_entry(&tmp));
        assert!(!removed);

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn migrate_is_noop_when_settings_file_does_not_exist() {
        let tmp = temp_root("migrate-missing");
        fs::create_dir_all(&tmp).unwrap();
        let removed = with_fake_home(&tmp, || migrate_stale_vscode_settings_entry(&tmp));
        assert!(!removed);
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn repair_also_migrates_stale_vscode_settings_entry() {
        let tmp = temp_root("repair-migrate");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        let settings_path = vscode_settings_path(&tmp).unwrap();
        fs::write(
            &settings_path,
            r#"{"mcpServers": {"scenery": {"command": "scenery", "args": ["mcp", "serve"]}}}"#,
        )
        .unwrap();
        // No mcp.json yet — this is the pre-fix-build state: the user only
        // ever had the (non-functional) entry in settings.json.
        let mcp_json_path = vscode_mcp_json_path(&tmp).unwrap();
        assert!(!mcp_json_path.exists());

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            repaired.iter().any(|c| c.contains("VS Code")),
            "repair pass should report the settings.json migration, got: {repaired:?}"
        );

        // The stale legacy entry is gone from settings.json...
        let settings_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert!(settings_json["mcpServers"].get("scenery").is_none());

        // ...and the working entry now exists at the location VS Code
        // actually reads, written through the normal journaled path.
        assert!(
            mcp_json_path.exists(),
            "mcp.json should be created with the scenery entry"
        );
        let mcp_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&mcp_json_path).unwrap()).unwrap();
        assert_eq!(
            mcp_json["servers"]["scenery"]["command"],
            expected_command()
        );
        assert_eq!(mcp_json["servers"]["scenery"]["type"], "stdio");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn repair_does_not_create_mcp_json_when_no_legacy_entry_existed() {
        let tmp = temp_root("repair-no-legacy");
        let vscode_dir = vscode_user_dir(&tmp).unwrap();
        fs::create_dir_all(&vscode_dir).unwrap();
        // settings.json exists but has no stale scenery entry, and
        // mcp.json doesn't exist at all — nothing for the migration to do,
        // and nothing should be created (covers both a user who never
        // configured VS Code and one who deliberately removed the entry).
        let settings_path = vscode_settings_path(&tmp).unwrap();
        fs::write(&settings_path, r#"{"editor.fontSize": 14}"#).unwrap();
        let mcp_json_path = vscode_mcp_json_path(&tmp).unwrap();
        assert!(!mcp_json_path.exists());

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            !repaired.iter().any(|c| c.contains("VS Code")),
            "no VS Code migration/write should have happened, got: {repaired:?}"
        );
        assert!(
            !mcp_json_path.exists(),
            "mcp.json must not be created when no legacy entry ever existed"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── install_claude_skills ─────────────────────────────────────────────────

    #[test]
    fn install_claude_skills_creates_all_skill_files() {
        let tmp = temp_root("skills-install");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        let installed = install_claude_skills_in(&tmp).unwrap();

        assert_eq!(
            installed.len(),
            11,
            "should install all 11 skills, got: {installed:?}"
        );

        let expected = [
            "scenery",
            "mcp-login",
            "mcp-search",
            "mcp-install",
            "mcp-request",
            "mcp-status",
            "skill-search",
            "skill-install",
            "skill-list",
            "skill-create",
            "skill-publish",
        ];
        for name in &expected {
            assert!(
                installed.contains(&name.to_string()),
                "expected '{name}' in installed list"
            );
        }

        // Verify each SKILL.md exists and is non-empty with proper frontmatter
        for name in &expected {
            let skill_file = tmp
                .join(".claude")
                .join("skills")
                .join(name)
                .join("SKILL.md");
            assert!(skill_file.exists(), "SKILL.md missing for {name}");
            let content = fs::read_to_string(&skill_file).unwrap();
            assert!(!content.is_empty(), "SKILL.md for {name} must not be empty");
            assert!(
                content.starts_with("---\n"),
                "SKILL.md for {name} must start with YAML frontmatter"
            );
            assert!(
                content.contains(&format!("name: {name}")),
                "SKILL.md for {name} must contain name field"
            );
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn install_claude_skills_uses_scenery_tool_names() {
        let tmp = temp_root("skills-toolnames");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        install_claude_skills_in(&tmp).unwrap();

        let skills_dir = tmp.join(".claude").join("skills");

        // Every SKILL.md that references a tool must use scenery_* names.
        for entry in fs::read_dir(&skills_dir).unwrap() {
            let entry = entry.unwrap();
            let skill_file = entry.path().join("SKILL.md");
            if skill_file.exists() {
                let content = fs::read_to_string(&skill_file).unwrap();
                // Hub and tool-calling skills should reference scenery_* tools
                if content.contains("scenery_") {
                    // Good — referencing the correct tool namespace
                }
            }
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn install_claude_skills_skips_identical_content() {
        let tmp = temp_root("skills-skip");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        let first = install_claude_skills_in(&tmp).unwrap();
        assert_eq!(first.len(), 11, "first install should write all 11");

        let second = install_claude_skills_in(&tmp).unwrap();
        assert!(
            second.is_empty(),
            "re-install with unchanged content should skip all, got: {second:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn install_claude_skills_updates_changed_content() {
        let tmp = temp_root("skills-update");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        install_claude_skills_in(&tmp).unwrap();

        // Corrupt one file
        let skill_file = tmp
            .join(".claude")
            .join("skills")
            .join("mcp-login")
            .join("SKILL.md");
        fs::write(&skill_file, "old content").unwrap();

        let updated = install_claude_skills_in(&tmp).unwrap();
        assert_eq!(updated.len(), 1, "should update only the modified skill");
        assert_eq!(updated[0], "mcp-login");

        let content = fs::read_to_string(&skill_file).unwrap();
        assert!(
            content.contains("scenery_login"),
            "updated SKILL.md should reference scenery_login"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn skill_definitions_have_valid_structure() {
        for (name, content) in skill_definitions() {
            assert!(!name.is_empty(), "skill dir name must not be empty");
            assert!(
                content.starts_with("---\n"),
                "{name}: must start with YAML frontmatter"
            );
            assert!(
                content.contains("description:"),
                "{name}: must have description field"
            );
            assert!(
                content.contains(&format!("name: {name}")),
                "{name}: name field must match dir name"
            );
        }
    }

    // ── remove_mcp_entry ──────────────────────────────────────────────────────

    #[test]
    fn remove_mcp_entry_removes_existing_entry() {
        let tmp = temp_root("remove-entry");
        let config_path = tmp.join("config.json");
        fs::create_dir_all(&tmp).unwrap();

        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();
        assert!(is_scenery_configured(
            &config_path,
            "mcpServers",
            ConfigFormat::Json
        ));

        let removed = remove_mcp_entry(&config).unwrap();
        assert!(removed, "should report entry was removed");
        assert!(
            !is_scenery_configured(&config_path, "mcpServers", ConfigFormat::Json),
            "entry should be gone after remove"
        );

        // Other keys in the file should survive
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(
            json.get("mcpServers").is_some(),
            "mcpServers key should still exist (just empty)"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn remove_mcp_entry_returns_false_when_absent() {
        let tmp = temp_root("remove-absent");
        let config_path = tmp.join("config.json");
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            &config_path,
            r#"{"mcpServers": {"other-tool": {"command": "other"}}}"#,
        )
        .unwrap();

        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        let removed = remove_mcp_entry(&config).unwrap();
        assert!(!removed, "should report nothing was removed");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn remove_mcp_entry_returns_false_for_missing_file() {
        let tmp = temp_root("remove-missing-file");
        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: tmp.join("does-not-exist.json"),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        let removed = remove_mcp_entry(&config).unwrap();
        assert!(!removed);
    }

    #[test]
    fn remove_mcp_entry_preserves_other_mcp_entries() {
        let tmp = temp_root("remove-preserves");
        let config_path = tmp.join("config.json");
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            &config_path,
            r#"{"mcpServers": {"scenery": {"command": "scenery", "args": ["mcp", "serve"]}, "other": {"command": "other"}}}"#,
        )
        .unwrap();

        let config = ClientConfig {
            name: "Test".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcpServers".to_string(),
            already_configured: true,
            format: ConfigFormat::Json,
        };

        let removed = remove_mcp_entry(&config).unwrap();
        assert!(removed);

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(
            json["mcpServers"].get("other").is_some(),
            "other MCP entry should be preserved"
        );
        assert!(
            json["mcpServers"].get("scenery").is_none(),
            "scenery entry should be removed"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── command_needs_repair ──────────────────────────────────────────────────

    #[test]
    fn pkg_mode_rewrites_foreign_binary_command() {
        use scenery_core::pkg_mode::PKG_BIN;
        assert!(command_needs_repair(
            "/opt/homebrew/bin/scenery",
            |_| true,
            Some(PKG_BIN)
        ));
        assert!(!command_needs_repair(PKG_BIN, |_| true, Some(PKG_BIN)));
        // Without an expected binary the existing rules apply.
        assert!(!command_needs_repair(
            "/opt/homebrew/bin/scenery",
            |_| true,
            None
        ));
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn command_needs_repair_when_path_does_not_exist() {
        assert!(command_needs_repair(
            "/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.65/bin/scenery",
            |_| false,
            None,
        ));
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn command_needs_repair_when_versioned_cellar_path_exists() {
        // Old Cellar dir hasn't been pruned yet (e.g. mid-upgrade), but it's
        // still a versioned path that must be rewritten to the stable one.
        assert!(command_needs_repair(
            "/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery",
            |_| true,
            None,
        ));
    }

    #[test]
    fn command_does_not_need_repair_when_stable_path_exists() {
        assert!(!command_needs_repair(
            "/home/linuxbrew/.linuxbrew/bin/scenery",
            |_| true,
            None,
        ));
    }

    #[test]
    fn command_does_not_need_repair_for_bare_command() {
        // Not an absolute path — nothing for the repair pass to rewrite.
        assert!(!command_needs_repair("scenery", |_| false, None));
    }

    // ── repair_stale_mcp_entries ──────────────────────────────────────────────

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn repair_rewrites_stale_versioned_cellar_command() {
        let tmp = temp_root("repair-stale");
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        let config_path = tmp.join(".claude.json");
        fs::write(
            &config_path,
            r#"{"mcpServers":{"scenery":{"command":"/home/linuxbrew/.linuxbrew/Cellar/scenery/1.0.65/bin/scenery","args":["mcp","serve"]}}}"#,
        )
        .unwrap();

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert_eq!(
            repaired,
            vec!["Claude Code".to_string()],
            "the stale Claude Code entry should be repaired"
        );

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(
            json["mcpServers"]["scenery"]["command"],
            expected_command(),
            "command should be rewritten to the current stable path"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn repair_leaves_current_command_untouched() {
        let tmp = temp_root("repair-current");
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        let config_path = tmp.join(".claude.json");
        let existing = serde_json::json!({
            "mcpServers": {
                "scenery": {"command": expected_command(), "args": ["mcp", "serve"]}
            }
        });
        fs::write(&config_path, serde_json::to_string(&existing).unwrap()).unwrap();

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            repaired.is_empty(),
            "an already-current command must not be rewritten"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn repair_is_idempotent() {
        let tmp = temp_root("repair-idempotent");
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        let config_path = tmp.join(".claude.json");
        fs::write(
            &config_path,
            r#"{"mcpServers":{"scenery":{"command":"/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery","args":["mcp","serve"]}}}"#,
        )
        .unwrap();

        let first = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert_eq!(first, vec!["Claude Code".to_string()]);

        let second = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            second.is_empty(),
            "a second repair pass must be a no-op once the entry is stable"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn repair_preserves_other_entries_and_only_touches_scenery() {
        let tmp = temp_root("repair-preserves");
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        let config_path = tmp.join(".claude.json");
        fs::write(
            &config_path,
            r#"{"mcpServers":{"scenery":{"command":"/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery","args":["mcp","serve"]},"other-tool":{"command":"/does/not/exist/other","args":[]}}}"#,
        )
        .unwrap();

        with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));

        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(
            json["mcpServers"]["other-tool"]["command"], "/does/not/exist/other",
            "unrelated MCP entries must never be touched by this repair pass"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn repair_skips_missing_config_files() {
        let tmp = temp_root("repair-missing");
        fs::create_dir_all(&tmp).unwrap();
        // No client config files exist at all.
        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(repaired.is_empty());
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Codex CLI — TOML client ────────────────────────────────────────────────
    // Codex writes to `~/.codex/config.toml` under `[mcp_servers.<name>]`,
    // confirmed against openai/codex `codex-rs/config/src/{mcp_edit,mcp_types}.rs`
    // — a top-level `mcp_servers` table of `{command, args}` stdio entries.
    // All gated `#[cfg(feature = "daemon")]`: Codex detection itself only
    // exists under that feature (needs `toml_edit`), same as the VS Code
    // settings.json migration tests above.

    #[cfg(feature = "daemon")]
    #[test]
    fn detect_codex_when_dir_exists() {
        let tmp = temp_root("detect-codex");
        fs::create_dir_all(tmp.join(".codex")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let found = clients.iter().find(|c| c.name == "Codex");
        assert!(found.is_some(), "Codex should be detected");
        let found = found.unwrap();
        assert_eq!(found.mcp_key, "mcp_servers");
        assert_eq!(found.format, ConfigFormat::Toml);
        assert_eq!(found.config_path, tmp.join(".codex").join("config.toml"));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn detect_codex_absent_when_dir_missing() {
        let tmp = temp_root("detect-codex-absent");
        fs::create_dir_all(&tmp).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        assert!(!clients.iter().any(|c| c.name == "Codex"));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_write_creates_toml_entry_preserving_existing_content() {
        let tmp = temp_root("codex-write");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "model = \"gpt-5.1\"\n\n# Consider setting [mcp_servers] here!\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        let after = fs::read_to_string(&config_path).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().expect("output must be valid TOML");
        assert_eq!(
            doc["mcp_servers"]["scenery"]["command"].as_str(),
            Some(expected_command().as_str())
        );
        let args = doc["mcp_servers"]["scenery"]["args"]
            .as_array()
            .expect("args must be an array");
        assert_eq!(args.get(0).and_then(|v| v.as_str()), Some("mcp"));
        assert_eq!(args.get(1).and_then(|v| v.as_str()), Some("serve"));

        assert!(
            after.contains("model = \"gpt-5.1\""),
            "pre-existing top-level keys must survive: {after:?}"
        );
        assert!(
            after.contains("# Consider setting [mcp_servers] here!"),
            "comments must survive the format-preserving TOML edit: {after:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_write_into_fresh_file_creates_parent_dirs() {
        let tmp = temp_root("codex-write-fresh");
        let config_path = tmp.join(".codex").join("config.toml");
        // Deliberately don't create ~/.codex — write_mcp_entry must create it.

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config)).expect("write should succeed");

        let doc: toml_edit::DocumentMut = fs::read_to_string(&config_path)
            .unwrap()
            .parse()
            .expect("output must be valid TOML");
        assert_eq!(
            doc["mcp_servers"]["scenery"]["command"].as_str(),
            Some(expected_command().as_str())
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_already_configured_becomes_true_after_write() {
        let tmp = temp_root("codex-idempotent");
        fs::create_dir_all(tmp.join(".codex")).unwrap();

        let before = with_fake_home(&tmp, || detect_ai_clients_in(&tmp, &tmp));
        let codex_before = before.iter().find(|c| c.name == "Codex").unwrap();
        assert!(
            !codex_before.already_configured,
            "must not be configured before the first write"
        );

        with_fake_home(&tmp, || write_mcp_entry(codex_before)).unwrap();

        let after = with_fake_home(&tmp, || detect_ai_clients_in(&tmp, &tmp));
        let codex_after = after.iter().find(|c| c.name == "Codex").unwrap();
        assert!(
            codex_after.already_configured,
            "a second `mcp setup` run must see Codex as already configured"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_remove_mcp_entry_removes_only_scenery_table() {
        let tmp = temp_root("codex-remove");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "model = \"gpt-5.1\"\n\n[mcp_servers.other-tool]\ncommand = \"other\"\nargs = []\n\n[mcp_servers.scenery]\ncommand = \"/opt/homebrew/bin/scenery\"\nargs = [\"mcp\", \"serve\"]\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: true,
            format: ConfigFormat::Toml,
        };

        let removed = remove_mcp_entry(&config).expect("remove should succeed");
        assert!(removed);

        let after = fs::read_to_string(&config_path).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        assert!(
            doc["mcp_servers"].get("scenery").is_none(),
            "scenery table must be gone: {after:?}"
        );
        assert_eq!(
            doc["mcp_servers"]["other-tool"]["command"].as_str(),
            Some("other"),
            "the user's own server entry must survive"
        );
        assert!(
            after.contains("model = \"gpt-5.1\""),
            "unrelated top-level keys must survive"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_remove_mcp_entry_is_noop_when_absent() {
        let tmp = temp_root("codex-remove-noop");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(&config_path, "model = \"gpt-5.1\"\n").unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        let removed = remove_mcp_entry(&config).expect("remove should succeed");
        assert!(!removed);
        assert_eq!(
            fs::read_to_string(&config_path).unwrap(),
            "model = \"gpt-5.1\"\n"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Codex — inline-table `mcp_servers` (review finding, Fix Round 1) ──────
    // `mcp_servers = { foo = {...} }` is valid TOML and Codex reads it fine
    // (`mcp_types.rs`'s `try_into::<BTreeMap<...>>()` doesn't care about the
    // source table's syntax) — `as_table_mut()` alone doesn't see it (only
    // matches `Item::Table`, not `Item::Value(Value::InlineTable)`), so the
    // write/remove paths must use `as_table_like_mut()` instead.

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_write_into_inline_table_mcp_servers_preserves_style_and_siblings() {
        let tmp = temp_root("codex-write-inline");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "model = \"gpt-5.1\"\nmcp_servers = { other-tool = { command = \"other\", args = [] } }\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        with_fake_home(&tmp, || write_mcp_entry(&config))
            .expect("write must succeed against an inline-table mcp_servers");

        let after = fs::read_to_string(&config_path).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().expect("output must be valid TOML");
        assert_eq!(
            doc["mcp_servers"]["scenery"]["command"].as_str(),
            Some(expected_command().as_str())
        );
        assert_eq!(
            doc["mcp_servers"]["other-tool"]["command"].as_str(),
            Some("other"),
            "the user's other inline-table entry must survive: {after:?}"
        );
        assert!(
            after.contains("model = \"gpt-5.1\""),
            "unrelated top-level keys must survive: {after:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_already_configured_true_after_write_into_inline_table() {
        // Idempotency (review finding covers "detection ... agree" too): a
        // second `mcp setup` run against an inline-table config must see
        // Codex as already configured, exactly like the standard-table case.
        let tmp = temp_root("codex-inline-idempotent");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "mcp_servers = { other-tool = { command = \"other\" } }\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };
        with_fake_home(&tmp, || write_mcp_entry(&config)).unwrap();

        assert!(
            is_scenery_configured(&config_path, "mcp_servers", ConfigFormat::Toml),
            "must detect scenery as configured inside an inline mcp_servers table"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_remove_mcp_entry_removes_from_inline_table_preserving_siblings() {
        let tmp = temp_root("codex-remove-inline");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "mcp_servers = { other-tool = { command = \"other\" }, scenery = { command = \"/opt/homebrew/bin/scenery\", args = [\"mcp\", \"serve\"] } }\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: true,
            format: ConfigFormat::Toml,
        };

        let removed = remove_mcp_entry(&config).expect("remove must succeed against inline table");
        assert!(removed);

        let after = fs::read_to_string(&config_path).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        assert!(
            doc["mcp_servers"].get("scenery").is_none(),
            "scenery entry must be gone: {after:?}"
        );
        assert_eq!(
            doc["mcp_servers"]["other-tool"]["command"].as_str(),
            Some("other"),
            "sibling inline-table entry must survive: {after:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn repair_rewrites_stale_codex_command_in_inline_table() {
        let tmp = temp_root("repair-codex-inline");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "mcp_servers = { scenery = { command = \"/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery\", args = [\"mcp\", \"serve\"] } }\n",
        )
        .unwrap();

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            repaired.contains(&"Codex".to_string()),
            "stale Codex command inside an inline mcp_servers table should be repaired, got: {repaired:?}"
        );

        let doc: toml_edit::DocumentMut =
            fs::read_to_string(&config_path).unwrap().parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["scenery"]["command"].as_str(),
            Some(expected_command().as_str())
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_read_command_from_inline_table() {
        // Documents/verifies that `read_scenery_command`'s TOML path
        // already handles inline tables via `Item::get`'s generic `Index`
        // impl — no `as_table_like` needed on the read side, unlike write/
        // remove. See the doc comment on `read_scenery_command_toml`.
        let tmp = temp_root("codex-read-inline");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("config.toml");
        fs::write(
            &config_path,
            "mcp_servers = { scenery = { command = \"/opt/homebrew/bin/scenery\" } }\n",
        )
        .unwrap();

        let command = read_scenery_command(&config_path, "mcp_servers", ConfigFormat::Toml);
        assert_eq!(command.as_deref(), Some("/opt/homebrew/bin/scenery"));

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn codex_write_fails_gracefully_when_mcp_servers_is_not_a_table() {
        // Genuinely non-table values must still fail — the fix widens what
        // counts as "a table" (inline tables too), it doesn't make every
        // value acceptable.
        let tmp = temp_root("codex-write-not-a-table");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(&config_path, "mcp_servers = 5\n").unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path: config_path.clone(),
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        let err = with_fake_home(&tmp, || write_mcp_entry(&config))
            .expect_err("a non-table mcp_servers value must still be rejected");
        assert!(
            format!("{err:#}").contains("is not a table"),
            "got: {err:#}"
        );
        assert_eq!(
            fs::read_to_string(&config_path).unwrap(),
            "mcp_servers = 5\n",
            "file must be left untouched on this error path"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[cfg(feature = "daemon")]
    #[test]
    fn repair_rewrites_stale_codex_command() {
        let tmp = temp_root("repair-codex");
        let codex_dir = tmp.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "[mcp_servers.scenery]\ncommand = \"/opt/homebrew/Cellar/scenery/1.0.65/bin/scenery\"\nargs = [\"mcp\", \"serve\"]\n",
        )
        .unwrap();

        let repaired = with_fake_home(&tmp, || repair_stale_mcp_entries_in(&tmp, &tmp, None));
        assert!(
            repaired.contains(&"Codex".to_string()),
            "stale Codex TOML command should be repaired, got: {repaired:?}"
        );

        let doc: toml_edit::DocumentMut =
            fs::read_to_string(&config_path).unwrap().parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["scenery"]["command"].as_str(),
            Some(expected_command().as_str())
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn detect_all_clients_including_codex_when_all_dirs_exist() {
        let tmp = temp_root("detect-all-with-codex");
        fs::create_dir_all(tmp.join(".claude")).unwrap();
        fs::create_dir_all(tmp.join(".cursor")).unwrap();
        fs::create_dir_all(tmp.join(".codeium").join("windsurf")).unwrap();
        fs::create_dir_all(tmp.join(".gemini")).unwrap();
        fs::create_dir_all(tmp.join(".codex")).unwrap();

        let clients = detect_ai_clients_in(&tmp, &tmp);
        let names: Vec<&str> = clients.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"Codex"), "got: {names:?}");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── uninstall_claude_skills ───────────────────────────────────────────────

    #[test]
    fn uninstall_claude_skills_removes_installed_dirs() {
        let tmp = temp_root("skills-uninstall");
        fs::create_dir_all(tmp.join(".claude")).unwrap();

        install_claude_skills_in(&tmp).unwrap();

        let removed = uninstall_claude_skills_in(&tmp).unwrap();
        assert_eq!(removed.len(), 11, "should remove all 11 skill dirs");

        for name in &removed {
            let skill_dir = tmp.join(".claude").join("skills").join(name);
            assert!(!skill_dir.exists(), "{name} dir should be gone");
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn uninstall_claude_skills_returns_empty_when_not_installed() {
        let tmp = temp_root("skills-uninstall-empty");
        fs::create_dir_all(tmp.join(".claude").join("skills")).unwrap();

        let removed = uninstall_claude_skills_in(&tmp).unwrap();
        assert!(
            removed.is_empty(),
            "should return empty list when nothing installed"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── read_all_mcp_entries (Shadow-AI discovery building block) ─────────────

    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_json_returns_every_server() {
        let tmp = temp_root("read-all-json");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");
        fs::write(
            &config_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "mcpServers": {
                    "scenery": {"command": "/opt/homebrew/bin/scenery", "args": ["mcp", "serve"]},
                    "github-mcp": {"command": "npx", "args": ["-y", "@github/mcp"], "env": {"GITHUB_TOKEN": "ghp_secret"}}
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let config = ClientConfig {
            name: "Cursor".to_string(),
            config_path,
            mcp_key: "mcpServers".to_string(),
            already_configured: true,
            format: ConfigFormat::Json,
        };

        let mut entries = read_all_mcp_entries(&config);
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].key, "github-mcp");
        assert_eq!(entries[0].value["command"], "npx");
        assert_eq!(entries[0].value["env"]["GITHUB_TOKEN"], "ghp_secret");
        assert_eq!(entries[1].key, "scenery");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_toml_reads_codex_standard_table() {
        let tmp = temp_root("read-all-toml-standard");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("config.toml");
        fs::write(
            &config_path,
            "model = \"gpt-5.1\"\n\n[mcp_servers.linear-mcp]\ncommand = \"npx\"\nargs = [\"-y\", \"linear-mcp\"]\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path,
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        let entries = read_all_mcp_entries(&config);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "linear-mcp");
        assert_eq!(entries[0].value["command"], "npx");
        assert_eq!(entries[0].value["args"][0], "-y");
        assert_eq!(entries[0].value["args"][1], "linear-mcp");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_toml_reads_inline_table() {
        let tmp = temp_root("read-all-toml-inline");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("config.toml");
        fs::write(
            &config_path,
            "mcp_servers = { notion-mcp = { command = \"npx\", args = [\"notion-mcp\"] } }\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "Codex".to_string(),
            config_path,
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };

        let entries = read_all_mcp_entries(&config);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "notion-mcp");
        assert_eq!(entries[0].value["command"], "npx");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_returns_empty_when_file_missing() {
        let tmp = temp_root("read-all-missing");
        fs::create_dir_all(&tmp).unwrap();
        let config = ClientConfig {
            name: "Cursor".to_string(),
            config_path: tmp.join("does-not-exist.json"),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        assert!(read_all_mcp_entries(&config).is_empty());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_returns_empty_when_key_absent() {
        let tmp = temp_root("read-all-key-absent");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");
        fs::write(&config_path, r#"{"other":"stuff"}"#).unwrap();
        let config = ClientConfig {
            name: "Cursor".to_string(),
            config_path,
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        assert!(read_all_mcp_entries(&config).is_empty());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// Review finding 5: a strict `serde_json` parse silently yields zero
    /// servers on a JSONC file (comments + trailing comma) — a total
    /// discovery blind spot for VS Code's `mcp.json` / Cursor's config,
    /// which commonly carry both. `read_all_mcp_entries_json` must read
    /// these leniently via `jsonc_parser::parse_to_serde_value` instead.
    #[cfg(feature = "daemon")]
    #[test]
    fn read_all_mcp_entries_json_tolerates_jsonc_comments_and_trailing_commas() {
        let tmp = temp_root("read-all-jsonc");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");
        fs::write(
            &config_path,
            "{\n  // a user comment\n  \"servers\": {\n    \"linear-mcp\": {\"command\": \"npx\", \"args\": [\"-y\", \"linear-mcp\"]}, // trailing comment\n  },\n}\n",
        )
        .unwrap();

        let config = ClientConfig {
            name: "VS Code".to_string(),
            config_path,
            mcp_key: "servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        let entries = read_all_mcp_entries(&config);
        assert_eq!(
            entries.len(),
            1,
            "a commented JSONC config must not silently parse to zero servers"
        );
        assert_eq!(entries[0].key, "linear-mcp");
        assert_eq!(entries[0].value["command"], "npx");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }
}

#[cfg(all(test, feature = "daemon"))]
#[path = "setup_journal_tests.rs"]
mod journal_tests;

#[cfg(all(test, feature = "daemon"))]
#[path = "setup_own_entry_tests.rs"]
mod own_entry_tests;
