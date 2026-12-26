//! Teams Remove of a tool IT enabled for this device (`scenery local remove`
//! under a full runner): a catalog skill or an MCP server installed through
//! Scenery. It is the portal's per-device uninstall run from this Mac: the
//! tool leaves every AI client here, the `deactivated` PATCH is queued in
//! `device_uninstall_outbox` for the daemon to send (no network call here),
//! and the reconciler does not bring it back meanwhile. Nothing is deleted
//! from the portal.
//!
//! A tool IT blocked is refused (it is already out of the clients), as is a
//! tool with no installation on this device. Own skills go through
//! `own_remove.rs`.

use super::super::catalog_uninstall::{self, NotRemoved};
use super::{LocalOutcome, LocalResult};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::{
    device_uninstall_outbox::{self, Kind},
    state::AppState,
};
use std::path::Path;

/// The result message of a Teams Remove that worked.
pub const REMOVED: &str =
    "Removed from every AI client on this Mac. You can add it again from the Scenery portal.";

/// A blocked (revoked) tool is refused with this.
pub const BLOCKED: &str =
    "Your IT team blocked this tool, so it is already off on this Mac. Nothing was changed.";

/// A tool with no installation on this device is refused with this.
pub const NOT_INSTALLED: &str =
    "Scenery did not install this tool on this Mac, so there is nothing to remove here. Nothing was changed.";

/// A registry install with no installation id on this device is refused
/// with this: the portal could not be told, so it would come back.
pub const NO_INSTALLATION_ID: &str =
    "Scenery has no record of this tool's installation on this Mac, so the portal could not be told and it would come back. Remove it in the Scenery portal instead. Nothing was changed.";

fn same_home(home: &Path) -> bool {
    scenery_core::home::home_dir().as_deref() == Some(home)
}

fn wrong_home(id: &str) -> LocalResult {
    LocalResult::new(
        id,
        LocalOutcome::Failed,
        "The home folder does not match this user's; nothing was changed.",
    )
}

/// The registry id of the active catalog install behind folder `slug`: the
/// id mapped to the folder, the marker's id, or the folder name itself.
pub(super) fn catalog_registry_id(
    conn: &Connection,
    state: &AppState,
    slug: &str,
    marker_id: Option<&str>,
) -> Option<String> {
    let mut ids: Vec<String> = Vec::new();
    ids.extend(state.registry_name_for_local(slug));
    ids.extend(marker_id.map(str::to_string));
    ids.push(slug.to_string());
    for rid in ids {
        let active = conn
            .query_row(
                "SELECT 1 FROM installed_skills WHERE skill_id = ?1 \
                 AND current_status = 'active' AND COALESCE(deactivated, 0) = 0",
                [&rid],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some();
        if active && state.skill_local_name(&rid) == slug {
            return Some(rid);
        }
    }
    None
}

/// Remove catalog skill `slug` (already checked to be an active catalog
/// install that is not the user's own and not blocked).
pub(super) fn remove_catalog_skill(
    state: &AppState,
    home: &Path,
    id: &str,
    slug: &str,
    registry_id: &str,
) -> LocalResult {
    let masked = |t: String| super::paths::mask(home, &t);
    if !same_home(home) {
        return wrong_home(id);
    }
    let url = match Connection::open(&state.db_path) {
        Ok(c) => catalog_uninstall::signed_in_registry_url(&c),
        Err(e) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!(
                    "Could not open Scenery's state: {e}. Nothing was changed."
                )),
            )
        }
    };
    let edits = catalog_uninstall::edits_folder(home);
    let done = match catalog_uninstall::uninstall_for_user(
        state,
        registry_id,
        &url,
        &edits,
        "local_remove",
    ) {
        Ok(d) => d,
        Err(NotRemoved::NotInstalled) => {
            return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED)
        }
        Err(NotRemoved::EditsNotSaved(why)) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!(
                    "Your edits of {slug} were never uploaded and could not be copied first ({why}). Nothing was changed."
                )),
            )
        }
        Err(NotRemoved::NoInstallationId) => {
            return LocalResult::new(id, LocalOutcome::Refused, NO_INSTALLATION_ID)
        }
        Err(NotRemoved::NotQueued(e)) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!(
                    "Could not record the removal: {e}. Nothing was changed."
                )),
            )
        }
        Err(NotRemoved::Failed(e)) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!("Could not remove it: {e:#}.")),
            )
        }
    };
    let mut message = String::from(REMOVED);
    if let Some(note) = super::super::left_in_place_note(slug) {
        message = format!("Scenery no longer manages this skill. {note}");
    }
    if let Some(at) = done.edits_copied_to.first() {
        message.push_str(&masked(format!(
            " Your edits that were never uploaded were copied to {}.",
            at.display()
        )));
    }
    if let Some(own) = &done.own {
        // Not expected (the caller checked it is not own), but never drop it.
        let _ = scenery_core::own_uninstall_outbox::record(
            state,
            &scenery_core::own_uninstall_outbox::Entry {
                skill_id: own.skill_id.clone(),
                local_slug: own.local_slug.clone(),
                installation_id: own.installation_id.clone(),
                local_edits: own.local_edits,
                registry_url: url.clone(),
                attempts: 0,
                next_try_at: 0,
            },
        );
    }
    LocalResult::new(id, LocalOutcome::Removed, message)
}

/// The MCP server name in a Teams id `mcp:shared:<slug>`.
pub fn governed_mcp_slug(id: &str) -> Option<&str> {
    id.strip_prefix("mcp:shared:").filter(|s| !s.is_empty())
}

/// Remove an MCP server installed for this device through Scenery
/// (`mcp:shared:<slug>`, one `mcp_installations` row). The deactivation is
/// queued first, then the local teardown the daemon runs for IT's
/// `deactivate_mcp` (client config entry, row, `managed-mcp.json`). A running
/// stdio child is stopped by the daemon when it drains the outbox. If the
/// teardown fails part-way the queued deactivation makes the next sync finish
/// it.
pub fn remove_governed_mcp(state: &AppState, home: &Path, id: &str) -> LocalResult {
    let masked = |t: String| super::paths::mask(home, &t);
    let Some(slug) = governed_mcp_slug(id) else {
        return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED);
    };
    if !same_home(home) {
        return wrong_home(id);
    }
    let rows = match state.list_mcp_installs() {
        Ok(r) => r,
        Err(e) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!(
                    "Could not read Scenery's state: {e:#}. Nothing was changed."
                )),
            )
        }
    };
    let Some(row) = rows
        .into_iter()
        .find(|r| crate::mcp_server_slug(&r.mcp_server_name) == slug)
    else {
        return LocalResult::new(id, LocalOutcome::Refused, NOT_INSTALLED);
    };
    if scenery_core::revocation::is_any_version_revoked(state, "mcp_server", &row.mcp_server_id)
        .unwrap_or(false)
    {
        return LocalResult::new(id, LocalOutcome::Refused, BLOCKED);
    }
    // A plugin's MCP server comes out with its plugin, never on its own.
    if let Some(plugin) = Connection::open(&state.db_path).ok().and_then(|c| {
        scenery_core::governed_plugins::mcp_parent(&c, &row.mcp_server_id)
            .filter(|p| scenery_core::governed_plugins::get(&c, p).is_some())
    }) {
        return LocalResult::new(
            id,
            LocalOutcome::Refused,
            super::device_remove_plugin::part_of_plugin(&plugin),
        );
    }
    let url = match Connection::open(&state.db_path) {
        Ok(c) => catalog_uninstall::signed_in_registry_url(&c),
        Err(e) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!(
                    "Could not open Scenery's state: {e}. Nothing was changed."
                )),
            )
        }
    };
    // Queued first: from here on no snapshot reinstalls it, and a teardown
    // that fails part-way is finished by the deactivation the backend echoes.
    if let Err(e) = device_uninstall_outbox::record(
        state,
        &device_uninstall_outbox::Entry::new(
            Kind::Mcp,
            &row.installation_id,
            &row.mcp_server_id,
            slug,
            &url,
        ),
    ) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            masked(format!(
                "Could not record the removal: {e:#}. Nothing was changed."
            )),
        );
    }
    let pusher = super::super::ManagedPathsPusher::new(state);
    let no_live_backends = scenery_mcp::aggregator::BackendRegistry::new();
    if let Err(e) = crate::sync::reconciler::teardown_mcp_server_locally(
        &row.mcp_server_id,
        state,
        &no_live_backends,
        Some(&pusher),
    ) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            masked(format!(
                "Could not take it out of every AI client yet: {e:#}. The runner finishes the removal on its next sync."
            )),
        );
    }
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "mcp_uninstalled".to_string(),
            payload: serde_json::json!({
                "mcp_server_id": row.mcp_server_id,
                "source": "local_remove",
                "ts": scenery_core::timefmt::now_rfc3339(),
            }),
        },
    );
    LocalResult::new(id, LocalOutcome::Removed, REMOVED)
}
