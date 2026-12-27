//! Ownership & origin classification — the single source of truth for deciding
//! whether a piece of on-disk Claude Code content is **Anthropic-native**
//! (strictly out of scope for Scenery), **Scenery-managed** (we own it),
//! or **custom** (user/third-party content eligible for adoption & governance).
//!
//! # Why this module exists
//!
//! Scenery must *never* enumerate, modify, reconcile, or delete Claude Code's
//! own first-party skills/plugins/tools, while it *must* auto-adopt and govern
//! everything else. Historically the "is this ours / is this native?" rule was
//! implemented ad-hoc in several places (the daemon reconciler, the shim
//! aggregator filter, the plugin scanner) with slightly different logic. This
//! module centralises those rules so there is exactly one implementation.
//!
//! # Placement
//!
//! This lives in `scenery-mcp` (not `scenery-core`) on purpose: the shim
//! links `scenery-mcp` *without* the `daemon` feature and cannot reach
//! `scenery-core`. Both the daemon and the shim can reach this module, and
//! it depends only on `std`, `serde_json`, `dirs`, `anyhow`, and `tracing` — no
//! `rusqlite`, no `scenery-core` — so it never bloats the shim binary.
//!
//! # Detection signals (verified on disk)
//!
//! A plugin is **Anthropic-native** iff ALL of:
//! 1. Its marketplace resolves — via `~/.claude/plugins/known_marketplaces.json`
//!    — to `source.repo == "anthropics/claude-plugins-official"`, AND
//! 2. Its entry in that marketplace's `.claude-plugin/marketplace.json` has a
//!    **relative** `source` (a `"./plugins/{name}"` string, not an object with a
//!    `url`), AND
//! 3. Its author is Anthropic (`author.name == "Anthropic"`).
//!
//! Everything else under `~/.claude/` (user-authored skills, user-added
//! `mcpServers`, third-party / `external_plugins`, non-official marketplaces) is
//! **custom** and eligible for adoption.
//!
//! MCP servers live as JSON keys in `~/.claude.json`; they cannot carry a
//! sidecar marker, so for them the canonical Scenery key *is* the marker: the
//! only Scenery-owned key is `scenery`; every other key is custom.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tracing::warn;

// ── Canonical constants (single source of truth) ────────────────────────────────

/// Sidecar file written next to every Scenery-managed skill/plugin directory.
pub const MANAGED_MARKER_FILENAME: &str = ".scenery-managed.json";

/// Subdirectory names under `~/.claude/plugins/` that are Anthropic plumbing and
/// must never be touched by the reconciler.
pub const EXCLUDED_PLUGIN_DIRS: &[&str] = &["marketplaces", "cache", "data"];

/// The only `~/.claude.json` `mcpServers` key that Scenery owns.
pub const SCENERY_MCP_KEY: &str = "scenery";

/// The GitHub repo slug that uniquely identifies Anthropic's official plugin
/// marketplace in `known_marketplaces.json`.
pub const ANTHROPIC_OFFICIAL_REPO: &str = "anthropics/claude-plugins-official";

/// Author name that marks a plugin as Anthropic first-party.
pub const ANTHROPIC_AUTHOR_NAME: &str = "Anthropic";

// ── Origin ──────────────────────────────────────────────────────────────────────

/// The provenance of a piece of Claude Code content, as far as Scenery cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Anthropic first-party content. Strictly out of scope — never touch.
    AnthropicNative,
    /// User / third-party content. Eligible for adoption & governance.
    Custom,
    /// Already adopted and owned by Scenery (has a marker).
    SceneryManaged,
}

// ── Path helpers ────────────────────────────────────────────────────────────────

/// Resolve `~/.claude/`.
pub fn claude_dir() -> Option<PathBuf> {
    scenery_ipc::home::home_dir().map(|h| h.join(".claude"))
}

/// Resolve `~/.claude/skills/`.
pub fn claude_skills_dir() -> Option<PathBuf> {
    claude_dir().map(|c| c.join("skills"))
}

/// Resolve `~/.claude/plugins/`.
pub fn claude_plugins_dir() -> Option<PathBuf> {
    claude_dir().map(|c| c.join("plugins"))
}

/// Resolve `~/.agents/` — the cross-agent config root shared by Cursor,
/// Codex, and Gemini CLI.
pub fn agents_dir() -> Option<PathBuf> {
    scenery_ipc::home::home_dir().map(|h| h.join(".agents"))
}

/// Resolve `~/.agents/skills/` — the canonical location for Scenery-managed
/// skills. Cursor, Codex, and Gemini CLI all scan this natively; Claude Code
/// does not, and receives a symlink under `~/.claude/skills/` instead.
pub fn agents_skills_dir() -> Option<PathBuf> {
    agents_dir().map(|a| a.join("skills"))
}

/// Resolve `~/.claude/plugins/known_marketplaces.json`.
pub fn known_marketplaces_path() -> Option<PathBuf> {
    claude_plugins_dir().map(|p| p.join("known_marketplaces.json"))
}

/// Resolve `~/.claude.json`.
pub fn claude_json_path() -> Option<PathBuf> {
    scenery_ipc::home::home_dir().map(|h| h.join(".claude.json"))
}

// ── Marker / Scenery-managed ─────────────────────────────────────────────────

/// True iff `dir` contains a `.scenery-managed.json` marker — the single
/// positive test for "Scenery owns this directory". Filesystem is the source
/// of truth; this does not consult SQLite.
pub fn is_scenery_managed(dir: &Path) -> bool {
    dir.join(MANAGED_MARKER_FILENAME).exists()
}

/// True if `dir_name` is an Anthropic plumbing directory under `~/.claude/plugins/`.
pub fn is_excluded_plugin_dir(dir_name: &str) -> bool {
    EXCLUDED_PLUGIN_DIRS.contains(&dir_name)
}

/// True iff `key` is the Scenery-owned `mcpServers` key.
pub fn is_scenery_mcp_key(key: &str) -> bool {
    key == SCENERY_MCP_KEY
}

// ── Runner-written MCP entries ──────────────────────────────────────────────────

/// What the caller knows from `state.db` when judging one MCP entry with
/// [`is_runner_written_mcp_entry`].
pub struct RunnerEntryRecords<'a> {
    /// The daemon's recorded local MCP HTTP port (`sync_state.mcp_http_port`),
    /// when `state.db` could be read and holds one.
    pub http_port: Option<u16>,
    /// True when `state.db` holds a kind `mcp` marker row for this entry in
    /// this file (`<config path>:<key>`), the row `pusher::push_mcp` writes.
    pub per_server_marked: &'a dyn Fn(&str) -> bool,
}

impl RunnerEntryRecords<'_> {
    /// No `state.db` record at all: only shapes that need no record pass.
    pub const NONE: RunnerEntryRecords<'static> = RunnerEntryRecords {
        http_port: None,
        per_server_marked: &|_| false,
    };
}

/// True only when the entry `key` = `value` is exactly a shape the runner
/// itself writes into an AI client's config. The key name alone never counts.
///
/// The shapes (every writer of a client MCP entry):
/// 1. The aggregator stdio entry (`setup::build_mcp_entry`, written by
///    `mcp setup`, the daemon's client wiring incl. the pkg/Enforce mode, and
///    the stale-entry repair): key `scenery`, `{"command": <abs path>, "args":
///    ["mcp", "serve"]}` plus `"type": "stdio"` for VS Code
///    (`setup::mcp_entry_for`). The command must be an absolute path that
///    resolves to the binary this process runs ([`is_runner_binary`]), so an
///    entry naming another install on the same machine is not recognised. No
///    `state.db` record names this entry, so the exact shape is the test; the
///    bare word (`setup` falls back to it only when `current_exe` cannot be
///    read) is not accepted: the client resolves it on its own `PATH`.
/// 2. The per-server stdio entry (`pusher::push_mcp`): key `<k>`,
///    `{"command": "scenery", "args": ["mcp", "serve", "--server", <k>]}`
///    exactly, AND a `managed_path_markers` row for this file and key
///    (`records.per_server_marked`). The bare word is accepted only with
///    that row.
/// 3. The Claude Code HTTP+OAuth entry (`setup::build_claude_code_http_entry`):
///    key `scenery`, no `command`, exactly `{"type": "http", "url":
///    "http://127.0.0.1:<port>/mcp", "oauth": {"clientId":
///    "scenery-claude-code", "callbackPort": <P>}, "headers":
///    {"X-Scenery-Local-Key": <string>}}`, with `<port>` the recorded listener
///    port (or, when none is recorded, a port of the listener's range) and
///    `<P>` in the callback range.
///
/// No writer puts a registry or gateway URL into a client config, so no
/// remote URL entry is ever the runner's own.
pub fn is_runner_written_mcp_entry(key: &str, value: &Value, records: &RunnerEntryRecords) -> bool {
    use crate::setup::{
        CLAUDE_CODE_CALLBACK_PORT_RANGE, LOCAL_MCP_HTTP_PORT_RANGE, MCP_ARGS, MCP_COMMAND,
        MCP_HTTP_CLIENT_ID,
    };
    let Some(obj) = value.as_object() else {
        return false;
    };
    let str_args = |v: &Value| -> Option<Vec<String>> {
        v.as_array()?
            .iter()
            .map(|a| a.as_str().map(str::to_string))
            .collect()
    };

    if let Some(command) = obj.get("command") {
        let Some(command) = command.as_str() else {
            return false;
        };
        let Some(args) = obj.get("args").and_then(str_args) else {
            return false;
        };
        // Shape 1: the aggregator entry.
        let type_ok = match obj.get("type") {
            None => obj.len() == 2,
            Some(t) => t.as_str() == Some("stdio") && obj.len() == 3,
        };
        if key == SCENERY_MCP_KEY
            && type_ok
            && args == MCP_ARGS
            && Path::new(command).is_absolute()
            && is_runner_binary(Path::new(command))
        {
            return true;
        }
        // Shape 2: the per-server entry, only with its marker row.
        let mut per_server: Vec<&str> = MCP_ARGS.to_vec();
        per_server.extend(["--server", key]);
        return obj.len() == 2
            && command == MCP_COMMAND
            && args == per_server
            && (records.per_server_marked)(key);
    }

    // Shape 3: the Claude Code HTTP+OAuth entry.
    if key != SCENERY_MCP_KEY || obj.len() != 4 || obj.get("type") != Some(&Value::from("http")) {
        return false;
    }
    let url_ok = obj.get("url").and_then(Value::as_str).is_some_and(|url| {
        let port = url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix("/mcp"))
            .filter(|p| p.bytes().all(|b| b.is_ascii_digit()) && !p.starts_with('0'))
            .and_then(|p| p.parse::<u16>().ok());
        match (port, records.http_port) {
            (Some(p), Some(recorded)) => p == recorded,
            (Some(p), None) => LOCAL_MCP_HTTP_PORT_RANGE.contains(&p),
            (None, _) => false,
        }
    });
    let oauth_ok = obj
        .get("oauth")
        .and_then(Value::as_object)
        .is_some_and(|o| {
            o.len() == 2
                && o.get("clientId").and_then(Value::as_str) == Some(MCP_HTTP_CLIENT_ID)
                && o.get("callbackPort")
                    .and_then(Value::as_u64)
                    .and_then(|p| u16::try_from(p).ok())
                    .is_some_and(|p| CLAUDE_CODE_CALLBACK_PORT_RANGE.contains(&p))
        });
    let headers_ok = obj
        .get("headers")
        .and_then(Value::as_object)
        .is_some_and(|h| {
            h.len() == 1
                && h.get("X-Scenery-Local-Key")
                    .is_some_and(|k| k.as_str().is_some_and(|k| !k.is_empty()))
        });
    url_ok && oauth_ok && headers_ok
}

/// True when `command` (an absolute path) is the runner binary this process
/// runs: it resolves (symlinks followed) to the running executable (`scn`
/// mapped to `scenery`), or the running executable sits in a Homebrew cellar
/// `<prefix>/Cellar/scenery/<version>/` and `command` resolves to a `scenery`
/// file in that same `<prefix>/Cellar/scenery/` (a daemon still running the
/// old version after `brew upgrade`). Nothing is trusted by its path alone:
/// a `scenery` file anywhere else, even where another install would put it,
/// is not the runner's.
pub fn is_runner_binary(command: &Path) -> bool {
    match crate::setup::current_exe_unaliased() {
        Ok(exe) => runner_binary_matches(command, &exe),
        Err(_) => false,
    }
}

/// [`is_runner_binary`] against an injected running executable `exe`.
pub(crate) fn runner_binary_matches(command: &Path, exe: &Path) -> bool {
    if !command.is_absolute() {
        return false;
    }
    let Ok(target) = canonical(command) else {
        return false;
    };
    let exe = resolve_running_exe(exe);
    if same_place(&exe, &target) {
        return true;
    }
    let Some(cellar) = scenery_cellar_of(&exe) else {
        return false;
    };
    scenery_cellar_of(&target).is_some_and(|c| same_place(&c, &cellar))
        && target.file_name() == Some(std::ffi::OsStr::new(crate::setup::MCP_COMMAND))
}

/// The running executable with symlinks resolved. Its file may be gone (a
/// `brew upgrade` removed the old version; Linux then reports the path with
/// a ` (deleted)` suffix): the suffix is dropped and the deepest folder that
/// still exists is resolved, the rest kept as it is.
fn resolve_running_exe(exe: &Path) -> PathBuf {
    let raw = exe.to_string_lossy();
    let exe = PathBuf::from(raw.strip_suffix(" (deleted)").unwrap_or(&raw));
    if let Ok(p) = canonical(&exe) {
        return p;
    }
    let mut rest = Vec::new();
    let mut base = exe.as_path();
    while let Some(parent) = base.parent() {
        if let Some(name) = base.file_name() {
            rest.push(name.to_os_string());
        }
        if let Ok(p) = canonical(parent) {
            return rest.iter().rev().fold(p, |acc, n| acc.join(n));
        }
        base = parent;
    }
    exe
}

/// `scenery_core::path_key::canonical` in the daemon build. The shim build
/// has no scenery-core; there both sides of every comparison come from std
/// `canonicalize` on the same platform, so they compare with `==`.
#[cfg(feature = "daemon")]
fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    scenery_core::path_key::canonical(p)
}

#[cfg(not(feature = "daemon"))]
#[allow(clippy::disallowed_methods)] // no scenery-core in the shim build (see above)
fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(p)
}

#[cfg(feature = "daemon")]
fn same_place(a: &Path, b: &Path) -> bool {
    scenery_core::path_key::same_place(a, b)
}

#[cfg(not(feature = "daemon"))]
fn same_place(a: &Path, b: &Path) -> bool {
    a == b
}

/// `<prefix>/Cellar/scenery` when `path` is inside
/// `<prefix>/Cellar/scenery/<version>/`.
fn scenery_cellar_of(path: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = path.components().collect();
    let at = parts.windows(3).position(|w| {
        w[0].as_os_str() == "Cellar"
            && w[1].as_os_str() == "scenery"
            && matches!(w[2], std::path::Component::Normal(_))
    })?;
    // Something below the version folder, so the path is inside it.
    if parts.len() <= at + 3 {
        return None;
    }
    Some(parts[..at + 2].iter().collect())
}

// ── known_marketplaces.json parsing ─────────────────────────────────────────────

/// Read `known_marketplaces.json` and return it as a JSON object, or `None` if
/// missing / unreadable / malformed (fail-closed: callers treat the absence of a
/// confirmed Anthropic repo as "not provably native", except the mutation guard
/// which fails safe — see [`is_anthropic_native_path`]).
pub fn read_known_marketplaces() -> Option<serde_json::Map<String, Value>> {
    read_known_marketplaces_at(&known_marketplaces_path()?)
}

/// Read a specific `known_marketplaces.json` path. Keeps classification
/// self-consistent with a caller-supplied plugins dir (and testable). Returns
/// `None` if missing / unreadable / malformed.
pub fn read_known_marketplaces_at(path: &Path) -> Option<serde_json::Map<String, Value>> {
    // Bounded and non-blocking in the daemon, whose scans read it (a FIFO
    // here must not stall them).
    #[cfg(feature = "daemon")]
    let bytes = scenery_core::bounded_read::read_regular(
        path,
        scenery_core::bounded_read::PLUGIN_FILE_MAX_BYTES,
    )
    .ok()?;
    #[cfg(not(feature = "daemon"))]
    let bytes = std::fs::read(path).ok()?;
    let root: Value = serde_json::from_slice(&bytes).ok()?;
    root.as_object().cloned()
}

/// Return the `source.repo` for a marketplace entry, if present.
pub fn marketplace_repo(entry: &Value) -> Option<&str> {
    entry.get("source")?.get("repo")?.as_str()
}

/// Return the `installLocation` path for a marketplace entry, if present.
pub fn marketplace_install_location(entry: &Value) -> Option<PathBuf> {
    entry
        .get("installLocation")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
}

/// True if the named marketplace, within the given `known_marketplaces` map,
/// resolves to Anthropic's official repo. Pure — no filesystem access.
pub fn is_official_marketplace_in(
    name: &str,
    marketplaces: &serde_json::Map<String, Value>,
) -> bool {
    marketplaces
        .get(name)
        .and_then(marketplace_repo)
        .map(|repo| repo == ANTHROPIC_OFFICIAL_REPO)
        .unwrap_or(false)
}

/// True if the named marketplace resolves to Anthropic's official repo, reading
/// `known_marketplaces.json` from disk. Returns `false` if the file is absent.
pub fn is_official_marketplace(name: &str) -> bool {
    read_known_marketplaces()
        .map(|m| is_official_marketplace_in(name, &m))
        .unwrap_or(false)
}

// ── marketplace.json plugin-entry parsing ───────────────────────────────────────

/// True if a marketplace `plugins[]` entry's `source` is a **relative path**
/// string (e.g. `"./plugins/foo"`) — the shape Anthropic uses for its own
/// bundled plugins. An object `source` (with a `url`) denotes an external /
/// third-party plugin and is never native.
pub fn plugin_source_is_relative(entry: &Value) -> bool {
    match entry.get("source") {
        Some(Value::String(s)) => s.starts_with("./") || s.starts_with("../"),
        _ => false,
    }
}

/// True if the `author.name` of a marketplace entry or a `plugin.json` value is
/// exactly `"Anthropic"`.
pub fn author_is_anthropic(value: &Value) -> bool {
    value
        .get("author")
        .and_then(|a| a.get("name"))
        .and_then(|n| n.as_str())
        .map(|n| n == ANTHROPIC_AUTHOR_NAME)
        .unwrap_or(false)
}

/// Classify a single plugin, given its marketplace name, its entry in that
/// marketplace's `marketplace.json` `plugins[]` array, and whether the state
/// DB owns the plugin (`db_owned`: a `managed_path_markers` row at its exact
/// path). The `.scenery-managed.json` file is never consulted: any plugin
/// author can ship one.
///
/// Order of precedence:
/// 1. Anything in the official marketplace (`anthropics/claude-plugins-official`)
///    → [`Origin::AnthropicNative`], regardless of source type, author, or any
///    Scenery marker (a marker there is a stale artefact, never ownership).
/// 2. `db_owned` → [`Origin::SceneryManaged`].
/// 3. Otherwise → [`Origin::Custom`].
pub fn classify_plugin(marketplace_name: &str, entry: &Value, db_owned: bool) -> Origin {
    classify_plugin_with(is_official_marketplace(marketplace_name), entry, db_owned)
}

/// Pure classifier core — no filesystem access. See [`classify_plugin`].
pub fn classify_plugin_with(is_official: bool, _entry: &Value, db_owned: bool) -> Origin {
    // Product rule: the WHOLE official marketplace is off-limits, including the
    // third-party entries under `external_plugins/`.
    if is_official {
        return Origin::AnthropicNative;
    }
    if db_owned {
        return Origin::SceneryManaged;
    }
    Origin::Custom
}

// ── Anthropic-native path guard ─────────────────────────────────────────────────

/// True if `path` lies within Anthropic's own protected first-party tree:
/// anywhere under an official marketplace's `installLocation` (including its
/// `external_plugins/`), or the
/// `cache`/`data` plumbing dirs under `~/.claude/plugins/`.
///
/// **Fail-safe:** if `known_marketplaces.json` cannot be read, any path under
/// `~/.claude/plugins/marketplaces/` is treated as native (we would rather
/// refuse a mutation than risk touching Anthropic content).
pub fn is_anthropic_native_path(path: &Path) -> bool {
    let Some(plugins_dir) = claude_plugins_dir() else {
        return false;
    };
    is_anthropic_native_in(path, &plugins_dir, read_known_marketplaces().as_ref())
}

/// Pure core of [`is_anthropic_native_path`]: decide nativeness given the
/// plugins dir and an optional `known_marketplaces` map (no filesystem access).
pub fn is_anthropic_native_in(
    path: &Path,
    plugins_dir: &Path,
    marketplaces: Option<&serde_json::Map<String, Value>>,
) -> bool {
    // cache/data plumbing under ~/.claude/plugins/ is always native.
    for dir in ["cache", "data"] {
        if path.starts_with(plugins_dir.join(dir)) {
            return true;
        }
    }

    let marketplaces_dir = plugins_dir.join("marketplaces");
    if !path.starts_with(&marketplaces_dir) {
        return false;
    }

    match marketplaces {
        Some(map) => {
            for (name, entry) in map {
                let is_official =
                    marketplace_repo(entry).map(|r| r == ANTHROPIC_OFFICIAL_REPO) == Some(true);
                if !is_official {
                    continue;
                }
                // The WHOLE marketplace is protected, not just `plugins/`.
                if let Some(loc) = marketplace_install_location(entry) {
                    if path.starts_with(&loc) {
                        return true;
                    }
                }
                // Also guard the conventional clone dir in case `installLocation`
                // is missing or differs.
                if path.starts_with(marketplaces_dir.join(name)) {
                    return true;
                }
            }
            false
        }
        None => {
            // Fail-safe: can't prove otherwise, so protect the whole marketplaces tree.
            warn!(
                path = %path.display(),
                "ownership: known_marketplaces.json unreadable — treating marketplace path as native (fail-safe)"
            );
            true
        }
    }
}

/// Guard for mutation sites under `~/.claude/`: returns `Err` if `path` is
/// Anthropic-native content that Scenery must never touch.
pub fn ensure_not_native(path: &Path) -> anyhow::Result<()> {
    if is_anthropic_native_path(path) {
        anyhow::bail!(
            "refusing to mutate Anthropic-native path (out of scope): {}",
            path.display()
        );
    }
    Ok(())
}

// ── ~/.claude.json mcpServers ────────────────────────────────────────────────────

/// Read `~/.claude.json` and return the set of **native** (non-`scenery`)
/// `mcpServers` keys.
///
/// These keys represent MCP backends the AI client reaches directly, so the
/// aggregator must not also surface them under its own namespace. Fail-open:
/// returns an empty set if the file is missing or malformed, so the shim is
/// never blocked from serving `tools/list`.
pub fn native_mcp_keys_from_claude_json() -> HashSet<String> {
    match claude_json_path() {
        Some(path) => native_mcp_keys_at(&path),
        None => HashSet::new(),
    }
}

/// Read a specific `claude.json` path and return its native (non-`scenery`)
/// `mcpServers` keys. Fail-open: empty set on missing/malformed. See
/// [`native_mcp_keys_from_claude_json`].
pub fn native_mcp_keys_at(claude_json: &Path) -> HashSet<String> {
    let Ok(bytes) = std::fs::read(claude_json) else {
        return HashSet::new();
    };
    let Ok(root) = serde_json::from_slice::<Value>(&bytes) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    if let Some(map) = root.get("mcpServers").and_then(|v| v.as_object()) {
        for key in map.keys() {
            if !is_scenery_mcp_key(key) {
                out.insert(key.clone());
            }
        }
    }
    out
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod ownership_tests;
