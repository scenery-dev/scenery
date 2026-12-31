//! What the reconciler records about governed plugins (Teams Remove of a
//! plugin needs it): each plugin's installation id for this device, which MCP
//! installations belong to a plugin, and no snapshot reinstall of a plugin the
//! user removed while the deactivation waits in `device_uninstall_outbox`.
//! Blocking (SQLite and `installed_plugins.json`): call from a blocking context.

use super::reconciler::PluginDiff;
use super::sse_client::{McpInstallationRecord, PluginInstallationRecord, SyncEvent};
use scenery_core::{
    device_uninstall_outbox::{self, Kind},
    governed_plugins,
    state::AppState,
};
use tracing::{info, warn};

/// Remember the backend `source` of each MCP installation in the snapshot
/// (a record without one, from an older backend, changes nothing).
pub(crate) fn record_mcp_sources(state: &AppState, records: &[McpInstallationRecord]) {
    for r in records {
        if let Some(source) = r.source.as_deref() {
            record_mcp_source(state, &r.mcp_server_id.to_string(), source);
        }
    }
}

/// Remember the `source` of one MCP installation (a live `install_mcp`).
pub(crate) fn record_mcp_source(state: &AppState, mcp_server_id: &str, source: &str) {
    if let Err(e) = governed_plugins::set_mcp_source(state, mcp_server_id, source) {
        warn!(mcp_server_id, error = %format!("{e:#}"), "reconciler: could not record MCP source");
    }
}

/// Backfill: every plugin the snapshot says belongs on this device and that is
/// already installed here gets its installation id recorded (plugins installed
/// before the runner kept it). Plugins not installed here are recorded when
/// their install succeeds.
pub(crate) fn backfill_installed_plugins(state: &AppState, records: &[PluginInstallationRecord]) {
    let local = match crate::managed_paths::list_governed_plugins() {
        Ok(m) => m,
        Err(e) => {
            warn!(error = %e, "reconciler: cannot read installed plugins for the backfill");
            return;
        }
    };
    for r in records {
        let live = matches!(r.state.as_str(), "desired" | "installing" | "installed");
        // The version here, which may still be behind the record's.
        let Some(version) = local.get(&r.plugin_slug).filter(|_| live) else {
            continue;
        };
        let iid = r.installation_id.to_string();
        if let Err(e) = governed_plugins::record(state, &r.plugin_slug, &iid, version) {
            warn!(plugin_slug = %r.plugin_slug, error = %format!("{e:#}"), "reconciler: could not record plugin installation");
        }
    }
}

/// Plugins the user removed from this device whose deactivation the backend
/// has not confirmed yet: their snapshot installs are dropped, and one still
/// on this Mac (the local teardown stopped part-way) is torn down through the
/// daemon's `deactivate_plugin` handler.
pub(crate) fn hold_pending_removals(
    state: &AppState,
    records: &[PluginInstallationRecord],
    diff: &mut PluginDiff,
) {
    super::removal_settle::plugins(state, Some(records));
    drop_pending_installs(state, diff);
    let local = crate::managed_paths::list_governed_plugins().unwrap_or_default();
    for r in records {
        let live = matches!(r.state.as_str(), "desired" | "installing" | "installed");
        let pending = live
            && local.contains_key(&r.plugin_slug)
            && device_uninstall_outbox::is_pending(
                state,
                Kind::Plugin,
                &r.plugin_slug,
                &r.installation_id.to_string(),
            );
        if pending {
            diff.events.push(SyncEvent::DeactivatePlugin {
                installation_id: r.installation_id,
                plugin_slug: r.plugin_slug.clone(),
            });
        }
    }
}

/// Drop the snapshot installs of plugins the user removed from this device
/// whose deactivation the backend has not confirmed yet.
fn drop_pending_installs(state: &AppState, diff: &mut PluginDiff) {
    diff.events.retain(|e| match e {
        SyncEvent::InstallPlugin {
            installation_id,
            plugin_slug,
            ..
        } => {
            let pending = device_uninstall_outbox::is_pending(
                state,
                Kind::Plugin,
                plugin_slug,
                &installation_id.to_string(),
            );
            if pending {
                info!(plugin_slug = %plugin_slug, "reconciler: plugin removed from this device; not reinstalled");
            }
            !pending
        }
        _ => true,
    });
}

/// The plugin was installed: remember its installation id.
pub(crate) fn installed(state: &AppState, plugin_slug: &str, installation_id: &str, version: &str) {
    if let Err(e) = governed_plugins::record(state, plugin_slug, installation_id, version) {
        warn!(plugin_slug, error = %format!("{e:#}"), "reconciler: could not record plugin installation");
    }
}

/// The plugin came out of this Mac: forget its installation id.
pub(crate) fn removed(state: &AppState, plugin_slug: &str) {
    if let Err(e) = governed_plugins::forget(state, plugin_slug) {
        warn!(plugin_slug, error = %format!("{e:#}"), "reconciler: could not forget plugin installation");
    }
}
