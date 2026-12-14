//! Catalog plugins installed on this device through Scenery, and which MCP
//! installations belong to a plugin.
//!
//! A governed plugin lives on disk as `<slug>@scenery` in Claude Code's plugin
//! files; this table adds what the files cannot hold: the backend's
//! installation id for this device (what Teams Remove deactivates, through
//! `device_uninstall_outbox` kind `plugin`). The daemon records it when it
//! installs the plugin and backfills it from every sync snapshot (which
//! carries the plugin installation records), so plugins installed before this
//! table existed get it at the next sync. It is forgotten when the plugin
//! comes out of this Mac.
//!
//! `mcp_install_sources` keeps the backend's `source` of each MCP
//! installation (`plugin:<slug>` for a plugin's MCP server, from the live
//! `install_mcp` event and the snapshot), keyed by server id.

use crate::state::AppState;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

/// The backend `source` prefix of a plugin's child installations.
pub const PLUGIN_SOURCE_PREFIX: &str = "plugin:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernedPlugin {
    pub slug: String,
    pub installation_id: String,
    pub version: String,
}

fn open(state: &AppState) -> Result<Connection> {
    let c = Connection::open(&state.db_path).context("governed plugins: open state DB")?;
    c.busy_timeout(std::time::Duration::from_secs(5))
        .context("governed plugins: busy timeout")?;
    Ok(c)
}

/// Record (or refresh) the installation of plugin `slug` on this device.
pub fn record(state: &AppState, slug: &str, installation_id: &str, version: &str) -> Result<()> {
    open(state)?
        .execute(
            "INSERT INTO governed_plugins (plugin_slug, installation_id, version, recorded_at) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(plugin_slug) DO UPDATE SET installation_id = ?2, version = ?3, \
               recorded_at = ?4",
            params![
                slug,
                installation_id,
                version,
                crate::timefmt::now_rfc3339()
            ],
        )
        .context("governed plugins: record")?;
    Ok(())
}

/// Forget plugin `slug` (it came out of this Mac). True if a row existed.
pub fn forget(state: &AppState, slug: &str) -> Result<bool> {
    Ok(open(state)?
        .execute(
            "DELETE FROM governed_plugins WHERE plugin_slug = ?1",
            [slug],
        )
        .context("governed plugins: forget")?
        > 0)
}

/// The recorded installation of plugin `slug`. `None` when there is none or
/// the table cannot be read (an older `state.db` opened read-only).
pub fn get(conn: &Connection, slug: &str) -> Option<GovernedPlugin> {
    conn.query_row(
        "SELECT plugin_slug, installation_id, version FROM governed_plugins \
         WHERE plugin_slug = ?1",
        [slug],
        |r| {
            Ok(GovernedPlugin {
                slug: r.get(0)?,
                installation_id: r.get(1)?,
                version: r.get(2)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// Every recorded plugin, by slug. Empty when the table cannot be read.
pub fn list(conn: &Connection) -> Vec<GovernedPlugin> {
    conn.prepare(
        "SELECT plugin_slug, installation_id, version FROM governed_plugins \
         ORDER BY plugin_slug",
    )
    .and_then(|mut st| {
        st.query_map([], |r| {
            Ok(GovernedPlugin {
                slug: r.get(0)?,
                installation_id: r.get(1)?,
                version: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    })
    .unwrap_or_default()
}

/// Remember the backend `source` of MCP installation `mcp_server_id`.
pub fn set_mcp_source(state: &AppState, mcp_server_id: &str, source: &str) -> Result<()> {
    open(state)?
        .execute(
            "INSERT INTO mcp_install_sources (mcp_server_id, source) VALUES (?1, ?2) \
             ON CONFLICT(mcp_server_id) DO UPDATE SET source = ?2",
            params![mcp_server_id, source],
        )
        .context("governed plugins: record MCP source")?;
    Ok(())
}

/// The plugin slug whose child MCP installation `mcp_server_id` is, if any.
pub fn mcp_parent(conn: &Connection, mcp_server_id: &str) -> Option<String> {
    conn.query_row(
        "SELECT source FROM mcp_install_sources WHERE mcp_server_id = ?1",
        [mcp_server_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|s| s.strip_prefix(PLUGIN_SOURCE_PREFIX).map(str::to_string))
    .filter(|s| !s.is_empty())
}

/// Does any MCP installation of this device lack the backend's `source` (an
/// older backend never sent one, or no snapshot has carried it yet)? Then
/// which servers belong to a plugin is unknown. `true` when it cannot be read.
pub fn mcp_sources_unknown(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM mcp_installations m WHERE NOT EXISTS \
           (SELECT 1 FROM mcp_install_sources s WHERE s.mcp_server_id = m.mcp_server_id))",
        [],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(true)
}

/// The installed MCP servers of this device that belong to plugin `slug`:
/// `(mcp_server_id, installation_id, mcp_server_name)`, by name.
pub fn mcp_children(conn: &Connection, slug: &str) -> Vec<(String, String, String)> {
    conn.prepare(
        "SELECT m.mcp_server_id, m.installation_id, m.mcp_server_name \
         FROM mcp_installations m JOIN mcp_install_sources s \
           ON s.mcp_server_id = m.mcp_server_id \
         WHERE s.source = ?1 ORDER BY m.mcp_server_name",
    )
    .and_then(|mut st| {
        st.query_map([format!("{PLUGIN_SOURCE_PREFIX}{slug}")], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    })
    .unwrap_or_default()
}

#[cfg(test)]
#[path = "governed_plugins_tests.rs"]
mod tests;
