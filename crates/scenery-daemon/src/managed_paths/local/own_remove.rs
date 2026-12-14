//! Remove one of the user's OWN skills from this Mac while a full runner
//! manages it (`scenery local remove`, the Mac app's Remove in Teams mode).
//!
//! Who may: the same rule as turn off ([`super::own_toggle::may_remove`]): a
//! skill whose sync view says `own`, or an own skill the user turned off here.
//! Every other skill is `Refused` and nothing changes.
//!
//! What it does: nothing of its own. It is the user uninstall that
//! `scenery skill uninstall` and the MCP `scenery_uninstall` tool run:
//!
//! 1. [`own_uninstall::uninstall_projection_detailed`] removes the skill from
//!    every AI client on this Mac (`~/.agents/skills/<slug>`, the Claude Code
//!    and Antigravity links, the marker row; a turned-off skill's parked tree
//!    instead), keeping a `removed-own` backup when the tree holds edits that
//!    were never uploaded (a handed-over skill: a whole-tree backup). If that
//!    backup fails nothing is removed.
//! 2. [`installer::uninstall_skill_by_user`] drops the registry install rows
//!    and versioned layout, when there is an install for the skill's registry
//!    id that maps to this folder.
//! 3. The backend archive of the private copy (and the deactivation of its
//!    install) is queued in the uninstall outbox
//!    ([`own_uninstall_outbox::record`]). The running daemon sends it and
//!    retries until the backend confirms; meanwhile the reconciler does not
//!    reinstall the skill. This command makes no network call. The archived
//!    copy can be added again from the portal.

use super::super::own_uninstall;
use super::{LocalOutcome, LocalResult};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::{installer, own_uninstall_outbox, state::AppState};
use std::path::Path;

/// The registry URL the daemon signed in to (the newest sign-in), else the
/// one it last synced with, else the default.
fn registry_url(conn: &Connection) -> String {
    let text = |sql: &str| {
        conn.query_row(sql, [], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
    };
    text("SELECT registry_url FROM auth_tokens ORDER BY saved_at DESC LIMIT 1")
        .or_else(|| text("SELECT value FROM sync_state WHERE key = 'registry_url'"))
        .unwrap_or_else(|| scenery_core::DEFAULT_REGISTRY_URL.to_string())
}

/// Run the user uninstall of own skill `slug` (already checked to be the
/// user's own). See the module docs.
pub(super) fn remove(state: &AppState, home: &Path, id: &str, slug: &str) -> LocalResult {
    let masked = |t: String| super::paths::mask(home, &t);
    // The removal itself resolves the client folders from `HOME`; it must be
    // the home the caller checked.
    if dirs::home_dir().as_deref() != Some(home) {
        return LocalResult::new(
            id,
            LocalOutcome::Failed,
            "The home folder does not match this user's; nothing was changed.",
        );
    }
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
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
    let (removed, own) = match own_uninstall::uninstall_projection_detailed(state, slug) {
        Ok(done) => done,
        Err(e) => {
            return LocalResult::new(
                id,
                LocalOutcome::Failed,
                masked(format!("Could not remove it: {e:#}. Nothing was changed.")),
            )
        }
    };
    // The registry install behind this folder: its rows and versioned layout
    // go too, through the same user uninstall (its own projection removal
    // finds nothing left). Only an install whose registry id maps to this
    // folder, so another folder is never touched.
    let registry_id = own
        .as_ref()
        .map(|o| o.skill_id.clone())
        .or_else(|| state.registry_name_for_local(slug));
    let install: Option<Option<String>> = registry_id.as_deref().and_then(|rid| {
        conn.query_row(
            "SELECT installation_id FROM installed_skills WHERE skill_id = ?1",
            [rid],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .ok()
        .flatten()
    });
    if let (Some(rid), Some(_)) = (registry_id.as_deref(), &install) {
        if state.skill_local_name(rid) == slug {
            if let Err(e) = installer::uninstall_skill_by_user(state, rid) {
                tracing::warn!(slug, error = %e, "local remove: could not drop the registry install rows");
            }
        }
    }
    let Some(mut own) = own else {
        return if removed {
            LocalResult::new(id, LocalOutcome::Removed, "Removed from this Mac.")
        } else {
            LocalResult::new(
                id,
                LocalOutcome::NotFound,
                "Scenery found nothing of this skill to remove; nothing was changed.",
            )
        };
    };
    if own.installation_id.is_none() {
        own.installation_id = install.flatten().filter(|i| !i.is_empty());
    }
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_uninstalled".to_string(),
            payload: serde_json::json!({
                "skill_id": own.skill_id,
                "source": "local_remove",
                "ts": scenery_core::timefmt::now_rfc3339(),
            }),
        },
    );
    let mut message = String::from(
        "Removed from every AI client on this Mac. You can add it again from the Scenery portal.",
    );
    if own.local_edits {
        message.push_str(" Edits that were never uploaded were kept in Scenery's backups.");
    }
    let queued = own_uninstall_outbox::record(
        state,
        &own_uninstall_outbox::Entry {
            skill_id: own.skill_id.clone(),
            local_slug: own.local_slug.clone(),
            installation_id: own.installation_id.clone(),
            local_edits: own.local_edits,
            registry_url: registry_url(&conn),
            attempts: 0,
            next_try_at: 0,
        },
    );
    if let Err(e) = queued {
        tracing::warn!(slug, error = %e, "local remove: could not queue the portal update");
        message.push_str(&masked(format!(
            " The portal could not be told yet ({e:#}); remove it there too, or it may come back."
        )));
    }
    LocalResult::new(id, LocalOutcome::Removed, message)
}
