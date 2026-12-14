//! The user uninstall of a catalog skill from THIS device: the one
//! implementation behind `scenery skill uninstall` and the Mac app's Teams
//! Remove (`scenery local remove` under a full runner).
//!
//! 1. The backend's `deactivated` PATCH for this device's installation is
//!    queued in [`device_uninstall_outbox`] FIRST: from then on no snapshot
//!    reinstalls the skill. If it cannot be queued nothing is removed. A
//!    registry install whose row has no installation id is refused (it could
//!    not be queued, and the next snapshot would bring it back). A local
//!    install (`scenery skill install`, no registry row) has nothing to tell.
//! 2. A branch with edits the registry never got is copied to
//!    `<edits_root>/branches/<slug>/`; if that copy fails nothing is removed
//!    and the queued row is taken back.
//! 3. [`installer::uninstall_skill_by_user`] drops the install rows and the
//!    versioned layout and takes the skill out of every AI client on this Mac.
//!    If it fails the queued row is taken back. An own skill met on the way is
//!    returned for the caller (its archive goes through
//!    `own_uninstall_outbox`, which also deactivates it), and its device row
//!    is taken back.
//!
//! No network call is made here: the running daemon sends the PATCH on its
//! outbox tick. Nothing is deleted from the portal; the skill can be added
//! again there.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::{
    device_uninstall_outbox::{self, Kind},
    installer::{self, OwnSkillUninstall},
    state::AppState,
};
use std::path::{Path, PathBuf};

/// What the uninstall did.
#[derive(Debug)]
pub struct CatalogUninstall {
    pub version: String,
    /// This device's backend installation, when it had one.
    pub installation_id: Option<String>,
    /// An own (auto-managed) skill was torn down instead: the caller queues
    /// its archive.
    pub own: Option<OwnSkillUninstall>,
    /// Where unsynced branch edits were copied.
    pub edits_copied_to: Vec<PathBuf>,
}

/// Why nothing was removed.
#[derive(Debug)]
pub enum NotRemoved {
    /// No `installed_skills` row for this registry id.
    NotInstalled,
    /// The unsynced edits could not be copied first.
    EditsNotSaved(String),
    /// A registry install with no installation id: the portal could not be
    /// told, so nothing was removed.
    NoInstallationId,
    /// The deactivation could not be queued, so nothing was removed.
    NotQueued(String),
    /// The removal itself failed.
    Failed(anyhow::Error),
}

/// The registry URL the daemon signed in to (the newest sign-in), else the one
/// it last synced with, else the default.
pub fn signed_in_registry_url(conn: &Connection) -> String {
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

/// `~/Scenery-uninstall-<timestamp>`: where unsynced branch edits are copied.
pub fn edits_folder(home: &Path) -> PathBuf {
    home.join(format!(
        "Scenery-uninstall-{}",
        scenery_core::timefmt::now_rfc3339()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
    ))
}

/// Uninstall catalog skill `registry_id` from this device. See the module docs.
pub fn uninstall_for_user(
    state: &AppState,
    registry_id: &str,
    registry_url: &str,
    edits_root: &Path,
    source: &str,
) -> std::result::Result<CatalogUninstall, NotRemoved> {
    // The user uninstall removes the client projection through the hooks the
    // pusher registers (idempotent; the CLI registers them at start too).
    super::register_core_hooks();
    let row = read_install(state, registry_id).map_err(NotRemoved::Failed)?;
    let Some(row) = row else {
        return Err(NotRemoved::NotInstalled);
    };
    let installation_id = row.installation_id.filter(|i| !i.is_empty());
    if installation_id.is_none() && row.source.as_deref() == Some("registry") {
        return Err(NotRemoved::NoInstallationId);
    }
    let local = state.skill_local_name(registry_id);
    if let Some(iid) = &installation_id {
        device_uninstall_outbox::record(
            state,
            &device_uninstall_outbox::Entry::new(
                Kind::Skill,
                iid,
                registry_id,
                &local,
                registry_url,
            ),
        )
        .map_err(|e| NotRemoved::NotQueued(format!("{e:#}")))?;
    }
    let take_back = || {
        if let Some(iid) = &installation_id {
            let _ = device_uninstall_outbox::forget(state, Kind::Skill, iid);
        }
    };
    let mut edits_copied_to = Vec::new();
    for saved in super::skill_merge::save_unsynced_branch_edits(state, edits_root, Some(&local)) {
        match saved.copy_at {
            Some(at) => edits_copied_to.push(at),
            None => {
                take_back();
                return Err(NotRemoved::EditsNotSaved(saved.error.unwrap_or_default()));
            }
        }
    }
    let mut own = match installer::uninstall_skill_by_user(state, registry_id) {
        Ok(u) => u.and_then(|u| u.own),
        Err(e) => {
            take_back();
            return Err(NotRemoved::Failed(e));
        }
    };
    if let Some(o) = own.as_mut() {
        // The own-skill outbox archives and deactivates it.
        take_back();
        if o.installation_id.is_none() {
            o.installation_id = installation_id.clone();
        }
    }
    let version = row.version;
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_uninstalled".to_string(),
            payload: serde_json::json!({
                "skill_id": registry_id,
                "version": version,
                "source": source,
                "ts": scenery_core::timefmt::now_rfc3339(),
            }),
        },
    );
    Ok(CatalogUninstall {
        version,
        installation_id,
        own,
        edits_copied_to,
    })
}

struct InstallRow {
    version: String,
    installation_id: Option<String>,
    source: Option<String>,
}

/// The install row, if any.
fn read_install(state: &AppState, registry_id: &str) -> Result<Option<InstallRow>> {
    let conn = Connection::open(&state.db_path).context("open state DB")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .context("busy timeout")?;
    conn.query_row(
        "SELECT active_version, installation_id, source FROM installed_skills WHERE skill_id = ?1",
        [registry_id],
        |r| {
            Ok(InstallRow {
                version: r.get(0)?,
                installation_id: r.get(1)?,
                source: r.get(2)?,
            })
        },
    )
    .optional()
    .context("read installed_skills")
}
