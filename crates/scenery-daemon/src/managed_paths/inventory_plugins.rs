//! Plugin collectors for the read-only inventory: Claude Code, Codex, Cursor
//! and Gemini CLI. Read only, nothing is created; every path is `~`-masked.
//!
//! A client whose files are malformed contributes nothing and one warning on
//! stderr naming the client; the other clients are still listed.
//!
//! Cursor's marketplace-installed plugins are not collected: their on-disk
//! location is not confirmed, so only `~/.cursor/plugins/local/` is read
//! rather than guessing a path.

use super::inventory::InventoryItem;
use scenery_core::basic_check::{check_tree, not_checked, CheckResult};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::warn;

const CLAUDE_OFFICIAL_MARKETPLACE: &str = "claude-plugins-official";

/// Anthropic's own Claude Code marketplace (all of it, `external_plugins`
/// included: those are keyed by the same marketplace name). Never reported
/// as removable and never touched. Pure.
pub fn is_official_claude_marketplace(marketplace: &str) -> bool {
    marketplace == CLAUDE_OFFICIAL_MARKETPLACE
}
/// Codex marketplaces with this prefix are listed `protected` (nothing offers
/// Remove), but Codex is not known to reserve the prefix, so their plugins
/// are still hashed and checked like any other.
const CODEX_PROTECTED_PREFIX: &str = "openai-";

/// Every plugin on this machine for the four supported clients.
pub fn collect(home: &Path) -> Vec<InventoryItem> {
    let mut out = Vec::new();
    for (client, result) in [
        ("claude-code", claude_code(home)),
        ("codex", codex(home)),
        ("cursor", cursor(home)),
        ("gemini-cli", gemini(home)),
    ] {
        match result {
            Ok(items) => out.extend(items),
            Err(reason) => eprintln!("warning: inventory: skipping {client} plugins: {reason}"),
        }
    }
    out
}

struct Plugin<'a> {
    client: &'a str,
    name: &'a str,
    marketplace: Option<&'a str>,
    /// `None` when the client gave no install path.
    dir: Option<&'a Path>,
    enabled: Option<bool>,
    protected: bool,
    /// Skip the hash and the basic check: only Anthropic's official Claude
    /// Code marketplace (exact name).
    unchecked: bool,
}

/// The inventory id of a plugin: `plugin:<client>:<name>[@<marketplace>]`.
pub fn plugin_item_id(client: &str, name: &str, marketplace: Option<&str>) -> String {
    match marketplace {
        Some(m) => format!("plugin:{client}:{name}@{m}"),
        None => format!("plugin:{client}:{name}"),
    }
}

fn item(home: &Path, p: Plugin<'_>) -> InventoryItem {
    let id = plugin_item_id(p.client, p.name, p.marketplace);
    // Follow a symlinked plugin dir so the walk starts at the real tree.
    // A relative path would resolve against the process cwd, so it is never read.
    let real = p
        .dir
        .filter(|d| d.is_absolute())
        .map(|d| scenery_core::path_key::canonical(d).unwrap_or_else(|_| d.to_path_buf()));
    let (check, content_hash): (CheckResult, Option<String>) = match real {
        Some(real) if !p.unchecked && real.is_dir() => (
            check_tree(&real),
            scenery_core::skill_tree::survey(&real)
                .ok()
                .map(|s| s.tree_hash),
        ),
        _ => (not_checked(), None),
    };
    InventoryItem {
        id,
        kind: "plugin".to_string(),
        client: p.client.to_string(),
        name: p.name.to_string(),
        path: p
            .dir
            .map(|d| scenery_core::path_mask::mask_user_paths_in(&d.to_string_lossy(), Some(home)))
            .unwrap_or_default(),
        content_hash,
        state: "unmanaged".to_string(),
        enabled: p.enabled,
        marketplace: p.marketplace.map(str::to_string),
        protected: p.protected,
        paid_only: false,
        check,
        source: None,
        clients: Vec::new(),
        parts: None,
        sync: None,
        removable: None,
        stored_path: None,
        portal_id: None,
    }
}

/// Read a file that may legitimately be absent: `Ok(None)` when missing.
/// Bounded and non-blocking: a FIFO or a device here is an error at once.
fn read_optional(path: &Path) -> Result<Option<String>, String> {
    use scenery_core::bounded_read::{read_regular_to_string, ReadFailure, PLUGIN_FILE_MAX_BYTES};
    match read_regular_to_string(path, PLUGIN_FILE_MAX_BYTES) {
        Ok(t) => Ok(Some(t)),
        Err(ReadFailure::Missing) => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", dir_name(path))),
    }
}

fn sorted_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        // `is_dir` follows a symlink, so linked plugins are listed.
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

fn dir_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One Claude Code plugin as `installed_plugins.json` records it.
pub struct InstalledClaudePlugin {
    /// `<name>@<marketplace>` as keyed in the file.
    pub key: String,
    pub name: String,
    pub marketplace: Option<String>,
    /// The recorded install path, unresolved (may be absent or relative).
    pub dir: Option<PathBuf>,
    /// `enabledPlugins[key]` from `settings.json`, when present.
    pub enabled: Option<bool>,
}

impl InstalledClaudePlugin {
    /// Anthropic's own marketplace: never reported, never touched.
    pub fn is_official(&self) -> bool {
        self.marketplace
            .as_deref()
            .is_some_and(is_official_claude_marketplace)
    }
}

/// The installed Claude Code plugins, one per `installed_plugins.json` key,
/// without walking or hashing any plugin tree. Read only.
pub fn claude_code_installed(home: &Path) -> Result<Vec<InstalledClaudePlugin>, String> {
    let claude = home.join(".claude");
    let installed_path = claude.join("plugins/installed_plugins.json");
    let Some(text) = read_optional(&installed_path)? else {
        return Ok(Vec::new());
    };
    let installed: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("installed_plugins.json: {e}"))?;
    let plugins = installed
        .get("plugins")
        .and_then(|p| p.as_object())
        .ok_or("installed_plugins.json: `plugins` is not an object")?;

    // A settings file that cannot be read or parsed never hides the plugins:
    // they are listed with their enabled state unknown.
    let enabled = match read_optional(&claude.join("settings.json")) {
        Ok(None) => None,
        Ok(Some(t)) => match serde_json::from_str::<serde_json::Value>(&t) {
            Ok(v) => match v.get("enabledPlugins") {
                None => None,
                Some(serde_json::Value::Object(m)) => Some(m.clone()),
                Some(_) => {
                    warn!("settings.json: `enabledPlugins` is not an object; plugin enabled state unknown");
                    None
                }
            },
            Err(e) => {
                warn!(error = %e, "settings.json does not parse; plugin enabled state unknown");
                None
            }
        },
        Err(e) => {
            warn!(error = %e, "settings.json cannot be read; plugin enabled state unknown");
            None
        }
    };

    let mut out = Vec::new();
    for (key, entries) in plugins {
        let Some(list) = entries.as_array() else {
            continue;
        };
        let entry = list
            .iter()
            .find(|e| e.get("scope").and_then(|s| s.as_str()) == Some("user"))
            .or_else(|| list.first());
        let dir = entry
            .and_then(|e| e.get("installPath"))
            .and_then(|p| p.as_str())
            .map(PathBuf::from);
        let (name, marketplace) = match key.rsplit_once('@') {
            Some((n, m)) => (n.to_string(), Some(m.to_string())),
            None => (key.clone(), None),
        };
        out.push(InstalledClaudePlugin {
            key: key.clone(),
            name,
            marketplace,
            dir,
            enabled: enabled
                .as_ref()
                .and_then(|m| m.get(key))
                .and_then(|v| v.as_bool()),
        });
    }
    Ok(out)
}

fn claude_code(home: &Path) -> Result<Vec<InventoryItem>, String> {
    Ok(claude_code_installed(home)?
        .into_iter()
        .map(|p| {
            let mut it = item(
                home,
                Plugin {
                    client: "claude-code",
                    name: &p.name,
                    marketplace: p.marketplace.as_deref(),
                    dir: p.dir.as_deref(),
                    enabled: p.enabled,
                    // Protected by marketplace name only, never by install path.
                    protected: p.is_official(),
                    unchecked: p.is_official(),
                },
            );
            // The same read-only checks `scenery local remove` makes first.
            it.removable = Some(
                !it.protected
                    && super::local::claude_plugin_remove_preflight(home, &it.id).is_none(),
            );
            it
        })
        .collect())
}

fn codex(home: &Path) -> Result<Vec<InventoryItem>, String> {
    let cache = home.join(".codex/plugins/cache");
    if !cache.is_dir() {
        return Ok(Vec::new());
    }
    let config = match read_optional(&home.join(".codex/config.toml"))? {
        None => None,
        Some(t) => Some(
            t.parse::<toml_edit::DocumentMut>()
                .map_err(|e| format!("config.toml: {e}"))?,
        ),
    };
    let mut out = Vec::new();
    for market_dir in sorted_dirs(&cache) {
        let marketplace = dir_name(&market_dir);
        for plugin_dir in sorted_dirs(&market_dir) {
            let name = dir_name(&plugin_dir);
            let key = format!("{name}@{marketplace}");
            let enabled = config
                .as_ref()
                .and_then(|d| d.get("plugins"))
                .and_then(|p| p.get(key.as_str()))
                .and_then(|t| t.get("enabled"))
                .and_then(|v| v.as_bool());
            out.push(item(
                home,
                Plugin {
                    client: "codex",
                    name: &name,
                    marketplace: Some(&marketplace),
                    dir: Some(&plugin_dir),
                    enabled,
                    protected: marketplace.starts_with(CODEX_PROTECTED_PREFIX),
                    unchecked: false,
                },
            ));
        }
    }
    Ok(out)
}

fn cursor(home: &Path) -> Result<Vec<InventoryItem>, String> {
    Ok(sorted_dirs(&home.join(".cursor/plugins/local"))
        .iter()
        .map(|dir| {
            item(
                home,
                Plugin {
                    client: "cursor",
                    name: &dir_name(dir),
                    marketplace: None,
                    dir: Some(dir),
                    enabled: None,
                    protected: false,
                    unchecked: false,
                },
            )
        })
        .collect())
}

fn gemini(home: &Path) -> Result<Vec<InventoryItem>, String> {
    Ok(sorted_dirs(&home.join(".gemini/extensions"))
        .iter()
        .filter(|dir| dir.join("gemini-extension.json").is_file())
        .map(|dir| {
            item(
                home,
                Plugin {
                    client: "gemini-cli",
                    name: &dir_name(dir),
                    marketplace: None,
                    dir: Some(dir),
                    enabled: None,
                    protected: false,
                    unchecked: false,
                },
            )
        })
        .collect())
}

#[cfg(test)]
#[path = "inventory_plugins_tests.rs"]
mod inventory_plugins_tests;
