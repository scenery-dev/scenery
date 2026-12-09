//! `scenery` — Scenery runner user CLI.
//!
//! Subcommand tree:
//!
//! ```text
//! scenery doctor
//! scenery skill list
//! scenery skill install <skill-ref> [--registry-url <url>]
//! scenery skill info <id>
//! scenery skill run <id> --input <file> [--stub]
//! scenery skill import <path>
//! scenery plugin export <path> --format <fmt> [--output-dir <dir>]
//! scenery plugin import <path> [--output-dir <dir>]
//! scenery skill validate <path>
//! scenery auth login [--registry-url <url>]
//! scenery auth logout [--registry-url <url>]
//! scenery auth status [--registry-url <url>]
//! scenery mcp serve
//! scenery mcp setup [--client <name>] [--dry-run]
//! scenery mcp sync
//! scenery mcp backends
//! scenery daemon run [--foreground]
//! scenery daemon install
//! scenery daemon uninstall
//! scenery migrate list-backups
//! scenery migrate rollback --ts <ts> [--slug <slug>] [--yes]
//! ```
//!
//! `mcp serve` is the AI-client entry point — what `mcp setup` writes into
//! Claude Code / Cursor / etc. configs. The shim relays over `SocketBackend`
//! and, when the daemon is unreachable, returns a structured JSON-RPC error
//! containing install/restart instructions (M4 contract).

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::DEFAULT_REGISTRY_URL;

mod commands_migrate;
mod daemon_uninstall;
mod device_trust;
mod install;
mod inventory;
mod local;
mod logging;
mod market;
mod pair;
mod rotating_file;
mod scan;

/// Serializes every test in this crate that mutates the process-global `HOME`.
#[cfg(test)]
pub(crate) static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
mod skill_edits;
mod status;
mod token_input;
mod uninstall;

// ── CLI structure ─────────────────────────────────────────────────────────────

#[derive(Debug, Parser)]
#[command(
    name = "scenery",
    bin_name = "scenery",
    version,
    about = "Scenery runner — governed AI platform"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Scan this machine for skills, MCP servers and plugins (no runner needed).
    Scan(scan::ScanArgs),
    /// List this machine's skills, plugins and MCP servers with a local basic check (read-only).
    Inventory(inventory::InventoryArgs),
    /// Print a read-only snapshot of Scenery on this machine (for the Mac app).
    Status(status::StatusArgs),
    /// Free local mode: manage, turn off and on, remove and restore skills and plugins (no runner needed).
    Local(local::LocalArgs),
    /// Link public GitHub repos and install single skills from them (free mode, no runner needed).
    Market(market::MarketArgs),
    /// Print health status: daemon reachability, state directory, versions.
    Doctor {
        /// Registry URL to probe for reachability check.
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Skill management subcommands.
    #[command(subcommand)]
    Skill(SkillCommand),

    /// Authentication subcommands.
    #[command(subcommand)]
    Auth(AuthCommand),

    /// MCP subcommands (AI client integration).
    #[command(subcommand)]
    Mcp(McpCommand),

    /// Daemon lifecycle subcommands.
    #[command(subcommand)]
    Daemon(DaemonCommand),

    /// Plugin management subcommands (.mcpb / Claude Code plugin format).
    #[command(subcommand)]
    Plugin(PluginCommand),

    /// Sync status subcommands — inspect the daemon reconciler state.
    #[command(subcommand)]
    Sync(SyncCommand),

    /// Managed-paths backup and rollback.
    #[command(subcommand)]
    Migrate(commands_migrate::MigrateCommand),

    /// Manage which registry signing keys this runner trusts.
    #[command(subcommand)]
    Trust(device_trust::TrustCommand),

    /// Remove Scenery and restore the host to its pre-install state.
    ///
    /// Unwinds every external change in reverse — stops the daemon, strips the
    /// scenery entries from all AI client configs, removes brokered MCP
    /// servers completely (they can't run without the runner), restores anything
    /// Scenery took over, and writes a restore report listing what was
    /// removed, what was kept, and what to re-add on your own configuration.
    Uninstall {
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Also delete the Scenery data directory and keychain token.
        #[arg(long)]
        purge: bool,
        /// Show the plan and report without changing anything.
        #[arg(long)]
        dry_run: bool,
        /// Directory to write the restore report into (default: home).
        #[arg(long)]
        report_dir: Option<std::path::PathBuf>,
        /// Registry URL for the backend device-deprovision call.
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,
        /// Restore client configs and remove Scenery's skills from clients on
        /// this machine only. No server calls: the device stays paired and
        /// nothing is archived. Used by the macOS pkg uninstaller.
        #[arg(long, conflicts_with = "purge")]
        local_only: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// List all installed skills.
    List,

    /// Install a skill from a local bundle directory or a registry ID.
    ///
    /// SKILL_REF is treated as a local path if the path exists on disk;
    /// otherwise it is sent to the registry as an ID.
    ///
    /// Registry installs are device-scoped by default: the skill is installed
    /// only on the device running this command, matching `skill uninstall`.
    /// Pass `--all-devices` to fan the install out to every device registered
    /// to your account (the old default).
    Install {
        /// Local bundle directory path or registry skill ID.
        skill_ref: String,

        /// Symlink instead of copying the bundle (Unix only, dev mode).
        /// Ignored for registry installs.
        #[arg(long, default_value_t = false)]
        link: bool,

        /// Registry base URL (registry installs only).
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,

        /// Install on every device registered to your account instead of
        /// just this one (registry installs only).
        #[arg(long, default_value_t = false)]
        all_devices: bool,

        /// Pin to a specific registry version instead of latest
        /// (registry installs only).
        #[arg(long)]
        version: Option<String>,
    },

    /// Search the skill registry for available skills.
    Search {
        /// Search query (keyword or partial skill name).
        query: String,

        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Show detailed information about an installed skill.
    Info {
        /// Skill ID to inspect.
        id: String,
    },

    /// Run an installed skill with the provided input.
    Run {
        /// Skill ID to run.
        id: String,

        /// Path to a JSON file containing the run input.
        #[arg(long, value_name = "FILE")]
        input: camino::Utf8PathBuf,

        /// Skip model calls; execute stub outputs only.
        #[arg(long, default_value_t = false)]
        stub: bool,

        /// Model name to use (overrides OLLAMA_MODEL env var and manifest recommendations).
        #[arg(long)]
        model: Option<String>,
    },

    /// Import a SKILL.md file and scaffold a local bundle directory.
    Import {
        /// Path to the SKILL.md file.
        path: camino::Utf8PathBuf,

        /// Registry base URL used to call the scan endpoint.
        /// When omitted, scanning is skipped (offline / unauthenticated mode).
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,

        /// Bypass the scan warning and proceed even when the verdict is risky
        /// (Medium / High / Critical). Required when the scan flags a concern
        /// and you have reviewed the findings.
        #[arg(long, default_value_t = false)]
        confirm_risky: bool,

        /// Automatically apply recommended metadata (vh_triggers, vh_model) when
        /// any recommended fields are missing, without prompting.
        #[arg(long, default_value_t = false)]
        accept_suggestions: bool,

        /// Skip the recommendation prompt entirely; do not add missing metadata.
        #[arg(long, default_value_t = false)]
        skip_metadata: bool,
    },

    /// Validate a skill bundle directory.
    Validate {
        /// Path to the skill bundle directory.
        path: camino::Utf8PathBuf,
    },

    /// Scaffold a new SKILL.md-rooted skill.
    Init {
        /// Skill name (becomes the directory and the `name` frontmatter field).
        name: String,
        /// Target parent directory (default: current directory).
        #[arg(long)]
        output_dir: Option<camino::Utf8PathBuf>,
    },

    /// Publish a SKILL.md-rooted skill to the registry.
    Publish {
        /// Path to the skill directory (must contain SKILL.md).
        path: camino::Utf8PathBuf,
        /// Registry base URL.
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: String,
        /// Compile and validate without creating a registry entry.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// How to resolve a detected duplicate (same content under a different
        /// name in your org): use-existing, new-version, fork, or force.
        /// Without this, publish is blocked with a similarity report so you
        /// can choose.
        #[arg(long, value_name = "ACTION")]
        on_duplicate: Option<String>,
        /// New skill name to use when --on-duplicate=fork.
        #[arg(long)]
        fork_name: Option<String>,
    },

    /// Convert a legacy skill bundle to SKILL.md format.
    Convert {
        /// Path to the legacy bundle directory (must contain manifest.json).
        path: camino::Utf8PathBuf,
        /// Output directory for the new SKILL.md tree (default: <path>-skill-md/).
        #[arg(long)]
        output_dir: Option<camino::Utf8PathBuf>,
    },

    /// Uninstall (remove) a locally installed skill.
    ///
    /// Removes the skill's versioned install directory, the active/ symlink,
    /// and the installed_skills / skill_versions DB rows.  Execution counts
    /// and ratings are preserved for historical audit purposes.
    ///
    /// If the skill was installed via a managed backend desired-state record,
    /// the backend installation is also deactivated so the reconciler will not
    /// reinstall it on the next sync.
    #[command(alias = "remove")]
    Uninstall {
        /// Skill ID to remove.
        id: String,

        /// Registry base URL (used to deactivate managed installs).
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Merge a catalog update into your edited copy of a skill (a branch).
    ///
    /// Writes the three-way merge, conflict markers included, to
    /// `~/.local/share/Scenery/merges/<slug>/`; the running skill is not
    /// touched. `--continue` uploads it once no markers remain; `--apply` also
    /// switches the live skill to it (the old tree is kept).
    Merge {
        /// Skill folder name or registry ID.
        slug: String,
        /// Upload the resolved merge (refuses while conflict markers remain).
        #[arg(long = "continue", default_value_t = false)]
        continue_: bool,
        /// Upload (if needed) and swap the merged tree into the live skill.
        #[arg(long, default_value_t = false)]
        apply: bool,
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Share a skill: submit your edited copy of a catalog skill to IT, or
    /// share a development / own skill to the catalog (always reviewed by IT).
    Share {
        /// Skill folder name.
        slug: String,
        /// Catalog name to publish an own/dev skill under.
        #[arg(long)]
        name: Option<String>,
        /// A note for the reviewer (catalog branches).
        #[arg(long)]
        notes: Option<String>,
        /// Do not ask for confirmation.
        #[arg(long, short = 'y', default_value_t = false)]
        yes: bool,
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Show a skill's version history (catalog versions plus your own).
    History {
        /// Skill folder name or registry ID.
        slug: String,
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Install an earlier version of a skill (a per-device pointer move; history is kept).
    Rollback {
        /// Skill folder name or registry ID.
        slug: String,
        /// Version to go back to.
        version: String,
        /// Only this device ID (default: all your devices with the skill).
        #[arg(long)]
        device: Option<String>,
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Update an installed skill to the latest registry version.
    ///
    /// With <id>: check the registry for the latest version of that skill
    /// and install it if newer than what is currently installed.
    ///
    /// With --all: do the same for every skill in the state DB with status 'active'.
    ///
    /// With neither: print usage.
    Update {
        /// Skill ID to update. Mutually exclusive with --all.
        id: Option<String>,

        /// Update all active installed skills.
        #[arg(long, default_value_t = false)]
        all: bool,

        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },

    /// Author a new skill interactively, with heuristic recommendations.
    ///
    /// Prompts for skill name and system prompt if not provided as flags.
    /// Runs the heuristic engine and presents recommendations for permissions,
    /// model sizing, execution constraints, and trigger phrases.
    Author {
        /// Skill name (becomes directory name and frontmatter `name` field).
        #[arg(long)]
        name: Option<String>,

        /// Path to a file containing the system prompt text.
        #[arg(long, value_name = "FILE")]
        prompt_file: Option<camino::Utf8PathBuf>,

        /// Automatically apply all recommendations without interactive prompts.
        #[arg(long, default_value_t = false)]
        accept_suggestions: bool,

        /// Skip all metadata recommendations; scaffold with hardcoded defaults.
        #[arg(long, default_value_t = false)]
        skip_metadata: bool,

        /// Target parent directory (default: current directory).
        #[arg(long)]
        output_dir: Option<camino::Utf8PathBuf>,

        /// Registry URL used to look up your publisher ID (defaults to production).
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Log in to the Scenery registry using an OAuth browser flow.
    Login {
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,
    },

    /// Log out of the Scenery registry.
    Logout {
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,
    },

    /// Show current authentication status.
    Status {
        /// Registry base URL.
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,
    },

    /// Save a Personal Access Token for headless / CI environments.
    ///
    /// Create a scn_pat_... token in the Scenery portal, then run
    /// `scenery auth token` and paste it at the hidden prompt, or pipe
    /// it in on stdin, e.g. `scenery auth token < pat.txt`.
    ///
    /// The token is never accepted as a command-line argument: arguments
    /// are visible to other local users in the process list and are kept
    /// in shell history.
    ///
    /// Or set SCENERY_TOKEN=<scn_pat_...> and restart the daemon.
    Token {
        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,
    },

    /// Pair this device using a code from the Scenery portal.
    ///
    /// In the portal, open the catalog page — if this device isn't registered
    /// yet you'll see a setup screen with a pairing code.  Then run:
    ///   scenery auth pair <code>
    ///
    /// This registers the device and authenticates the CLI in one step,
    /// without a separate browser login.
    ///
    /// The code argument is optional — when omitted it's resolved, in
    /// order: the SCN_PAIR_CODE env var (unattended path for MDM / Intune /
    /// Jamf rollouts, used without prompting); otherwise an interactive
    /// prompt, if a terminal is available; otherwise the command exits
    /// non-zero with an error naming both escapes.
    Pair {
        /// The pairing code shown in the portal (e.g. SCN-7X4K-9M2P).
        /// Optional: falls back to SCN_PAIR_CODE, then an interactive
        /// prompt when a terminal is available.
        code: Option<String>,

        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// Start the MCP relay shim — written into AI client configs by `mcp setup`.
    ///
    /// Connects to the scenery daemon over a Unix socket. If the daemon
    /// is unreachable, returns a JSON-RPC error containing install/restart
    /// instructions for every request — never a silent in-process fallback.
    ///
    /// When `--server <slug>` is supplied the shim filters the daemon's
    /// tool list to only the tools belonging to that one backend, stripping
    /// the `<slug>__` prefix on the way out and re-adding it on `tools/call`.
    /// This is what the per-server `~/.claude.json` entries written by F2 use.
    Serve {
        /// Filter the aggregator to only this one backend server.
        /// When set, tools/list only returns tools from this server,
        /// with the `<slug>__` namespace prefix stripped for the AI client.
        #[arg(long, value_name = "SLUG")]
        server: Option<String>,
    },

    /// Write the Scenery MCP entry into the specified AI client's config.
    Setup {
        /// Target AI client. Omit (or "auto") to configure every detected client:
        /// Claude Code, Claude Desktop, Cursor, Windsurf, VS Code, Gemini CLI,
        /// Antigravity and Codex. Only "claude-code" can be named explicitly. Claude Code is the
        /// only client that gets the HTTP + OAuth entry and the only verified one;
        /// the others get a stdio entry and are not verified.
        #[arg(long)]
        client: Option<String>,

        /// Print the config entry that would be written without modifying any files.
        #[arg(long, default_value_t = false)]
        dry_run: bool,

        /// H3: generate a new per-user local key for the MCP HTTP resource
        /// server, invalidating the old one, and rewrite Claude Code's
        /// HTTP+OAuth config entry with it. `mcp setup` without this flag
        /// keeps a key that already exists (stable across re-runs); pass
        /// this only when you actually want to rotate (e.g. suspected
        /// compromise, or hardening after noticing a stale config elsewhere).
        #[arg(long, default_value_t = false)]
        rotate_local_key: bool,
    },

    /// Remove the Scenery MCP entry from all AI client configs and delete
    /// Scenery slash command skill directories from ~/.claude/skills/.
    ///
    /// Run this before `brew uninstall scenery` to leave AI client configs clean.
    Remove,

    /// Trigger an immediate registry sync via the daemon (M1.4).
    Sync,

    /// List registered backends and their health status (M1.4).
    Backends,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Run the daemon in the foreground (debug / support repro only).
    Run {
        /// Keep the process in the foreground instead of daemonizing.
        #[arg(long, default_value_t = false)]
        foreground: bool,

        /// Override the registry URL for this daemon session.
        #[arg(long, env = "SCENERY_REGISTRY_URL", value_parser = parse_registry_url)]
        registry_url: Option<String>,

        /// Override the Ollama base URL for local LLM inference.
        #[arg(long, env = "SCENERY_OLLAMA_URL")]
        ollama_url: Option<String>,

        /// Override the Ollama model tag to use for LLM steps.
        #[arg(long, env = "SCENERY_OLLAMA_MODEL")]
        ollama_model: Option<String>,
    },

    /// Install the scenery LaunchAgent (macOS) or systemd user unit (Linux).
    Install,

    /// Remove the scenery LaunchAgent / systemd user unit. Only the per-user
    /// agent `daemon install` created; never a pkg or brew agent, never
    /// state or skills.
    Uninstall {
        /// Print one JSON object (`"command": "remove_agent"`) instead of
        /// progress lines. Exit 0 removed or nothing to remove, 1 failed,
        /// 2 refused (run as root, or only a pkg/brew agent is present).
        #[arg(long)]
        json: bool,
    },

    /// Stop and start the daemon in place. Picks up a refreshed auth token
    /// or environment changes without re-running install.
    Restart,
}

#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    /// Export a Scenery plugin to Claude Code plugin or .mcpb Desktop Extension format.
    ///
    /// Use `--format mcpb` to produce a ZIP archive for Claude Desktop one-click install.
    /// Use `--format claude-code` to produce a Claude Code plugin directory.
    Export {
        /// Path to the Scenery plugin directory.
        path: camino::Utf8PathBuf,

        /// Export format: 'mcpb' for Desktop Extension archive, 'claude-code' for Claude Code plugin directory.
        #[arg(long, default_value = "mcpb")]
        format: String,

        /// Output directory where the exported artifact will be written (default: current directory).
        #[arg(long, value_name = "DIR")]
        output_dir: Option<camino::Utf8PathBuf>,
    },

    /// Import a Claude Code plugin directory or .mcpb Desktop Extension into Scenery plugin format.
    ///
    /// Auto-detects whether the input is a Claude Code plugin (directory with .claude-plugin/)
    /// or a .mcpb archive. Writes a Scenery plugin.json to the output directory.
    Import {
        /// Path to the Claude Code plugin directory or .mcpb file.
        path: camino::Utf8PathBuf,

        /// Output directory for the converted plugin (default: current directory).
        #[arg(long, value_name = "DIR")]
        output_dir: Option<camino::Utf8PathBuf>,
    },

    /// Install a governed plugin from the registry.
    ///
    /// Requests the install via the portal; the daemon then registers it as a
    /// self-contained Claude Code plugin (it appears in `/plugin list`, bundling
    /// its skills). Requires `scenery auth login`.
    ///
    /// Device-scoped by default: installs only on the device running this
    /// command. Pass `--all-devices` to fan the install out to every device
    /// registered to your account (the old default).
    Install {
        /// Plugin slug to install (as shown in the catalog).
        slug: String,

        /// Specific version to install; omit for the latest published version.
        #[arg(long)]
        version: Option<String>,

        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: String,

        /// Install on every device registered to your account instead of
        /// just this one.
        #[arg(long, default_value_t = false)]
        all_devices: bool,
    },

    /// Uninstall (remove) a locally installed plugin.
    ///
    /// Removes the plugin from the local Claude Code marketplace (marketplace
    /// source dir, install cache, installed_plugins.json, settings.json
    /// enabledPlugins entry) and deactivates the backend installation so the
    /// reconciler does not reinstall it on the next sync.
    #[command(alias = "remove")]
    Uninstall {
        /// Plugin slug to remove (as shown in `claude plugin list`).
        slug: String,

        #[arg(
            long,
            env = "SCENERY_REGISTRY_URL",
            default_value = DEFAULT_REGISTRY_URL, value_parser = parse_registry_url)]
        registry_url: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SyncCommand {
    /// List all installation records from local SQLite with their current state.
    ///
    /// Shows skill_id, version, source (registry/local), installation_id, and
    /// deactivated status.  Useful for debugging reconcile failures reported by
    /// `scenery doctor`.
    Status,
}

// ── Entry point ───────────────────────────────────────────────────────────────

/// True when the parsed command is `daemon run` — the exact invocation the
/// installed LaunchAgent (macOS) and systemd user unit (Linux) both use.
/// Determines which logging profile `main()` initializes (see
/// `logging.rs`): INFO to a size-bounded rotating file under the daemon's
/// state directory, vs. WARN to stderr for every other interactive
/// subcommand.
fn is_daemon_foreground(command: &Command) -> bool {
    matches!(command, Command::Daemon(DaemonCommand::Run { .. }))
}

/// For pkg installs, feed the managed-pref / installer-choice registry URL to
/// clap's `env = "SCENERY_REGISTRY_URL"`. An explicit env var always wins.
fn apply_pkg_registry_url() {
    // Only pay the `defaults` spawn on pkg installs (the shim has a tight
    // cold-start budget on brew installs).
    if !scenery_core::pkg_mode::is_pkg_managed() {
        return;
    }
    if std::env::var_os("SCENERY_REGISTRY_URL").is_some() {
        return;
    }
    let choice = std::fs::read_to_string(scenery_core::pkg_mode::INSTALLER_CHOICE_FILE).ok();
    if let Some(url) = scenery_core::pkg_mode::resolve_pkg_registry_url(
        scenery_core::pkg_mode::managed_registry_url(),
        choice,
    ) {
        // SAFETY: called first in `main`, before any threads are spawned.
        unsafe { std::env::set_var("SCENERY_REGISTRY_URL", url) };
    }
}

/// New `PATH` with `<home>/.local/bin` prepended, or `None` when it is already
/// present. launchd gives system agents a minimal PATH, so `mcp setup` logic
/// could not otherwise find `claude`.
fn path_with_local_bin(
    home: &std::path::Path,
    path: &std::ffi::OsStr,
) -> Option<std::ffi::OsString> {
    let dir = home.join(".local/bin");
    let mut entries: Vec<std::path::PathBuf> = std::env::split_paths(path)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    if entries.iter().any(|p| p == &dir) {
        return None;
    }
    entries.insert(0, dir);
    std::env::join_paths(entries).ok()
}

fn main() {
    apply_pkg_registry_url();
    let cli = Cli::parse();

    if cfg!(target_os = "macos")
        && is_daemon_foreground(&cli.command)
        && scenery_core::pkg_mode::is_pkg_managed()
    {
        if let Some(home) = std::env::var_os("HOME") {
            let path = std::env::var_os("PATH").unwrap_or_default();
            if let Some(new_path) = path_with_local_bin(std::path::Path::new(&home), &path) {
                // SAFETY: still single-threaded here; logging/runtime not started.
                unsafe { std::env::set_var("PATH", new_path) };
            }
        }
    }

    // `skill uninstall` and the MCP `scenery_uninstall` tool go through
    // `installer::uninstall_skill_by_user`; registry-sync cleanup goes through
    // `installer::uninstall_skill`. Both must also remove the native-dir
    // projection owned by the daemon crate's pusher.
    scenery_daemon::managed_paths::register_core_hooks();

    // See `logging.rs` for why the daemon gets its own profile (INFO,
    // size-bounded rotating file) instead of the interactive-CLI default
    // (WARN, stderr). `RUST_LOG` overrides either default.
    let _logging_guard = if is_daemon_foreground(&cli.command) {
        match scenery_core::state::AppState::resolve_root_dir() {
            Ok(root) => logging::init_daemon(root.join("logs").as_std_path()),
            Err(e) => {
                eprintln!(
                    "scenery: warning: failed to resolve state directory for daemon \
                     logs: {e:#} — falling back to stderr logging"
                );
                logging::init_cli()
            }
        }
    } else {
        logging::init_cli()
    };

    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime")
        .block_on(run(cli));

    if let Err(e) = result {
        // A 426 from the backend means this runner is too old. Lead with the
        // actionable message; keep the underlying error for context.
        if let Some(upgrade) = scenery_core::http::current_upgrade_required() {
            eprintln!("scenery: error: {upgrade}");
            eprintln!("scenery: caused by: {e:#}");
        } else {
            eprintln!("scenery: error: {e:#}");
        }
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Scan(args) => {
            let code = scan::run(args).await?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Inventory(args) => {
            let code = inventory::run(args)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Status(args) => {
            let code = status::run(args)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Local(args) => {
            let code = local::run(args)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Market(args) => {
            // Blocking HTTP panics inside the async runtime: run it off it.
            let code = tokio::task::spawn_blocking(move || market::run(args)).await??;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Doctor { registry_url } => cmd_doctor(registry_url.as_deref()).await,

        Command::Skill(SkillCommand::List) => cmd_skill_list().await,
        Command::Skill(SkillCommand::Install {
            skill_ref,
            link,
            registry_url,
            all_devices,
            version,
        }) => {
            cmd_skill_install(
                &skill_ref,
                link,
                registry_url.as_deref(),
                all_devices,
                version.as_deref(),
            )
            .await
        }
        Command::Skill(SkillCommand::Search {
            query,
            registry_url,
        }) => cmd_skill_search(&query, registry_url.as_deref()).await,
        Command::Skill(SkillCommand::Info { id }) => cmd_skill_info(&id).await,
        Command::Skill(SkillCommand::Run {
            id,
            input,
            stub,
            model,
        }) => cmd_skill_run(&id, input, stub, model.as_deref()).await,
        Command::Skill(SkillCommand::Import {
            path,
            registry_url,
            confirm_risky,
            accept_suggestions,
            skip_metadata,
        }) => {
            cmd_skill_import(
                path,
                registry_url.as_deref(),
                confirm_risky,
                accept_suggestions,
                skip_metadata,
            )
            .await
        }
        Command::Skill(SkillCommand::Validate { path }) => cmd_skill_validate(path).await,
        Command::Skill(SkillCommand::Init { name, output_dir }) => {
            cmd_skill_init(&name, output_dir.as_deref()).await
        }
        Command::Skill(SkillCommand::Publish {
            path,
            registry_url,
            dry_run,
            on_duplicate,
            fork_name,
        }) => {
            cmd_skill_publish(
                path,
                &registry_url,
                dry_run,
                on_duplicate.as_deref(),
                fork_name.as_deref(),
            )
            .await
        }
        Command::Skill(SkillCommand::Convert { path, output_dir }) => {
            cmd_skill_convert(path, output_dir.as_deref()).await
        }
        Command::Skill(SkillCommand::Uninstall { id, registry_url }) => {
            cmd_skill_uninstall(&id, registry_url.as_deref()).await
        }
        Command::Skill(SkillCommand::Merge {
            slug,
            continue_,
            apply,
            registry_url,
        }) => skill_edits::cmd_skill_merge(&slug, continue_, apply, registry_url.as_deref()).await,
        Command::Skill(SkillCommand::Share {
            slug,
            name,
            notes,
            yes,
            registry_url,
        }) => {
            skill_edits::cmd_skill_share(
                &slug,
                name.as_deref(),
                notes.as_deref(),
                yes,
                registry_url.as_deref(),
            )
            .await
        }
        Command::Skill(SkillCommand::History { slug, registry_url }) => {
            skill_edits::cmd_skill_history(&slug, registry_url.as_deref()).await
        }
        Command::Skill(SkillCommand::Rollback {
            slug,
            version,
            device,
            registry_url,
        }) => {
            skill_edits::cmd_skill_rollback(
                &slug,
                &version,
                device.as_deref(),
                registry_url.as_deref(),
            )
            .await
        }
        Command::Skill(SkillCommand::Update {
            id,
            all,
            registry_url,
        }) => cmd_skill_update(id.as_deref(), all, registry_url.as_deref()).await,
        Command::Skill(SkillCommand::Author {
            name,
            prompt_file,
            accept_suggestions,
            skip_metadata,
            output_dir,
            registry_url,
        }) => {
            cmd_skill_author(
                name.as_deref(),
                prompt_file.as_deref(),
                accept_suggestions,
                skip_metadata,
                output_dir.as_deref(),
                registry_url.as_deref(),
            )
            .await
        }

        Command::Auth(AuthCommand::Login { registry_url }) => cmd_auth_login(&registry_url).await,
        Command::Auth(AuthCommand::Logout { registry_url }) => cmd_auth_logout(&registry_url).await,
        Command::Auth(AuthCommand::Status { registry_url }) => cmd_auth_status(&registry_url).await,
        Command::Auth(AuthCommand::Pair { code, registry_url }) => {
            cmd_auth_pair(code.as_deref(), &registry_url).await
        }
        Command::Auth(AuthCommand::Token { registry_url }) => cmd_auth_token(&registry_url).await,

        Command::Trust(cmd) => device_trust::cmd_trust(cmd).await,
        Command::Mcp(McpCommand::Serve { server }) => cmd_mcp_serve(server).await,
        Command::Mcp(McpCommand::Setup {
            client,
            dry_run,
            rotate_local_key,
        }) => cmd_mcp_setup(client.as_deref(), dry_run, rotate_local_key).await,
        Command::Mcp(McpCommand::Remove) => cmd_mcp_remove().await,
        Command::Mcp(McpCommand::Sync) => cmd_mcp_sync().await,
        Command::Mcp(McpCommand::Backends) => cmd_mcp_backends().await,

        Command::Daemon(DaemonCommand::Run {
            foreground: _,
            registry_url,
            ollama_url,
            ollama_model,
        }) => cmd_daemon_run(registry_url, ollama_url, ollama_model).await,
        Command::Daemon(DaemonCommand::Install) => cmd_daemon_install().await,
        Command::Daemon(DaemonCommand::Uninstall { json: false }) => cmd_daemon_uninstall().await,
        Command::Daemon(DaemonCommand::Uninstall { json: true }) => {
            let code = cmd_daemon_uninstall_json().await?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Daemon(DaemonCommand::Restart) => cmd_daemon_restart().await,

        Command::Plugin(PluginCommand::Export {
            path,
            format,
            output_dir,
        }) => cmd_plugin_export(path, format, output_dir).await,
        Command::Plugin(PluginCommand::Install {
            slug,
            version,
            registry_url,
            all_devices,
        }) => cmd_plugin_install(&slug, version.as_deref(), &registry_url, all_devices).await,
        Command::Plugin(PluginCommand::Uninstall { slug, registry_url }) => {
            cmd_plugin_uninstall(&slug, registry_url.as_deref()).await
        }
        Command::Plugin(PluginCommand::Import { path, output_dir }) => {
            cmd_plugin_import(path, output_dir).await
        }

        Command::Sync(SyncCommand::Status) => cmd_sync_status().await,

        Command::Migrate(args) => commands_migrate::run(args).await,
        Command::Uninstall {
            yes,
            purge,
            dry_run,
            report_dir,
            registry_url,
            local_only,
        } => {
            uninstall::run(uninstall::UninstallOpts {
                yes,
                purge,
                dry_run,
                report_dir,
                registry_url: registry_url.unwrap_or_else(|| DEFAULT_REGISTRY_URL.to_string()),
                local_only,
            })
            .await
        }
    }
}

// ── doctor ────────────────────────────────────────────────────────────────────

/// Total size in bytes of everything under `dir` (links not followed).
fn dir_size_bytes(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for e in rd.flatten() {
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.is_dir() {
            total += dir_size_bytes(&e.path());
        } else {
            total += m.len();
        }
    }
    total
}

/// The "Skills" block of `scenery doctor`: auto-managed and tracked counts,
/// every skill held back or blocked (and why), and the size of
/// `restore-backups/` (which is never pruned automatically).
fn auto_manage_status_lines(state: &scenery_core::state::AppState) -> Vec<String> {
    use scenery_daemon::managed_paths::{auto_manage, tracked};
    let mut out = Vec::new();
    let tracked_rows = tracked::list(state).unwrap_or_default();
    let managed: i64 = rusqlite::Connection::open(&state.db_path)
        .ok()
        .and_then(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM managed_path_markers WHERE kind = 'skill' \
                 AND origin = 'auto_managed'",
                [],
                |r| r.get(0),
            )
            .ok()
        })
        .unwrap_or(0);
    let policy = match state.cached_auto_manage_policy() {
        Some(p) if p.auto_manage_skills => "on",
        Some(_) => "off (set by your organization)",
        None => "waiting for the backend",
    };
    out.push(format!(
        "Auto-manage:     {policy}; {managed} skill(s) converted, {} tracked in place",
        tracked_rows.len()
    ));
    for t in tracked_rows.iter().filter(|t| t.neutralized) {
        out.push(format!(
            "  disabled:      {} ({})",
            t.slug,
            t.neutralized_reason.as_deref().unwrap_or("revoked")
        ));
    }
    for a in auto_manage::attention_list(state) {
        let what = match a.status.as_str() {
            "held" => "HELD (not uploaded, not changed)",
            "blocked" => "BLOCKED by the backend (not changed)",
            _ => "will retry",
        };
        out.push(format!(
            "  {what}: {} at {} — {}",
            a.slug,
            a.source_path,
            a.reason.as_deref().unwrap_or("unknown reason")
        ));
    }
    if let Some(home) = dirs::home_dir() {
        for slug in scenery_daemon::managed_paths::local::synced_folders_missing(state, &home) {
            out.push(format!(
                "  deleted on this Mac: {slug} (your own skill, synced from free mode; reinstall it from the portal, or `scenery uninstall` brings the original back)"
            ));
        }
    }
    for slug in scenery_daemon::managed_paths::local_edits::update_blocked_slugs(state) {
        out.push(format!(
            "  update blocked: {slug} (local edits not uploaded yet; the catalog update waits)"
        ));
    }
    let backups = state.root_dir.join("restore-backups");
    let bytes = dir_size_bytes(backups.as_std_path());
    if bytes > 0 {
        out.push(format!(
            "Restore backups: {:.1} MB in {backups} (originals of converted skills; not pruned automatically)",
            bytes as f64 / 1_048_576.0
        ));
    }
    out
}

async fn cmd_doctor(registry_url: Option<&str>) -> Result<()> {
    use scenery_core::app::SceneryApp;

    let version = env!("CARGO_PKG_VERSION");
    println!("Scenery runner version: {version}");

    // Bootstrap state to discover paths — do not fail doctor if this errors.
    match SceneryApp::bootstrap() {
        Ok(app) => {
            println!("State directory: {}", app.state.root_dir);
            println!("State database:  {}", app.state.db_path);

            let socket_path = app.state.socket_path();
            println!("Socket path:     {socket_path}");

            // Try to connect to the daemon socket with a 500 ms timeout.
            let daemon_status = probe_daemon_socket(socket_path.as_str()).await;
            println!("Daemon status:   {daemon_status}");

            // Sanity-check key workspace files.
            let db_exists = app.state.db_path.exists();
            println!(
                "state.db:        {}",
                if db_exists { "present" } else { "missing" }
            );

            // Extended doctor fields (M1.5): registry, audit queue, last sync.
            let effective_registry = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);
            let reachability = probe_registry(effective_registry).await;
            println!("Registry URL:    {effective_registry}");
            println!("Registry:        {reachability}");

            let audit_depth = query_audit_queue_depth(&app.state.db_path);
            println!("Audit queue:     {audit_depth}");

            let last_sync = query_last_sync_time(&app.state.db_path);
            println!("Last sync:       {last_sync}");

            // M2: daemon install status.
            match install::status() {
                Ok(install::InstallStatus::NotInstalled) => {
                    println!("Daemon install:  not installed");
                }
                Ok(install::InstallStatus::InstalledNotRunning { unit_path }) => {
                    println!("Daemon install:  installed but not running");
                    println!("  Unit path:     {unit_path}");
                }
                Ok(install::InstallStatus::InstalledAndRunning { unit_path }) => {
                    println!("Daemon install:  installed and running");
                    println!("  Unit path:     {unit_path}");
                }
                Err(e) => {
                    println!("Daemon install:  unknown ({e:#})");
                }
            }

            // M3: OAuth listener status — query the running daemon.
            let oauth_status = probe_oauth_listener_port(socket_path.as_str()).await;
            println!("OAuth listener:  {oauth_status}");

            // SEC3: scan endpoint reachability.
            let scan_status = probe_scan_endpoint(effective_registry).await;
            println!("Scan endpoint:   {scan_status}");

            // RUN2: SSE sync + reconciler status.
            let sync_status = query_sync_status(&app.state.db_path);
            println!("SSE sync:        {sync_status}");

            let reconcile_status = query_reconcile_status(&app.state.db_path);
            println!("Reconcile:       {reconcile_status}");

            // Auto-management: what Scenery converted or tracks, and every
            // skill it held back (so nothing is skipped silently).
            for line in auto_manage_status_lines(&app.state) {
                println!("{line}");
            }

            // M8/H3: Claude Code's HTTP+OAuth entry, if it has one — the
            // configured callback port's current availability, and whether
            // the config file holding the H3 local key is readable by
            // other users on this machine.
            if let Some(config) = scenery_mcp::setup::detect_claude_code() {
                if let Some(port) = scenery_mcp::setup::read_claude_code_callback_port(
                    &config.config_path,
                    &config.mcp_key,
                ) {
                    println!(
                        "Claude Code callback port {port}: {}",
                        claude_code_callback_port_status(port)
                    );
                    match config_file_is_group_or_world_readable(&config.config_path) {
                        Some(true) => println!(
                            "Claude Code config:    {} is readable by other users on this \
                             machine — it holds the H3 local key. Run `scenery mcp setup \
                             --rotate-local-key` to rotate it and tighten the file.",
                            config.config_path.display()
                        ),
                        Some(false) => {}
                        None => {}
                    }
                }
            }

            print_device_revoked_notice(&app.state);
            print_sse_degraded_notice(&app.state);
        }
        Err(e) => {
            eprintln!("warning: could not bootstrap state directory: {e:#}");
            println!("State directory: (unavailable)");
            println!("State database:  (unavailable)");
            println!("Socket path:     (unavailable)");
            println!("Daemon status:   unknown");
            println!("Registry:        unknown");
            println!("Audit queue:     unknown");
            println!("Last sync:       unknown");
            println!("OAuth listener:  not running");
            println!("Scan endpoint:   unknown");
            println!("SSE sync:        unknown");
            println!("Reconcile:       unknown");
        }
    }

    Ok(())
}

/// Attempt a Unix socket connection with a 500 ms deadline.
/// Returns a human-readable status string.
#[cfg(unix)]
async fn probe_daemon_socket(path: &str) -> String {
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

    let path = path.to_string();
    match timeout(Duration::from_millis(500), UnixStream::connect(&path)).await {
        Ok(Ok(_)) => "running".to_string(),
        Ok(Err(e)) => format!("not running ({e})"),
        Err(_) => "not running (timeout)".to_string(),
    }
}

#[cfg(not(unix))]
async fn probe_daemon_socket(_path: &str) -> String {
    "unknown (daemon socket probe not supported on this platform)".to_string()
}

/// Query the running daemon for its OAuth callback listener port.
///
/// Issues `auth/get_oauth_listener_port` over the Unix socket (500 ms timeout).
/// Returns a human-readable status string:
/// - "running on port 39127"          — success
/// - "running on port 39134 (fallback)" — success on a non-default port
/// - "not running"                    — daemon unreachable or listener not bound
#[cfg(unix)]
async fn probe_oauth_listener_port(socket_path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

    const OAUTH_PORT_BASE: u16 = 39127;

    let path = socket_path.to_string();
    let connected = match timeout(Duration::from_millis(500), UnixStream::connect(&path)).await {
        Ok(Ok(s)) => s,
        _ => return "not running".to_string(),
    };

    let (mut reader, mut writer) = connected.into_split();

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "auth/get_oauth_listener_port",
        "params": {}
    });

    let body = match serde_json::to_vec(&request) {
        Ok(b) => b,
        Err(_) => return "not running".to_string(),
    };
    let len = body.len() as u32;

    if writer.write_all(&len.to_be_bytes()).await.is_err() {
        return "not running".to_string();
    }
    if writer.write_all(&body).await.is_err() {
        return "not running".to_string();
    }
    if writer.flush().await.is_err() {
        return "not running".to_string();
    }

    // Read response with a 500 ms timeout.
    //
    // Skip any unsolicited notification frame (no `id`) — e.g. the pending
    // adoption alert `socket_dispatch::run_loop` writes to every fresh
    // connection within `ALERT_WINDOW` of daemon boot — the same class of bug
    // that made `daemon_auth_reload` misreport sync status; see its doc
    // comment for the full mechanism.
    let read_result = timeout(Duration::from_millis(500), async {
        loop {
            let mut len_buf = [0u8; 4];
            reader.read_exact(&mut len_buf).await?;
            let resp_len = u32::from_be_bytes(len_buf) as usize;
            let mut resp_body = vec![0u8; resp_len];
            reader.read_exact(&mut resp_body).await?;
            let is_notification = serde_json::from_slice::<serde_json::Value>(&resp_body)
                .map(|v| v.get("id").is_none())
                .unwrap_or(false);
            if is_notification {
                continue;
            }
            return Ok::<Vec<u8>, tokio::io::Error>(resp_body);
        }
    })
    .await;

    let resp_bytes = match read_result {
        Ok(Ok(b)) => b,
        _ => return "not running".to_string(),
    };

    let resp: serde_json::Value = match serde_json::from_slice(&resp_bytes) {
        Ok(v) => v,
        Err(_) => return "not running".to_string(),
    };

    if resp.get("error").is_some() {
        return "not running".to_string();
    }

    let port = match resp
        .get("result")
        .and_then(|r| r.get("port"))
        .and_then(|p| p.as_u64())
    {
        Some(p) => p as u16,
        None => return "not running".to_string(),
    };

    if port == OAUTH_PORT_BASE {
        format!("running on port {port}")
    } else {
        format!("running on port {port} (fallback)")
    }
}

#[cfg(not(unix))]
async fn probe_oauth_listener_port(_socket_path: &str) -> String {
    "not running (Unix sockets not supported on this platform)".to_string()
}

// ── M8 / H3: doctor checks for Claude Code's HTTP+OAuth entry ────────────────

/// Parse `lsof -iTCP:<port> -sTCP:LISTEN -P -n` output for the `COMMAND`
/// column of the first listening process, if any. Pure/offline so it's
/// unit-testable without actually shelling out to `lsof` — [`port_holder_process_name`]
/// is the (untested, impure) caller that does the real shell-out.
///
/// `lsof`'s default output is whitespace-column-aligned text with a header
/// row; the command name is always the first whitespace-separated token on
/// the first data row.
fn parse_lsof_output_command_name(stdout: &str) -> Option<String> {
    let mut lines = stdout.lines();
    lines.next(); // header row ("COMMAND  PID  USER  FD  TYPE ...")
    let first_data_row = lines.next()?;
    first_data_row.split_whitespace().next().map(str::to_string)
}

/// Best-effort: who (if anyone) is listening on `port` right now, by name.
/// `None` on any failure — `lsof` missing from PATH, it errors, or nothing
/// is listening — so callers degrade silently rather than treating this as
/// a doctor-run failure. Deliberately never kills or signals anything; this
/// only ever shells out to `lsof`, which is read-only.
fn port_holder_process_name(port: u16) -> Option<String> {
    let output = std::process::Command::new("lsof")
        .args(["-iTCP", "-sTCP:LISTEN", "-P", "-n"])
        .arg(format!("-iTCP:{port}"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_lsof_output_command_name(&String::from_utf8_lossy(&output.stdout))
}

/// M8: human-readable status of Claude Code's configured callback port, if
/// it has an HTTP+OAuth entry at all (stdio-only clients have nothing to
/// check here). Binds-then-releases to check freeness — the same "free at
/// setup time" snapshot [`scenery_mcp::setup::pick_free_callback_port`]
/// uses, not a persistent listener of our own.
fn claude_code_callback_port_status(port: u16) -> String {
    match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(_) => "free".to_string(),
        Err(_) => match port_holder_process_name(port) {
            Some(name) if !name.to_lowercase().contains("claude") => format!(
                "BUSY — held by '{name}' (not Claude Code); Authenticate will fail until \
                 this port is free. Re-run `scenery mcp setup` to pick a different one."
            ),
            Some(name) => format!("busy — held by '{name}'"),
            None => "busy (holder unknown)".to_string(),
        },
    }
}

/// H3: whether `path` is readable or writable by anyone other than its
/// owner — the mode the Zero-CLI Phase 2 spike found `~/.claude.json` at
/// (0664) on Linux, which would hand the local key this file holds to
/// every other local user. Unix only; `None` on Windows or any I/O error
/// (doctor just omits the line rather than failing the whole run over it).
#[cfg(unix)]
fn config_file_is_group_or_world_readable(path: &std::path::Path) -> Option<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    Some(mode & 0o077 != 0)
}

#[cfg(not(unix))]
fn config_file_is_group_or_world_readable(_path: &std::path::Path) -> Option<bool> {
    None
}

/// Result of asking a running daemon to reload credentials and start syncing.
#[derive(Debug, PartialEq, Eq)]
enum DaemonReload {
    /// Daemon reloaded and the SSE sync subsystem is now active.
    SyncActive,
    /// Daemon reachable but sync did not start (e.g. device registration failed).
    SyncInactive,
    /// Daemon is not running / unreachable.
    DaemonDown,
}

/// Ask a running daemon to pick up freshly-saved credentials: register this
/// device and start the SSE sync subsystem immediately, with no daemon restart.
///
/// Best-effort with a short deadline — the caller has already persisted tokens,
/// so a down daemon is not an error here; it will sync on its next start.
#[cfg(unix)]
async fn daemon_auth_reload(socket_path: &str) -> DaemonReload {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::time::{timeout, Duration};

    let connected = match timeout(
        Duration::from_secs(2),
        UnixStream::connect(socket_path.to_string()),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return DaemonReload::DaemonDown,
    };

    let (mut reader, mut writer) = connected.into_split();

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "auth/reload",
        "params": {}
    });

    let body = match serde_json::to_vec(&request) {
        Ok(b) => b,
        Err(_) => return DaemonReload::DaemonDown,
    };
    let len = body.len() as u32;
    if writer.write_all(&len.to_be_bytes()).await.is_err()
        || writer.write_all(&body).await.is_err()
        || writer.flush().await.is_err()
    {
        return DaemonReload::DaemonDown;
    }

    // Device registration involves a network round-trip on the daemon side;
    // give it up to 15 s before giving up.
    //
    // A freshly-opened connection isn't guaranteed to see our `auth/reload`
    // response as the FIRST frame: `socket_dispatch::run_loop` unconditionally
    // writes a pending adoption alert (a `notifications/message` frame, no
    // `id`) to every new connection while it's still fresh (within
    // `ALERT_WINDOW`, 120s after daemon boot), before it ever looks at our
    // request. Reading exactly one frame and assuming it's our response
    // mistook that unsolicited notification for the reply — parsing it found
    // no `result.sync_active`, so this silently fell through to
    // `DaemonReload::SyncInactive` and printed "could not start syncing yet"
    // even though the daemon (proven by driving `auth/reload` directly over
    // the socket, bypassing the CLI entirely) answered `sync_active: true`
    // within milliseconds. JSON-RPC responses always carry the `id` we sent;
    // notifications never carry an `id` — skip any frame without one and keep
    // reading for the actual response, still bounded by this same timeout.
    let read_result = timeout(Duration::from_secs(15), async {
        loop {
            let mut len_buf = [0u8; 4];
            reader.read_exact(&mut len_buf).await?;
            let resp_len = u32::from_be_bytes(len_buf) as usize;
            let mut resp_body = vec![0u8; resp_len];
            reader.read_exact(&mut resp_body).await?;
            let is_notification = serde_json::from_slice::<serde_json::Value>(&resp_body)
                .map(|v| v.get("id").is_none())
                .unwrap_or(false);
            if is_notification {
                continue;
            }
            return Ok::<Vec<u8>, tokio::io::Error>(resp_body);
        }
    })
    .await;

    let resp: serde_json::Value = match read_result {
        Ok(Ok(b)) => match serde_json::from_slice(&b) {
            Ok(v) => v,
            Err(_) => return DaemonReload::DaemonDown,
        },
        _ => return DaemonReload::DaemonDown,
    };

    match resp
        .get("result")
        .and_then(|r| r.get("sync_active"))
        .and_then(|a| a.as_bool())
    {
        Some(true) => DaemonReload::SyncActive,
        _ => DaemonReload::SyncInactive,
    }
}

#[cfg(not(unix))]
async fn daemon_auth_reload(_socket_path: &str) -> DaemonReload {
    DaemonReload::DaemonDown
}

/// Persist tokens, then nudge a running daemon to start syncing immediately and
/// print a status line tailored to the outcome.  Shared by `auth login`,
/// `auth pair`, and `auth token`.
async fn finish_auth(state: &scenery_core::state::AppState) {
    let socket_path = state.socket_path();
    match daemon_auth_reload(socket_path.as_str()).await {
        DaemonReload::SyncActive => {
            println!("Daemon is syncing your governed skills now.");
        }
        DaemonReload::SyncInactive => {
            println!(
                "Saved, but the daemon could not start syncing yet. \
                 Run `scenery doctor` to diagnose."
            );
        }
        DaemonReload::DaemonDown => {
            println!(
                "Saved. Start the daemon with `scenery daemon install` and \
                 your skills will sync automatically."
            );
        }
    }
}

/// Best effort after a sign-in saved `access_token`: cache who it belongs to
/// for `scenery status` ([`scenery_core::auth::refresh_identity`], on a
/// blocking thread). A failure is a warning and leaves the cache cleared.
async fn cache_identity_after_sign_in(
    state: &scenery_core::state::AppState,
    registry_url: &str,
    access_token: &str,
) {
    let (st, url, tok) = (
        state.clone(),
        registry_url.to_string(),
        access_token.to_string(),
    );
    let done =
        tokio::task::spawn_blocking(move || scenery_core::auth::refresh_identity(&st, &url, &tok))
            .await;
    match done {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => eprintln!("warning: could not cache who signed in: {e:#}"),
        Err(e) => eprintln!("warning: could not cache who signed in: {e}"),
    }
}

/// Pin the registry origin (and org, when known) this device just paired
/// against, and warn when signed mode is not possible for it yet.
fn note_pairing(state: &scenery_core::state::AppState, registry_url: &str, org_id: Option<&str>) {
    match scenery_core::verifier::record_pairing(state, registry_url, org_id) {
        Ok(true) => {}
        Ok(false) => {
            let origin = scenery_core::registry_url::validate_origin(registry_url)
                .unwrap_or_else(|_| registry_url.to_string());
            eprintln!(
                "warning: no trust root for {origin}, so signed definitions from it are refused \
                 (installs will not apply). Pin its signing key with:\n  \
                 scenery trust pin {origin} --fingerprint <sha256 of the public key>"
            );
        }
        Err(e) => eprintln!("warning: could not record the registry origin: {e:#}"),
    }
}

/// clap `value_parser` for every `--registry-url`: https origin only (M3).
fn parse_registry_url(s: &str) -> std::result::Result<String, String> {
    scenery_core::registry_url::validate_origin(s).map_err(|e| e.to_string())
}

/// Probe the registry health endpoint with a 1 s timeout.
/// Returns a human-readable status string.
async fn probe_registry(base_url: &str) -> String {
    use tokio::time::{timeout, Duration};

    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let client = match scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(1))
        .build()
    {
        Ok(c) => c,
        Err(e) => return format!("unavailable (client build error: {e})"),
    };

    match timeout(Duration::from_secs(2), client.get(&url).send_tracked()).await {
        Ok(Ok(resp)) if resp.status().is_success() => "reachable".to_string(),
        Ok(Ok(resp)) => format!("reachable (HTTP {})", resp.status()),
        Ok(Err(e)) => format!("unreachable ({e})"),
        Err(_) => "unreachable (timeout)".to_string(),
    }
}

/// Probe the registry's scan endpoint with a HEAD-style GET and a 2 s timeout.
///
/// The endpoint requires auth but we only need to confirm it's reachable;
/// any HTTP status other than 5xx or connection failure counts as reachable.
/// Returns a human-readable status string.
async fn probe_scan_endpoint(base_url: &str) -> String {
    use tokio::time::{timeout, Duration};

    let url = format!("{}/runner/scan", base_url.trim_end_matches('/'));
    let client = match scenery_core::http::async_client_builder()
        .timeout(Duration::from_secs(1))
        .build()
    {
        Ok(c) => c,
        Err(e) => return format!("unreachable (client build error: {e})"),
    };

    match timeout(Duration::from_secs(2), client.get(&url).send_tracked()).await {
        Ok(Ok(resp)) => {
            let status = resp.status();
            if status.is_server_error() {
                format!("unreachable (scan endpoint returned HTTP {status})")
            } else {
                // 200, 401, 404, 405 etc all mean the server is listening.
                "reachable (verdict cache active)".to_string()
            }
        }
        Ok(Err(e)) => format!("unreachable ({e})"),
        Err(_) => "unreachable (scan warnings disabled — offline mode)".to_string(),
    }
}

/// Count unflushed audit events in the SQLite state DB.
/// Returns a display string — never panics on missing DB.
fn query_audit_queue_depth(db_path: &camino::Utf8PathBuf) -> String {
    use rusqlite::Connection;
    let conn = match Connection::open(db_path) {
        Ok(c) => c,
        Err(_) => return "unknown (db open failed)".to_string(),
    };
    match conn.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE uploaded = 0",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(n) => n.to_string(),
        Err(_) => "unknown (query failed)".to_string(),
    }
}

/// Return the most recent policy cache fetch timestamp as a human-readable string.
/// Falls back to "unknown" on any error.
fn query_last_sync_time(db_path: &camino::Utf8PathBuf) -> String {
    use rusqlite::Connection;
    let conn = match Connection::open(db_path) {
        Ok(c) => c,
        Err(_) => return "unknown (db open failed)".to_string(),
    };
    match conn.query_row(
        "SELECT value FROM meta WHERE key = 'last_sync_at'",
        [],
        |row| row.get::<_, String>(0),
    ) {
        Ok(val) => match val.parse::<i64>() {
            Ok(ts) => format_unix_timestamp(ts),
            Err(_) => "unknown (bad timestamp)".to_string(),
        },
        Err(_) => "never".to_string(),
    }
}

/// Return SSE sync status from `sync_state` table.
///
/// Reads the `last_event_id` key; if it's present, reports the device_id
/// and last event.  If the table or keys are absent, reports "no sync state".
fn query_sync_status(db_path: &camino::Utf8PathBuf) -> String {
    use rusqlite::Connection;
    let conn = match Connection::open(db_path) {
        Ok(c) => c,
        Err(_) => return "unknown (db open failed)".to_string(),
    };

    let device_id: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = 'device_id'",
            [],
            |row| row.get(0),
        )
        .ok();

    let last_event_id: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = 'last_event_id'",
            [],
            |row| row.get(0),
        )
        .ok();

    match (device_id, last_event_id) {
        (Some(did), Some(eid)) => format!("device {did} — last event id: {eid}"),
        (Some(did), None) => format!("device {did} — no events received yet"),
        (None, _) => "not registered — run 'scenery auth login' to enable sync".to_string(),
    }
}

/// Return a reconciler summary from local SQLite.
///
/// Counts installed (active), deactivated, and error states.
fn query_reconcile_status(db_path: &camino::Utf8PathBuf) -> String {
    use rusqlite::Connection;
    let conn = match Connection::open(db_path) {
        Ok(c) => c,
        Err(_) => return "unknown (db open failed)".to_string(),
    };

    // Count active (non-deactivated) registry-sourced skills.
    let installed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE deactivated = 0 AND source = 'registry'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);

    let deactivated: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE deactivated = 1",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);

    // "Errors" here means skills with current_status = 'error' (set by reconciler on failure).
    let errors: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE current_status = 'error'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);

    if errors > 0 {
        format!(
            "{installed} installed, {deactivated} deactivated, {errors} errors — run 'scenery sync status'"
        )
    } else {
        format!("{installed} installed, {deactivated} deactivated, 0 errors")
    }
}

/// Truncate a string to at most `max_chars` Unicode scalar values.
/// Appends "…" when truncation occurs.
fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in s.chars().enumerate() {
        if count >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
    }
    out
}

/// Convert a Unix timestamp (seconds) to a human-readable UTC string.
fn format_unix_timestamp(ts: i64) -> String {
    scenery_core::timefmt::format_unix_utc(ts).unwrap_or_else(|| ts.to_string())
}

// ── skill list ────────────────────────────────────────────────────────────────

async fn cmd_skill_list() -> Result<()> {
    use rusqlite::Connection;
    use scenery_core::state::AppState;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;

    let mut stmt = conn
        .prepare(
            "SELECT skill_id, active_version, current_status, installed_at \
             FROM installed_skills \
             ORDER BY skill_id",
        )
        .context("failed to prepare list query")?;

    struct Row {
        skill_id: String,
        active_version: String,
        current_status: String,
        installed_at: String,
    }

    let rows: Vec<Row> = stmt
        .query_map([], |row| {
            Ok(Row {
                skill_id: row.get(0)?,
                active_version: row.get(1)?,
                current_status: row.get(2)?,
                installed_at: row.get(3)?,
            })
        })
        .context("failed to execute list query")?
        .collect::<Result<Vec<_>, _>>()
        .context("failed to collect skill rows")?;

    if rows.is_empty() {
        println!("No skills installed.");
        return Ok(());
    }

    // Attempt registry update check — skip silently if offline.
    // We use the default registry URL; for now `skill list` doesn't take --registry-url.
    let update_hints = fetch_update_hints_for_list(&state, DEFAULT_REGISTRY_URL).await;

    println!(
        "{:<30} {:<12} {:<12} INSTALLED AT",
        "SKILL ID", "VERSION", "STATUS"
    );
    println!("{}", "-".repeat(75));
    for r in &rows {
        let live = skill_edits::listed_version(&state, &r.skill_id, &r.active_version);
        let update_suffix = update_hints
            .get(r.skill_id.as_str())
            .map(|latest| format!("  (update available: {latest})"))
            .unwrap_or_default();
        println!(
            "{:<30} {:<12} {:<12} {}{}{}",
            r.skill_id, live.version, r.current_status, r.installed_at, live.note, update_suffix
        );
    }

    Ok(())
}

/// Query the registry for the latest version of each installed skill and return
/// a map of skill_id → latest_version for skills that have an available update.
///
/// Returns an empty map on any error (offline, registry unreachable, etc.).
async fn fetch_update_hints_for_list(
    state: &scenery_core::state::AppState,
    registry_url: &str,
) -> std::collections::HashMap<String, String> {
    use scenery_core::registry::RegistryClient;
    use semver::Version;

    let db_path = state.db_path.clone();
    let registry_url = registry_url.to_string();

    tokio::task::spawn_blocking(move || {
        let registry = RegistryClient::new(&registry_url);
        let conn = match rusqlite::Connection::open(&db_path) {
            Ok(c) => c,
            Err(_) => return std::collections::HashMap::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT skill_id, active_version FROM installed_skills WHERE current_status = 'active'",
        ) {
            Ok(s) => s,
            Err(_) => return std::collections::HashMap::new(),
        };
        let pairs: Vec<(String, String)> = match stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|iter| iter.collect::<rusqlite::Result<Vec<_>>>())
        {
            Ok(v) => v,
            Err(_) => return std::collections::HashMap::new(),
        };

        let mut hints = std::collections::HashMap::new();
        for (skill_id, installed_str) in pairs {
            let installed = match Version::parse(&installed_str) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let detail = match registry.fetch_skill_detail(&skill_id) {
                Ok(d) => d,
                Err(_) => continue,
            };
            let latest_str = match detail.latest_version {
                Some(v) => v,
                None => continue,
            };
            let latest = match Version::parse(&latest_str) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if latest > installed {
                hints.insert(skill_id, latest_str);
            }
        }
        hints
    })
    .await
    .unwrap_or_default()
}

// ── skill search ─────────────────────────────────────────────────────────────

async fn cmd_skill_search(query: &str, registry_url: Option<&str>) -> Result<()> {
    use scenery_core::{auth::load_tokens, registry::RegistryClient, state::AppState};

    let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let tokens = load_tokens(&state, url)
        .context("failed to load auth tokens")?
        .ok_or_else(|| {
            anyhow::anyhow!("not authenticated — run 'scenery auth login' first, then retry search")
        })?;

    let registry = RegistryClient::new(url).with_auth(tokens.access_token);
    let q = query.to_string();

    let results = tokio::task::spawn_blocking(move || registry.search_skills(&q))
        .await
        .context("search task panicked")?
        .context("skill search failed")?;

    if results.is_empty() {
        println!("No skills matched \"{query}\".");
        return Ok(());
    }

    // Column caps — content is truncated to these, headers are not.
    const ID_CAP: usize = 32;
    const VER_CAP: usize = 10; // semver fits easily
    const PUB_CAP: usize = 20;
    const DESC_CAP: usize = 60;

    // Compute column widths from actual data, bounded by caps and header minimums.
    let id_w = results
        .iter()
        .map(|r| r.skill_id.len().min(ID_CAP))
        .max()
        .unwrap_or(8)
        .max("SKILL_ID".len());
    let ver_w = results
        .iter()
        .map(|r| {
            r.latest_version
                .as_deref()
                .unwrap_or("-")
                .len()
                .min(VER_CAP)
        })
        .max()
        .unwrap_or(6)
        .max("LATEST".len());
    let pub_w = results
        .iter()
        .map(|r| {
            r.publisher_name
                .as_deref()
                .unwrap_or("-")
                .len()
                .min(PUB_CAP)
        })
        .max()
        .unwrap_or(9)
        .max("PUBLISHER".len());

    // Header + separator — style matches `skill update`.
    println!(
        "{:<id_w$}  {:<ver_w$}  {:<pub_w$}  DESCRIPTION",
        "SKILL_ID", "LATEST", "PUBLISHER",
    );
    println!("{}", "-".repeat(id_w + ver_w + pub_w + DESC_CAP + 8));

    for r in &results {
        let id = truncate_str(&r.skill_id, ID_CAP);
        let version = truncate_str(r.latest_version.as_deref().unwrap_or("-"), VER_CAP);
        let publisher = truncate_str(r.publisher_name.as_deref().unwrap_or("-"), PUB_CAP);
        let desc = truncate_str(r.description.as_deref().unwrap_or(""), DESC_CAP);
        println!(
            "{:<id_w$}  {:<ver_w$}  {:<pub_w$}  {desc}",
            id, version, publisher
        );
    }

    let count = results.len();
    println!("\n{count} result(s). Run: scenery skill install <id>");
    Ok(())
}

// ── skill install ─────────────────────────────────────────────────────────────

/// Maximum time to poll local SQLite for the reconciler to confirm install.
///
/// The reconciler retries failed installs once after a 30s delay (see
/// `RETRY_DELAY_SECS` in `scenery-daemon::sync::reconciler`). Keep this
/// comfortably above 30s so a transient failure on the first attempt does
/// not surface to the user as a timeout when the second attempt would have
/// succeeded.
const REGISTRY_INSTALL_POLL_TIMEOUT_SECS: u64 = 120;
/// SQLite poll interval while waiting for reconciler confirmation.
const REGISTRY_INSTALL_POLL_INTERVAL_MS: u64 = 500;

async fn cmd_skill_install(
    skill_ref: &str,
    link: bool,
    registry_url: Option<&str>,
    all_devices: bool,
    version: Option<&str>,
) -> Result<()> {
    use scenery_core::{
        audit::{write_audit_event_direct, AuditEvent},
        state::AppState,
    };

    let state = AppState::bootstrap().context("failed to bootstrap state")?;

    // Treat skill_ref as a local path when it exists on disk or the --link
    // flag is set (--link only makes sense with local paths).
    let path = camino::Utf8Path::new(skill_ref);
    if path.exists() {
        // ── Local / offline install ───────────────────────────────────────────
        use scenery_core::installer::{install_unpacked_skill, InstallMode};
        use scenery_manifest::SkillPackage;

        let pkg = SkillPackage::load_from_dir(path)
            .with_context(|| format!("failed to load skill bundle at {skill_ref}"))?;

        let mode = if link {
            InstallMode::Symlink
        } else {
            InstallMode::Copy
        };

        install_unpacked_skill(&state, &pkg, mode)
            .with_context(|| format!("failed to install skill '{}'", pkg.manifest.id))?;

        // Audit: skill installed from a local directory (fail-open: never block install).
        let mode_str = if link { "symlink" } else { "copy" };
        let ts = scenery_core::timefmt::now_rfc3339();
        write_audit_event_direct(
            &state.db_path,
            &AuditEvent {
                event_type: "skill_installed".to_string(),
                payload: serde_json::json!({
                    "skill_id": pkg.manifest.id,
                    "version":  pkg.manifest.version.to_string(),
                    "source":   "cli-local",
                    "mode":     mode_str,
                    "ts":       ts,
                }),
            },
        );

        println!(
            "Installed skill '{}' version {} (local).",
            pkg.manifest.id, pkg.manifest.version
        );
    } else {
        // ── Registry install ─────────────────────────────────────────────────
        // Audit is emitted inside the helpers below so the correct source
        // label is recorded regardless of which path fires (desired-state,
        // cli-registry direct, or desired-state's inner direct fallback).
        let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);

        // Check if the daemon has registered this device.  If not, fall through
        // to direct install so the CLI remains usable without the daemon.
        // Read this synchronously now — `state` wraps a non-Send rusqlite
        // Connection, so it must not be touched after an `.await` or from
        // inside a spawn_blocking closure.
        let device_id = state.get_sync_state("device_id").ok().flatten();

        if let Some(device_id) = device_id {
            // Device-scoped by default; --all-devices omits device_id so the
            // backend fans the install out to every registered device instead.
            let scope = if all_devices {
                None
            } else {
                Some(device_id.as_str())
            };
            install_via_desired_state(skill_ref, url, &state, scope, version).await?;
        } else {
            // No daemon registration → direct install path (pre-RUN2 behaviour).
            direct_registry_install(skill_ref, url, state.db_path.clone(), version).await?;
        }
    }

    Ok(())
}

/// Call `POST /api/installations` and poll SQLite for the reconciler to confirm.
///
/// `device_id`, when set, scopes the install to that one device; `None` omits
/// the field so the backend fans the install out to every device registered
/// to the account (the `--all-devices` escape hatch).
async fn install_via_desired_state(
    skill_id: &str,
    registry_url: &str,
    state: &scenery_core::state::AppState,
    device_id: Option<&str>,
    version: Option<&str>,
) -> Result<()> {
    use rusqlite::Connection;
    use rusqlite::OptionalExtension;

    let url = format!("{}/api/installations", registry_url.trim_end_matches('/'));

    // Load the Bearer token.
    let token = {
        let rows =
            scenery_core::auth::load_all_tokens(state).context("failed to load auth tokens")?;
        rows.into_iter()
            .find(|r| r.registry_url == registry_url)
            .map(|r| r.access_token)
    };

    let token = match token {
        Some(t) => t,
        None => {
            // No token → fall back to direct install.  The direct install
            // helper emits its own audit event with source="cli-registry".
            eprintln!(
                "note: not logged in — installing directly from registry (run \
                 'scenery auth login' to enable portal-driven installs)"
            );
            return direct_registry_install(skill_id, registry_url, state.db_path.clone(), version)
                .await;
        }
    };

    let mut payload = serde_json::json!({
        "skill_id": skill_id,
        "source": "cli",
    });
    if let Some(id) = device_id {
        payload["device_id"] = serde_json::Value::String(id.to_string());
    }
    if let Some(v) = version {
        payload["version"] = serde_json::Value::String(v.to_string());
    }

    // Outcomes the daemon recorded before this moment belong to an earlier
    // install of the same skill.
    let install_requested_at = scenery_core::timefmt::now() - time::Duration::seconds(1);

    // The version active BEFORE the request (the daemon may upgrade it the
    // moment the backend queues the install). Compared against the version
    // the backend resolves for this install, below.
    let active_before = Connection::open(&state.db_path).ok().and_then(|conn| {
        conn.query_row(
            "SELECT active_version FROM installed_skills \
             WHERE skill_id = ?1 AND current_status = 'active' AND COALESCE(deactivated, 0) = 0",
            [skill_id],
            |row| row.get::<_, String>(0),
        )
        .ok()
    });

    eprint!("Requesting install of '{skill_id}' from backend");

    let client = scenery_core::http::async_client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("failed to build HTTP client")?;

    let resp = client
        .post(&url)
        .bearer_auth(&token)
        .json(&payload)
        .send_tracked()
        .await
        .with_context(|| format!("failed to call {url}"))?;

    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::bail!("session expired — run 'scenery auth login' to refresh");
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("install request failed (HTTP {status}): {body}");
    }

    // Best-effort: capture installation_id from the 201 body so the poll
    // loop below can also ask the backend directly (GET
    // /api/installations/mine) whether it already knows about a failure.
    // Missing/unparsable body just disables that fast-fail check and falls
    // back to local-SQLite-only polling.
    #[derive(serde::Deserialize)]
    struct InstallationCreatedBody {
        #[serde(default)]
        installation_id: Option<String>,
        /// The version the backend resolved for this install (the latest when
        /// no `--version` was given).
        #[serde(default)]
        version: Option<String>,
    }
    let created = resp.json::<InstallationCreatedBody>().await.ok();
    let target_version = created.as_ref().and_then(|b| b.version.clone());
    let installation_id = created.and_then(|b| b.installation_id);

    // Is this a no-op reinstall (already active at the version the backend
    // resolved)? The daemon will not necessarily re-push then, so no fresh
    // outcome may ever arrive; the projection is checked directly instead
    // (read-only). With no `--version` the target is the backend's latest, so
    // an install that is really an upgrade is never mistaken for a no-op.
    let already_installed_same_version =
        is_noop_reinstall(active_before.as_deref(), target_version.as_deref());

    // Poll SQLite for the reconciler to confirm 'installed' state (max 30 s).
    let db_path = state.db_path.clone();
    let skill_id_str = skill_id.to_string();
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_secs(REGISTRY_INSTALL_POLL_TIMEOUT_SECS);
    let mut tick: u64 = 0;

    loop {
        if std::time::Instant::now() >= deadline {
            eprintln!();
            anyhow::bail!(
                "timed out waiting for '{skill_id}' to install — the daemon may not be \
                 running. Run 'scenery daemon install' to enable background sync, \
                 or 'scenery sync status' to check for errors."
            );
        }

        eprint!(".");

        let installed = tokio::task::spawn_blocking({
            let db = db_path.clone();
            let id = skill_id_str.clone();
            move || {
                let conn = Connection::open(&db)?;
                let row: Option<(String, i64)> = conn
                    .query_row(
                        "SELECT current_status, COALESCE(deactivated, 0) \
                         FROM installed_skills WHERE skill_id = ?1",
                        [&id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                anyhow::Ok(row)
            }
        })
        .await
        .context("poll task panicked")?
        .context("failed to poll installed_skills")?;

        match installed {
            Some((status, 0)) if status == "active" => {
                // The daemon marks the row active BEFORE it pushes the native
                // skill dir and the ~/.claude/skills link, and either can be
                // refused. Wait for the outcome the DAEMON records (it knows
                // its own environment and home; the CLI's may differ under
                // systemd/launchd), and surface a refusal as soon as it is
                // known rather than timing out.
                // The daemon keys the outcome by the id on the install event,
                // which is the local slug when it differs from the registry id.
                let local_slug = state.skill_local_name(skill_id);
                let slug_for_direct = local_slug.clone();
                let direct = if already_installed_same_version {
                    use scenery_daemon::managed_paths::projection_outcome::ProjectionOutcome;
                    use scenery_daemon::managed_paths::pusher::{
                        projection_state, ProjectionState,
                    };
                    match projection_state(&slug_for_direct) {
                        Ok(ProjectionState::Intact) => Some(ProjectionOutcome::Ok),
                        Ok(ProjectionState::LinkBlocked(path)) => {
                            Some(ProjectionOutcome::LinkRefused { path })
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let outcome = if direct.is_some() {
                    direct
                } else {
                    poll_until(
                        || {
                            use scenery_daemon::managed_paths::projection_outcome::read_since;
                            match read_since(state, &local_slug, install_requested_at)? {
                                Some(o) => Ok(Some(o)),
                                None => read_since(state, skill_id, install_requested_at),
                            }
                        },
                        std::time::Duration::from_secs(NATIVE_PROJECTION_TIMEOUT_SECS),
                        std::time::Duration::from_millis(NATIVE_PROJECTION_POLL_INTERVAL_MS),
                    )
                    .await?
                };
                let slug = state.skill_local_name(skill_id);
                let canonical_present =
                    scenery_daemon::managed_paths::pusher::canonical_projection_present(&slug)
                        .unwrap_or(false);
                eprintln!();
                let log_dir = state.root_dir.join("logs");
                for warning in
                    interpret_projection(skill_id, outcome, canonical_present, log_dir.as_str())?
                {
                    eprintln!("warning: {warning}");
                }
                println!("Installed skill '{skill_id}' from registry.");
                // Audit: daemon confirmed the desired-state install succeeded.
                // Fail-open: never block on audit write failure.
                let ts = scenery_core::timefmt::now_rfc3339();
                scenery_core::audit::write_audit_event_direct(
                    &state.db_path,
                    &scenery_core::audit::AuditEvent {
                        event_type: "skill_installed".to_string(),
                        payload: serde_json::json!({
                            "skill_id": skill_id,
                            "source":   "desired-state",
                            "ts":       ts,
                        }),
                    },
                );
                return Ok(());
            }
            Some((status, _)) if status == "error" => {
                eprintln!();
                anyhow::bail!(
                    "install of '{skill_id}' encountered an error — run \
                     'scenery sync status' for details"
                );
            }
            _ => {
                // No local row yet (or not-yet-active) — this is the
                // first-time-install-never-succeeded case where
                // `installed_skills` may never get a row at all if the
                // reconciler gives up (it's a success-only table). Every
                // REMOTE_CHECK_EVERY_N_TICKS ticks (~5s at the default 500ms
                // interval — checked on tick 0 too, so an already-known
                // error surfaces on the first iteration), also ask the
                // backend directly via GET /api/installations/mine, which
                // the reconciler already reports to immediately on failure
                // via PATCH /api/installations/{id}. Not done every tick so
                // we don't hammer the backend.
                if let Some(id) = installation_id.as_deref() {
                    if tick % REMOTE_CHECK_EVERY_N_TICKS == 0 {
                        if let Some(error_message) =
                            check_remote_installation_error(&client, registry_url, &token, id).await
                        {
                            eprintln!();
                            anyhow::bail!("install of '{skill_id}' failed: {error_message}");
                        }
                    }
                }
                tick += 1;

                // Not yet installed; wait and retry.
                tokio::time::sleep(std::time::Duration::from_millis(
                    REGISTRY_INSTALL_POLL_INTERVAL_MS,
                ))
                .await;
            }
        }
    }
}

/// True only when the version already active is known to equal the version
/// the backend is installing. An unknown target (unparsable response) or no
/// active version is never a no-op: the caller takes the poll path.
fn is_noop_reinstall(active: Option<&str>, target: Option<&str>) -> bool {
    matches!((active, target), (Some(a), Some(t)) if a == t)
}

/// How long to wait, after the daemon reports a skill active, for it to finish
/// writing the native skill dir, `~/.claude/skills` link and marker.
const NATIVE_PROJECTION_TIMEOUT_SECS: u64 = 30;
const NATIVE_PROJECTION_POLL_INTERVAL_MS: u64 = 100;

/// Poll `check` until it yields `Some`, an error, or `timeout` elapses
/// (checked once more at the deadline). `None` means it never yielded — the
/// caller decides what a timeout means; it is never a false success here.
async fn poll_until<T, F: FnMut() -> Result<Option<T>>>(
    mut check: F,
    timeout: std::time::Duration,
    interval: std::time::Duration,
) -> Result<Option<T>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(v) = check()? {
            return Ok(Some(v));
        }
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(interval).await;
    }
}

/// Turn the daemon's recorded projection outcome into the CLI's verdict:
/// `Ok(warnings)` to print and succeed, or an error that names the colliding
/// path. `outcome == None` means the daemon never responded in time; the
/// canonical dir + marker already being on disk still counts as success.
fn interpret_projection(
    skill_id: &str,
    outcome: Option<scenery_daemon::managed_paths::projection_outcome::ProjectionOutcome>,
    canonical_present: bool,
    daemon_log_dir: &str,
) -> Result<Vec<String>> {
    use scenery_daemon::managed_paths::projection_outcome::ProjectionOutcome;
    match outcome {
        Some(ProjectionOutcome::Ok) => Ok(Vec::new()),
        Some(ProjectionOutcome::LinkRefused { path }) => Ok(vec![format!(
            "'{skill_id}' is installed in ~/.agents/skills, but Claude Code cannot see it: \
             {} already exists and is not managed by Scenery. Move or remove it, then \
             reinstall.",
            path.display()
        )]),
        Some(ProjectionOutcome::PushRefused { path }) => anyhow::bail!(
            "'{skill_id}' is installed in the runner but was not written to \
             ~/.agents/skills: {} already exists and is not managed by Scenery. Move or \
             remove it, then reinstall.",
            path.display()
        ),
        Some(ProjectionOutcome::PushFailed { detail }) => anyhow::bail!(
            "'{skill_id}' is installed in the runner but writing its files failed: {detail}. \
             See the daemon log in {daemon_log_dir}."
        ),
        None if canonical_present => Ok(vec![format!(
            "the daemon did not report whether '{skill_id}' was linked for Claude Code \
             (see the daemon log in {daemon_log_dir}); its files are in ~/.agents/skills."
        )]),
        None => anyhow::bail!(
            "'{skill_id}' is installed in the runner but the daemon never reported writing \
             its files within {NATIVE_PROJECTION_TIMEOUT_SECS}s. Check the daemon log in \
             {daemon_log_dir}, or run 'scenery daemon install' if the daemon is not running."
        ),
    }
}

/// Every this-many local poll ticks, `install_via_desired_state` additionally
/// checks `GET /api/installations/mine` for a backend-reported error on the
/// installation it just requested. See the call site for the cadence
/// rationale (mirrors `scenery_core::mcp_governance`'s identical
/// constant/helper for the `scenery_install` MCP tool's poll loop).
const REMOTE_CHECK_EVERY_N_TICKS: u64 = 10;

/// Ask the backend whether `installation_id` has moved to `state == "error"`
/// and, if so, return its `error_message`. Network/parse failures are
/// swallowed (returns `None`) so this best-effort check never interrupts the
/// primary local-SQLite poll loop.
async fn check_remote_installation_error(
    client: &reqwest::Client,
    registry_url: &str,
    access_token: &str,
    installation_id: &str,
) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct InstallationMineEntry {
        installation_id: String,
        state: String,
        #[serde(default)]
        error_message: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct InstallationMineResponse {
        installations: Vec<InstallationMineEntry>,
    }

    let url = format!(
        "{}/api/installations/mine",
        registry_url.trim_end_matches('/')
    );
    let resp = client
        .get(&url)
        .bearer_auth(access_token)
        .send_tracked()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: InstallationMineResponse = resp.json().await.ok()?;
    parsed
        .installations
        .into_iter()
        .find(|entry| entry.installation_id == installation_id && entry.state == "error")
        .map(|entry| {
            entry
                .error_message
                .unwrap_or_else(|| "install failed".to_string())
        })
}

/// Direct registry install — pre-RUN2 behaviour, used when the daemon is not
/// running or the user is not logged in.
///
/// Emits a `skill_installed` audit event with `source = "cli-registry"` on
/// success.  On failure the install error propagates; the audit event is only
/// recorded for successful installs.
async fn direct_registry_install(
    skill_ref: &str,
    registry_url: &str,
    db_path: camino::Utf8PathBuf,
    version: Option<&str>,
) -> Result<()> {
    use scenery_core::{
        audit::{write_audit_event_direct, AuditEvent},
        registry::RegistryClient,
        state::AppState,
        updater::install_from_registry,
    };

    let url = registry_url.to_string();
    let skill_id = skill_ref.to_string();
    // Reconstruct the minimal AppState from db_path — AppState::bootstrap()
    // was already called by the outer command; we just need the struct fields.
    let root_dir = db_path
        .parent()
        .map(|p| p.to_owned())
        .ok_or_else(|| anyhow::anyhow!("db_path has no parent directory"))?;
    let state = AppState {
        root_dir,
        db_path: db_path.clone(),
        block_third_party_inference: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let registry = RegistryClient::new(&url).with_stored_auth(&state);

    let requested_version = version.map(|v| v.to_string());
    let installed_version = tokio::task::spawn_blocking(move || {
        install_from_registry(&state, &registry, &skill_id, requested_version.as_deref())
    })
    .await
    .context("install task panicked")?
    .with_context(|| format!("failed to install '{skill_ref}' from registry"))?;

    // Audit: successful direct-registry install (fail-open).
    let ts = scenery_core::timefmt::now_rfc3339();
    write_audit_event_direct(
        &db_path,
        &AuditEvent {
            event_type: "skill_installed".to_string(),
            payload: serde_json::json!({
                "skill_id": skill_ref,
                "version":  installed_version,
                "source":   "cli-registry",
                "mode":     "copy",
                "ts":       ts,
            }),
        },
    );

    println!("Installed skill '{skill_ref}' version {installed_version} from registry.");
    Ok(())
}

// ── skill info ────────────────────────────────────────────────────────────────

async fn cmd_skill_info(id: &str) -> Result<()> {
    use rusqlite::{Connection, OptionalExtension};
    use scenery_core::state::AppState;
    use scenery_manifest::SkillPackage;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;

    struct InstallRow {
        active_version: String,
        install_root: String,
        current_status: String,
        installed_at: String,
        channel: Option<String>,
    }

    let row: Option<InstallRow> = conn
        .query_row(
            "SELECT active_version, install_root, current_status, installed_at, channel \
             FROM installed_skills WHERE skill_id = ?1",
            [id],
            |row| {
                Ok(InstallRow {
                    active_version: row.get(0)?,
                    install_root: row.get(1)?,
                    current_status: row.get(2)?,
                    installed_at: row.get(3)?,
                    channel: row.get(4)?,
                })
            },
        )
        .optional()
        .context("failed to query installed_skills")?;

    let install = row.ok_or_else(|| anyhow::anyhow!("skill '{id}' is not installed"))?;

    println!("Skill ID:       {id}");
    println!("Version:        {}", install.active_version);
    println!("Status:         {}", install.current_status);
    println!(
        "Channel:        {}",
        install.channel.as_deref().unwrap_or("stable")
    );
    println!("Install root:   {}", install.install_root);
    println!("Installed at:   {}", install.installed_at);

    // Load manifest for additional details.
    let active_path = camino::Utf8PathBuf::from(&install.install_root).join("active");
    match SkillPackage::load_from_dir(&active_path) {
        Ok(pkg) => {
            println!(
                "Description:    {}",
                pkg.manifest.description.as_deref().unwrap_or("(none)")
            );
            println!("Publisher:      {}", pkg.manifest.publisher);
            println!("Workflow steps: {}", pkg.workflow.steps.len());
        }
        Err(e) => {
            eprintln!("warning: could not load skill manifest: {e:#}");
        }
    }

    // Show execution stats. Sourced from skill_execution_counts (the
    // aggregate counter the daemon syncs to the registry) — the per-run
    // execution_history table was retired in the local-DB shrink.
    let mut stmt = conn
        .prepare(
            "SELECT COALESCE(SUM(total_runs), 0), COALESCE(SUM(successful_runs), 0) \
             FROM skill_execution_counts WHERE skill_id = ?1",
        )
        .context("failed to prepare stats query")?;

    let (total_runs, successful_runs): (i64, i64) = stmt
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .context("failed to query execution stats")?;

    println!("Run count:      {total_runs}");
    println!("Successful:     {successful_runs}");

    Ok(())
}

// ── skill run ─────────────────────────────────────────────────────────────────

/// Select the best available Ollama model for a given skill.
///
/// Priority order:
/// 1. `--model` CLI flag (passed as `explicit_model`)
/// 2. `OLLAMA_MODEL` env var
/// 3. Manifest `vh_model.recommended` list matched against locally available models
/// 4. First available Ollama model (if none of the recommended are present)
/// 5. First recommended model name (if Ollama is unreachable)
fn select_model_for_skill(
    ollama_url: &str,
    skill_id: &str,
    state: &scenery_core::state::AppState,
    explicit_model: Option<&str>,
) -> String {
    use scenery_core::ollama::OllamaClient;
    use scenery_manifest::SkillPackage;

    // Priority 1: explicit CLI flag.
    if let Some(m) = explicit_model {
        return m.to_string();
    }

    // Priority 2: OLLAMA_MODEL env var.
    if let Ok(m) = std::env::var("OLLAMA_MODEL") {
        if !m.is_empty() {
            return m;
        }
    }

    // Priority 3+: load manifest recommended models, then query Ollama.
    let install_root = state.root_dir.join("skills").join(skill_id);
    let active_path = install_root.join("active");
    let recommended: Vec<String> = SkillPackage::load_from_dir(&active_path)
        .ok()
        .and_then(|pkg| pkg.manifest.model_requirements)
        .map(|reqs| reqs.recommended)
        .unwrap_or_default();

    let client = OllamaClient::new(ollama_url, "");
    let available: Vec<String> = client
        .list_models()
        .ok()
        .map(|models| models.into_iter().map(|m| m.name).collect())
        .unwrap_or_default();

    if available.is_empty() {
        // Ollama unreachable — fall back to first recommended or hard default.
        return recommended
            .into_iter()
            .next()
            .unwrap_or_else(|| "llama3".to_string());
    }

    if recommended.is_empty() {
        return available
            .into_iter()
            .next()
            .unwrap_or_else(|| "llama3".to_string());
    }

    // Find first recommended model that is available (prefix match).
    for rec in &recommended {
        if let Some(found) = available
            .iter()
            .find(|a| *a == rec || a.starts_with(rec.as_str()))
        {
            return found.clone();
        }
    }

    // None of the recommended are available — use first available.
    available
        .into_iter()
        .next()
        .unwrap_or_else(|| recommended[0].clone())
}

/// A `ModelClient` tier representing "no cloud/sampling channel is available
/// to this CLI process". `scenery skill run`/`scenery skill update` are
/// bare-process invocations with no connected AI client to delegate MCP
/// sampling to and no daemon-brokered gateway session — so there is no
/// legitimate non-local tier for `HybridModelClient` to fall back to here.
///
/// It exists only to satisfy `HybridModelClient::with_third_party_blocking`'s
/// required second argument. It is unreachable in practice: the Block
/// Third-Party Inference branch in `HybridModelClient::generate` never calls
/// the fallback tier — it either serves from Ollama or fails closed first.
struct NoCloudChannel;

impl scenery_core::model::ModelClient for NoCloudChannel {
    fn generate(
        &self,
        _request: scenery_core::model::ModelRequest,
    ) -> Result<scenery_core::model::ModelResponse> {
        anyhow::bail!(
            "no cloud/sampling channel is available to a direct CLI invocation \
             (scenery skill run has no connected AI client or gateway session)"
        )
    }
}

/// Build the model client used by direct CLI skill execution (`skill run`),
/// enforcing the Block Third-Party Inference org policy.
///
/// Card 1 fix: `AppState::bootstrap()` always starts with the
/// `block_third_party_inference` atomic defaulted to `false` — only the
/// daemon seeds it from persisted `sync_state` at startup
/// (`scenery_daemon::run_daemon`). The CLI's direct-execution paths
/// never did that seeding and never consulted the flag at all, so
/// `scenery skill run` on a policy-enabled endpoint ignored governance
/// entirely instead of failing closed.
///
/// The caller must call `state.seed_block_third_party_from_sync_state()`
/// before this is invoked. When the (now-seeded) flag is `false`, this
/// returns the bare Ollama client unchanged — byte-identical to the
/// pre-fix behavior, so normal (non-policy) runs are unaffected. When the
/// flag is `true`, the Ollama client is wrapped in the same
/// `HybridModelClient::with_third_party_blocking` enforcement chokepoint the
/// daemon uses, which forces the local tier and fails closed with the
/// governance error for every non-compliant outcome — and never touches the
/// `NoCloudChannel` tier.
fn cli_inference_client(
    ollama: scenery_core::ollama::OllamaClient,
    block_third_party: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Box<dyn scenery_core::model::ModelClient> {
    if block_third_party.load(std::sync::atomic::Ordering::Relaxed) {
        Box::new(
            scenery_mcp::sampling::HybridModelClient::with_third_party_blocking(
                Some(Box::new(ollama)),
                Box::new(NoCloudChannel),
                block_third_party,
            ),
        )
    } else {
        Box::new(ollama)
    }
}

async fn cmd_skill_run(
    id: &str,
    input_path: camino::Utf8PathBuf,
    stub: bool,
    explicit_model: Option<&str>,
) -> Result<()> {
    use scenery_core::{
        audit::{write_audit_event_direct, AuditEvent},
        executor::run_skill,
        ollama::OllamaClient,
        policy::MockPolicyClient,
        state::AppState,
    };

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    // Card 1 fix: bootstrap() always starts the block_third_party_inference
    // atomic at `false` — seed it from persisted sync_state (the same state
    // the daemon seeds from at startup) so a policy-enabled endpoint's org
    // policy is honored by direct CLI execution too, not just the daemon.
    state.seed_block_third_party_from_sync_state();
    let policy = MockPolicyClient::default();

    let raw = std::fs::read_to_string(&input_path)
        .with_context(|| format!("failed to read {input_path}"))?;
    let input: serde_json::Value = serde_json::from_str(&raw)
        .with_context(|| format!("input file {input_path} is not valid JSON"))?;

    let run_outcome = if stub {
        run_skill(&state, &policy, id, &input, None)
    } else {
        let ollama_url = std::env::var("SCENERY_OLLAMA_URL")
            .or_else(|_| std::env::var("OLLAMA_BASE_URL"))
            .unwrap_or_else(|_| "http://localhost:11434".to_string());

        // select_model_for_skill and OllamaClient::new both build/use a
        // blocking reqwest client; constructing one directly on the async
        // executor thread panics in debug builds (see
        // check_ollama_for_validate for the full explanation), so run both
        // off-thread via spawn_blocking.
        let state_for_model = state.clone();
        let id_for_model = id.to_string();
        let explicit_model_owned = explicit_model.map(str::to_string);
        let ollama_url_for_model = ollama_url.clone();
        let ollama = tokio::task::spawn_blocking(move || {
            let ollama_model = select_model_for_skill(
                &ollama_url_for_model,
                &id_for_model,
                &state_for_model,
                explicit_model_owned.as_deref(),
            );
            OllamaClient::new(ollama_url_for_model, ollama_model)
        })
        .await
        .context("failed to select Ollama model (background task panicked)")?;

        let model = cli_inference_client(ollama, state.block_third_party_handle());

        run_skill(&state, &policy, id, &input, Some(model.as_ref()))
    };

    // Audit and execution counter: always emit, whether the run succeeded or
    // failed.  Fail-open — a broken audit write must not abort the run result.
    let (run_status, run_version) = match &run_outcome {
        Ok(r) => ("ok", r.version.clone()),
        Err(_) => ("error", String::new()),
    };
    // Task 9: surface model_source (e.g. "local:llama3.1:8b") in the
    // skill_run audit payload — IT needs local-inference rows visible here
    // since the gateway (which normally logs the inference tier) is
    // bypassed when Block Third-Party Inference is on. None on error, since
    // no RunResult exists.
    let run_model_source: Option<String> = match &run_outcome {
        Ok(r) => r.model_source.clone(),
        Err(_) => None,
    };

    let ts = scenery_core::timefmt::now_rfc3339();
    write_audit_event_direct(
        &state.db_path,
        &AuditEvent {
            event_type: "skill_run".to_string(),
            payload: serde_json::json!({
                "skill_id": id,
                "version":  run_version,
                "status":   run_status,
                "invoker":  "cli",
                "ts":       ts,
                "model_source": run_model_source,
            }),
        },
    );

    // Increment execution counter for parity with the MCP path.
    // Only on success, matching the semantics of increment_execution_count.
    if let Ok(ref r) = run_outcome {
        if let Ok(conn) = rusqlite::Connection::open(&state.db_path) {
            if let Err(e) = scenery_core::ratings::increment_execution_count(&conn, id, &r.version)
            {
                tracing::warn!(error = %e, "failed to increment execution count on CLI run");
            }
        }
    }

    let result = run_outcome.with_context(|| format!("failed to run skill '{id}'"))?;

    println!("Skill:    {}", result.skill_id);
    println!("Version:  {}", result.version);
    println!("Steps:    {}", result.steps.len());
    println!("Latency:  {} ms", result.total_latency_ms);
    if result.total_prompt_tokens > 0 || result.total_completion_tokens > 0 {
        println!(
            "Tokens:   {} prompt / {} completion",
            result.total_prompt_tokens, result.total_completion_tokens
        );
    }
    println!();
    for step in &result.steps {
        let status = if step.output.is_some() { "ok" } else { "stub" };
        println!("[{}] {} ({})", status, step.id, step.step_type);
        if !step.note.is_empty() {
            println!("    {}", step.note);
        }
        if let Some(source) = &step.model_source {
            use scenery_core::model::ModelSource;
            let label = match source {
                ModelSource::Local(name) => format!("local Ollama ({name})"),
                ModelSource::Internal(name) => format!("internal Scenery model ({name})"),
                ModelSource::Provider(name) => format!("cloud provider ({name})"),
                ModelSource::McpSampling => "MCP sampling (delegated to AI client)".to_string(),
            };
            println!("    model:  {label}");
        }
        if let Some(out) = &step.output {
            println!(
                "    output: {}",
                serde_json::to_string(out).unwrap_or_default()
            );
        }
    }

    Ok(())
}

// ── skill import ──────────────────────────────────────────────────────────────

async fn cmd_skill_import(
    path: camino::Utf8PathBuf,
    registry_url: Option<&str>,
    confirm_risky: bool,
    accept_suggestions: bool,
    skip_metadata: bool,
) -> Result<()> {
    use scenery_core::{
        auth::load_tokens,
        importer::{prepare_local_skill_md_import, ImportBlocked},
        scan::{HttpScanClient, NoOpScanClient, ScanClient},
        state::AppState,
    };

    // Attempt to build a scan client when we have both a registry URL and a
    // valid auth token. Fall back to the NoOp client (prints nothing, no HTTP
    // call) when either is missing — keeps the import path clean even offline.
    let effective_registry = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);
    let state = AppState::bootstrap().context("failed to bootstrap state")?;

    let scan_client: Box<dyn ScanClient> =
        match load_tokens(&state, effective_registry).ok().flatten() {
            Some(tokens) if registry_url.is_some() => {
                Box::new(HttpScanClient::new(effective_registry, tokens.access_token))
            }
            _ => Box::new(NoOpScanClient),
        };

    // Parse, validate and scan first; nothing is written until the verdict
    // has been displayed and enforced.
    let prepared = prepare_local_skill_md_import(&path, Some(scan_client.as_ref()))
        .with_context(|| format!("failed to import SKILL.md at {path}"))?;

    // ── Display scan verdict badge ────────────────────────────────────────────

    if let Some(verdict) = prepared.scan_verdict() {
        let reset = "\x1b[0m";
        let color = verdict.verdict.ansi_color();
        let label = verdict.verdict.badge_label();
        println!("Scan: {color}{label}{reset}");

        if verdict.is_risky() {
            println!();
            let findings_text = verdict.format_findings();
            if !findings_text.is_empty() {
                print!("{findings_text}");
            }
        }

        if verdict.requires_confirmation() && !confirm_risky {
            return Err(ImportBlocked {
                verdict: verdict.clone(),
            }
            .into());
        }
    }

    let bundle = prepared
        .scaffold()
        .with_context(|| format!("failed to import SKILL.md at {path}"))?;

    // ── Display success ───────────────────────────────────────────────────────

    println!("Imported skill '{}'.", bundle.id);
    println!("Bundle created at: {}", bundle.output_dir);
    println!("Files written:");
    for f in &bundle.files {
        println!("  {f}");
    }

    // ── AUTH2d: recommendation enrichment for missing vh_triggers / vh_model ──

    if !skip_metadata {
        let skill_md_path = bundle.output_dir.join("SKILL.md");
        maybe_enrich_skill_md(&skill_md_path, accept_suggestions)?;
    }

    Ok(())
}

/// Read a SKILL.md back from disk after import and, if `vh_triggers` or
/// `vh_model` are absent, offer to add them via the recommendation engine.
///
/// Runs interactively unless `accept_suggestions` is true.
fn maybe_enrich_skill_md(
    skill_md_path: &camino::Utf8PathBuf,
    accept_suggestions: bool,
) -> Result<()> {
    use scenery_core::recommend::recommend_from_prompt;
    use std::io::{self, Write};

    let content = match std::fs::read_to_string(skill_md_path) {
        Ok(c) => c,
        Err(_) => return Ok(()), // best-effort — do not fail import
    };

    // Detect whether vh_triggers and/or vh_model are present in the frontmatter.
    let missing_triggers = !content.contains("vh_triggers:");
    let missing_model = !content.contains("vh_model:");

    if !missing_triggers && !missing_model {
        return Ok(());
    }

    // Report which fields are missing.
    let mut missing_fields: Vec<&str> = Vec::new();
    if missing_triggers {
        missing_fields.push("vh_triggers");
    }
    if missing_model {
        missing_fields.push("vh_model");
    }
    let fields_str = missing_fields.join(", ");
    println!("Missing recommended fields detected: {fields_str}");

    let should_apply = if accept_suggestions {
        true
    } else {
        print!("Run recommendation engine to fill these? [Y/n]: ");
        io::stdout().flush().ok();
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).ok();
        let answer = answer.trim().to_lowercase();
        answer.is_empty() || answer == "y" || answer == "yes"
    };

    if !should_apply {
        return Ok(());
    }

    // Extract the body (system prompt) from the SKILL.md.
    let body = extract_skill_md_body(&content).unwrap_or_default();
    let rec = recommend_from_prompt("", "", &body);

    // Build the YAML lines to inject before the closing `---`.
    let mut additions = String::new();

    if missing_model {
        let recommended_yaml = rec
            .model
            .recommended
            .iter()
            .map(|m| format!("  - {m}"))
            .collect::<Vec<_>>()
            .join("\n");
        additions.push_str(&format!(
            "vh_model:\n  min_params_b: {}\n  recommended:\n{recommended_yaml}\n  fallback: {}\n",
            rec.model.min_params_b, rec.model.fallback
        ));
    }

    if missing_triggers && !rec.triggers.is_empty() {
        let items = rec
            .triggers
            .iter()
            .map(|t| format!("  - {t}"))
            .collect::<Vec<_>>()
            .join("\n");
        additions.push_str(&format!("vh_triggers:\n{items}\n"));
    }

    if additions.is_empty() {
        return Ok(());
    }

    // Insert the additions before the closing `---` line of the frontmatter.
    let enriched = insert_before_closing_fence(&content, &additions);
    // The import just wrote this file; never follow a symlink swapped in since.
    if std::fs::symlink_metadata(skill_md_path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        anyhow::bail!("refusing to write through symlink {skill_md_path}");
    }
    std::fs::write(skill_md_path, enriched)
        .with_context(|| format!("failed to write enriched SKILL.md at {skill_md_path}"))?;

    let mut added: Vec<&str> = Vec::new();
    if missing_model {
        added.push("vh_model");
    }
    if missing_triggers && !rec.triggers.is_empty() {
        added.push("vh_triggers");
    }
    println!("Added: {}", added.join(", "));

    Ok(())
}

/// Extract the Markdown body (after the closing `---` frontmatter fence).
fn extract_skill_md_body(content: &str) -> Option<String> {
    let after_open = content.strip_prefix("---\n")?;
    let close = after_open.find("\n---\n")?;
    let body = &after_open[close + 5..];
    Some(body.trim().to_string())
}

/// Insert `additions` text immediately before the closing `\n---\n` frontmatter fence.
///
/// Returns the original content unchanged if no frontmatter fence is found.
fn insert_before_closing_fence(content: &str, additions: &str) -> String {
    let after_open = match content.strip_prefix("---\n") {
        Some(s) => s,
        None => return content.to_string(),
    };
    let close_offset = match after_open.find("\n---\n") {
        Some(o) => o,
        None => return content.to_string(),
    };
    // close_offset is byte offset in after_open where `\n---\n` starts.
    // In original content that is 4 (len of "---\n") + close_offset.
    let split_at = 4 + close_offset + 1; // +1 to include the '\n' that precedes ---
    let (front, back) = content.split_at(split_at);
    format!("{front}{additions}{back}")
}

// ── skill validate ────────────────────────────────────────────────────────────

/// A single row in the validation output table.
struct ValidateRow {
    check: String,
    status: String,
    detail: String,
}

async fn cmd_skill_validate(path: camino::Utf8PathBuf) -> Result<()> {
    use scenery_core::validator::{validate_bundle, CheckLevel};

    // Try to detect whether the Ollama model check should run.
    let ollama_status = check_ollama_for_validate(&path).await;

    let report = validate_bundle(&path);

    // Build table rows from the core validation report.
    let mut rows: Vec<ValidateRow> = report
        .checks
        .iter()
        .map(|c| ValidateRow {
            check: c.name.clone(),
            status: match c.level {
                CheckLevel::Pass => "PASS".to_string(),
                CheckLevel::Warn => "WARN".to_string(),
                CheckLevel::Fail => "FAIL".to_string(),
            },
            detail: c.detail.clone().unwrap_or_default(),
        })
        .collect();

    // Append Ollama row when the bundle declares a model requirement.
    // None means no model requirement — skip the row entirely.
    if let Some(ref ollama_line) = ollama_status {
        let is_warn = ollama_line.starts_with("not");
        rows.push(ValidateRow {
            check: "ollama_model".to_string(),
            status: if is_warn { "WARN" } else { "PASS" }.to_string(),
            detail: ollama_line.clone(),
        });
    }

    // Compute dynamic column widths (minimum widths match the header labels).
    let check_w = rows.iter().map(|r| r.check.len()).max().unwrap_or(5).max(5); // "CHECK"
    let status_w: usize = 6; // "STATUS" / "PASS  " / "WARN  " / "FAIL  "

    // Print header.
    println!("Validating {path}/");
    println!();
    println!("{:<check_w$}  {:<status_w$}  DETAIL", "CHECK", "STATUS",);
    println!("{}", "-".repeat(check_w + status_w + 4 + 6)); // 4 = two "  " gaps, 6 = "DETAIL"

    // Print rows.
    for row in &rows {
        println!(
            "{:<check_w$}  {:<status_w$}  {}",
            row.check, row.status, row.detail,
        );
    }

    println!();

    let fail_count = report.fail_count();
    let warn_count = report.warn_count();
    let pass_count = report.checks.len().saturating_sub(fail_count + warn_count);

    // Ollama WARN row does not affect the core counts — only core checks determine exit code.
    println!("{pass_count} passed, {warn_count} warn, {fail_count} fail");

    if fail_count == 0 {
        println!("Run: scenery skill install {path}/");
        Ok(())
    } else {
        anyhow::bail!("validation failed — fix FAIL rows above")
    }
}

/// Probe Ollama for model availability, returning a display string or `None` when
/// the bundle doesn't declare model requirements (nothing useful to show).
async fn check_ollama_for_validate(path: &camino::Utf8Path) -> Option<String> {
    use scenery_core::ollama::OllamaClient;
    use scenery_manifest::SkillPackage;

    let pkg = SkillPackage::load_from_dir(path).ok()?;
    let recommended = pkg
        .manifest
        .model_requirements
        .map(|r| r.recommended)
        .unwrap_or_default();

    let ollama_url = std::env::var("SCENERY_OLLAMA_URL")
        .or_else(|_| std::env::var("OLLAMA_BASE_URL"))
        .unwrap_or_else(|_| "http://localhost:11434".to_string());

    // Build AND use the blocking Ollama client entirely inside spawn_blocking.
    // `OllamaClient::new` builds a `reqwest::blocking::Client`, which — in
    // debug builds — enters and drops a throwaway tokio runtime just to
    // detect whether it's already inside one. Constructing it directly on
    // the async executor thread panics with "Cannot drop a runtime in a
    // context where blocking is not allowed"; spawn_blocking runs it on a
    // dedicated OS thread where that's safe.
    let status = tokio::task::spawn_blocking(move || {
        let client = OllamaClient::new(&ollama_url, "");
        if !client.health_check().reachable {
            return "not running — will use MCP sampling fallback".to_string();
        }
        if recommended.is_empty() {
            return "Ollama running (no model preference declared)".to_string();
        }
        let available: Vec<String> = client
            .list_models()
            .ok()
            .map(|models| models.into_iter().map(|m| m.name).collect())
            .unwrap_or_default();

        for rec in &recommended {
            if let Some(found) = available
                .iter()
                .find(|a| *a == rec || a.starts_with(rec.as_str()))
            {
                return format!("{found} available in local Ollama");
            }
        }
        let first = recommended[0].clone();
        format!("{first} not found in local Ollama — pull it or rely on MCP sampling")
    })
    .await
    .ok()?;

    Some(status)
}

// ── skill init ────────────────────────────────────────────────────────────────

async fn cmd_skill_init(name: &str, output_dir: Option<&camino::Utf8Path>) -> Result<()> {
    use std::fs;

    let base = output_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| camino::Utf8PathBuf::from("."));
    let skill_dir = base.join(name);

    if skill_dir.exists() {
        anyhow::bail!("directory '{}' already exists", skill_dir);
    }

    fs::create_dir_all(&skill_dir)
        .with_context(|| format!("failed to create directory '{skill_dir}'"))?;
    fs::create_dir(skill_dir.join("prompts")).context("failed to create prompts/ directory")?;

    let skill_md = format!(
        r#"---
name: {name}
description: "TODO: describe what this skill does"
metadata:
  scenery:
    version: 0.1.0
    publisher: YOUR_PUBLISHER_ID
    permissions:
      network: none
      filesystem: none
      clipboard: none
    execution:
      timeout_ms: 30000
      memory_mb: 256
      sandbox: strict
---

# {name}

TODO: Write your system prompt here.

The user will provide: TODO

You should: TODO
"#
    );

    fs::write(skill_dir.join("SKILL.md"), &skill_md).context("failed to write SKILL.md")?;

    println!("Created skill at {skill_dir}/SKILL.md");
    println!();
    println!("Next steps:");
    println!("  1. Edit {skill_dir}/SKILL.md — fill in description, publisher, and prompt");
    println!("  2. scenery skill validate {skill_dir}/");
    println!("  3. scenery skill publish {skill_dir}/ --registry-url <url>");

    Ok(())
}

// ── skill author ─────────────────────────────────────────────────────────────

/// Format milliseconds as a human-readable duration string.
fn format_duration_ms(ms: u32) -> String {
    if ms < 60_000 {
        format!("{}s", ms / 1000)
    } else {
        format!("{} min", ms / 60_000)
    }
}

/// Derive a publisher slug from a display name: lowercase, spaces → hyphens, strip non-alnum.
fn derive_publisher_slug(display_name: &str) -> String {
    let slug: String = display_name
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    slug.chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Return true if the SKILL.md frontmatter has no `publisher:` line or uses the placeholder.
fn needs_publisher(skill_md: &str) -> bool {
    let placeholder = "YOUR_PUBLISHER_ID";
    for line in skill_md.lines() {
        if let Some(rest) = line.strip_prefix("publisher:") {
            let val = rest.trim();
            return val.is_empty() || val == placeholder;
        }
    }
    true // no publisher line at all
}

/// Replace (or insert) the `publisher:` frontmatter line with `publisher: <slug>`.
fn inject_publisher_field(skill_md: &str, slug: &str) -> String {
    let placeholder = "YOUR_PUBLISHER_ID";
    // Replace existing placeholder line.
    if skill_md.contains(&format!("publisher: {placeholder}")) || skill_md.contains("publisher: ") {
        return skill_md
            .lines()
            .map(|line| {
                if let Some(rest) = line.strip_prefix("publisher:") {
                    let val = rest.trim();
                    if val.is_empty() || val == placeholder {
                        return format!("publisher: {slug}");
                    }
                }
                line.to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + if skill_md.ends_with('\n') { "\n" } else { "" };
    }
    // No publisher line — insert after `description:` or after the opening `---`.
    let mut lines: Vec<String> = skill_md.lines().map(|l| l.to_string()).collect();
    let insert_after = lines
        .iter()
        .position(|l| l.starts_with("description:"))
        .or_else(|| lines.iter().position(|l| l == "---"))
        .map(|i| i + 1)
        .unwrap_or(1);
    lines.insert(insert_after, format!("publisher: {slug}"));
    lines.join("\n") + if skill_md.ends_with('\n') { "\n" } else { "" }
}

/// Replace the top-level `name:` frontmatter field (used for --on-duplicate=fork).
///
/// The registry derives a skill's identity slug from `name`, so renaming it
/// client-side is what makes a fork a genuinely new skill rather than a new
/// version of the matched one.
fn set_name_field(skill_md: &str, new_name: &str) -> String {
    let trailing_nl = if skill_md.ends_with('\n') { "\n" } else { "" };
    skill_md
        .lines()
        .map(|line| {
            if line.strip_prefix("name:").is_some() {
                format!("name: {new_name}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + trailing_nl
}

/// Try to look up the logged-in user's publisher slug from auth state.
///
/// Returns `None` silently on any failure (no tokens, network error, etc.).
async fn try_infer_publisher_id(registry_url: &str) -> Option<String> {
    use scenery_core::{
        auth::{load_tokens, AuthClient},
        state::AppState,
    };

    let state = AppState::bootstrap().ok()?;
    let tokens = load_tokens(&state, registry_url).ok().flatten()?;
    let client = AuthClient::new(registry_url);
    let user_info = tokio::task::spawn_blocking(move || client.me(&tokens.access_token))
        .await
        .ok()?
        .ok()?;
    let slug = derive_publisher_slug(&user_info.display_name);
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

async fn cmd_skill_author(
    name: Option<&str>,
    prompt_file: Option<&camino::Utf8Path>,
    accept_suggestions: bool,
    skip_metadata: bool,
    output_dir: Option<&camino::Utf8Path>,
    registry_url: Option<&str>,
) -> Result<()> {
    use scenery_core::recommend::recommend_from_prompt;
    use std::fs;
    use std::io::{self, BufRead, Write};

    // ── Step 1: Resolve skill name ────────────────────────────────────────────

    let skill_name = match name {
        Some(n) => n.to_string(),
        None => {
            print!("Skill name: ");
            io::stdout().flush().ok();
            let mut line = String::new();
            io::stdin()
                .lock()
                .read_line(&mut line)
                .context("failed to read skill name from stdin")?;
            let trimmed = line.trim().to_string();
            if trimmed.is_empty() {
                anyhow::bail!("skill name must not be empty");
            }
            trimmed
        }
    };

    // ── Step 2: Resolve system prompt ─────────────────────────────────────────

    let prompt_text = match prompt_file {
        Some(p) => {
            fs::read_to_string(p).with_context(|| format!("failed to read prompt file '{p}'"))?
        }
        None => {
            print!("System prompt file path: ");
            io::stdout().flush().ok();
            let mut line = String::new();
            io::stdin()
                .lock()
                .read_line(&mut line)
                .context("failed to read prompt file path from stdin")?;
            let file_path = line.trim();
            if file_path.is_empty() {
                anyhow::bail!("prompt file path must not be empty");
            }
            fs::read_to_string(file_path)
                .with_context(|| format!("failed to read prompt file '{file_path}'"))?
        }
    };

    // ── Step 3: Run recommendation engine ────────────────────────────────────

    let mut rec = recommend_from_prompt(&skill_name, "", &prompt_text);

    // ── Step 3b: Detect locally available Ollama models (Fix 2E) ─────────────
    //
    // If Ollama is reachable, override the recommended model list with a model
    // that is actually installed locally. This prevents the common DX failure
    // where the scaffold recommends a model the user hasn't pulled yet.

    let ollama_url_for_detect = std::env::var("SCENERY_OLLAMA_URL")
        .or_else(|_| std::env::var("OLLAMA_BASE_URL"))
        .unwrap_or_else(|_| "http://localhost:11434".to_string());

    // Build AND use the blocking Ollama client entirely inside spawn_blocking
    // — constructing `reqwest::blocking::Client` directly on the async
    // executor thread panics in debug builds (see check_ollama_for_validate).
    let available_ollama: Vec<String> = tokio::task::spawn_blocking(move || {
        use scenery_core::ollama::OllamaClient;
        let client = OllamaClient::new(&ollama_url_for_detect, "");
        if client.health_check().reachable {
            client
                .list_models()
                .ok()
                .map(|models| models.into_iter().map(|m| m.name).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    })
    .await
    .context("failed to detect local Ollama models (background task panicked)")?;

    if !available_ollama.is_empty() {
        // Find the first recommended model present locally (prefix match).
        let found = rec.model.recommended.iter().find(|rec_model| {
            available_ollama
                .iter()
                .any(|a| a == *rec_model || a.starts_with(rec_model.as_str()))
        });
        if let Some(matched) = found {
            let matched = matched.clone();
            rec.model.recommended = vec![matched];
        } else {
            // None of the recommended models are available — use first available.
            rec.model.recommended = vec![available_ollama[0].clone()];
        }
    }

    // ── Step 4: Determine final metadata values ───────────────────────────────

    // Normalize the skill ID from the name.
    let skill_id = skill_name
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join("-")
        .replace('_', "-");

    let base = output_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| camino::Utf8PathBuf::from("."));

    // Try to infer publisher from logged-in account.
    let effective_registry = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);
    let publisher_id = try_infer_publisher_id(effective_registry)
        .await
        .unwrap_or_else(|| "YOUR_PUBLISHER_ID".to_string());

    if skip_metadata {
        // Scaffold with hardcoded defaults.
        scaffold_with_defaults(&skill_name, &skill_id, &prompt_text, &base, &publisher_id)?;
        println!("Created skill at {}/{}/SKILL.md", base, skill_id);
        println!();
        println!("Next steps:");
        let publisher_note = if publisher_id == "YOUR_PUBLISHER_ID" {
            " and publisher ID".to_string()
        } else {
            format!(" (publisher: {publisher_id} — verify at app.scenery.dev/portal)")
        };
        println!(
            "  1. Edit {}/{}/SKILL.md — fill in description{}",
            base, skill_id, publisher_note
        );
        println!("  2. scenery skill validate {}/{}/", base, skill_id);
        return Ok(());
    }

    if accept_suggestions {
        // Scaffold with recommendations applied.
        scaffold_with_recommendations(
            &skill_name,
            &skill_id,
            &prompt_text,
            &base,
            &rec,
            &publisher_id,
        )?;
        let confidence_str = format!("{:?}", rec.confidence).to_lowercase();
        println!("Created skill at {}/{}/SKILL.md", base, skill_id);
        println!("Applied recommendations (confidence: {confidence_str}):");
        println!("  Network: {}", rec.permissions.network);
        println!("  Filesystem: {}", rec.permissions.filesystem);
        let model_primary = rec
            .model
            .recommended
            .first()
            .map(|s| s.as_str())
            .unwrap_or("gemma3:2b");
        let model_status = if available_ollama
            .iter()
            .any(|a| a == model_primary || a.starts_with(model_primary))
        {
            format!("{model_primary} (installed locally)")
        } else {
            format!("{model_primary} (not installed — run: ollama pull {model_primary})")
        };
        println!("  Offline model: {model_status}");
        println!(
            "  Timeout: {}",
            format_duration_ms(rec.execution.timeout_ms)
        );
        println!("  Sandbox: {}", rec.execution.sandbox);
        println!("  Triggers: {}", rec.triggers.join(", "));
        if publisher_id != "YOUR_PUBLISHER_ID" {
            println!("  Publisher: {publisher_id}");
        }
        println!();
        println!("Next: scenery skill validate {}/{}/", base, skill_id);
        return Ok(());
    }

    // ── Interactive mode: show each group and prompt [Y/n/edit] ───────────────

    let confidence_str = format!("{:?}", rec.confidence).to_lowercase();
    println!();
    println!("Recommendations (confidence: {confidence_str}):");
    println!();

    // Permissions group.
    println!(
        "Network: {}  |  Filesystem: {}  |  Clipboard: {}",
        rec.permissions.network, rec.permissions.filesystem, rec.permissions.clipboard
    );
    let (net, fs_perm, clip) = prompt_field_group_permissions(
        rec.permissions.network,
        rec.permissions.filesystem,
        rec.permissions.clipboard,
    )?;

    // Model group.
    let model_primary = rec
        .model
        .recommended
        .first()
        .map(|s| s.as_str())
        .unwrap_or("gemma3:2b");
    let fallback_desc = if rec.model.fallback == "mcp_sampling" {
        "falls back to your AI client if unavailable"
    } else {
        "returns an error if unavailable"
    };
    let model_install_note = if available_ollama
        .iter()
        .any(|a| a == model_primary || a.starts_with(model_primary))
    {
        format!("{model_primary} (installed locally)")
    } else {
        format!("{model_primary} (not installed — run: ollama pull {model_primary})")
    };
    println!(
        "Offline model: {} (needs ≥{}B params) — {}",
        model_install_note, rec.model.min_params_b, fallback_desc
    );
    let (min_params_b, recommended_models, fallback) = prompt_field_group_model(
        rec.model.min_params_b,
        &rec.model.recommended,
        rec.model.fallback,
    )?;

    // Execution group.
    println!(
        "Timeout: {}  |  Memory: {} MB  |  Sandbox: {}",
        format_duration_ms(rec.execution.timeout_ms),
        rec.execution.memory_mb,
        rec.execution.sandbox
    );
    let (timeout_ms, memory_mb, sandbox) = prompt_field_group_execution(
        rec.execution.timeout_ms,
        rec.execution.memory_mb,
        rec.execution.sandbox,
    )?;

    // Triggers group.
    println!("Suggested triggers: {}", rec.triggers.join(", "));
    let triggers = prompt_field_group_triggers(&rec.triggers)?;

    // ── Scaffold with confirmed values ────────────────────────────────────────

    let skill_dir = base.join(&skill_id);
    if skill_dir.exists() {
        anyhow::bail!("directory '{}' already exists", skill_dir);
    }
    fs::create_dir_all(&skill_dir)
        .with_context(|| format!("failed to create directory '{skill_dir}'"))?;

    let triggers_yaml = if triggers.is_empty() {
        String::new()
    } else {
        let items = triggers
            .iter()
            .map(|t| format!("      - {t}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("    triggers:\n{items}\n")
    };

    let recommended_yaml = recommended_models
        .iter()
        .map(|m| format!("      - {m}"))
        .collect::<Vec<_>>()
        .join("\n");

    let body_block = indent_block(&prompt_text, 12);
    let skill_md = format!(
        "---\nname: {skill_name}\ndescription: \"TODO: describe what this skill does\"\nlicense: MIT\n\
         metadata:\n  scenery:\n    version: 0.1.0\n    publisher: {publisher_id}\n\
         {triggers_yaml}\
         \n    permissions:\n      network: {net}\n      filesystem: {fs_perm}\n      clipboard: {clip}\n\
         \n    execution:\n      timeout_ms: {timeout_ms}\n      memory_mb: {memory_mb}\n      sandbox: {sandbox}\n\
         \n    model:\n      min_params_b: {min_params_b}\n      recommended:\n{recommended_yaml}\n      fallback: {fallback}\n\
         \n    workflow:\n      - id: run\n        type: llm\n        prompt:\n          kind: inline\n          body: |\n\
         {body_block}\
         \n        inputs:\n          text: input.text\n\
         \n    schemas:\n      inputs:\n        type: object\n        properties:\n          text:\n            type: string\n\
         \n        required:\n          - text\n---\n"
    );

    fs::write(skill_dir.join("SKILL.md"), &skill_md).context("failed to write SKILL.md")?;

    println!();
    println!("Created skill at {skill_dir}/SKILL.md");
    println!();
    println!("Next steps:");
    let publisher_note = if publisher_id == "YOUR_PUBLISHER_ID" {
        " — fill in description and publisher ID".to_string()
    } else {
        format!(" — fill in description (publisher: {publisher_id})")
    };
    println!("  1. Edit {skill_dir}/SKILL.md{publisher_note}");
    println!("  2. scenery skill validate {skill_dir}/");

    Ok(())
}

/// Indent each line of `text` by `spaces` spaces, returning the result with a trailing newline.
/// Used to embed system prompts as YAML block scalars.
fn indent_block(text: &str, spaces: usize) -> String {
    let prefix = " ".repeat(spaces);
    let mut out = String::new();
    for line in text.trim().lines() {
        out.push_str(&prefix);
        out.push_str(line);
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str(&prefix);
        out.push('\n');
    }
    out
}

/// Scaffold a skill with hardcoded minimal defaults (no recommendations).
fn scaffold_with_defaults(
    skill_name: &str,
    skill_id: &str,
    prompt_text: &str,
    base: &camino::Utf8Path,
    publisher_id: &str,
) -> Result<()> {
    use std::fs;

    let skill_dir = base.join(skill_id);
    if skill_dir.exists() {
        anyhow::bail!("directory '{}' already exists", skill_dir);
    }
    fs::create_dir_all(&skill_dir)
        .with_context(|| format!("failed to create directory '{skill_dir}'"))?;

    let body_block = indent_block(prompt_text, 12);
    let skill_md = format!(
        "---\nname: {skill_name}\ndescription: \"TODO: describe what this skill does\"\nlicense: MIT\n\
         metadata:\n  scenery:\n    version: 0.1.0\n    publisher: {publisher_id}\n\
         \n    permissions:\n      network: none\n      filesystem: none\n      clipboard: none\n\
         \n    execution:\n      timeout_ms: 30000\n      memory_mb: 256\n      sandbox: strict\n\
         \n    workflow:\n      - id: run\n        type: llm\n        prompt:\n          kind: inline\n          body: |\n\
         {body_block}\
         \n        inputs:\n          text: input.text\n\
         \n    schemas:\n      inputs:\n        type: object\n        properties:\n          text:\n            type: string\n\
         \n        required:\n          - text\n---\n"
    );

    fs::write(skill_dir.join("SKILL.md"), &skill_md).context("failed to write SKILL.md")
}

/// Scaffold a skill using the provided recommendation output.
fn scaffold_with_recommendations(
    skill_name: &str,
    skill_id: &str,
    prompt_text: &str,
    base: &camino::Utf8Path,
    rec: &scenery_core::recommend::Recommendations,
    publisher_id: &str,
) -> Result<()> {
    use std::fs;

    let skill_dir = base.join(skill_id);
    if skill_dir.exists() {
        anyhow::bail!("directory '{}' already exists", skill_dir);
    }
    fs::create_dir_all(&skill_dir)
        .with_context(|| format!("failed to create directory '{skill_dir}'"))?;

    let triggers_yaml = if rec.triggers.is_empty() {
        String::new()
    } else {
        let items = rec
            .triggers
            .iter()
            .map(|t| format!("      - {t}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("    triggers:\n{items}\n")
    };

    let recommended_yaml = rec
        .model
        .recommended
        .iter()
        .map(|m| format!("      - {m}"))
        .collect::<Vec<_>>()
        .join("\n");

    let body_block = indent_block(prompt_text, 12);
    let skill_md = format!(
        "---\nname: {skill_name}\ndescription: \"TODO: describe what this skill does\"\nlicense: MIT\n\
         metadata:\n  scenery:\n    version: 0.1.0\n    publisher: {publisher_id}\n\
         {triggers_yaml}\
         \n    permissions:\n      network: {net}\n      filesystem: {fs_perm}\n      clipboard: {clip}\n\
         \n    execution:\n      timeout_ms: {timeout_ms}\n      memory_mb: {memory_mb}\n      sandbox: {sandbox}\n\
         \n    model:\n      min_params_b: {min_params_b}\n      recommended:\n{recommended_yaml}\n      fallback: {fallback}\n\
         \n    workflow:\n      - id: run\n        type: llm\n        prompt:\n          kind: inline\n          body: |\n\
         {body_block}\
         \n        inputs:\n          text: input.text\n\
         \n    schemas:\n      inputs:\n        type: object\n        properties:\n          text:\n            type: string\n\
         \n        required:\n          - text\n---\n",
        net = rec.permissions.network,
        fs_perm = rec.permissions.filesystem,
        clip = rec.permissions.clipboard,
        timeout_ms = rec.execution.timeout_ms,
        memory_mb = rec.execution.memory_mb,
        sandbox = rec.execution.sandbox,
        min_params_b = rec.model.min_params_b,
        fallback = rec.model.fallback,
    );

    fs::write(skill_dir.join("SKILL.md"), &skill_md).context("failed to write SKILL.md")
}

// ── Interactive field-group prompt helpers ────────────────────────────────────

/// Prompt for the permissions field group. Returns (network, filesystem, clipboard).
fn prompt_field_group_permissions(
    net_rec: &str,
    fs_rec: &str,
    clip_rec: &str,
) -> Result<(String, String, String)> {
    use std::io::{self, BufRead, Write};

    print!("[Y/n/edit]: ");
    io::stdout().flush().ok();
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer).ok();
    let answer = answer.trim().to_lowercase();

    if answer.is_empty() || answer == "y" || answer == "yes" {
        return Ok((
            net_rec.to_string(),
            fs_rec.to_string(),
            clip_rec.to_string(),
        ));
    }

    if answer == "n" || answer == "no" {
        return Ok(("none".to_string(), "none".to_string(), "none".to_string()));
    }

    // Edit mode.
    print!("  network [{net_rec}]: ");
    io::stdout().flush().ok();
    let mut net = String::new();
    io::stdin().lock().read_line(&mut net).ok();
    let net = net.trim();
    let net = if net.is_empty() { net_rec } else { net };

    print!("  filesystem [{fs_rec}]: ");
    io::stdout().flush().ok();
    let mut fs_val = String::new();
    io::stdin().lock().read_line(&mut fs_val).ok();
    let fs_val = fs_val.trim();
    let fs_val = if fs_val.is_empty() { fs_rec } else { fs_val };

    print!("  clipboard [{clip_rec}]: ");
    io::stdout().flush().ok();
    let mut clip = String::new();
    io::stdin().lock().read_line(&mut clip).ok();
    let clip = clip.trim();
    let clip = if clip.is_empty() { clip_rec } else { clip };

    Ok((net.to_string(), fs_val.to_string(), clip.to_string()))
}

/// Prompt for the model field group. Returns (min_params_b, recommended, fallback).
fn prompt_field_group_model(
    min_b_rec: f32,
    models_rec: &[String],
    fallback_rec: &str,
) -> Result<(f32, Vec<String>, String)> {
    use std::io::{self, BufRead, Write};

    print!("[Y/n/edit]: ");
    io::stdout().flush().ok();
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer).ok();
    let answer = answer.trim().to_lowercase();

    if answer.is_empty() || answer == "y" || answer == "yes" {
        return Ok((min_b_rec, models_rec.to_vec(), fallback_rec.to_string()));
    }

    if answer == "n" || answer == "no" {
        return Ok((1.0, vec!["gemma3:2b".to_string()], "error".to_string()));
    }

    // Edit mode.
    let models_str = models_rec.join(",");
    print!("  min_params_b [{min_b_rec}]: ");
    io::stdout().flush().ok();
    let mut min_b = String::new();
    io::stdin().lock().read_line(&mut min_b).ok();
    let min_b = min_b.trim();
    let min_b: f32 = if min_b.is_empty() {
        min_b_rec
    } else {
        min_b.parse().unwrap_or(min_b_rec)
    };

    print!("  recommended [{models_str}]: ");
    io::stdout().flush().ok();
    let mut models_input = String::new();
    io::stdin().lock().read_line(&mut models_input).ok();
    let models_input = models_input.trim();
    let models: Vec<String> = if models_input.is_empty() {
        models_rec.to_vec()
    } else {
        models_input
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };

    print!("  fallback [{fallback_rec}]: ");
    io::stdout().flush().ok();
    let mut fallback = String::new();
    io::stdin().lock().read_line(&mut fallback).ok();
    let fallback = fallback.trim();
    let fallback = if fallback.is_empty() {
        fallback_rec
    } else {
        fallback
    };

    Ok((min_b, models, fallback.to_string()))
}

/// Prompt for the execution field group. Returns (timeout_ms, memory_mb, sandbox).
fn prompt_field_group_execution(
    timeout_rec: u32,
    memory_rec: u32,
    sandbox_rec: &str,
) -> Result<(u32, u32, String)> {
    use std::io::{self, BufRead, Write};

    print!("[Y/n/edit]: ");
    io::stdout().flush().ok();
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer).ok();
    let answer = answer.trim().to_lowercase();

    if answer.is_empty() || answer == "y" || answer == "yes" {
        return Ok((timeout_rec, memory_rec, sandbox_rec.to_string()));
    }

    if answer == "n" || answer == "no" {
        return Ok((30000, 256, "strict".to_string()));
    }

    // Edit mode.
    print!("  timeout_ms [{timeout_rec}]: ");
    io::stdout().flush().ok();
    let mut timeout = String::new();
    io::stdin().lock().read_line(&mut timeout).ok();
    let timeout = timeout.trim();
    let timeout: u32 = if timeout.is_empty() {
        timeout_rec
    } else {
        timeout.parse().unwrap_or(timeout_rec)
    };

    print!("  memory_mb [{memory_rec}]: ");
    io::stdout().flush().ok();
    let mut memory = String::new();
    io::stdin().lock().read_line(&mut memory).ok();
    let memory = memory.trim();
    let memory: u32 = if memory.is_empty() {
        memory_rec
    } else {
        memory.parse().unwrap_or(memory_rec)
    };

    print!("  sandbox [{sandbox_rec}]: ");
    io::stdout().flush().ok();
    let mut sandbox = String::new();
    io::stdin().lock().read_line(&mut sandbox).ok();
    let sandbox = sandbox.trim();
    let sandbox = if sandbox.is_empty() {
        sandbox_rec
    } else {
        sandbox
    };

    Ok((timeout, memory, sandbox.to_string()))
}

/// Prompt for the triggers field group. Returns the chosen trigger list.
fn prompt_field_group_triggers(triggers_rec: &[String]) -> Result<Vec<String>> {
    use std::io::{self, BufRead, Write};

    print!("[Y/n/edit]: ");
    io::stdout().flush().ok();
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer).ok();
    let answer = answer.trim().to_lowercase();

    if answer.is_empty() || answer == "y" || answer == "yes" {
        return Ok(triggers_rec.to_vec());
    }

    if answer == "n" || answer == "no" {
        return Ok(Vec::new());
    }

    // Edit mode: show current and read new comma-separated list.
    let current = triggers_rec.join(", ");
    print!("  triggers [{current}]: ");
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input).ok();
    let input = input.trim();
    if input.is_empty() {
        return Ok(triggers_rec.to_vec());
    }

    let triggers: Vec<String> = input
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 3)
        .collect();

    Ok(triggers)
}

// ── skill publish ─────────────────────────────────────────────────────────────

async fn cmd_skill_publish(
    path: camino::Utf8PathBuf,
    registry_url: &str,
    dry_run: bool,
    on_duplicate: Option<&str>,
    fork_name: Option<&str>,
) -> Result<()> {
    use flate2::{write::GzEncoder, Compression};
    use scenery_core::{
        auth::{load_tokens, AuthClient},
        registry::RegistryClient,
        state::AppState,
    };
    use std::fs;
    use tar::Builder;

    if !path.join("SKILL.md").exists() {
        anyhow::bail!(
            "no SKILL.md found at '{}' — run 'scenery skill init' to create one",
            path
        );
    }

    // Normalize the --on-duplicate value (accept dashes) to the wire form.
    let duplicate_resolution: Option<String> = match on_duplicate {
        None => None,
        Some(raw) => {
            let norm = raw.trim().replace('-', "_");
            if !["use_existing", "new_version", "fork", "force"].contains(&norm.as_str()) {
                anyhow::bail!(
                    "invalid --on-duplicate '{raw}' — expected one of: \
                     use-existing, new-version, fork, force"
                );
            }
            if norm == "fork" && fork_name.map(|n| n.trim().is_empty()).unwrap_or(true) {
                anyhow::bail!("--on-duplicate=fork requires --fork-name");
            }
            Some(norm)
        }
    };

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let tokens = load_tokens(&state, registry_url)
        .context("failed to load auth tokens")?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "not authenticated — run 'scenery auth login' first, then retry publish"
            )
        })?;

    // Read SKILL.md and auto-inject publisher if it is missing or is the placeholder.
    let skill_md_path = path.join("SKILL.md");
    let skill_md_text = fs::read_to_string(&skill_md_path)
        .with_context(|| format!("failed to read {skill_md_path}"))?;

    let (mut skill_md_to_pack, injected_publisher) = if needs_publisher(&skill_md_text) {
        let client = AuthClient::new(registry_url);
        let user = client
            .me(&tokens.access_token)
            .context("failed to look up your publisher ID — try 'scenery auth login'")?;
        let slug = derive_publisher_slug(&user.display_name);
        let patched = inject_publisher_field(&skill_md_text, &slug);
        (patched, Some(slug))
    } else {
        (skill_md_text, None)
    };

    if let Some(ref slug) = injected_publisher {
        println!("Publisher not set — using '{slug}' from your logged-in account.");
    }

    // Forking renames the skill client-side so it becomes a new registry entry
    // rather than a new version of the matched one.
    if duplicate_resolution.as_deref() == Some("fork") {
        if let Some(name) = fork_name {
            skill_md_to_pack = set_name_field(&skill_md_to_pack, name.trim());
            println!("Forking — publishing under new name '{}'.", name.trim());
        }
    }

    // Pack the skill directory into an in-memory tar.gz.
    // Build the tar manually so we can substitute the (possibly patched) SKILL.md.
    let mut gz_buf: Vec<u8> = Vec::new();
    {
        let enc = GzEncoder::new(&mut gz_buf, Compression::default());
        let mut tar = Builder::new(enc);

        // Add all directory contents except SKILL.md.
        // Shared safe packer: never follows symlinks, refuses links that
        // escape the skill, excludes .git/.env*/keys/node_modules, capped.
        scenery_core::pack::append_skill_tree(&mut tar, path.as_std_path())
            .with_context(|| format!("failed to pack skill directory '{path}'"))?;

        // Override SKILL.md with the (possibly patched) content.
        let skill_md_bytes = skill_md_to_pack.as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(skill_md_bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "SKILL.md", skill_md_bytes)
            .context("failed to append patched SKILL.md to archive")?;

        tar.into_inner()
            .context("failed to finalize tar")?
            .finish()
            .context("failed to finalize gzip")?;
    }

    println!(
        "Packed {} ({} bytes) — uploading to {}...",
        path,
        gz_buf.len(),
        registry_url
    );

    if dry_run {
        println!("(dry run — skipping registry upload)");
        return Ok(());
    }

    let registry = RegistryClient::new(registry_url).with_auth(tokens.access_token);
    // CLI publish is not discovery-driven; pass None for discovery so the
    // backend does not attempt to back-fill frontmatter from a catalog stub.
    let dup_res = duplicate_resolution.clone();
    let publish_result = tokio::task::spawn_blocking(move || {
        registry.compile_and_publish(gz_buf, None, dup_res.as_deref())
    })
    .await
    .context("publish task panicked")?;

    let resp = match publish_result {
        Ok(r) => r,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("DUPLICATE_CONFLICT") {
                print_duplicate_conflict(&msg);
                anyhow::bail!(
                    "publish blocked: duplicate detected — re-run with \
                     --on-duplicate <use-existing|new-version|fork|force>"
                );
            }
            return Err(e.context("publish failed"));
        }
    };

    println!(
        "Published '{}' v{}",
        resp.frontmatter.name,
        resp.frontmatter.version.as_deref().unwrap_or("?")
    );
    println!("Content hash: {}", resp.content_hash);
    if !resp.warnings.is_empty() {
        println!("Warnings:");
        for w in &resp.warnings {
            println!("  ! {w}");
        }
    }

    Ok(())
}

/// Parse a `DUPLICATE_CONFLICT: {json}` error and print the similarity report.
fn print_duplicate_conflict(err_msg: &str) {
    let body = err_msg
        .split_once("DUPLICATE_CONFLICT: ")
        .map(|(_, b)| b)
        .unwrap_or("");
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    let dup = parsed.get("detail").and_then(|d| d.get("duplicate_match"));

    println!("\n⚠ Duplicate detected — publish was blocked.");
    if let Some(dup) = dup {
        let band = dup.get("band").and_then(|v| v.as_str()).unwrap_or("?");
        let score = dup.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let matched = dup
            .get("matched_skill")
            .and_then(|m| m.get("skill_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        println!("  Match: {band} ({score:.0}%) with existing skill '{matched}'");
        if let Some(tools) = dup.get("matched_tools").and_then(|v| v.as_array()) {
            let names: Vec<&str> = tools.iter().filter_map(|t| t.as_str()).collect();
            if !names.is_empty() {
                println!("  Overlapping tools: {}", names.join(", "));
            }
        }
        if let Some(m) = dup.get("message").and_then(|v| v.as_str()) {
            println!("  {m}");
        }
    }
}

// ── skill convert ─────────────────────────────────────────────────────────────

async fn cmd_skill_convert(
    path: camino::Utf8PathBuf,
    output_dir: Option<&camino::Utf8Path>,
) -> Result<()> {
    use scenery_manifest::Manifest;
    use std::fs;

    let manifest_path = path.join("manifest.json");
    if !manifest_path.exists() {
        anyhow::bail!(
            "no manifest.json found at '{}' — this doesn't look like a legacy bundle",
            path
        );
    }

    let manifest_bytes = fs::read(&manifest_path).context("failed to read manifest.json")?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).context("failed to parse manifest.json")?;

    // Read system prompt from prompts/system.txt if it exists.
    let prompt_body = {
        let system_txt = path.join("prompts").join("system.txt");
        if system_txt.exists() {
            fs::read_to_string(&system_txt).context("failed to read prompts/system.txt")?
        } else {
            "TODO: write your system prompt here.\n".to_string()
        }
    };

    // Read workflow.yaml if it exists (for workflow_ref).
    let has_workflow_yaml = path.join("workflow.yaml").exists();

    // Build the SKILL.md frontmatter.
    let network = manifest.permissions.network.as_str();
    let filesystem = match manifest.permissions.filesystem {
        scenery_manifest::FilesystemAccess::None => "none",
        scenery_manifest::FilesystemAccess::ReadOnly => "read-only",
        scenery_manifest::FilesystemAccess::Full => "full",
    };
    let clipboard = match manifest.permissions.clipboard {
        scenery_manifest::ClipboardAccess::None => "none",
        scenery_manifest::ClipboardAccess::Read => "read",
        scenery_manifest::ClipboardAccess::Write => "write",
        scenery_manifest::ClipboardAccess::Full => "full",
    };
    let sandbox = match manifest.execution.sandbox {
        scenery_manifest::SandboxProfile::Strict => "strict",
        scenery_manifest::SandboxProfile::Relaxed => "relaxed",
        scenery_manifest::SandboxProfile::Unrestricted => "unrestricted",
    };
    let description = manifest
        .description
        .as_deref()
        .unwrap_or("TODO: add description");

    // Escape any double-quotes in description before embedding in YAML string literal.
    let description_escaped = description.replace('"', "\\\"");
    let mut fm = format!(
        r#"---
name: {name}
description: "{description_escaped}"
metadata:
  scenery:
    version: {version}
    publisher: {publisher}
    permissions:
      network: {network}
      filesystem: {filesystem}
      clipboard: {clipboard}
    execution:
      timeout_ms: {timeout_ms}
      memory_mb: {memory_mb}
      sandbox: {sandbox}
"#,
        name = manifest.name,
        description_escaped = description_escaped,
        version = manifest.version,
        publisher = manifest.publisher,
        network = network,
        filesystem = filesystem,
        clipboard = clipboard,
        timeout_ms = manifest.execution.timeout_ms,
        memory_mb = manifest.execution.memory_mb,
        sandbox = sandbox,
    );

    if has_workflow_yaml {
        fm.push_str("    workflow_ref: ./workflow.yaml\n");
    }

    fm.push_str("---\n\n");
    fm.push_str(&format!("# {}\n\n", manifest.name));
    fm.push_str(&prompt_body);

    // Strip any trailing slash before appending the suffix so that
    // `skill convert ./foo/` produces `./foo-skill-md/` not `./foo/-skill-md/`.
    let path_no_trailing = path.as_str().trim_end_matches('/');
    let dest = output_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| camino::Utf8PathBuf::from(format!("{path_no_trailing}-skill-md")));

    if dest.exists() {
        anyhow::bail!("output directory '{}' already exists", dest);
    }
    fs::create_dir_all(&dest)
        .with_context(|| format!("failed to create output directory '{dest}'"))?;

    fs::write(dest.join("SKILL.md"), &fm).context("failed to write SKILL.md")?;

    // Copy prompts/ if it exists.
    if path.join("prompts").exists() {
        let dest_prompts = dest.join("prompts");
        fs::create_dir_all(&dest_prompts).context("failed to create prompts/")?;
        for entry in fs::read_dir(path.join("prompts"))
            .context("failed to read prompts/")?
            .flatten()
        {
            let fname = entry.file_name();
            fs::copy(
                entry.path(),
                dest_prompts.join(fname.to_string_lossy().as_ref()),
            )
            .context("failed to copy prompt file")?;
        }
    }

    // Copy workflow.yaml if present.
    if has_workflow_yaml {
        fs::copy(path.join("workflow.yaml"), dest.join("workflow.yaml"))
            .context("failed to copy workflow.yaml")?;
    }

    println!("Converted to {dest}/SKILL.md");
    println!();
    println!("Next steps:");
    println!("  1. Review the generated SKILL.md");
    println!("  2. scenery skill validate {dest}/");
    println!("  3. scenery skill publish {dest}/ --registry-url <url>");

    Ok(())
}

// ── skill update ─────────────────────────────────────────────────────────────

/// The outcome of comparing an installed version against the registry latest.
///
/// Pure, testable — no I/O.  Produced by [`decide_update_action`] and consumed
/// by [`cmd_skill_update`] to drive the install loop and the summary table.
#[derive(Debug, PartialEq)]
pub enum UpdateAction {
    /// Registry advertises a newer version; install it.
    Upgrade { latest: semver::Version },
    /// Installed version is already at or ahead of registry latest.
    AlreadyUpToDate,
    /// Registry has no published versions for this skill.
    NoVersions,
}

/// Decide what action to take for a single skill based on installed vs. latest.
///
/// `latest` is `None` when the registry returned no published version for the
/// skill.  This function is pure and has no side effects, making it unit-testable
/// without a DB or HTTP server.
pub fn decide_update_action(
    installed: &semver::Version,
    latest: Option<semver::Version>,
) -> UpdateAction {
    match latest {
        None => UpdateAction::NoVersions,
        Some(v) if v > *installed => UpdateAction::Upgrade { latest: v },
        Some(_) => UpdateAction::AlreadyUpToDate,
    }
}

/// A single row in the update summary table.
struct UpdateRow {
    skill_id: String,
    current: String,
    latest: String,
    status: String,
}

/// Update one or all active skills from the registry.
///
/// Fetches the latest registry version for each targeted skill, installs it
/// when strictly newer than installed, then prints a one-line-per-skill summary
/// table with columns: SKILL_ID | CURRENT | LATEST | STATUS.
async fn cmd_skill_update(id: Option<&str>, all: bool, registry_url: Option<&str>) -> Result<()> {
    use rusqlite::{Connection, OptionalExtension};
    use scenery_core::{registry::RegistryClient, state::AppState, updater::install_from_registry};
    use semver::Version;

    if id.is_none() && !all {
        eprintln!("Usage: scenery skill update <id>  |  scenery skill update --all");
        std::process::exit(2);
    }

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);

    // Collect the list of (skill_id, installed_version) pairs to process.
    let targets: Vec<(String, String)> = if all {
        // Open connection and collect into a Vec immediately so conn/stmt drop
        // before leaving this block — rusqlite MappedRows borrows both.
        let rows: Vec<(String, String)> = {
            let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
            let mut stmt = conn
                .prepare(
                    "SELECT skill_id, active_version FROM installed_skills \
                     WHERE current_status = 'active' ORDER BY skill_id",
                )
                .context("failed to prepare update query")?;
            let collected = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .context("failed to execute update query")?
                .collect::<Result<Vec<_>, _>>()
                .context("failed to collect skill rows")?;
            collected
        };
        rows
    } else {
        // Single skill — look up its installed version.
        let skill_id = id.expect("id is Some when !all");
        let installed_ver: Option<String> = {
            let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
            conn.query_row(
                "SELECT active_version FROM installed_skills WHERE skill_id = ?1",
                [skill_id],
                |row| row.get(0),
            )
            .optional()
            .context("failed to query installed_skills")?
        };
        let ver =
            installed_ver.ok_or_else(|| anyhow::anyhow!("skill '{skill_id}' is not installed"))?;
        vec![(skill_id.to_string(), ver)]
    };

    if targets.is_empty() {
        println!("No active skills installed.");
        return Ok(());
    }

    let registry_url_owned = url.to_string();

    // ── Process each skill; collect summary rows ──────────────────────────────

    let mut summary: Vec<UpdateRow> = Vec::with_capacity(targets.len());
    let mut had_error = false;

    for (skill_id, installed_str) in targets {
        let installed = match Version::parse(&installed_str) {
            Ok(v) => v,
            Err(e) => {
                summary.push(UpdateRow {
                    skill_id: skill_id.clone(),
                    current: installed_str.clone(),
                    latest: "-".to_string(),
                    status: format!("error: invalid semver ({e})"),
                });
                had_error = true;
                continue;
            }
        };

        // Fetch latest version from registry (blocking call in async context).
        let registry_url_inner = registry_url_owned.clone();
        let skill_id_inner = skill_id.clone();
        let detail_state = state.clone();
        let detail_result = tokio::task::spawn_blocking(move || {
            let reg = RegistryClient::new(&registry_url_inner).with_stored_auth(&detail_state);
            reg.fetch_skill_detail(&skill_id_inner)
        })
        .await
        .context("fetch detail task panicked")?;

        let detail = match detail_result {
            Ok(d) => d,
            Err(e) => {
                summary.push(UpdateRow {
                    skill_id: skill_id.clone(),
                    current: installed_str.clone(),
                    latest: "-".to_string(),
                    status: format!("error: registry unreachable ({e:#})"),
                });
                had_error = true;
                continue;
            }
        };

        let latest_parsed = detail
            .latest_version
            .as_deref()
            .map(Version::parse)
            .transpose()
            .with_context(|| {
                format!(
                    "registry returned invalid semver for '{skill_id}': {:?}",
                    detail.latest_version
                )
            })?;

        let latest_display = detail.latest_version.as_deref().unwrap_or("-").to_string();

        let action = decide_update_action(&installed, latest_parsed);

        match action {
            UpdateAction::NoVersions => {
                summary.push(UpdateRow {
                    skill_id,
                    current: installed_str,
                    latest: latest_display,
                    status: "no published versions".to_string(),
                });
            }
            UpdateAction::AlreadyUpToDate => {
                summary.push(UpdateRow {
                    skill_id,
                    current: installed_str,
                    latest: latest_display,
                    status: "up to date".to_string(),
                });
            }
            UpdateAction::Upgrade {
                latest: ref latest_ver,
            } => {
                let install_state = state.clone();
                let url_clone = registry_url_owned.clone();
                let skill_clone = skill_id.clone();
                let ver_str = latest_ver.to_string();

                let install_result = tokio::task::spawn_blocking(move || {
                    let registry = RegistryClient::new(&url_clone).with_stored_auth(&install_state);
                    install_from_registry(&install_state, &registry, &skill_clone, Some(&ver_str))
                })
                .await
                .context("install task panicked")?;

                let status = match install_result {
                    Ok(_) => format!("updated {} → {}", installed_str, latest_ver),
                    Err(e) => {
                        had_error = true;
                        format!("error: update failed ({e:#})")
                    }
                };

                summary.push(UpdateRow {
                    skill_id,
                    current: installed_str,
                    latest: latest_display,
                    status,
                });
            }
        }
    }

    // ── Print summary table ───────────────────────────────────────────────────

    let id_w = summary
        .iter()
        .map(|r| r.skill_id.len())
        .max()
        .unwrap_or(8)
        .max(8);
    let cur_w = summary
        .iter()
        .map(|r| r.current.len())
        .max()
        .unwrap_or(7)
        .max(7);
    let lat_w = summary
        .iter()
        .map(|r| r.latest.len())
        .max()
        .unwrap_or(6)
        .max(6);

    println!(
        "{:<id_w$}  {:<cur_w$}  {:<lat_w$}  STATUS",
        "SKILL_ID", "CURRENT", "LATEST",
    );
    println!("{}", "-".repeat(id_w + cur_w + lat_w + 14));

    for row in &summary {
        println!(
            "{:<id_w$}  {:<cur_w$}  {:<lat_w$}  {}",
            row.skill_id, row.current, row.latest, row.status,
        );
    }

    if had_error {
        anyhow::bail!("one or more skills could not be updated — see table above");
    }

    Ok(())
}

// ── auth login ────────────────────────────────────────────────────────────────

/// Connect to the daemon Unix socket and perform a JSON-RPC auth login flow.
///
/// Steps:
///   1. Connect to the daemon socket (timeout 2 s). If unreachable, exit 2.
///   2. Issue `auth/get_oauth_listener_port` to learn the bound HTTP port.
///   3. Initiate PKCE flow with the loopback redirect URI.
///   4. Open browser to the authorization URL.
///   5. Issue `auth/wait_for_callback` and wait up to 300 s.
///   6. Exchange the code via `AuthClient::exchange_oauth_code`.
///   7. Save tokens and print user identity.
///
/// No stdin prompt remains. The paste-the-code path has been removed.
async fn cmd_auth_login(registry_url: &str) -> Result<()> {
    use scenery_core::{
        auth::{save_tokens, AuthClient},
        state::AppState,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let socket_path = state.socket_path();

    // Connect to the daemon socket with a 2-second timeout.
    let stream = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        UnixStream::connect(socket_path.as_std_path()),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(_)) | Err(_) => {
            eprintln!(
                "scenery: auth login requires the running daemon — \
                 run `scenery daemon install` first"
            );
            std::process::exit(2);
        }
    };

    let (mut reader, mut writer) = stream.into_split();

    // ── helpers: write/read one framed JSON-RPC call ──────────────────────────

    async fn send_rpc<W: AsyncWriteExt + Unpin>(
        writer: &mut W,
        request: &serde_json::Value,
    ) -> Result<()> {
        let body = serde_json::to_vec(request).context("failed to serialize JSON-RPC request")?;
        let len = body.len() as u32;
        writer
            .write_all(&len.to_be_bytes())
            .await
            .context("failed to write frame length")?;
        writer
            .write_all(&body)
            .await
            .context("failed to write frame body")?;
        writer.flush().await.context("failed to flush socket")?;
        Ok(())
    }

    // Skips unsolicited notification frames (no `id`) rather than mistaking
    // one for the response to our request — e.g. the pending adoption alert
    // `socket_dispatch::run_loop` writes to every fresh connection within
    // `ALERT_WINDOW` of daemon boot. See `daemon_auth_reload`'s doc comment
    // for the full mechanism this class of bug produces.
    async fn recv_rpc<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<serde_json::Value> {
        loop {
            let mut len_buf = [0u8; 4];
            reader
                .read_exact(&mut len_buf)
                .await
                .context("failed to read frame length")?;
            let len = u32::from_be_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            reader
                .read_exact(&mut body)
                .await
                .context("failed to read frame body")?;
            let value: serde_json::Value =
                serde_json::from_slice(&body).context("failed to parse JSON-RPC response")?;
            if value.get("id").is_none() {
                continue;
            }
            return Ok(value);
        }
    }

    // ── Step 2: get the OAuth listener port ──────────────────────────────────

    send_rpc(
        &mut writer,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "auth/get_oauth_listener_port",
            "params": {}
        }),
    )
    .await?;

    let port_resp = recv_rpc(&mut reader).await?;

    if let Some(err) = port_resp.get("error") {
        eprintln!(
            "scenery: OAuth listener not running on the daemon: {}",
            err.get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error")
        );
        std::process::exit(2);
    }

    let port = port_resp
        .get("result")
        .and_then(|r| r.get("port"))
        .and_then(|p| p.as_u64())
        .context("auth/get_oauth_listener_port returned unexpected result shape")?
        as u16;

    // ── Step 3: initiate PKCE flow ────────────────────────────────────────────

    let redirect_uri = format!("http://127.0.0.1:{port}/oauth/cli/callback");
    let client = AuthClient::new(registry_url);
    let init = client
        .initiate_oauth_flow_with_redirect(&redirect_uri)
        .context("failed to initiate OAuth PKCE flow")?;

    // ── Step 4: open browser ──────────────────────────────────────────────────

    let is_ssh = std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
        || std::env::var_os("SSH_CONNECTION").is_some();

    if is_ssh {
        println!("SSH session detected.");
        println!();
        println!("Option A — SSH tunnel (browser login):");
        println!();
        println!("  Step 1: In a NEW terminal on your LOCAL machine, run:");
        let hostname = std::env::var("HOSTNAME")
            .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()))
            .unwrap_or_else(|_| "<this-machine>".to_string());
        println!("    ssh -L {port}:localhost:{port} {hostname}");
        println!();
        println!("  Step 2: Open this URL in your browser:");
        println!("    {}", init.auth_url);
        println!();
        println!("  Keep the tunnel open until login completes.");
        println!();
        println!("Option B — Personal Access Token (no tunnel needed):");
        println!("  1. Open https://app.scenery.dev/portal/settings in your browser.");
        println!("  2. Create a token (starts with scn_pat_...).");
        println!("  3. Run:  scenery auth token   (paste the token at the prompt)");
        println!();
    } else {
        let browser_opened = try_open_browser(&init.auth_url);
        if browser_opened {
            println!("Opening browser for Scenery login...");
            println!();
            println!("If your browser does not open automatically, open this URL:");
            println!("  {}", init.auth_url);
        } else {
            // Could not open browser — headless environment (no DISPLAY, no
            // TERM_PROGRAM, or xdg-open / open returned an error).
            // Print the URL so the user can copy it to any browser.
            println!("Could not open browser automatically.");
            println!();
            println!("Open this URL in your browser to continue:");
            println!("  {}", init.auth_url);
            println!();
            println!("Waiting for callback on http://127.0.0.1:{port}/oauth/cli/callback ...");
        }
    }
    println!();

    // ── Step 5: wait for callback via daemon ──────────────────────────────────

    println!("Waiting for authorization (up to 5 minutes)...");

    send_rpc(
        &mut writer,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "auth/wait_for_callback",
            "params": {
                "state": init.state,
                "timeout_secs": 300
            }
        }),
    )
    .await?;

    let callback_resp = recv_rpc(&mut reader).await?;

    if let Some(err) = callback_resp.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error");
        if msg.starts_with("Sign-in was denied or failed") {
            anyhow::bail!("{msg}");
        }
        anyhow::bail!("auth/wait_for_callback failed: {msg}");
    }

    let code = callback_resp
        .get("result")
        .and_then(|r| r.get("code"))
        .and_then(|c| c.as_str())
        .context("auth/wait_for_callback returned unexpected result shape")?
        .to_string();

    // ── Step 6: exchange code for tokens ─────────────────────────────────────

    let tokens = client
        .exchange_oauth_code(&code, &init.code_verifier)
        .context("OAuth token exchange failed")?;

    // ── Step 7: save tokens and print identity ────────────────────────────────

    save_tokens(
        &state,
        registry_url,
        &tokens.access_token,
        &tokens.refresh_token,
    )
    .context("failed to save auth tokens")?;
    note_pairing(&state, registry_url, None);

    match client.me(&tokens.access_token) {
        Ok(user) => {
            if let Err(e) = scenery_core::auth::remember_identity(&state, registry_url, &user) {
                eprintln!("warning: could not cache your identity: {e:#}");
            }
            println!("Logged in as {} ({}).", user.display_name, user.email);
        }
        Err(e) => {
            eprintln!("warning: could not fetch user info: {e:#}");
            // Never leave an earlier sign-in's identity cached.
            if let Err(e) = scenery_core::auth::forget_identity(&state) {
                eprintln!("warning: could not clear the cached identity: {e:#}");
            }
            println!("Login succeeded (token saved).");
        }
    }

    finish_auth(&state).await;
    Ok(())
}

/// Attempt to open a URL in the system default browser.
///
/// Returns `true` if the browser launch command succeeded (process spawned and
/// — for macOS/Linux — exited with status 0), `false` otherwise.
///
/// On Linux the function additionally checks for `DISPLAY` and `WAYLAND_DISPLAY`
/// before attempting `xdg-open`; if neither is set the environment is almost
/// certainly headless and `xdg-open` will fail silently.
///
/// On macOS `open` is a reliable synchronous launcher: we wait for it and check
/// the exit code.
pub(crate) fn try_open_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        // `open` on macOS exits with 0 on success and 1 when the URL cannot
        // be opened.  Wait for it to finish so we get the real exit code.
        match std::process::Command::new("open").arg(url).status() {
            Ok(s) => return s.success(),
            Err(_) => return false,
        }
    }

    #[cfg(target_os = "linux")]
    {
        // On Linux we need at least one of DISPLAY or WAYLAND_DISPLAY to be set
        // for a graphical browser to work.
        let has_display = std::env::var_os("DISPLAY").is_some()
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var_os("TERM_PROGRAM").is_some();
        if !has_display {
            return false;
        }
        match std::process::Command::new("xdg-open").arg(url).status() {
            Ok(s) => return s.success(),
            Err(_) => return false,
        }
    }

    #[cfg(target_os = "windows")]
    {
        match std::process::Command::new("cmd")
            .args(["/c", "start", url])
            .status()
        {
            Ok(s) => return s.success(),
            Err(_) => return false,
        }
    }

    // Unknown platform — report failure so the URL gets printed.
    #[allow(unreachable_code)]
    false
}

// ── auth logout ───────────────────────────────────────────────────────────────

async fn cmd_auth_logout(registry_url: &str) -> Result<()> {
    use scenery_core::{auth::clear_tokens, state::AppState};

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    revoke_session(&state, registry_url, "family").await;
    clear_tokens(&state, registry_url).context("failed to clear auth tokens")?;
    // M6: also clear device_id/device_uuid/mcp_user_id — otherwise a
    // different user logging in afterward (via `auth pair` or via the MCP
    // HTTP resource server's first-run device exchange) would have their
    // valid access token rejected as a stale sub_mismatch against this
    // user's binding. Best-effort: the tokens are already cleared above,
    // which is the primary goal of `logout`, so a failure here is reported
    // but not fatal.
    if let Err(e) = state.clear_device_session() {
        eprintln!("warning: failed to clear local device/session state: {e:#}");
    }
    println!("Logged out from {registry_url}.");
    Ok(())
}

/// Best-effort server-side revoke of the stored session for `registry_url`
/// (`scope`: `"family"` or `"device"`), so a copy of the refresh token taken
/// earlier stops working too. Skipped for a PAT, which has no session to
/// revoke. A failure is printed, never fatal: the local tokens are cleared
/// either way.
async fn revoke_session(
    state: &scenery_core::state::AppState,
    registry_url: &str,
    scope: &'static str,
) {
    use scenery_core::auth::{load_tokens, AuthClient};

    let Some(tokens) = load_tokens(state, registry_url).ok().flatten() else {
        return;
    };
    if tokens.refresh_token.is_empty() || tokens.access_token.starts_with("scn_pat_") {
        return;
    }
    // Built inside spawn_blocking: reqwest's blocking client can't be built
    // or dropped on an async thread.
    let url = registry_url.to_string();
    let refresh_token = tokens.refresh_token;
    match tokio::task::spawn_blocking(move || AuthClient::new(url).revoke(&refresh_token, scope))
        .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("warning: could not revoke the session on {registry_url}: {e:#}")
        }
        Err(e) => eprintln!("warning: session revoke task failed: {e}"),
    }
}

// ── auth status ───────────────────────────────────────────────────────────────

/// Exit code is the machine-readable answer: 0 only when a stored token
/// exists AND validates. Anything else — no token, or a token the registry
/// rejects — exits non-zero, so a script can branch on `auth status` without
/// parsing human-readable output. scripts/install.sh depends on this to
/// decide whether to offer pairing; before this contract existed it had to
/// grep stdout for "Logged in as", which silently breaks whenever that
/// wording changes.
async fn cmd_auth_status(registry_url: &str) -> Result<()> {
    use scenery_core::{
        auth::{load_tokens, AuthClient},
        state::AppState,
    };

    let state = AppState::bootstrap().context("failed to bootstrap state")?;

    let tokens = load_tokens(&state, registry_url).context("failed to load auth tokens")?;

    match tokens {
        None => {
            if print_user_revoked_notice(&state) {
                anyhow::bail!("account removed or revoked for {registry_url}");
            }
            println!("Not logged in to {registry_url}.");
            anyhow::bail!("not logged in to {registry_url}");
        }
        Some(stored) => {
            let client = AuthClient::new(registry_url);
            match client.me(&stored.access_token) {
                Ok(user) => {
                    let slug = derive_publisher_slug(&user.display_name);
                    println!("Logged in as {} ({}).", user.display_name, user.email);
                    println!("Publisher ID: {slug}");
                    println!("Registry: {registry_url}");
                    print_device_revoked_notice(&state);
                    print_sse_degraded_notice(&state);
                    Ok(())
                }
                Err(e) if scenery_core::auth::is_user_revoked_error(&e) => {
                    // Same one-time session clear the daemon does.
                    let _ = scenery_core::auth::handle_user_revoked(&state, registry_url);
                    print_user_revoked_notice(&state);
                    anyhow::bail!("account removed or revoked for {registry_url}")
                }
                Err(e) => {
                    println!("Token present for {registry_url} but validation failed: {e:#}");
                    println!("Try `scenery auth login` to refresh.");
                    anyhow::bail!("stored token for {registry_url} failed validation")
                }
            }
        }
    }
}

/// Print the "account removed or revoked" notice when the runner cleared its
/// session after a `user_revoked` response (`sync_state["user_revoked_at"]`).
/// Returns whether the marker was set.
fn print_user_revoked_notice(state: &scenery_core::state::AppState) -> bool {
    match state.get_sync_state(scenery_core::auth::USER_REVOKED_KEY) {
        Ok(Some(at)) => {
            println!("Your Scenery account was removed or revoked by an admin (at {at}).");
            println!(
                "The local session was cleared; the runner did not uninstall anything itself."
            );
            println!("Ask your admin to restore access, then run `scenery auth pair` to re-pair.");
            true
        }
        _ => false,
    }
}

/// Print a clear, human-readable notice when THIS device was revoked by an
/// admin (`sync_state["device_revoked_at"]` set by
/// `AppState::mark_device_revoked`, via a device-revoked 403 on register or
/// SSE connect — see `scenery_daemon::sync::sse_client` and
/// `register_with_backend`). Shared by `auth status` and `doctor` so both
/// surfaces say the same thing. A no-op when the marker isn't set (the
/// common case) or can't be read (never fails the caller over this).
fn print_device_revoked_notice(state: &scenery_core::state::AppState) {
    if let Ok(Some(revoked_at)) = state.get_sync_state("device_revoked_at") {
        println!();
        println!("⚠ This device was revoked by an admin (at {revoked_at}).");
        println!("  Run `scenery auth pair` to re-pair it as a new device.");
    }
}

/// Notice for degraded SSE (`sync_state["sse_degraded_since"]`, set by the
/// daemon after repeated 401s following token refreshes; cleared on the next
/// clean connect). Live kill-switch delivery is impaired while it is set.
fn print_sse_degraded_notice(state: &scenery_core::state::AppState) {
    if let Some(notice) = sse_degraded_notice(state) {
        println!();
        println!("{notice}");
    }
}

fn sse_degraded_notice(state: &scenery_core::state::AppState) -> Option<String> {
    let since = state
        .get_sync_state(scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY)
        .ok()
        .flatten()?;
    Some(format!(
        "⚠ Live sync is degraded since {since}: the backend keeps rejecting this\n  \
         device's token (401). The daemon is retrying every 5-15 minutes and\n  \
         recovers on its own; if it persists, run `scenery auth login`."
    ))
}

#[cfg(test)]
mod sse_degraded_notice_tests {
    use super::*;

    #[test]
    fn notice_shown_while_degraded_and_gone_once_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
        let key = scenery_daemon::sync::sse_client::SSE_DEGRADED_KEY;

        assert!(sse_degraded_notice(&state).is_none());
        state.set_sync_state(key, "2026-11-16T06:00:00Z").unwrap();
        assert!(sse_degraded_notice(&state)
            .unwrap()
            .contains("degraded since 2026-11-16T06:00:00Z"));
        state.delete_sync_state(key).unwrap();
        assert!(sse_degraded_notice(&state).is_none());
    }
}

// ── auth token ────────────────────────────────────────────────────────────────

async fn cmd_auth_token(registry_url: &str) -> Result<()> {
    use scenery_core::{
        auth::{save_tokens, AuthClient},
        state::AppState,
    };

    // Read from stdin / a hidden prompt, never argv — see `token_input`.
    let token = token_input::read_token_live().map_err(|e| anyhow::anyhow!(e))?;
    let token = token.as_str();

    if !token.starts_with("scn_pat_") {
        anyhow::bail!(
            "token must start with 'scn_pat_'. \
             Create one in the Scenery portal under Settings → Access Tokens."
        );
    }

    let state = AppState::bootstrap().context("failed to bootstrap application state")?;

    let token_owned = token.to_string();
    let reg_url = registry_url.to_string();
    let user = tokio::task::spawn_blocking(move || AuthClient::new(&reg_url).me(&token_owned))
        .await
        .context("validation task panicked")?
        .context("token validation failed — check that the token is valid and not revoked")?;

    save_tokens(&state, registry_url, token, token)
        .context("failed to save token to local state")?;
    note_pairing(&state, registry_url, None);
    if let Err(e) = scenery_core::auth::remember_identity(&state, registry_url, &user) {
        eprintln!("warning: could not cache your identity: {e:#}");
    }

    println!("Authenticated as {} ({}).", user.display_name, user.email);
    println!("Token saved for {}.", registry_url);
    finish_auth(&state).await;
    Ok(())
}

// ── auth pair ────────────────────────────────────────────────────────────────

async fn cmd_auth_pair(code: Option<&str>, registry_url: &str) -> Result<()> {
    use scenery_core::{auth::save_tokens, state::AppState};

    // Resolution order: explicit argument > SCN_PAIR_CODE > interactive
    // prompt (if a terminal is available) > clear non-zero-exit error.
    // See `pair::resolve_pair_code` for the testable decision logic.
    let code = pair::resolve_pair_code_live(code).map_err(|e| anyhow::anyhow!(e))?;
    let code = code.as_str();

    let state = AppState::bootstrap().context("failed to bootstrap application state")?;

    // Device-revocation-v2: `auth pair` is THE deliberate pairing action —
    // revocation-model-decisions (2026-10-06) requires it to always mint a
    // brand-new device identity, never reuse whatever happens to be cached
    // in sync_state. This is what makes "re-pairing as a new device" true
    // even when the previous identity was revoked (the stale device_uuid
    // would otherwise be the one on disk right up until this call), and it
    // costs nothing on a genuinely first-ever pairing, where there was
    // nothing cached to reuse anyway. SQLite calls go directly on this
    // thread — AppState wraps a non-Send Connection, so no spawn_blocking.
    let was_revoked = state
        .get_sync_state("device_revoked_at")
        .context("failed to read sync_state")?
        .is_some();
    let device_uuid = uuid::Uuid::new_v4().to_string();

    let hostname = std::env::var("HOSTNAME").unwrap_or_else(|_| {
        #[cfg(unix)]
        {
            let mut buf = vec![0u8; 256];
            if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
                if let Some(end) = buf.iter().position(|&b| b == 0) {
                    return String::from_utf8_lossy(&buf[..end]).to_string();
                }
            }
        }
        "unknown".to_string()
    });

    #[cfg(target_os = "macos")]
    let platform = "macos";
    #[cfg(target_os = "linux")]
    let platform = "linux";
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let platform = "windows";

    #[cfg(target_arch = "aarch64")]
    let arch = "aarch64";
    #[cfg(not(target_arch = "aarch64"))]
    let arch = "x86_64";

    let body = serde_json::json!({
        "code": code,
        "device_uuid": device_uuid,
        "hostname": hostname,
        "platform": platform,
        "arch": arch,
        "agent_version": env!("CARGO_PKG_VERSION"),
    });

    // HTTP call — use the async reqwest client already in scope via the
    // existing registry client infrastructure.
    let resp = scenery_core::http::async_client()
        .context("failed to build HTTP client")?
        .post(format!("{registry_url}/api/devices/confirm-pair"))
        .json(&body)
        .send_tracked()
        .await
        .context("failed to reach registry")?;

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();

    if status == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Pairing code not found. Make sure you copied it correctly from the portal.");
    }
    if status == reqwest::StatusCode::GONE {
        anyhow::bail!(
            "Pairing code has expired or was already used. \
             Return to the portal to generate a new one."
        );
    }
    if !status.is_success() {
        anyhow::bail!("Pairing failed ({status}): {body_text}");
    }

    #[derive(serde::Deserialize)]
    struct PairResponse {
        device_id: String,
        access_token: String,
        refresh_token: String,
        /// Contract item 3: the device's org.
        #[serde(default)]
        org_id: Option<String>,
    }
    let pair: PairResponse =
        serde_json::from_str(&body_text).context("unexpected response format from registry")?;

    save_tokens(
        &state,
        registry_url,
        &pair.access_token,
        &pair.refresh_token,
    )
    .context("failed to save auth token")?;
    note_pairing(&state, registry_url, pair.org_id.as_deref());
    // Who paired, for `scenery status` (best effort; a failure leaves the
    // cache cleared, never an earlier sign-in's identity).
    cache_identity_after_sign_in(&state, registry_url, &pair.access_token).await;

    // Persist device_uuid and device_id so the daemon uses this registration.
    state
        .set_sync_state("device_uuid", &device_uuid)
        .context("failed to save device_uuid")?;
    state
        .set_sync_state("device_id", &pair.device_id)
        .context("failed to save device_id")?;
    // This pairing succeeded with a brand-new identity — any previous
    // "this device was revoked" marker no longer applies to it.
    state
        .clear_device_revoked()
        .context("failed to clear device-revoked marker")?;

    println!("Paired successfully.");
    if was_revoked {
        println!("(Previous device on this machine was revoked — this is a new device.)");
    }
    println!("Device ID : {}", pair.device_id);
    println!("Registry  : {registry_url}");
    println!();
    finish_auth(&state).await;

    Ok(())
}

// ── mcp serve ─────────────────────────────────────────────────────────────────

async fn cmd_mcp_serve(server: Option<String>) -> Result<()> {
    // Delegate entirely to the shim library, which owns the per-frame read-loop
    // and the mid-session daemon-kill fallback logic (AC4).
    //
    // When --server <slug> is supplied the shim acts as a single-backend
    // adapter: it strips the `<slug>__` prefix from outbound tool names and
    // re-adds it for `tools/call`. This is used by the per-server entries
    // that F2 writes into ~/.claude.json.
    scenery_shim::run_shim(server).await
}

// ── plugin install ─────────────────────────────────────────────────────────────

async fn cmd_plugin_install(
    slug: &str,
    version: Option<&str>,
    registry_url: &str,
    all_devices: bool,
) -> Result<()> {
    use scenery_core::{auth::load_tokens, state::AppState};

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let tokens = load_tokens(&state, registry_url)
        .ok()
        .flatten()
        .ok_or_else(|| {
            anyhow::anyhow!("Not logged in to {registry_url}. Run `scenery auth login` first.")
        })?;

    // Device-scoped by default, matching `skill install`; --all-devices omits
    // device_id so the backend fans out to every registered device instead.
    // Read synchronously — `state` wraps a non-Send rusqlite Connection and
    // must not be touched after the `.await` below.
    let device_id = if all_devices {
        None
    } else {
        state.get_sync_state("device_id").ok().flatten()
    };

    let mut body = serde_json::json!({ "plugin_slug": slug });
    if let Some(v) = version {
        body["version"] = serde_json::Value::String(v.to_string());
    }
    if let Some(id) = device_id {
        body["device_id"] = serde_json::Value::String(id);
    }

    let resp = scenery_core::http::async_client()
        .context("failed to build HTTP client")?
        .post(format!(
            "{}/api/plugin-installations",
            registry_url.trim_end_matches('/')
        ))
        .bearer_auth(&tokens.access_token)
        .json(&body)
        .send_tracked()
        .await
        .context("failed to reach registry")?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();

    if status == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::bail!("Authentication failed — run `scenery auth login` and try again.");
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Plugin '{slug}' not found in the catalog.");
    }
    if status == reqwest::StatusCode::CONFLICT {
        println!("Plugin '{slug}' is already installed.");
        return Ok(());
    }
    if !status.is_success() {
        anyhow::bail!("Install failed ({status}): {text}");
    }

    println!("Installing plugin '{slug}'…");
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
        if let Some(ver) = v.get("version").and_then(|s| s.as_str()) {
            println!("  version: {ver}");
        }
        for w in v
            .get("warnings")
            .and_then(|w| w.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(s) = w.as_str() {
                println!("  warning: {s}");
            }
        }
    }
    println!(
        "Requested. The daemon will register it as a Claude Code plugin shortly — \
         run `claude plugin list` (restart Claude Code to pick it up)."
    );
    Ok(())
}

// ── mcp setup ────────────────────────────────────────────────────────────────

/// Outcome of attempting to configure one AI client during `mcp setup --auto`.
#[derive(Debug, PartialEq)]
enum ClientOutcome {
    AlreadyConfigured,
    Wrote,
    /// Carries the formatted error message (`format!("{e:#}")`) rather than
    /// the `anyhow::Error` itself so this stays `PartialEq`/cheaply testable.
    Failed(String),
}

/// Attempt to write the Scenery MCP entry into every client in `clients`,
/// in order, via the injected `write` closure (`write_mcp_entry` in
/// production; a stub in tests, so this control flow is unit-testable
/// without touching the filesystem).
///
/// Critically, one client's failure is recorded as `ClientOutcome::Failed`
/// and does **not** abort the loop — every other client still gets its
/// chance to be configured. (Review finding: the previous `?`-propagating
/// version aborted the whole `mcp setup` run on the first failing client,
/// e.g. a Codex `config.toml` with a `mcp_servers` value that isn't a table,
/// leaving every client after it in iteration order unconfigured too.)
///
/// Returns one outcome per input client, same order, for the caller to print
/// and to decide the process exit code from.
fn write_all_client_entries(
    clients: &[scenery_mcp::setup::ClientConfig],
    mut write: impl FnMut(&scenery_mcp::setup::ClientConfig) -> Result<()>,
) -> Vec<ClientOutcome> {
    clients
        .iter()
        .map(|config| {
            if config.already_configured {
                ClientOutcome::AlreadyConfigured
            } else {
                match write(config) {
                    Ok(()) => ClientOutcome::Wrote,
                    Err(e) => ClientOutcome::Failed(format!("{e:#}")),
                }
            }
        })
        .collect()
}

/// Read back the local MCP HTTP resource server's bound port (Zero-CLI
/// Phase 2), persisted by the daemon in `sync_state["mcp_http_port"]` the
/// first time it binds. `None` means "don't write an HTTP+OAuth entry for
/// Claude Code" — covers the feature being disabled, the daemon never
/// having bound it, or any error reading state. By the time this is called,
/// `cmd_mcp_setup` has already ensured the daemon is installed and running
/// (see the `install::ensure_installed`/`wait_for_daemon_socket` calls
/// around each call site below), so a freshly-started daemon has had a
/// chance to bind and persist its port before this reads it — but this
/// still degrades to `None` (stdio entry) rather than erroring if that
/// race is ever lost, since `write_claude_code_entry` treats `None` as "use
/// stdio" rather than a failure.
fn resolve_mcp_http_port() -> Option<u16> {
    let state = scenery_core::state::AppState::bootstrap().ok()?;
    if !state.mcp_http_enabled() {
        return None;
    }
    // M9: defense in depth. The daemon only ever persists
    // `mcp_http_port` after its own issuer-scheme gate passes (see
    // `scenery_daemon::mcp_http::start_listener`), so this is normally
    // redundant — but it also catches the case where a port was persisted
    // from a prior run against an `https://` registry and the user has
    // since pointed this profile at a plain `http://` one: `mcp setup`
    // must not write an HTTP entry for a daemon config that would now
    // refuse to start the RS.
    if let Ok(Some(registry_url)) = state.get_sync_state("registry_url") {
        if !scenery_core::state::mcp_http_issuer_allowed(&registry_url) {
            return None;
        }
    }
    state
        .get_sync_state(scenery_core::state::MCP_HTTP_PORT_SYNC_STATE_KEY)
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
}

/// Read (generating if needed) the H3 per-user local key (same `state.db`
/// row the daemon's `mcp_http` module reads/writes — see
/// `AppState::local_mcp_key`). `None` on any error bootstrapping state;
/// callers treat that the same as `resolve_mcp_http_port` returning `None`
/// — fall back to the stdio entry rather than writing an HTTP entry with no
/// key to protect it.
fn resolve_local_mcp_key() -> Option<String> {
    let state = scenery_core::state::AppState::bootstrap().ok()?;
    state.local_mcp_key().ok()
}

/// Combine [`resolve_mcp_http_port`] and [`resolve_local_mcp_key`] into the
/// single `Option<(u16, String)>` [`write_claude_code_entry`][wcce] expects
/// — `None` unless both resolved, since an HTTP entry is only ever safe to
/// write when there's a key to protect it with.
///
/// [wcce]: scenery_mcp::setup::write_claude_code_entry
async fn resolve_mcp_http() -> Option<(u16, String)> {
    let port_and_key = resolve_mcp_http_port().zip(resolve_local_mcp_key())?;
    // Version gate: the runner auto-updates ahead of backend deploys, so only
    // write the HTTP+OAuth entry when this device's registry really serves the
    // /oauth authorization server. Otherwise Authenticate could never succeed.
    let registry_url = scenery_core::state::AppState::bootstrap()
        .ok()?
        .get_sync_state("registry_url")
        .ok()
        .flatten()?;
    if !registry_serves_mcp_oauth(&registry_url).await {
        return None;
    }
    Some(port_and_key)
}

/// `true` only if `<registry>/.well-known/oauth-authorization-server` answers
/// 200 with metadata whose `issuer` is this registry. Any error, timeout or
/// mismatch is `false`, so `mcp setup` falls back to the stdio entry.
async fn registry_serves_mcp_oauth(registry_url: &str) -> bool {
    let issuer = registry_url.trim_end_matches('/');
    let url = format!("{issuer}/.well-known/oauth-authorization-server");
    let Ok(client) = scenery_core::http::async_client_builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    let Ok(resp) = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send_tracked()
        .await
    else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    match resp.text().await {
        Ok(body) => oauth_metadata_matches_issuer(&body, issuer),
        Err(_) => false,
    }
}

/// Whether an RFC 8414 metadata document names `registry_url` as its issuer.
fn oauth_metadata_matches_issuer(body: &str, registry_url: &str) -> bool {
    let expected = registry_url.trim_end_matches('/');
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("issuer").and_then(|i| i.as_str()).map(str::to_owned))
        .is_some_and(|issuer| issuer == expected)
}

/// Render a human-readable one-or-two-line message for the outcome of
/// writing Claude Code's MCP entry (M8: busy callback ports and permission
/// tightening get an explicit note rather than being silently invisible).
/// Shared by both `cmd_mcp_setup` call sites (`--client auto` and the
/// legacy `--client claude-code` path) so the wording can't drift between
/// them.
fn describe_claude_code_entry(
    kind: &scenery_mcp::setup::ClaudeCodeEntryKind,
    config_path: &std::path::Path,
) -> String {
    use scenery_mcp::setup::{
        ClaudeCodeEntryKind, StdioReason, CLAUDE_CODE_CALLBACK_PORT_RANGE,
        MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION,
    };

    match kind {
        ClaudeCodeEntryKind::Http {
            callback_port,
            busy_ports_skipped,
            permissions_tightened,
        } => {
            let mut msg = format!(
                "wrote scenery MCP entry (HTTP + native OAuth, callback port \
                 {callback_port}) to {}. Open `/mcp` in Claude Code and choose Authenticate.",
                config_path.display()
            );
            if !busy_ports_skipped.is_empty() {
                let busy = busy_ports_skipped
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                msg.push_str(&format!(
                    "\n  note: callback port(s) {busy} were busy; used {callback_port} instead."
                ));
            }
            if *permissions_tightened {
                msg.push_str(&format!(
                    "\n  note: tightened {} to owner-only permissions — it holds the local \
                     key and was readable by other users on this machine.",
                    config_path.display()
                ));
            }
            msg
        }
        ClaudeCodeEntryKind::Stdio { reason } => match reason {
            StdioReason::HttpUnavailable => {
                format!("wrote scenery MCP entry to {}.", config_path.display())
            }
            StdioReason::ClientTooOld => format!(
                "wrote scenery MCP entry (stdio) to {} — update Claude Code to {}.{}.{} \
                 or newer for native HTTP + OAuth (no CLI login step).",
                config_path.display(),
                MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION.0,
                MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION.1,
                MIN_CLAUDE_CODE_HTTP_OAUTH_VERSION.2,
            ),
            StdioReason::NoFreeCallbackPort { busy_ports } => format!(
                "wrote scenery MCP entry (stdio) to {} — every Claude Code callback port \
                 ({}-{}) is busy ({}), so HTTP + native OAuth is unavailable until one frees \
                 up. Re-run `scenery mcp setup` after freeing one.",
                config_path.display(),
                CLAUDE_CODE_CALLBACK_PORT_RANGE.start(),
                CLAUDE_CODE_CALLBACK_PORT_RANGE.end(),
                busy_ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        },
    }
}

async fn cmd_mcp_setup(client: Option<&str>, dry_run: bool, rotate_local_key: bool) -> Result<()> {
    use scenery_mcp::setup::{
        build_mcp_entry, claude_code_supports_http_oauth, detect_ai_clients, detect_claude_code,
        pick_free_callback_port, uninstall_claude_skills, write_claude_code_entry, write_mcp_entry,
        ClaudeCodeEntryKind, MCP_SERVER_NAME,
    };

    // H3: rotate, then fall through to the normal flow below with the new
    // key already in place — rotating is only meaningful for Claude Code's
    // HTTP entry, and `is_scenery_configured` otherwise treats an
    // existing HTTP entry as "already configured" and skips rewriting it,
    // so this has to force a rewrite rather than relying on that path.
    if rotate_local_key {
        let state =
            scenery_core::state::AppState::bootstrap().context("failed to bootstrap state")?;
        let new_key = state
            .rotate_local_mcp_key()
            .context("failed to rotate the local MCP key")?;
        println!("Rotated the local MCP key.");

        if dry_run {
            println!(
                "(dry run: Claude Code's config was not rewritten; re-run without --dry-run.)"
            );
            return Ok(());
        }

        let config = detect_claude_code().ok_or_else(|| {
            anyhow::anyhow!(
                "Claude Code not detected (neither ~/.claude nor ~/.claude.json found) — \
                 the key was rotated, but there's no config to rewrite with it."
            )
        })?;
        let mcp_http = resolve_mcp_http_port().map(|port| (port, new_key));
        let kind = write_claude_code_entry(
            &config,
            mcp_http,
            claude_code_supports_http_oauth,
            pick_free_callback_port,
        )
        .context("failed to rewrite Claude Code's config with the rotated key")?;
        match kind {
            ClaudeCodeEntryKind::Http { callback_port, .. } => println!(
                "Rewrote scenery's MCP entry for Claude Code with the new key (HTTP + \
                 native OAuth, callback port {callback_port}) at {}. Re-authenticate via \
                 `/mcp` in Claude Code — the old key no longer works.",
                config.config_path.display()
            ),
            ClaudeCodeEntryKind::Stdio { .. } => println!(
                "Claude Code is on the stdio entry (no HTTP+OAuth) at {} — nothing there \
                 needed the rotated key.",
                config.config_path.display()
            ),
        }
        return Ok(());
    }

    // Resolve target client.  When no --client flag is given, configure all
    // detected clients; when a specific client name is given, restrict to that
    // one (kept for backwards compat / scripted use).
    let target = client.unwrap_or("auto");

    if target == "auto" {
        let entry = build_mcp_entry();
        let block = serde_json::json!({
            "mcpServers": {
                MCP_SERVER_NAME: entry
            }
        });

        if dry_run {
            println!("-- dry run: config entry that would be written --");
            println!("{}", serde_json::to_string_pretty(&block)?);
            let clients = detect_ai_clients();
            if clients.is_empty() {
                println!("\nNo supported AI clients detected.");
            } else {
                println!("\nDetected clients:");
                for c in &clients {
                    println!("  {} → {}", c.name, c.config_path.display());
                }
            }
            return Ok(());
        }

        // M2: provision the daemon before writing AI client config.
        {
            let install_status = tokio::task::spawn_blocking(install::status)
                .await
                .context("install status task panicked")?
                .context("failed to check daemon install status")?;

            let was_not_running = !matches!(
                install_status,
                install::InstallStatus::InstalledAndRunning { .. }
            );

            // Always run: ensure_installed also reconciles a competing service
            // manager (brew services). After a brew upgrade our own duplicate can
            // be the unit running the daemon, so "running" alone isn't enough to
            // skip it. It's a no-op for a healthy, correctly managed daemon.
            tokio::task::spawn_blocking(install::ensure_installed)
                .await
                .context("ensure_installed task panicked")?
                .context("failed to provision daemon")?;

            if was_not_running {
                wait_for_daemon_socket(5_000).await;
            }
        }

        let clients = detect_ai_clients();
        if clients.is_empty() {
            anyhow::bail!(
                "No supported AI clients detected. \
                 Install Claude Code, Cursor, Windsurf, VS Code, Gemini CLI, Codex CLI, Antigravity, or \
                 Claude Desktop first, or use --dry-run to preview the entry."
            );
        }

        // Resolved once, outside the per-client write loop: the daemon's
        // local MCP HTTP port/local key don't vary by client, and only
        // Claude Code ever consults them.
        let mcp_http = resolve_mcp_http().await;
        let claude_code_kind = std::cell::Cell::new(None::<ClaudeCodeEntryKind>);

        let outcomes = write_all_client_entries(&clients, |config| {
            if config.name == "Claude Code" {
                let kind = write_claude_code_entry(
                    config,
                    mcp_http.clone(),
                    claude_code_supports_http_oauth,
                    pick_free_callback_port,
                )
                .with_context(|| {
                    format!(
                        "failed to write {} config at {}",
                        config.name,
                        config.config_path.display()
                    )
                })?;
                claude_code_kind.replace(Some(kind));
                Ok(())
            } else {
                write_mcp_entry(config).with_context(|| {
                    format!(
                        "failed to write {} config at {}",
                        config.name,
                        config.config_path.display()
                    )
                })
            }
        });

        let mut wrote_claude_code = false;
        let mut had_error = false;
        for (config, outcome) in clients.iter().zip(outcomes.iter()) {
            match outcome {
                ClientOutcome::AlreadyConfigured => {
                    println!("{}: scenery already configured — skipped.", config.name);
                }
                ClientOutcome::Wrote => {
                    if config.name == "Claude Code" {
                        match claude_code_kind.replace(None) {
                            Some(kind) => println!(
                                "{}: {}",
                                config.name,
                                describe_claude_code_entry(&kind, &config.config_path)
                            ),
                            None => println!(
                                "{}: wrote scenery MCP entry to {}.",
                                config.name,
                                config.config_path.display()
                            ),
                        }
                    } else {
                        println!(
                            "{}: wrote scenery MCP entry to {}.",
                            config.name,
                            config.config_path.display()
                        );
                    }
                    if config.name == "Claude Code" {
                        wrote_claude_code = true;
                    }
                }
                ClientOutcome::Failed(msg) => {
                    // Reported, not propagated — the rest of `clients` still
                    // gets configured below; see `write_all_client_entries`.
                    eprintln!("warning: {msg}");
                    had_error = true;
                }
            }
        }

        // Remove Scenery's own command-skills whenever Claude Code is present.
        // These wrapped MCP tools as slash commands and cluttered the skills
        // list; management now lives in the portal. User-installed skills are
        // untouched.
        let has_claude_code = clients.iter().any(|c| c.name == "Claude Code");
        if has_claude_code || wrote_claude_code {
            match uninstall_claude_skills() {
                Ok(removed) if !removed.is_empty() => {
                    println!(
                        "Removed {} Scenery command-skill(s) from ~/.claude/skills/ \
                         (manage skills in the portal or via the scenery MCP tools).",
                        removed.len()
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("warning: failed to remove command-skills: {e:#}");
                }
            }
        }

        if had_error {
            anyhow::bail!("one or more AI clients could not be configured — see warnings above");
        }

        return Ok(());
    }

    // ── Legacy single-client path (--client <name>) ───────────────────────────

    match target {
        "claude-code" => {
            let entry = build_mcp_entry();
            let block = serde_json::json!({
                "mcpServers": {
                    MCP_SERVER_NAME: entry
                }
            });

            if dry_run {
                println!("-- dry run: config entry that would be written --");
                println!("{}", serde_json::to_string_pretty(&block)?);
                println!(
                    "\nTarget: {}",
                    detect_claude_code()
                        .map(|c| c.config_path.display().to_string())
                        .unwrap_or_else(|| {
                            "~/.claude.json (Claude Code not detected)".to_string()
                        })
                );
                return Ok(());
            }

            // M2: provision the daemon before writing AI client config.
            {
                let install_status = tokio::task::spawn_blocking(install::status)
                    .await
                    .context("install status task panicked")?
                    .context("failed to check daemon install status")?;

                let was_not_running = !matches!(
                    install_status,
                    install::InstallStatus::InstalledAndRunning { .. }
                );

                // Always run: ensure_installed also reconciles a competing service
                // manager (brew services). After a brew upgrade our own duplicate can
                // be the unit running the daemon, so "running" alone isn't enough to
                // skip it. It's a no-op for a healthy, correctly managed daemon.
                tokio::task::spawn_blocking(install::ensure_installed)
                    .await
                    .context("ensure_installed task panicked")?
                    .context("failed to provision daemon")?;

                if was_not_running {
                    wait_for_daemon_socket(5_000).await;
                }
            }

            let config = detect_claude_code().ok_or_else(|| {
                anyhow::anyhow!(
                    "Claude Code not detected (neither ~/.claude nor ~/.claude.json found). \
                     Install Claude Code first, or use --dry-run to preview the entry."
                )
            })?;

            if config.already_configured {
                println!(
                    "scenery is already configured in {} — no changes made.",
                    config.config_path.display()
                );
            } else {
                let mcp_http = resolve_mcp_http().await;
                let kind = write_claude_code_entry(
                    &config,
                    mcp_http,
                    claude_code_supports_http_oauth,
                    pick_free_callback_port,
                )
                .with_context(|| format!("failed to write to {}", config.config_path.display()))?;
                println!("{}", describe_claude_code_entry(&kind, &config.config_path));
            }

            match uninstall_claude_skills() {
                Ok(removed) if !removed.is_empty() => {
                    println!(
                        "Removed {} Scenery command-skill(s) from ~/.claude/skills/.",
                        removed.len()
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("warning: failed to remove command-skills: {e:#}");
                }
            }
        }
        other => {
            eprintln!(
                "scenery mcp setup: client '{other}' is not yet supported. \
                 Omit --client to auto-detect all supported clients."
            );
            std::process::exit(2);
        }
    }

    Ok(())
}

/// Poll the daemon socket up to `timeout_ms` milliseconds, checking every
/// 250 ms. Prints a warning if the socket does not appear in time and returns
/// without error — the AI client config write proceeds regardless.
#[cfg(unix)]
async fn wait_for_daemon_socket(timeout_ms: u64) {
    use tokio::time::{sleep, Duration, Instant};

    let socket_path = install::daemon_socket_path();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);

    while Instant::now() < deadline {
        if install::socket_is_reachable(&socket_path, 200) {
            println!("Daemon is running and reachable on socket.");
            return;
        }
        sleep(Duration::from_millis(250)).await;
    }

    eprintln!(
        "warning: daemon socket not reachable within {timeout_ms} ms. \
         The config entry has been written; the daemon will be available after \
         your next login or once `scenery daemon install` completes."
    );
}

#[cfg(not(unix))]
async fn wait_for_daemon_socket(_timeout_ms: u64) {
    // No-op on platforms without Unix sockets.
}

// ── plugin export / import ────────────────────────────────────────────────────

async fn cmd_plugin_export(
    path: camino::Utf8PathBuf,
    format: String,
    output_dir: Option<camino::Utf8PathBuf>,
) -> Result<()> {
    use scenery_core::plugin_export;

    let out = output_dir
        .as_deref()
        .unwrap_or_else(|| camino::Utf8Path::new("."));

    let result = match format.as_str() {
        "claude-code" => plugin_export::export_claude_code(&path, out)
            .with_context(|| format!("failed to export plugin at {path} as claude-code"))?,
        "mcpb" => plugin_export::export_mcpb(&path, out)
            .with_context(|| format!("failed to export plugin at {path} as mcpb"))?,
        other => {
            anyhow::bail!(
                "unsupported format '{}'. Use 'claude-code' or 'mcpb'",
                other
            );
        }
    };

    println!("Exported to {result}");
    Ok(())
}

async fn cmd_plugin_import(
    path: camino::Utf8PathBuf,
    output_dir: Option<camino::Utf8PathBuf>,
) -> Result<()> {
    use scenery_core::plugin_import;

    let out = output_dir
        .as_deref()
        .unwrap_or_else(|| camino::Utf8Path::new("."));

    let format = plugin_import::detect_plugin_format(&path).ok_or_else(|| {
        anyhow::anyhow!(
            "Could not detect plugin format at '{}'. \
             Expected a Claude Code plugin directory (with .claude-plugin/) or a .mcpb file.",
            path
        )
    })?;

    let result = match format {
        plugin_import::ExternalPluginFormat::ClaudeCode => {
            plugin_import::import_claude_code_plugin(&path, out)
                .with_context(|| format!("failed to import Claude Code plugin at {path}"))?
        }
        plugin_import::ExternalPluginFormat::Mcpb => plugin_import::import_mcpb(&path, out)
            .with_context(|| format!("failed to import .mcpb at {path}"))?,
    };

    println!("Imported to {result}");
    println!("Next: scenery skill validate {result}");
    Ok(())
}

// ── mcp remove ───────────────────────────────────────────────────────────────

async fn cmd_mcp_remove() -> Result<()> {
    use scenery_mcp::setup::{detect_ai_clients, remove_mcp_entry, uninstall_claude_skills};

    let clients = detect_ai_clients();
    if clients.is_empty() {
        println!("No supported AI clients detected — nothing to remove.");
    } else {
        for config in &clients {
            match remove_mcp_entry(config) {
                Ok(true) => println!(
                    "{}: removed scenery MCP entry from {}.",
                    config.name,
                    config.config_path.display()
                ),
                Ok(false) => println!("{}: scenery was not configured — skipped.", config.name),
                Err(e) => eprintln!(
                    "warning: failed to update {} config at {}: {e:#}",
                    config.name,
                    config.config_path.display()
                ),
            }
        }
    }

    match uninstall_claude_skills() {
        Ok(removed) if !removed.is_empty() => {
            println!(
                "Removed {} Scenery slash command(s) from ~/.claude/skills/.",
                removed.len()
            );
        }
        Ok(_) => {
            println!("No Scenery slash commands found in ~/.claude/skills/.");
        }
        Err(e) => {
            eprintln!("warning: failed to remove slash commands: {e:#}");
        }
    }

    println!("Done. Restart your AI client to apply the change.");
    Ok(())
}

// ── mcp sync ──────────────────────────────────────────────────────────────────

/// Trigger one registry sync tick in-process (Route A).
///
/// Equivalent to one period of the daemon's background sync loop, but runs
/// directly in the CLI process against the same state directory and registry.
/// This does NOT communicate with a running daemon — it operates on the shared
/// SQLite state independently.
async fn cmd_mcp_sync() -> Result<()> {
    use scenery_core::{audit::SqliteAuditBuffer, registry::RegistryClient, state::AppState};
    use scenery_daemon::run_sync_tick;
    use scenery_mcp::tools::UpdateCheckCache;
    use std::sync::Arc;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    // Card 2 fix: seed the real block_third_party_inference handle from
    // persisted sync_state before the tick, and hand that SAME handle to
    // `run_sync_tick` — it used to build its own fresh, disconnected
    // `Arc::new(AtomicBool::new(false))` internally, so a flip made by the
    // org-policy snapshot reconcile (Card 3) during this tick would have
    // been invisible to anything else in this process.
    state.seed_block_third_party_from_sync_state();
    let registry_url = scenery_core::registry_url::validate_origin(
        &std::env::var("SCENERY_REGISTRY_URL").unwrap_or_else(|_| DEFAULT_REGISTRY_URL.to_string()),
    )
    .context("refusing SCENERY_REGISTRY_URL")?;

    let registry = Arc::new(RegistryClient::new(&registry_url));
    let audit = Arc::new(SqliteAuditBuffer::new(Arc::clone(&registry), &state));
    let db_path = state.db_path.clone();
    let root_dir = state.root_dir.clone();
    let update_cache: UpdateCheckCache =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let block_third_party = state.block_third_party_handle();

    // No reconciler is running in this standalone invocation (there's no
    // daemon, so no SSE sync subsystem/event channel to feed) — the periodic
    // snapshot-reconcile step is a daemon-only safety net and is skipped here.
    tokio::task::spawn_blocking(move || {
        run_sync_tick(
            &registry,
            &audit,
            &db_path,
            &root_dir,
            &update_cache,
            None,
            &block_third_party,
        )
    })
    .await
    .context("sync task panicked")?
    .context("registry sync failed")?;

    println!("Registry sync complete.");
    Ok(())
}

// ── mcp backends ──────────────────────────────────────────────────────────────

/// List registered backends from the stub registry.
///
/// Builds the same stub registry the daemon uses and prints each backend's
/// ID, name, tool count, and health status. Real HTTP backends arrive in M1.3;
/// until then this shows the M0 stub entries.
async fn cmd_mcp_backends() -> Result<()> {
    use scenery_daemon::build_stub_registry;

    let registry = build_stub_registry();
    let backends = registry.list_backends();

    if backends.is_empty() {
        println!("No backends registered.");
        return Ok(());
    }

    println!("{:<20} {:<20} {:<8} STATUS", "SERVER ID", "NAME", "TOOLS");
    println!("{}", "-".repeat(60));
    for b in &backends {
        let status = if b.unhealthy { "unhealthy" } else { "healthy" };
        println!(
            "{:<20} {:<20} {:<8} {status}",
            b.server_id, b.name, b.tool_count
        );
    }

    Ok(())
}

// ── daemon subcommands ────────────────────────────────────────────────────────

async fn cmd_daemon_run(
    registry_url: Option<String>,
    ollama_url: Option<String>,
    ollama_model: Option<String>,
) -> Result<()> {
    use scenery_daemon::{run_daemon, DaemonOpts};

    // pkg installs: the system agent owns the daemon, so stand down any
    // per-user agents (ours and brew's) that would fight it for the lock.
    #[cfg(target_os = "macos")]
    if scenery_core::pkg_mode::is_pkg_managed() {
        match tokio::task::spawn_blocking(install::macos::stand_down_user_agents).await {
            Ok(Ok(labels)) => tracing::info!(
                booted_out = ?labels,
                "stand-down: pkg-managed daemon checked per-user launchd agents \
                 (sh.brew.scenery, homebrew.mxcl.scenery; our own per-user plist is deleted)"
            ),
            Ok(Err(e)) => tracing::warn!("failed to stand down per-user agents: {e:#}"),
            Err(e) => tracing::warn!("stand-down task panicked: {e}"),
        }
    }

    let opts = DaemonOpts {
        registry_url,
        socket_path_override: None,
        ollama_url,
        ollama_model,
    };

    run_daemon(opts).await
}

async fn cmd_daemon_install() -> Result<()> {
    tokio::task::spawn_blocking(install::install)
        .await
        .context("install task panicked")?
        .context("daemon install failed")
}

async fn cmd_daemon_uninstall() -> Result<()> {
    tokio::task::spawn_blocking(install::uninstall)
        .await
        .context("uninstall task panicked")?
        .context("daemon uninstall failed")
        .map(|_| ())
}

/// `scenery daemon uninstall --json` (see `daemon_uninstall`).
async fn cmd_daemon_uninstall_json() -> Result<i32> {
    tokio::task::spawn_blocking(|| -> Result<i32> {
        // Never fails before the JSON is printed: the root check comes first
        // and an unresolvable folder is answered in the JSON itself.
        let euid = inventory::real_euid();
        let home = dirs::home_dir();
        let root = scenery_core::state::AppState::resolve_root_dir()
            .ok()
            .map(camino::Utf8PathBuf::into_std_path_buf);
        let remove = || install::uninstall_to(&mut std::io::sink());
        let env = daemon_uninstall::RemoveAgentEnv {
            euid,
            home,
            root,
            system_plist: std::path::PathBuf::from(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from),
            remove: &remove,
        };
        daemon_uninstall::run_json(&env, &mut std::io::stdout())
    })
    .await
    .context("uninstall task panicked")?
}

async fn cmd_daemon_restart() -> Result<()> {
    tokio::task::spawn_blocking(install::restart)
        .await
        .context("restart task panicked")?
        .context("daemon restart failed")
}

// ── sync status ───────────────────────────────────────────────────────────────

async fn cmd_sync_status() -> Result<()> {
    use rusqlite::Connection;
    use scenery_core::state::AppState;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;

    // Print sync_state key/value table.
    println!("=== Sync State ===");
    let sync_rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT key, value FROM sync_state ORDER BY key")
            .context("failed to prepare sync_state query")?;
        let mapped = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .context("failed to query sync_state")?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect sync_state rows")?
    };

    if sync_rows.is_empty() {
        println!("  (no sync state — daemon may not be registered yet)");
    } else {
        for (k, v) in &sync_rows {
            println!("  {k}: {v}");
        }
    }
    println!();

    // Print installation records with reconciler state.
    println!("=== Installation Records ===");

    struct InstallRow {
        skill_id: String,
        active_version: String,
        source: String,
        installation_id: Option<String>,
        deactivated: bool,
        current_status: String,
        installed_at: String,
    }

    // The new columns (installation_id, source, deactivated) may not exist on
    // older databases; use coalesce/default-value queries to be defensive.
    let rows: Vec<InstallRow> = {
        // Try querying with new columns; fall back gracefully.
        let mut stmt = conn
            .prepare(
                "SELECT skill_id, active_version, \
                 COALESCE(source, 'local'), \
                 installation_id, \
                 COALESCE(deactivated, 0), \
                 current_status, \
                 installed_at \
                 FROM installed_skills ORDER BY skill_id",
            )
            .context("failed to prepare installations query")?;

        let mapped = stmt
            .query_map([], |row| {
                Ok(InstallRow {
                    skill_id: row.get(0)?,
                    active_version: row.get(1)?,
                    source: row.get(2)?,
                    installation_id: row.get(3)?,
                    deactivated: row.get::<_, i64>(4).map(|v| v != 0)?,
                    current_status: row.get(5)?,
                    installed_at: row.get(6)?,
                })
            })
            .context("failed to execute installations query")?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect installation rows")?
    };

    if rows.is_empty() {
        println!("  (no installations)");
        return Ok(());
    }

    println!(
        "{:<30} {:<10} {:<10} {:<12} {:<38}",
        "SKILL ID", "VERSION", "SOURCE", "STATUS", "INSTALLATION ID"
    );
    println!("{}", "-".repeat(105));
    for r in &rows {
        let status = if r.deactivated {
            "deactivated".to_string()
        } else {
            r.current_status.clone()
        };
        let iid = r.installation_id.as_deref().unwrap_or("(local)");
        println!(
            "{:<30} {:<10} {:<10} {:<12} {:<38}",
            r.skill_id, r.active_version, r.source, status, iid
        );
        if !r.installed_at.is_empty() {
            println!("  installed_at: {}", r.installed_at);
        }
    }

    Ok(())
}

// ── skill uninstall ───────────────────────────────────────────────────────────

/// Uninstall a locally installed skill.
///
/// Removes:
/// - `<root>/skills/<skill_id>/` (all version dirs + active/ symlink)
/// - `installed_skills` row
/// - `skill_versions` rows (skill_ratings and skill_execution_counts are kept)
///
/// If a managed `installation_id` is present, also PATCHes the backend to
/// `"deactivated"` so the reconciler does not reinstall on the next sync.
async fn cmd_skill_uninstall(id: &str, registry_url: Option<&str>) -> Result<()> {
    use rusqlite::{Connection, OptionalExtension};
    use scenery_core::{
        audit::{write_audit_event_direct, AuditEvent},
        installer::uninstall_skill_by_user,
        state::AppState,
    };

    let state = AppState::bootstrap().context("failed to bootstrap state")?;
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;

    // Read the row BEFORE we delete it, to capture installation_id + version.
    struct SkillRow {
        active_version: String,
        installation_id: Option<String>,
    }

    let row: Option<SkillRow> = conn
        .query_row(
            "SELECT active_version, installation_id \
             FROM installed_skills WHERE skill_id = ?1",
            [id],
            |row| {
                Ok(SkillRow {
                    active_version: row.get(0)?,
                    installation_id: row.get(1)?,
                })
            },
        )
        .optional()
        .context("failed to query installed_skills")?;

    let info = match row {
        Some(r) => r,
        None => {
            // No install row, but an earlier runner's uninstall may have left
            // our native projection (marker row + ~/.agents/skills/<id> +
            // ~/.claude/skills/<id> link) behind. Clean that up rather than
            // telling the user there is nothing to do while Claude Code still
            // sees the skill.
            let has_leftover: bool = conn
                .query_row(
                    "SELECT 1 FROM managed_path_markers WHERE kind = 'skill' AND slug = ?1 LIMIT 1",
                    [id],
                    |_| Ok(true),
                )
                .optional()
                .context("failed to query managed_path_markers")?
                .unwrap_or(false);
            if has_leftover {
                let (_, own) =
                    scenery_daemon::managed_paths::own_uninstall::uninstall_projection_detailed(
                        &state, id,
                    )
                    .with_context(|| format!("failed to remove leftover files for '{id}'"))?;
                println!("Removed leftover managed files for skill '{id}'.");
                if let Some(own) = own {
                    archive_own_skill_on_backend(&state, registry_url, &own).await;
                }
                return Ok(());
            }
            if scenery_daemon::managed_paths::tracked::is_slug_tracked(&state, id) {
                // Tracked (dev / git / foreign-installer) skills are governed in
                // place and never converted: uninstall must not delete or edit
                // the user's files, so there is nothing for it to do.
                println!(
                    "Skill '{id}' is tracked in place (a development or foreign-installer \
                     skill). Scenery never deletes it; its files were left untouched. \
                     Remove the folder yourself if you no longer want it."
                );
                return Ok(());
            }
            anyhow::bail!("skill '{id}' is not installed");
        }
    };

    // A catalog skill with edits the registry never got: keep a copy first.
    if let Some(home) = dirs::home_dir() {
        let folder = home.join(format!(
            "Scenery-uninstall-{}",
            scenery_core::timefmt::now_rfc3339()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
        ));
        for saved in scenery_daemon::managed_paths::skill_merge::save_unsynced_branch_edits(
            &state,
            &folder,
            Some(id),
        ) {
            match saved.copy_at {
                Some(at) => eprintln!(
                    "note: your edits of '{id}' were never uploaded; a copy was kept at {}.",
                    at.display()
                ),
                None => anyhow::bail!(
                    "could not copy your unsynced edits of '{id}' before removal ({}); nothing was removed",
                    saved.error.unwrap_or_default()
                ),
            }
        }
    }

    // Perform the local removal (files + DB rows).
    let own = uninstall_skill_by_user(&state, id)
        .with_context(|| format!("failed to remove skill '{id}'"))?
        .and_then(|u| u.own);
    if let Some(own) = &own {
        if own.local_edits {
            eprintln!(
                "note: '{id}' had edits that were never uploaded; a copy was kept under \
                 restore-backups/*/removed-own/."
            );
        }
        archive_own_skill_on_backend(&state, registry_url, own).await;
    }

    // Emit audit event.
    let ts = scenery_core::timefmt::now_rfc3339();
    write_audit_event_direct(
        &state.db_path,
        &AuditEvent {
            event_type: "skill_uninstalled".to_string(),
            payload: serde_json::json!({
                "skill_id":  id,
                "version":   info.active_version,
                "source":    "cli",
                "ts":        ts,
            }),
        },
    );

    // Managed-install coordination: if this device had a backend desired-state
    // installation, PATCH it to "deactivated" so the reconciler doesn't
    // reinstall the skill on the next SSE sync tick.
    match &info.installation_id {
        Some(iid) if !iid.is_empty() => {
            let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);
            match deactivate_backend_installation(iid, url, &state).await {
                Ok(()) => {
                    println!(
                        "Uninstalled skill '{id}' (version {}) and deactivated managed installation.",
                        info.active_version
                    );
                }
                Err(e) => {
                    // Non-fatal: the local removal already succeeded.
                    eprintln!(
                        "warning: local removal succeeded, but could not deactivate managed \
                         installation {iid} on the backend: {e:#}"
                    );
                    eprintln!(
                        "  The skill may be reinstalled by the reconciler on the next sync. \
                         To prevent this, remove it from the portal."
                    );
                    println!(
                        "Uninstalled skill '{id}' (version {}) locally.",
                        info.active_version
                    );
                }
            }
        }
        _ => {
            // No managed installation — purely local, no backend call needed.
            println!(
                "Uninstalled skill '{id}' (version {}).",
                info.active_version
            );
        }
    }

    Ok(())
}

/// Tell the registry to archive the user's private copy of an own skill that
/// was just uninstalled and to deactivate its installs. The call is queued in
/// the state DB first, so if it cannot be made now (offline, backend stopped)
/// the daemon retries until the backend confirms and the reconciler will not
/// bring the skill back meanwhile.
async fn archive_own_skill_on_backend(
    state: &scenery_core::state::AppState,
    registry_url: Option<&str>,
    own: &scenery_core::installer::OwnSkillUninstall,
) {
    let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL).to_string();
    let st = state.clone();
    let own = own.clone();
    let res = tokio::task::spawn_blocking(move || {
        scenery_core::own_uninstall_outbox::submit(&st, &url, &own)
    })
    .await;
    match res {
        Ok(Ok(true)) => println!(
            "Your private copy was archived in the registry; reinstall it from the portal."
        ),
        Ok(Ok(false)) => {}
        Ok(Err(e)) => eprintln!(
            "warning: removed locally; the registry could not be told yet ({e:#}). It is queued \
             and the Scenery daemon will retry until it is archived."
        ),
        Err(e) => eprintln!("warning: archive call did not complete: {e}"),
    }
}

/// PATCH `state: "deactivated"` to `PATCH /api/installations/{id}`.
///
/// Used by the CLI uninstall path so the reconciler does not immediately
/// reinstall a just-removed skill on its next SSE sync tick.
async fn deactivate_backend_installation(
    installation_id: &str,
    registry_url: &str,
    state: &scenery_core::state::AppState,
) -> Result<()> {
    let url = format!(
        "{}/api/installations/{}",
        registry_url.trim_end_matches('/'),
        installation_id
    );

    let db_path = state.db_path.clone();
    let reg_url = registry_url.to_string();
    let token = tokio::task::spawn_blocking(move || load_all_tokens_from_db(&db_path, &reg_url))
        .await
        .context("token-load task panicked")?
        .context("failed to load auth tokens")?;

    let client = scenery_core::http::async_client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("failed to build HTTP client")?;

    let body = serde_json::json!({ "state": "deactivated" });

    let req = match token {
        Some(t) => client.patch(&url).bearer_auth(t).json(&body),
        None => client.patch(&url).json(&body),
    };

    let resp = req
        .send_tracked()
        .await
        .with_context(|| format!("PATCH {url} failed"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // Installation already removed on the backend — that's fine.
        return Ok(());
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        anyhow::bail!("PATCH {url} returned {status}: {body_text}");
    }

    Ok(())
}

/// PATCH `state: "deactivated"` to `PATCH /api/plugin-installations/{id}/state`.
async fn deactivate_backend_plugin_installation(
    installation_id: &str,
    registry_url: &str,
    state: &scenery_core::state::AppState,
) -> Result<()> {
    let url = format!(
        "{}/api/plugin-installations/{}/state",
        registry_url.trim_end_matches('/'),
        installation_id
    );

    let db_path = state.db_path.clone();
    let reg_url = registry_url.to_string();
    let token = tokio::task::spawn_blocking(move || load_all_tokens_from_db(&db_path, &reg_url))
        .await
        .context("token-load task panicked")?
        .context("failed to load auth tokens")?;

    let client = scenery_core::http::async_client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("failed to build HTTP client")?;

    let body = serde_json::json!({ "state": "deactivated" });

    let req = match token {
        Some(t) => client.patch(&url).bearer_auth(t).json(&body),
        None => client.patch(&url).json(&body),
    };

    let resp = req
        .send_tracked()
        .await
        .with_context(|| format!("PATCH {url} failed"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(());
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        anyhow::bail!("PATCH {url} returned {status}: {body_text}");
    }

    Ok(())
}

/// Load the Bearer token for `registry_url` from the local auth DB.
///
/// Returns `Ok(None)` when the user is not logged in (no token row), and
/// `Ok(Some(token))` when a token is found. Errors only on DB failures.
fn load_all_tokens_from_db(
    db_path: &camino::Utf8Path,
    registry_url: &str,
) -> Result<Option<String>> {
    use scenery_core::auth::load_all_tokens;
    use scenery_core::state::AppState;

    // Reconstruct a minimal AppState from just the db_path (we only need
    // load_all_tokens which uses state.db_path).
    let root_dir = db_path
        .parent()
        .map(|p| p.to_owned())
        .ok_or_else(|| anyhow::anyhow!("db_path has no parent"))?;
    let state = AppState {
        root_dir,
        db_path: db_path.to_owned(),
        block_third_party_inference: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };

    let tokens = load_all_tokens(&state).context("failed to load auth tokens")?;
    let token = tokens
        .into_iter()
        .find(|r| r.registry_url == registry_url)
        .map(|r| r.access_token);
    Ok(token)
}

// ── plugin uninstall ──────────────────────────────────────────────────────────

/// Uninstall a locally installed plugin.
///
/// Removes:
/// - `~/.claude/plugins/marketplaces/scenery/plugins/<slug>/`
/// - `~/.claude/plugins/cache/scenery/<slug>/`
/// - Entry in `~/.claude/plugins/marketplaces/scenery/.claude-plugin/marketplace.json`
/// - Entry in `~/.claude/plugins/installed_plugins.json`
/// - `enabledPlugins["<slug>@scenery"]` in `~/.claude/settings.json`
///
/// Also PATCHes the backend plugin-installation to "deactivated" if an
/// installation_id is discoverable from the managed_path_markers table.
async fn cmd_plugin_uninstall(slug: &str, registry_url: Option<&str>) -> Result<()> {
    use rusqlite::{Connection, OptionalExtension};
    use scenery_core::{
        audit::{write_audit_event_direct, AuditEvent},
        state::AppState,
    };
    use scenery_daemon::managed_paths::uninstall_plugin_bundle;

    let state = AppState::bootstrap().context("failed to bootstrap state")?;

    // Check whether this plugin is locally installed by probing the marketplace
    // directory.  This is the canonical signal rather than a SQLite table
    // (plugins don't have an installed_skills row).
    let plugin_installed = is_plugin_installed_locally(slug)?;
    if !plugin_installed {
        anyhow::bail!(
            "plugin '{slug}' is not installed locally. \
             Run `claude plugin list` to see installed plugins."
        );
    }

    // Retrieve managed installation_id from managed_path_markers if present.
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    let installation_id: Option<String> = conn
        .query_row(
            "SELECT installation_id FROM managed_path_markers \
             WHERE kind = 'plugin' AND slug = ?1 LIMIT 1",
            [slug],
            |row| row.get(0),
        )
        .optional()
        .context("failed to query managed_path_markers")?
        .flatten();
    drop(conn);

    // Run the local removal (filesystem + Claude Code JSON files).
    tokio::task::spawn_blocking({
        let slug_owned = slug.to_string();
        move || uninstall_plugin_bundle(&slug_owned)
    })
    .await
    .context("plugin uninstall task panicked")?
    .with_context(|| format!("failed to remove plugin '{slug}' from local marketplace"))?;

    // Emit audit event.
    let ts = scenery_core::timefmt::now_rfc3339();
    write_audit_event_direct(
        &state.db_path,
        &AuditEvent {
            event_type: "plugin_uninstalled".to_string(),
            payload: serde_json::json!({
                "slug":   slug,
                "source": "cli",
                "ts":     ts,
            }),
        },
    );

    // Managed-install coordination.
    let url = registry_url.unwrap_or(DEFAULT_REGISTRY_URL);
    match &installation_id {
        Some(iid) if !iid.is_empty() => {
            match deactivate_backend_plugin_installation(iid, url, &state).await {
                Ok(()) => {
                    println!("Uninstalled plugin '{slug}' and deactivated managed installation.");
                }
                Err(e) => {
                    eprintln!(
                        "warning: local removal succeeded, but could not deactivate managed \
                         plugin installation {iid} on the backend: {e:#}"
                    );
                    eprintln!(
                        "  The plugin may be reinstalled by the reconciler on the next sync. \
                         To prevent this, remove it from the portal."
                    );
                    println!("Uninstalled plugin '{slug}' locally.");
                }
            }
        }
        _ => {
            // No managed installation record — warn the user if they are logged in.
            let has_token = state.get_sync_state("device_id").ok().flatten().is_some();
            if has_token {
                eprintln!(
                    "warning: no managed installation record found for plugin '{slug}'. \
                     If it was installed via the portal, remove it there too to prevent \
                     the reconciler from reinstalling it."
                );
            }
            println!("Uninstalled plugin '{slug}' locally.");
        }
    }

    Ok(())
}

/// Returns `true` if the plugin's marketplace source directory exists under
/// `~/.claude/plugins/marketplaces/scenery/plugins/<slug>/`.
fn is_plugin_installed_locally(slug: &str) -> Result<bool> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("could not determine home directory"))?;
    let plugin_src = home
        .join(".claude")
        .join("plugins")
        .join("marketplaces")
        .join("scenery")
        .join("plugins")
        .join(slug);
    Ok(plugin_src.exists())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "commands_tests.rs"]
mod commands_tests;

#[cfg(test)]
#[path = "skill_validate_tests.rs"]
mod skill_validate_tests;

#[cfg(all(test, unix))]
#[path = "daemon_reload_tests.rs"]
mod daemon_reload_tests;

#[cfg(test)]
#[path = "mcp_oauth_probe_tests.rs"]
mod mcp_oauth_probe_tests;

#[cfg(test)]
#[path = "wait_until_tests.rs"]
mod wait_until_tests;

#[cfg(test)]
#[path = "btpi_tests.rs"]
mod btpi_tests;

#[cfg(test)]
mod path_local_bin_tests {
    use super::path_with_local_bin;
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn prepends_when_absent() {
        let out = path_with_local_bin(Path::new("/Users/a"), OsStr::new("/usr/bin:/bin")).unwrap();
        assert_eq!(out, OsStr::new("/Users/a/.local/bin:/usr/bin:/bin"));
    }

    #[test]
    fn empty_path_yields_no_trailing_empty_entry() {
        let out = path_with_local_bin(Path::new("/Users/a"), OsStr::new("")).unwrap();
        assert_eq!(out, OsStr::new("/Users/a/.local/bin"));
    }

    #[test]
    fn none_when_already_present() {
        assert!(path_with_local_bin(
            Path::new("/Users/a"),
            OsStr::new("/usr/bin:/Users/a/.local/bin")
        )
        .is_none());
    }
}
