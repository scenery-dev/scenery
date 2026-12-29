//! Durable outbox for catalog skills, MCP servers and plugins the user
//! removed from this device (state.db, survives restarts).
//!
//! A per-device uninstall (Teams Remove, `scenery skill uninstall`) takes the
//! tool out of every AI client at once, with no network call. The backend
//! still has to hear that this device's installation is `deactivated`, or a
//! later snapshot would bring the tool back. So the uninstall writes a row here
//! (before it tears anything down):
//!
//! - every snapshot is settled against the rows first ([`settle_snapshot`]):
//!   a record re-desired after the removal (its `desired_at` is newer than the
//!   removed installation's, see [`is_reinstall`]) is a portal reinstall and
//!   drops the row, so the PATCH is never sent; any other snapshot marks the
//!   row `verified`;
//! - the reconciler never derives an install for a row still there
//!   ([`is_pending`]);
//! - the daemon sends [`process`] for verified rows only (so a reinstall made
//!   while this device was offline is seen before the PATCH could undo it),
//!   on its existing outbox tick, with backoff. Once the backend confirms, the
//!   row stays as a tombstone (a snapshot fetched before the PATCH still reads
//!   `installed`) until a snapshot shows the installation inactive at least
//!   [`TOMBSTONE_SETTLE_SECS`] after the confirmation, or for
//!   [`TOMBSTONE_TTL_SECS`] at most;
//! - an explicit live install event (a portal reinstall) clears it ([`clear`]);
//! - a row of an earlier pairing (another `device_id`) is dropped.
//!
//! Own skills use `own_uninstall_outbox` (it also archives the private copy).

use crate::{registry::RegistryClient, state::AppState};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

#[path = "device_uninstall_settle.rs"]
mod settle;
pub use settle::{is_reinstall, settle_snapshot, SnapshotItem};

/// Backoff: 30 s doubling per failed attempt, capped at one hour (the same
/// schedule as the own-skill outbox).
const BASE_BACKOFF_SECS: i64 = 30;
const MAX_BACKOFF_SECS: i64 = 3600;
/// A confirmed row is dropped by a snapshot showing the installation inactive
/// only this long after the confirmation (an older in-flight snapshot cannot
/// be applied that late).
pub const TOMBSTONE_SETTLE_SECS: i64 = 120;
/// A confirmed row is dropped after this long whatever the snapshots say.
pub const TOMBSTONE_TTL_SECS: i64 = 24 * 3600;
/// How long a write waits for the daemon's own writes to finish.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Attempts of a [`clear`] that meets a locked database.
const CLEAR_ATTEMPTS: u32 = 3;

/// What was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A catalog skill: `PATCH /api/installations/{id}`.
    Skill,
    /// An MCP server: `PATCH /api/mcp-installations/{id}`.
    Mcp,
    /// A catalog plugin: `PATCH /api/plugin-installations/{id}/state` (the
    /// backend deactivates the plugin's child skill and MCP rows with it).
    Plugin,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::Mcp => "mcp",
            Kind::Plugin => "plugin",
        }
    }

    fn parse(s: &str) -> Option<Kind> {
        match s {
            "skill" => Some(Kind::Skill),
            "mcp" => Some(Kind::Mcp),
            "plugin" => Some(Kind::Plugin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// The backend's installation id for this device.
    pub installation_id: String,
    /// Registry skill id, the MCP server id, or the plugin slug.
    pub ref_id: String,
    /// The skill's folder name, the MCP server's aggregator key, or the
    /// plugin slug.
    pub local_name: String,
    pub registry_url: String,
    pub attempts: i64,
    pub next_try_at: i64,
    /// The backend `desired_at` of the removed installation; `None` = take the
    /// one the last snapshot carried (`install_generations`), if any.
    pub generation: Option<String>,
}

impl Entry {
    /// A new entry, due at once.
    pub fn new(
        kind: Kind,
        installation_id: &str,
        ref_id: &str,
        local_name: &str,
        registry_url: &str,
    ) -> Entry {
        Entry {
            kind,
            installation_id: installation_id.to_string(),
            ref_id: ref_id.to_string(),
            local_name: local_name.to_string(),
            registry_url: registry_url.to_string(),
            attempts: 0,
            next_try_at: 0,
            generation: None,
        }
    }
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Open state.db for the outbox. Every connection waits [`BUSY_TIMEOUT`] for
/// the daemon's writes instead of failing at once with SQLITE_BUSY.
pub(crate) fn open(state: &AppState) -> Result<Connection> {
    let c = Connection::open(&state.db_path).context("device-uninstall outbox: open state DB")?;
    c.busy_timeout(BUSY_TIMEOUT)
        .context("device-uninstall outbox: busy timeout")?;
    Ok(c)
}

fn current_device_id(conn: &Connection) -> Option<String> {
    conn.query_row(
        "SELECT value FROM sync_state WHERE key = 'device_id'",
        [],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .filter(|d| !d.is_empty())
}

/// Record (or refresh) a pending deactivation. Due once a snapshot has
/// verified it.
pub fn record(state: &AppState, e: &Entry) -> Result<()> {
    let conn = open(state)?;
    let generation = match &e.generation {
        Some(g) => Some(g.clone()),
        None => conn
            .query_row(
                "SELECT desired_at FROM install_generations WHERE kind = ?1 AND installation_id = ?2",
                params![e.kind.as_str(), e.installation_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .context("device-uninstall outbox: read generation")?,
    };
    conn.execute(
        "INSERT INTO device_uninstall_outbox \
         (kind, installation_id, ref_id, local_name, registry_url, created_at, attempts, \
          next_try_at, generation, device_id, verified, confirmed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, ?7, ?8, 0, NULL) \
         ON CONFLICT(kind, installation_id) DO UPDATE SET ref_id = ?3, local_name = ?4, \
           registry_url = ?5, created_at = ?6, attempts = 0, next_try_at = 0, \
           generation = ?7, device_id = ?8, verified = 0, confirmed_at = NULL",
        params![
            e.kind.as_str(),
            e.installation_id,
            e.ref_id,
            e.local_name,
            e.registry_url,
            now_secs(),
            generation,
            current_device_id(&conn),
        ],
    )
    .context("device-uninstall outbox: record")?;
    Ok(())
}

/// Take back exactly this row (a removal that changed nothing). True if it
/// existed. Never touches another row of the same tool.
pub fn forget(state: &AppState, kind: Kind, installation_id: &str) -> Result<bool> {
    Ok(open(state)?
        .execute(
            "DELETE FROM device_uninstall_outbox WHERE kind = ?1 AND installation_id = ?2",
            params![kind.as_str(), installation_id],
        )
        .context("device-uninstall outbox: forget")?
        > 0)
}

/// Is a deactivation of this tool waiting for the backend, or confirmed but
/// not yet seen in a snapshot? Matches the registry/server id or the
/// installation id. A database that cannot be read answers `true`: a
/// reinstall waits for the next pass rather than bringing back a tool the
/// user removed.
pub fn is_pending(state: &AppState, kind: Kind, ref_id: &str, installation_id: &str) -> bool {
    match open(state) {
        Ok(c) => is_pending_on(&c, kind, ref_id, installation_id),
        Err(_) => true,
    }
}

/// [`is_pending`] on a connection the caller already holds (one per snapshot
/// pass). A read error answers `true`, as there.
pub fn is_pending_on(conn: &Connection, kind: Kind, ref_id: &str, installation_id: &str) -> bool {
    conn.prepare_cached(
        "SELECT 1 FROM device_uninstall_outbox \
         WHERE kind = ?1 AND (ref_id = ?2 OR installation_id = ?3) LIMIT 1",
    )
    .and_then(|mut st| st.exists(params![kind.as_str(), ref_id, installation_id]))
    .unwrap_or(true)
}

/// A live install event of this tool (a portal reinstall): drop every row of
/// it, so its PATCH is never sent, and forget the installation's last seen
/// `desired_at` (the reinstall is a newer one the next snapshot brings). True
/// if a row existed. Retries a locked database; `Err` means the rows may
/// still be there, and the caller must not install (the next snapshot sees
/// the reinstall and settles it).
pub fn clear(state: &AppState, kind: Kind, ref_id: &str, installation_id: &str) -> Result<bool> {
    let mut last = None;
    for _ in 0..CLEAR_ATTEMPTS {
        match clear_once(state, kind, ref_id, installation_id) {
            Ok(found) => return Ok(found),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("device-uninstall outbox: clear")))
}

fn clear_once(state: &AppState, kind: Kind, ref_id: &str, installation_id: &str) -> Result<bool> {
    let mut conn = open(state)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let n = tx.execute(
        "DELETE FROM device_uninstall_outbox WHERE kind = ?1 AND (ref_id = ?2 OR installation_id = ?3)",
        params![kind.as_str(), ref_id, installation_id],
    )?;
    tx.execute(
        "DELETE FROM install_generations WHERE kind = ?1 AND installation_id = ?2",
        params![kind.as_str(), installation_id],
    )?;
    tx.commit()?;
    Ok(n > 0)
}

/// Drop rows recorded under another pairing (a re-pair or another account
/// made this device a new backend device, so their installation ids are not
/// this device's any more and the PATCH would never be accepted). Rows with
/// no device id, or while none is known, are kept.
pub fn drop_other_pairings(state: &AppState) -> Result<usize> {
    let conn = open(state)?;
    drop_other_pairings_in(&conn)
}

pub(crate) fn drop_other_pairings_in(conn: &Connection) -> Result<usize> {
    let Some(current) = current_device_id(conn) else {
        return Ok(0);
    };
    conn.execute(
        "DELETE FROM device_uninstall_outbox WHERE device_id IS NOT NULL AND device_id != ?1",
        [current],
    )
    .context("device-uninstall outbox: drop other pairings")
}

/// Verified, unconfirmed entries of this pairing whose retry time has come,
/// oldest first. Also drops other pairings' rows and expired tombstones.
pub fn due(state: &AppState) -> Vec<Entry> {
    let Ok(conn) = open(state) else {
        return vec![];
    };
    // Nearly every tick finds the outbox empty: then there is nothing to
    // drop or send, and no write transaction is started.
    let empty = conn
        .query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM device_uninstall_outbox)",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if empty {
        return vec![];
    }
    let _ = drop_other_pairings_in(&conn);
    let _ = conn.execute(
        "DELETE FROM device_uninstall_outbox WHERE confirmed_at IS NOT NULL AND confirmed_at <= ?1",
        [now_secs() - TOMBSTONE_TTL_SECS],
    );
    let Ok(mut st) = conn.prepare(
        "SELECT kind, installation_id, ref_id, local_name, registry_url, attempts, next_try_at, \
           generation \
         FROM device_uninstall_outbox \
         WHERE next_try_at <= ?1 AND verified = 1 AND confirmed_at IS NULL ORDER BY created_at",
    ) else {
        return vec![];
    };
    let rows = st.query_map([now_secs()], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Entry {
                kind: Kind::Skill,
                installation_id: r.get(1)?,
                ref_id: r.get(2)?,
                local_name: r.get(3)?,
                registry_url: r.get(4)?,
                attempts: r.get(5)?,
                next_try_at: r.get(6)?,
                generation: r.get(7)?,
            },
        ))
    });
    let mut out = Vec::new();
    for (kind, mut e) in rows.into_iter().flatten().flatten() {
        if let Some(k) = Kind::parse(&kind) {
            e.kind = k;
            out.push(e);
        }
    }
    out
}

fn note_failure(state: &AppState, e: &Entry) {
    let attempts = e.attempts + 1;
    let backoff = (BASE_BACKOFF_SECS << attempts.clamp(0, 7)).min(MAX_BACKOFF_SECS);
    if let Ok(c) = open(state) {
        let _ = c.execute(
            "UPDATE device_uninstall_outbox SET attempts = ?3, next_try_at = ?4 \
             WHERE kind = ?1 AND installation_id = ?2",
            params![
                e.kind.as_str(),
                e.installation_id,
                attempts,
                now_secs() + backoff
            ],
        );
    }
}

/// Is this row still waiting to be sent (not cleared by a reinstall, not
/// confirmed, verified)? Read right before the PATCH.
fn still_due(state: &AppState, e: &Entry) -> Result<bool> {
    Ok(open(state)?
        .query_row(
            "SELECT 1 FROM device_uninstall_outbox WHERE kind = ?1 AND installation_id = ?2 \
               AND verified = 1 AND confirmed_at IS NULL",
            params![e.kind.as_str(), e.installation_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Send the `deactivated` PATCH. Blocking: call from a blocking context. The
/// row is read again first: one a reinstall cleared meanwhile is not sent
/// (`Ok(false)`). On success the row becomes a tombstone and `Ok(true)` is
/// returned; on failure it stays, with backoff, and the error is returned.
pub fn process(state: &AppState, e: &Entry) -> Result<bool> {
    if !still_due(state, e)? {
        return Ok(false);
    }
    let client = RegistryClient::new(&e.registry_url).with_stored_auth(state);
    if let Ok(Some(d)) = state.get_sync_state("device_id") {
        client.set_device_id(d);
    }
    let sent = match e.kind {
        Kind::Skill => client.deactivate_installation(&e.installation_id),
        Kind::Mcp => client.deactivate_mcp_installation(&e.installation_id),
        Kind::Plugin => client.deactivate_plugin_installation(&e.installation_id),
    };
    match sent {
        Ok(()) => {
            if let Ok(c) = open(state) {
                let _ = c.execute(
                    "UPDATE device_uninstall_outbox SET confirmed_at = ?3 \
                     WHERE kind = ?1 AND installation_id = ?2 AND confirmed_at IS NULL",
                    params![e.kind.as_str(), e.installation_id, now_secs()],
                );
            }
            Ok(true)
        }
        Err(err) => {
            note_failure(state, e);
            Err(err)
        }
    }
}

#[cfg(test)]
#[path = "device_uninstall_outbox_tests.rs"]
mod tests;
