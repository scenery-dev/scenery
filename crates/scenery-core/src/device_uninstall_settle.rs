//! What a sync snapshot means for the device-uninstall outbox (see the parent
//! module): portal reinstalls drop their rows, other rows are verified, and
//! confirmed tombstones go once a snapshot shows the installation inactive.

use super::{
    drop_other_pairings_in, now_secs, open, Kind, TOMBSTONE_SETTLE_SECS, TOMBSTONE_TTL_SECS,
};
use crate::state::AppState;
use anyhow::{Context, Result};
use rusqlite::params;

/// One record of a snapshot list, as the outbox needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotItem {
    /// Registry skill id (or this device's folder name), MCP server id, or
    /// plugin slug.
    pub ref_id: String,
    pub installation_id: String,
    /// `desired`, `installing` or `installed` (MCP: also `pending_approval`).
    pub active: bool,
    /// The backend row's `desired_at`; `None` from a backend that does not
    /// send it.
    pub desired_at: Option<String>,
}

struct Row {
    installation_id: String,
    ref_id: String,
    local_name: String,
    created_at: i64,
    generation: Option<String>,
    confirmed_at: Option<i64>,
}

/// Is a snapshot record re-desired after the removal recorded in a row?
///
/// The rule: the record's `desired_at` is strictly newer than the removed
/// installation's `desired_at` (`generation`, server clock on both sides).
/// When the removed installation's `desired_at` was never seen (removed before
/// any snapshot carried it), the record counts as a reinstall when its
/// `desired_at` is at or after the second the removal was recorded (device
/// clock): an order that cannot be told for certain is read as the portal's
/// explicit reinstall. A record with no `desired_at` (an older backend) is
/// never a reinstall.
pub fn is_reinstall(
    desired_at: Option<&str>,
    generation: Option<&str>,
    removed_at_secs: i64,
) -> bool {
    let Some(d) = desired_at.and_then(crate::timefmt::parse_rfc3339) else {
        return false;
    };
    match generation.and_then(crate::timefmt::parse_rfc3339) {
        Some(g) => d > g,
        None => d.unix_timestamp() >= removed_at_secs,
    }
}

/// Settle the rows of `kind` against a snapshot list (`None`: the snapshot
/// carried no list for this kind, so nothing is known beyond "a snapshot was
/// applied"). Blocking. Also records each active installation's `desired_at`
/// and drops rows of an earlier pairing. Returns the ids of the rows a
/// reinstall dropped.
pub fn settle_snapshot(
    state: &AppState,
    kind: Kind,
    items: Option<&[SnapshotItem]>,
) -> Result<Vec<String>> {
    let mut conn = open(state)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    drop_other_pairings_in(&tx)?;
    for it in items.unwrap_or_default() {
        if let (true, Some(d)) = (it.active, it.desired_at.as_deref()) {
            tx.execute(
                "INSERT INTO install_generations (kind, installation_id, desired_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(kind, installation_id) DO UPDATE SET desired_at = ?3",
                params![kind.as_str(), it.installation_id, d],
            )?;
        }
    }
    let rows = read_rows(&tx, kind)?;
    let now = now_secs();
    let mut reinstalled = Vec::new();
    for row in rows {
        let action = match items {
            None => Action::Verify,
            Some(list) => decide(&row, list),
        };
        let iid = row.installation_id.as_str();
        match action {
            Action::Reinstalled => {
                tx.execute(
                    "DELETE FROM device_uninstall_outbox WHERE kind = ?1 AND installation_id = ?2",
                    params![kind.as_str(), iid],
                )?;
                reinstalled.push(row.installation_id.clone());
            }
            Action::Verify if row.confirmed_at.is_none() => {
                tx.execute(
                    "UPDATE device_uninstall_outbox SET verified = 1 \
                     WHERE kind = ?1 AND installation_id = ?2",
                    params![kind.as_str(), iid],
                )?;
            }
            Action::Verify => {}
            Action::Gone => {
                let settled = row
                    .confirmed_at
                    .is_some_and(|c| now - c >= TOMBSTONE_SETTLE_SECS);
                let sql = if settled {
                    "DELETE FROM device_uninstall_outbox WHERE kind = ?1 AND installation_id = ?2"
                } else {
                    "UPDATE device_uninstall_outbox SET verified = 1 \
                     WHERE kind = ?1 AND installation_id = ?2 AND confirmed_at IS NULL"
                };
                tx.execute(sql, params![kind.as_str(), iid])?;
            }
        }
    }
    tx.execute(
        "DELETE FROM device_uninstall_outbox WHERE confirmed_at IS NOT NULL AND confirmed_at <= ?1",
        [now - TOMBSTONE_TTL_SECS],
    )?;
    tx.commit().context("device-uninstall outbox: settle")?;
    Ok(reinstalled)
}

enum Action {
    /// A portal reinstall: drop the row, never send the PATCH.
    Reinstalled,
    /// The snapshot still shows the removed installation: keep holding it,
    /// and a pending row may now be sent.
    Verify,
    /// The snapshot shows the installation inactive or not at all.
    Gone,
}

fn decide(row: &Row, list: &[SnapshotItem]) -> Action {
    match list
        .iter()
        .find(|i| i.installation_id == row.installation_id)
    {
        Some(it) if it.active => {
            if is_reinstall(
                it.desired_at.as_deref(),
                row.generation.as_deref(),
                row.created_at,
            ) {
                Action::Reinstalled
            } else {
                Action::Verify
            }
        }
        Some(_) => Action::Gone,
        // Another installation of the same tool (the removed one went away
        // and a new one was made): a reinstall.
        None if list
            .iter()
            .any(|i| i.active && (i.ref_id == row.ref_id || i.ref_id == row.local_name)) =>
        {
            Action::Reinstalled
        }
        None => Action::Gone,
    }
}

fn read_rows(conn: &rusqlite::Connection, kind: Kind) -> Result<Vec<Row>> {
    let mut st = conn.prepare(
        "SELECT installation_id, ref_id, local_name, created_at, generation, confirmed_at \
         FROM device_uninstall_outbox WHERE kind = ?1",
    )?;
    let rows = st
        .query_map([kind.as_str()], |r| {
            Ok(Row {
                installation_id: r.get(0)?,
                ref_id: r.get(1)?,
                local_name: r.get(2)?,
                created_at: r.get(3)?,
                generation: r.get(4)?,
                confirmed_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
