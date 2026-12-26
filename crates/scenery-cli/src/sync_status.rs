//! `scenery sync status`: the sync state and installation records in
//! `state.db`, printed as text or as JSON (`--json`, for the Mac app) from
//! the same report.
//!
//! Read-only: `state.db` is opened without creating any file and read in one
//! read transaction. A database that is missing, locked or unreadable is an
//! error (exit 1, plain words on stderr), never an empty report.
//!
//! ```json
//! {"schema": 1, "command": "sync_status", "sync_state": {"key": "value"},
//!  "installations": [{"skill_id": "...", "version": "...", "source": "...",
//!    "status": "deactivated|<current_status>", "installation_id": null,
//!    "installed_at": "..."}]}
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{bail, Result};
use rusqlite::Connection;
use serde::Serialize;

use crate::doctor::{Db, OpenErr};

#[derive(Debug, Serialize)]
pub(crate) struct InstallationRow {
    pub skill_id: String,
    pub version: String,
    pub source: String,
    /// `"deactivated"` when switched off, else the reconciler's status.
    pub status: String,
    pub installation_id: Option<String>,
    pub installed_at: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct SyncStatusReport {
    pub schema: u32,
    pub command: &'static str,
    pub sync_state: BTreeMap<String, String>,
    pub installations: Vec<InstallationRow>,
}

/// `sync_state` keys this command shows. An allow-list, so a key added later
/// (or one an older build left behind, such as the local MCP key or the drift
/// hash salt) stays hidden until it is listed here. One filter, so text and
/// JSON cannot differ. Hidden on purpose: `mcp_local_key` (a secret),
/// `drift_mcp_hash_salt` (keys the MCP drift hashes), `discoveries_upload_memo`
/// and `unmanaged_mcp_reported` (internal bookkeeping blobs).
const SHOWN_KEYS: &[&str] = &[
    "account_identity",
    "auto_manage_owner_namespace",
    "auto_manage_policy",
    "block_third_party_inference",
    "device_id",
    "device_revoked_at",
    "device_uuid",
    "last_event_id",
    "legacy_secrets_moved",
    "managed_paths_mode",
    "mcp_http_port",
    "mcp_user_id",
    "org_id",
    "registry_origin",
    "registry_url",
    "session_ended_registry",
    "sse_degraded_since",
    "user_revoked_at",
];

/// Per-item keys (`<prefix><slug, skill id or path>`) this command shows.
const SHOWN_PREFIXES: &[&str] = &[
    "branch_cleared:",
    "branch_uploaded_at:",
    "edit_upload_first_fail:",
    "edit_upload_now:",
    "local_handover_version:",
    "native_projection:",
    "strict_not_uploaded_warned:",
    "update_blocked:",
];

fn is_shown_key(key: &str) -> bool {
    SHOWN_KEYS.contains(&key)
        || SHOWN_PREFIXES
            .iter()
            .any(|p| key.len() > p.len() && key.starts_with(p))
}

/// Reads both tables from `conn`, with only the allow-listed keys and with the home
/// folder shown as `~` in every string. The caller keeps one read
/// transaction open around it.
pub(crate) fn collect(
    conn: &Connection,
    home: Option<&std::path::Path>,
) -> rusqlite::Result<SyncStatusReport> {
    let mask = |t: String| match home {
        Some(h) => crate::status::mask_home(h, &t),
        None => t,
    };
    let sync_state = {
        let mut stmt = conn.prepare("SELECT key, value FROM sync_state ORDER BY key")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(k, _)| is_shown_key(k))
            .map(|(k, v)| (mask(k), mask(v)))
            .collect::<BTreeMap<_, _>>()
    };

    // The newer columns (installation_id, source, deactivated) may be NULL on
    // older rows; the defaults below keep those readable.
    let installations = {
        let mut stmt = conn.prepare(
            "SELECT skill_id, active_version, COALESCE(source, 'local'), \
             installation_id, COALESCE(deactivated, 0), current_status, installed_at \
             FROM installed_skills ORDER BY skill_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let deactivated = row.get::<_, i64>(4)? != 0;
            let current: String = row.get(5)?;
            Ok(InstallationRow {
                skill_id: mask(row.get(0)?),
                version: mask(row.get(1)?),
                source: mask(row.get(2)?),
                status: if deactivated {
                    "deactivated".to_string()
                } else {
                    mask(current)
                },
                installation_id: row.get::<_, Option<String>>(3)?.map(mask),
                installed_at: mask(row.get(6)?),
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    Ok(SyncStatusReport {
        schema: 1,
        command: "sync_status",
        sync_state,
        installations,
    })
}

/// The table and headings `scenery sync status` has always printed.
pub(crate) fn render_text(r: &SyncStatusReport) -> String {
    let mut out = String::from("=== Sync State ===\n");
    if r.sync_state.is_empty() {
        out.push_str("  (no sync state — daemon may not be registered yet)\n");
    } else {
        for (k, v) in &r.sync_state {
            let _ = writeln!(out, "  {k}: {v}");
        }
    }
    out.push_str("\n=== Installation Records ===\n");
    if r.installations.is_empty() {
        out.push_str("  (no installations)\n");
        return out;
    }
    let _ = writeln!(
        out,
        "{:<30} {:<10} {:<10} {:<12} {:<38}",
        "SKILL ID", "VERSION", "SOURCE", "STATUS", "INSTALLATION ID"
    );
    let _ = writeln!(out, "{}", "-".repeat(105));
    for row in &r.installations {
        let iid = row.installation_id.as_deref().unwrap_or("(local)");
        let _ = writeln!(
            out,
            "{:<30} {:<10} {:<10} {:<12} {:<38}",
            row.skill_id, row.version, row.source, row.status, iid
        );
        if !row.installed_at.is_empty() {
            let _ = writeln!(out, "  installed_at: {}", row.installed_at);
        }
    }
    out
}

/// Opens `state.db` in `root` read-only, reads it in one transaction and
/// collects the report.
pub(crate) fn collect_in(
    root: &camino::Utf8Path,
    home: Option<&std::path::Path>,
    busy: std::time::Duration,
) -> Result<SyncStatusReport> {
    let db = match Db::open_with(root, busy) {
        Ok(db) => db,
        Err(OpenErr::Missing) => bail!("Scenery has no local data yet (state.db is missing)"),
        Err(OpenErr::Busy) => {
            bail!("Scenery's data is busy right now (state.db is locked); try again in a moment")
        }
        Err(OpenErr::Bad(_)) => bail!("could not read Scenery's data (state.db)"),
    };
    collect(db.conn(), home).map_err(|e| {
        if crate::doctor::is_busy(&e) {
            anyhow::anyhow!(
                "Scenery's data is busy right now (state.db is locked); try again in a moment"
            )
        } else {
            anyhow::anyhow!("could not read Scenery's data (state.db)")
        }
    })
}

pub(crate) fn run(json: bool) -> Result<()> {
    let root = scenery_core::state::AppState::resolve_root_dir()
        .map_err(|_| anyhow::anyhow!("could not find Scenery's data folder"))?;
    let report = collect_in(
        &root,
        scenery_core::home::home_dir().as_deref(),
        std::time::Duration::from_secs(2),
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render_text(&report));
    }
    Ok(())
}

#[cfg(test)]
#[path = "sync_status_tests.rs"]
mod sync_status_tests;
