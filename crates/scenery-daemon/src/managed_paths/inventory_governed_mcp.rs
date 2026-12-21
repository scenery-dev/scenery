//! Teams mode: MCP servers installed for this device through Scenery
//! (`mcp_installations` rows) as ordinary inventory items, so the Mac app can
//! show them and offer Remove (`scenery local remove mcp:shared:<slug>`).
//!
//! One item per row, id `mcp:shared:<slug>` (`slug` is the aggregator key,
//! [`crate::mcp_server_slug`] of the server name), client `shared` (every AI
//! client reaches it, through Scenery's own `scenery` entry or the per-server
//! entry), kind `mcp`, `state: "managed"`, not protected, not `paid_only`, and
//! `sync: {state: "synced", own: false}` (`blocked` with reason `revoked` when
//! IT revoked it). The per-server `~/.claude.json` entry the pusher wrote for
//! the row (`scenery mcp serve --server <slug>`, listed `protected` until now)
//! is folded into the item: its path becomes the item's path. A server with
//! no client entry of its own (a brokered remote server, or a client where the
//! pusher writes none) is still one item; its path is Scenery's list of the
//! servers it serves, `<data>/managed-mcp.json#<slug>`. Scenery's own
//! `scenery` entry stays protected. Free mode never calls this.

use super::inventory::InventoryItem;
use super::sync_view::SyncView;
use rusqlite::Connection;
use scenery_core::basic_check::{check_command, not_checked};
use std::path::Path;

struct Row {
    server_id: String,
    name: String,
    server_config: Option<String>,
    gateway_url: Option<String>,
}

fn rows(conn: &Connection) -> Vec<Row> {
    conn.prepare(
        "SELECT mcp_server_id, mcp_server_name, server_config, gateway_url \
         FROM mcp_installations ORDER BY mcp_server_name",
    )
    .and_then(|mut st| {
        st.query_map([], |r| {
            Ok(Row {
                server_id: r.get(0)?,
                name: r.get(1)?,
                server_config: r.get(2)?,
                gateway_url: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    })
    .unwrap_or_default()
}

fn revoked(conn: &Connection, server_id: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM artifact_revocations WHERE artifact_type = 'mcp_server' \
         AND artifact_key = ?1 LIMIT 1",
        [server_id],
        |_| Ok(()),
    )
    .is_ok()
}

fn check(row: &Row, slug: &str) -> scenery_core::basic_check::CheckResult {
    let config: Option<serde_json::Value> = row
        .server_config
        .as_deref()
        .and_then(|c| serde_json::from_str(c).ok());
    if let Some(raw) = config
        .as_ref()
        .and_then(super::mcp_discovery::raw_check_input)
    {
        return check_command(slug, &raw.command, &raw.args);
    }
    match row.gateway_url.as_deref() {
        Some(url) => check_command(slug, url, &[]),
        None => not_checked(),
    }
}

/// Add the governed MCP items and drop the per-server entries they replace.
/// `root` is the data folder (where `state.db` lives). Read-only.
pub(super) fn fold(conn: &Connection, home: &Path, root: &Path, items: &mut Vec<InventoryItem>) {
    let mask = |p: &str| scenery_core::path_mask::mask_user_paths_in(p, Some(home));
    for row in rows(conn) {
        let slug = crate::mcp_server_slug(&row.name);
        if slug.is_empty() || slug == "scenery" {
            continue;
        }
        let suffix = format!("#{slug}");
        let is_entry = |i: &InventoryItem| {
            i.kind == "mcp" && i.protected && i.name == slug && i.path.ends_with(&suffix)
        };
        let entry_path = items.iter().find(|i| is_entry(i)).map(|i| i.path.clone());
        items.retain(|i| !is_entry(i));
        let path = entry_path.unwrap_or_else(|| {
            mask(&format!(
                "{}{suffix}",
                root.join("managed-mcp.json").to_string_lossy()
            ))
        });
        let blocked = revoked(conn, &row.server_id);
        items.push(InventoryItem {
            id: format!("mcp:shared:{slug}"),
            kind: "mcp".to_string(),
            client: "shared".to_string(),
            name: row.name.clone(),
            path,
            content_hash: None,
            state: "managed".to_string(),
            enabled: None,
            marketplace: None,
            protected: false,
            paid_only: false,
            check: check(&row, &slug),
            source: None,
            clients: Vec::new(),
            parts: None,
            removable: None,
            stored_path: None,
            portal_id: Some(row.server_id.clone()),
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
