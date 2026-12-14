//! Each snapshot settles the device-uninstall outbox before its install
//! events are derived (`scenery_core::device_uninstall_outbox::settle_snapshot`):
//! a record re-desired after the user's removal is a portal reinstall (its
//! row is dropped, so it installs and the PATCH is never sent); any other
//! snapshot verifies the row for the drain; a confirmed row's tombstone goes
//! once a snapshot shows the installation inactive. Blocking.

use super::sse_client::{InstallationRecord, McpInstallationRecord, PluginInstallationRecord};
use scenery_core::{
    device_uninstall_outbox::{settle_snapshot, Kind, SnapshotItem},
    state::AppState,
};
use tracing::{info, warn};

fn settle(state: &AppState, kind: Kind, items: Option<&[SnapshotItem]>) {
    match settle_snapshot(state, kind, items) {
        Ok(reinstalled) => {
            for iid in reinstalled {
                info!(kind = kind.as_str(), installation_id = %iid, "reconciler: portal reinstall after a removal on this device; the removal is dropped");
            }
        }
        // The rows stay as they were: still held, not verified.
        Err(e) => {
            warn!(kind = kind.as_str(), error = %format!("{e:#}"), "reconciler: could not settle pending device removals")
        }
    }
}

/// The snapshot's catalog skills (`skill_id` may be this device's folder name).
pub(crate) fn skills(state: &AppState, records: &[InstallationRecord]) {
    let items: Vec<SnapshotItem> = records
        .iter()
        .map(|r| SnapshotItem {
            ref_id: r.skill_id.clone(),
            installation_id: r.installation_id.to_string(),
            active: matches!(r.state.as_str(), "desired" | "installing" | "installed"),
            desired_at: r.desired_at.clone(),
        })
        .collect();
    settle(state, Kind::Skill, Some(&items));
}

/// The snapshot's MCP servers; `None` when it carried no list.
pub(crate) fn mcp(state: &AppState, records: Option<&[McpInstallationRecord]>) {
    let items: Option<Vec<SnapshotItem>> = records.map(|rs| {
        rs.iter()
            .map(|r| SnapshotItem {
                ref_id: r.mcp_server_id.to_string(),
                installation_id: r.installation_id.to_string(),
                active: matches!(
                    r.state.as_str(),
                    "desired" | "installing" | "installed" | "pending_approval"
                ),
                desired_at: r.desired_at.clone(),
            })
            .collect()
    });
    settle(state, Kind::Mcp, items.as_deref());
}

/// The snapshot's plugins; `None` when it carried none (an empty list is
/// also how an older backend says it has no plugin data).
pub(crate) fn plugins(state: &AppState, records: Option<&[PluginInstallationRecord]>) {
    let items: Option<Vec<SnapshotItem>> = records.map(|rs| {
        rs.iter()
            .map(|r| SnapshotItem {
                ref_id: r.plugin_slug.clone(),
                installation_id: r.installation_id.to_string(),
                active: matches!(r.state.as_str(), "desired" | "installing" | "installed"),
                desired_at: r.desired_at.clone(),
            })
            .collect()
    });
    settle(state, Kind::Plugin, items.as_deref());
}
