//! Teams mode: catalog plugins installed for this device through Scenery
//! (`governed_plugins` rows) as ordinary inventory items, so the Mac app can
//! offer Remove (`scenery local remove plugin:shared:<slug>@scenery`).
//!
//! One item per recorded plugin, id `plugin:shared:<slug>@scenery`, client
//! `shared` (its MCP servers reach every AI client), kind `plugin`,
//! `state: "managed"`, marketplace `scenery`, not protected, not `paid_only`,
//! `sync: {state: "synced", own: false}` (`blocked` with reason `revoked` when
//! an `artifact_revocations` row names the plugin). Claude Code's own listing
//! of `<slug>@scenery` is folded in (its path, hash, check and `enabled`).
//!
//! Children are folded into the plugin, never offered on their own: `parts`
//! lists the registry skills bundled into it (`skills`, which live only inside
//! the plugin and were never separate items) and its MCP servers
//! (`mcp_servers`, the server names); the `mcp:shared:<key>` item of each of
//! those servers is dropped from the list. A plugin that is not on this Mac
//! (not in Claude Code's files) and not blocked is not listed. Free mode
//! never calls this. Must run after `inventory_governed_mcp::fold`.

use super::inventory::InventoryItem;
use super::sync_view::SyncView;
use crate::market::adapters::PluginParts;
use rusqlite::Connection;
use scenery_core::basic_check::not_checked;
use scenery_core::governed_plugins;
use std::path::Path;

fn revoked(conn: &Connection, slug: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM artifact_revocations WHERE artifact_type = 'plugin' \
         AND artifact_key = ?1 LIMIT 1",
        [slug],
        |_| Ok(()),
    )
    .is_ok()
}

/// The inventory id of governed plugin `slug`.
pub fn governed_plugin_id(slug: &str) -> String {
    format!(
        "plugin:shared:{slug}@{}",
        super::plugin_marketplace::MARKETPLACE_NAME
    )
}

/// Add the governed plugin items; drop the Claude Code listing and the MCP
/// server items they replace. Read-only.
pub(super) fn fold(conn: &Connection, home: &Path, items: &mut Vec<InventoryItem>) {
    let market = super::plugin_marketplace::MARKETPLACE_NAME;
    for p in governed_plugins::list(conn) {
        let native_id = format!("plugin:claude-code:{}@{market}", p.slug);
        let native = items
            .iter()
            .position(|i| i.id == native_id)
            .map(|at| items.remove(at));
        let blocked = revoked(conn, &p.slug);
        if native.is_none() && !blocked {
            continue;
        }
        let mcp_names: Vec<String> = governed_plugins::mcp_children(conn, &p.slug)
            .into_iter()
            .map(|(_, _, name)| name)
            .collect();
        for name in &mcp_names {
            let id = format!("mcp:shared:{}", crate::mcp_server_slug(name));
            items.retain(|i| i.id != id);
        }
        let skills =
            super::plugin_marketplace::bundled_skills_in(&home.join(".claude/plugins"), &p.slug);
        let path = native.as_ref().map(|n| n.path.clone()).unwrap_or_else(|| {
            format!("~/.claude/plugins/marketplaces/{market}/plugins/{}", p.slug)
        });
        items.push(InventoryItem {
            id: governed_plugin_id(&p.slug),
            kind: "plugin".to_string(),
            client: "shared".to_string(),
            name: p.slug.clone(),
            path,
            content_hash: native.as_ref().and_then(|n| n.content_hash.clone()),
            state: "managed".to_string(),
            enabled: native.as_ref().and_then(|n| n.enabled),
            marketplace: Some(market.to_string()),
            protected: false,
            paid_only: false,
            check: native
                .as_ref()
                .map(|n| n.check.clone())
                .unwrap_or_else(not_checked),
            source: None,
            clients: Vec::new(),
            parts: Some(PluginParts {
                skills,
                mcp_servers: mcp_names,
                ..PluginParts::default()
            }),
            removable: None,
            stored_path: None,
            portal_id: Some(p.slug.clone()),
            sync: Some(SyncView {
                state: if blocked { "blocked" } else { "synced" },
                reason: blocked.then(|| "revoked".to_string()),
                skill_id: None,
                discovery_id: None,
                request_id: None,
                own: false,
            }),
        });
    }
}
