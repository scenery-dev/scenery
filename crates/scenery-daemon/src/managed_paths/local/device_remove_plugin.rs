//! Teams Remove of a catalog plugin IT enabled for this device
//! (`scenery local remove plugin:shared:<slug>@scenery` under a full runner,
//! and `scenery plugin uninstall <slug>`): the portal's per-device uninstall
//! run from this Mac. The plugin, with the registry skills bundled into it and
//! its MCP servers, leaves every AI client here; this device's deactivation is
//! queued in `device_uninstall_outbox` (kind `plugin`, plus kind `mcp` for each
//! of its MCP servers, so a stale snapshot reinstalls neither and an older
//! backend that does not cascade still hears about the servers) for the
//! daemon to send. No network call here. Nothing is deleted from the portal.
//!
//! The teardown is the daemon's own: `teardown_mcp_server_locally` for each
//! MCP server (as for IT's `deactivate_mcp`) and `uninstall_plugin_bundle`
//! (as for `deactivate_plugin`). A blocked plugin is refused (it is already
//! off), as is one with no installation recorded on this device.

use super::super::catalog_uninstall;
use super::device_remove::{BLOCKED, NOT_INSTALLED, REMOVED};
use super::{LocalOutcome, LocalResult};
use rusqlite::Connection;
use scenery_core::{
    device_uninstall_outbox::{self as outbox, Kind},
    governed_plugins,
    state::AppState,
};
use std::path::Path;

/// The plugin slug in a governed plugin id: `plugin:shared:<slug>@scenery`
/// (the inventory id) or `plugin:claude-code:<slug>@scenery` (Claude Code's
/// own listing of it).
pub fn governed_plugin_slug(id: &str) -> Option<&str> {
    let suffix = format!("@{}", super::super::plugin_marketplace::MARKETPLACE_NAME);
    id.strip_prefix("plugin:shared:")
        .or_else(|| id.strip_prefix("plugin:claude-code:"))
        .and_then(|rest| rest.strip_suffix(suffix.as_str()))
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\', '@']) && *s != "." && *s != "..")
}

/// The refusal when the backend never said which MCP servers came with a
/// plugin (an older backend sends no `source`).
pub const SERVERS_UNKNOWN: &str = "Scenery cannot tell yet which MCP servers came with this plugin, so it was not removed. The Scenery server needs an update first; until then you can remove it in the Scenery portal. Nothing was changed.";

/// The refusal for an MCP server that belongs to a plugin.
pub fn part_of_plugin(plugin: &str) -> String {
    format!("This is part of the {plugin} plugin. Remove the plugin instead; nothing was changed.")
}

fn failed(home: &Path, id: &str, text: String) -> LocalResult {
    LocalResult::new(id, LocalOutcome::Failed, super::paths::mask(home, &text))
}

/// Queue the deactivation of the plugin and of each of its MCP servers. On
/// any failure every row written here is taken back (nothing changed).
fn queue(
    state: &AppState,
    p: &governed_plugins::GovernedPlugin,
    children: &[(String, String, String)],
    url: &str,
) -> anyhow::Result<()> {
    let mut entries = vec![outbox::Entry::new(
        Kind::Plugin,
        &p.installation_id,
        &p.slug,
        &p.slug,
        url,
    )];
    for (server_id, iid, name) in children {
        let key = crate::mcp_server_slug(name);
        entries.push(outbox::Entry::new(Kind::Mcp, iid, server_id, &key, url));
    }
    for (n, e) in entries.iter().enumerate() {
        if let Err(err) = outbox::record(state, e) {
            // Take back exactly the rows written here: an older removal of
            // the same tool (another installation) keeps its own row.
            for done in &entries[..n] {
                let _ = outbox::forget(state, done.kind, &done.installation_id);
            }
            return Err(err);
        }
    }
    Ok(())
}

/// Remove governed plugin `id` from this device. See the module docs.
pub fn remove_governed_plugin(state: &AppState, home: &Path, id: &str) -> LocalResult {
    let Some(slug) = governed_plugin_slug(id) else {
        return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED);
    };
    if scenery_core::home::home_dir().as_deref() != Some(home) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            "The home folder does not match this user's; nothing was changed.",
        );
    }
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            return failed(
                home,
                id,
                format!("Could not open Scenery's state: {e}. Nothing was changed."),
            )
        }
    };
    let Some(plugin) = governed_plugins::get(&conn, slug) else {
        return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED);
    };
    if scenery_core::revocation::is_any_version_revoked(state, "plugin", slug).unwrap_or(true) {
        return LocalResult::new(id, LocalOutcome::Refused, BLOCKED);
    }
    let on_this_mac = super::super::list_governed_plugins()
        .map(|m| m.contains_key(slug))
        .unwrap_or(false);
    if !on_this_mac {
        return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED);
    }
    // Without the backend's `source` for every MCP installation here the
    // plugin's servers cannot be told apart, and removing the plugin alone
    // would leave them running.
    if governed_plugins::mcp_sources_unknown(&conn) {
        return LocalResult::new(id, LocalOutcome::Refused, SERVERS_UNKNOWN);
    }
    let children = governed_plugins::mcp_children(&conn, slug);
    let url = catalog_uninstall::signed_in_registry_url(&conn);
    drop(conn);
    // Queued first: from here on no snapshot reinstalls the plugin or its
    // servers, and a teardown that stops part-way is finished by the runner.
    if let Err(e) = queue(state, &plugin, &children, &url) {
        return failed(
            home,
            id,
            format!("Could not record the removal: {e:#}. Nothing was changed."),
        );
    }
    let pusher = super::super::ManagedPathsPusher::new(state);
    let no_live_backends = scenery_mcp::aggregator::BackendRegistry::new();
    let mut errors = Vec::new();
    for (server_id, _, _) in &children {
        if let Err(e) = crate::sync::reconciler::teardown_mcp_server_locally(
            server_id,
            state,
            &no_live_backends,
            Some(&pusher),
        ) {
            errors.push(format!("{e:#}"));
        }
    }
    if let Err(e) = super::super::uninstall_plugin_bundle(slug) {
        errors.push(format!("{e:#}"));
    }
    if !errors.is_empty() {
        return failed(
            home,
            id,
            format!(
                "Could not take it out of every AI client yet: {}. The runner finishes the removal on its next sync.",
                errors.join("; ")
            ),
        );
    }
    let _ = governed_plugins::forget(state, slug);
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "plugin_uninstalled".to_string(),
            payload: serde_json::json!({
                "slug": slug,
                "installation_id": plugin.installation_id,
                "mcp_servers": children.iter().map(|c| c.0.clone()).collect::<Vec<_>>(),
                "source": "local_remove",
                "ts": scenery_core::timefmt::now_rfc3339(),
            }),
        },
    );
    LocalResult::new(id, LocalOutcome::Removed, REMOVED)
}
