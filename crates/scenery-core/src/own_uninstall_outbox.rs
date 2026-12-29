//! Durable outbox for user-uninstalled OWN skills (state.db, survives restarts).
//!
//! A user uninstall removes the skill locally at once, but the backend must also
//! archive the private copy and deactivate its installs. If that call cannot be
//! made (offline, dev box stopped) the backend keeps a live install row and a
//! reconnect snapshot would bring the skill back. So the uninstall writes a row
//! here FIRST:
//!
//! - the reconciler never derives an `Install` for a tombstoned skill from a
//!   snapshot ([`is_tombstoned`]);
//! - the daemon retries [`process`] with backoff until the backend confirms;
//!   the confirmed row then stays a tombstone for [`CONFIRMED_HOLD_SECS`] (a
//!   snapshot fetched before the archive still reads `installed` and must not
//!   bring the skill back), is never sent again, and is dropped after that
//!   (every later snapshot reads the archived skill `deactivated`);
//! - the row is also cleared by an explicit live `install` event (a portal
//!   Reinstall) and when the user recreates the folder and it is managed again.

use crate::{registry::RegistryClient, state::AppState};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};

/// Backoff: 30 s doubling per failed attempt, capped at one hour.
const BASE_BACKOFF_SECS: i64 = 30;
const MAX_BACKOFF_SECS: i64 = 3600;
/// How long a confirmed row keeps holding snapshot reinstalls.
pub const CONFIRMED_HOLD_SECS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Registry id of the private skill (`adam~pdf`, or its UUID).
    pub skill_id: String,
    /// Folder name on this device.
    pub local_slug: String,
    pub installation_id: Option<String>,
    pub local_edits: bool,
    pub registry_url: String,
    pub attempts: i64,
    pub next_try_at: i64,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn open(state: &AppState) -> Result<Connection> {
    let c = Connection::open(&state.db_path).context("own-uninstall outbox: open state DB")?;
    c.busy_timeout(std::time::Duration::from_secs(5))
        .context("own-uninstall outbox: busy timeout")?;
    Ok(c)
}

/// A row still holds when it is not confirmed, or was confirmed less than
/// [`CONFIRMED_HOLD_SECS`] ago. Every read applies this, so a row past its
/// hold reads as gone whether or not [`prune`] has deleted it yet.
const LIVE: &str = "(confirmed_at IS NULL OR confirmed_at > ?2)";

fn hold_cutoff() -> i64 {
    now_secs() - CONFIRMED_HOLD_SECS
}

/// Delete the rows confirmed long enough ago. Housekeeping only (the reads
/// already skip them): run once per retry tick, by [`due`].
fn prune_on(c: &Connection) {
    // Nearly every tick has nothing to delete: look first, so such a tick
    // starts no write transaction.
    let expired = c
        .prepare_cached(
            "SELECT 1 FROM own_uninstall_outbox \
             WHERE confirmed_at IS NOT NULL AND confirmed_at <= ?1 LIMIT 1",
        )
        .and_then(|mut st| st.exists([hold_cutoff()]))
        .unwrap_or(true);
    if !expired {
        return;
    }
    let _ = c.execute(
        "DELETE FROM own_uninstall_outbox WHERE confirmed_at IS NOT NULL AND confirmed_at <= ?1",
        [hold_cutoff()],
    );
}

/// Record (or refresh) a pending uninstall. Due immediately.
pub fn record(state: &AppState, e: &Entry) -> Result<()> {
    let c = open(state)?;
    // A row of this skill past its hold is gone: the new one starts afresh.
    c.execute(
        "DELETE FROM own_uninstall_outbox \
         WHERE skill_id = ?1 AND confirmed_at IS NOT NULL AND confirmed_at <= ?2",
        params![e.skill_id, hold_cutoff()],
    )?;
    c.execute(
        "INSERT INTO own_uninstall_outbox \
         (skill_id, local_slug, installation_id, local_edits, registry_url, created_at, attempts, next_try_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0) \
         ON CONFLICT(skill_id) DO UPDATE SET local_slug = ?2, installation_id = ?3, \
           local_edits = ?4, registry_url = ?5, attempts = 0, next_try_at = 0, \
           confirmed_at = NULL",
        params![
            e.skill_id,
            e.local_slug,
            e.installation_id,
            e.local_edits as i64,
            e.registry_url,
            now_secs()
        ],
    )?;
    Ok(())
}

/// Is the skill with registry id `skill_id` waiting for confirmation? Matches on
/// the registry id ONLY: a different skill that reuses the same local folder
/// name must not be skipped by the reconciler. Fail-open on a DB error would risk a resurrection, so errors count as `false`
/// only because the caller has nothing better; they are logged by the caller's
/// own DB use.
pub fn is_tombstoned(state: &AppState, skill_id: &str) -> bool {
    open(state)
        .map(|c| is_tombstoned_on(&c, skill_id))
        .unwrap_or(false)
}

/// [`is_tombstoned`] on a connection the caller already holds (one per
/// snapshot pass).
pub fn is_tombstoned_on(conn: &Connection, skill_id: &str) -> bool {
    conn.prepare_cached(&format!(
        "SELECT 1 FROM own_uninstall_outbox WHERE skill_id = ?1 AND {LIVE} LIMIT 1"
    ))
    .and_then(|mut st| st.exists(params![skill_id, hold_cutoff()]))
    .unwrap_or(false)
}

/// Drop the tombstone for `name` (registry id or folder name). True if one
/// existed (a row past its hold does not count: it was already gone).
pub fn clear(state: &AppState, name: &str) -> bool {
    open(state)
        .and_then(|c| {
            let live = c
                .prepare(&format!(
                    "SELECT 1 FROM own_uninstall_outbox \
                     WHERE (skill_id = ?1 OR local_slug = ?1) AND {LIVE} LIMIT 1"
                ))?
                .exists(params![name, hold_cutoff()])?;
            c.execute(
                "DELETE FROM own_uninstall_outbox WHERE skill_id = ?1 OR local_slug = ?1",
                [name],
            )?;
            Ok(live)
        })
        .unwrap_or(false)
}

/// Entries whose retry time has come. The retry loop calls this once per
/// tick, so it also deletes the rows past their hold (the tick's one prune).
pub fn due(state: &AppState) -> Vec<Entry> {
    let Ok(conn) = open(state) else {
        return vec![];
    };
    prune_on(&conn);
    let Ok(mut st) = conn.prepare(
        "SELECT skill_id, local_slug, installation_id, local_edits, registry_url, attempts, next_try_at \
         FROM own_uninstall_outbox WHERE next_try_at <= ?1 AND confirmed_at IS NULL \
         ORDER BY created_at",
    ) else {
        return vec![];
    };
    st.query_map([now_secs()], |r| {
        Ok(Entry {
            skill_id: r.get(0)?,
            local_slug: r.get(1)?,
            installation_id: r.get(2)?,
            local_edits: r.get::<_, i64>(3)? != 0,
            registry_url: r.get(4)?,
            attempts: r.get(5)?,
            next_try_at: r.get(6)?,
        })
    })
    .map(|it| it.flatten().collect())
    .unwrap_or_default()
}

/// The uninstall entry point for CLI and MCP: durably record the pending backend
/// call, then try it once. `Ok(true)` = the backend confirmed (the row is kept
/// a while as a tombstone, never sent again);
/// `Err` = it stays queued and the daemon retries with backoff, and the
/// reconciler will not reinstall the skill meanwhile.
pub fn submit(
    state: &AppState,
    registry_url: &str,
    own: &crate::installer::OwnSkillUninstall,
) -> Result<bool> {
    let e = Entry {
        skill_id: own.skill_id.clone(),
        local_slug: own.local_slug.clone(),
        installation_id: own.installation_id.clone(),
        local_edits: own.local_edits,
        registry_url: registry_url.to_string(),
        attempts: 0,
        next_try_at: 0,
    };
    record(state, &e)?;
    process(state, &e)
}

fn note_failure(state: &AppState, e: &Entry) {
    let attempts = e.attempts + 1;
    let backoff = (BASE_BACKOFF_SECS << attempts.clamp(0, 7)).min(MAX_BACKOFF_SECS);
    if let Ok(c) = open(state) {
        let _ = c.execute(
            "UPDATE own_uninstall_outbox SET attempts = ?2, next_try_at = ?3 WHERE skill_id = ?1",
            params![e.skill_id, attempts, now_secs() + backoff],
        );
    }
}

/// Tell the backend (archive + deactivate). Blocking: call from a blocking
/// context. On success the tombstone is cleared and `Ok(true)` returned; on
/// failure it stays, with backoff, and the error is returned. A backend that
/// predates the archive call (404/405/426) still needs the installation
/// deactivated, which is what stops a snapshot reinstall there.
pub fn process(state: &AppState, e: &Entry) -> Result<bool> {
    let client = RegistryClient::new(&e.registry_url).with_stored_auth(state);
    if let Ok(Some(d)) = state.get_sync_state("device_id") {
        client.set_device_id(d);
    }
    let result = (|| -> Result<()> {
        client.notify_own_skill_uninstalled(&e.skill_id, e.local_edits)?;
        if let Some(iid) = e.installation_id.as_deref().filter(|i| !i.is_empty()) {
            client.deactivate_installation(iid)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            // Keep the row as a tombstone for a while (see the module docs).
            if let Ok(c) = open(state) {
                let _ = c.execute(
                    "UPDATE own_uninstall_outbox SET confirmed_at = ?2 \
                     WHERE skill_id = ?1 AND confirmed_at IS NULL",
                    params![e.skill_id, now_secs()],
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
mod tests {
    use super::*;
    use mockito::Server;

    fn state(dir: &tempfile::TempDir) -> AppState {
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        AppState::bootstrap_in(root).unwrap()
    }

    fn entry(url: &str) -> Entry {
        Entry {
            skill_id: "adam~pdf".into(),
            local_slug: "pdf".into(),
            installation_id: Some("11111111-1111-4111-8111-111111111111".into()),
            local_edits: false,
            registry_url: url.into(),
            attempts: 0,
            next_try_at: 0,
        }
    }

    #[test]
    fn record_survives_a_restart_and_is_tombstoned_by_id_only() {
        let dir = tempfile::tempdir().unwrap();
        record(&state(&dir), &entry("http://x")).unwrap();
        let reopened = state(&dir); // a daemon restart
        assert!(is_tombstoned(&reopened, "adam~pdf"));
        assert!(
            !is_tombstoned(&reopened, "pdf"),
            "a folder name alone is not a tombstone"
        );
        assert!(
            !is_tombstoned(&reopened, "bob~pdf"),
            "another skill reusing the slug is not tombstoned"
        );
        assert!(!is_tombstoned(&reopened, "other"));
        assert_eq!(due(&reopened).len(), 1);
        assert!(clear(&reopened, "pdf"));
        assert!(!is_tombstoned(&reopened, "adam~pdf"));
    }

    #[test]
    fn mcp_style_uninstall_while_the_backend_is_unreachable_is_retried_later_and_archived() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        // Nothing listens on port 9: the first attempt fails but is queued.
        let dead = "http://127.0.0.1:9";
        crate::auth::save_tokens(&st, dead, "acc", "ref").unwrap();
        let own = crate::installer::OwnSkillUninstall {
            skill_id: "adam~pdf".into(),
            local_edits: true,
            local_slug: "pdf".into(),
            installation_id: Some("11111111-1111-4111-8111-111111111111".into()),
        };
        assert!(submit(&st, dead, &own).is_err());
        assert!(is_tombstoned(&st, "adam~pdf"), "still queued");
        assert!(due(&st).is_empty(), "backs off after a failure");

        // The backend comes back: the daemon retry (here: process) confirms.
        let mut server = Server::new();
        crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
        let archive = server
            .mock("POST", "/runner/skills/user-uninstall")
            .match_body(mockito::Matcher::PartialJson(
                serde_json::json!({"skill_id": "adam~pdf", "local_edits": true}),
            ))
            .with_status(200)
            .with_body(r#"{"archived":true,"skill_id":"adam~pdf","reason":null}"#)
            .create();
        let deactivate = server
            .mock(
                "PATCH",
                "/api/installations/11111111-1111-4111-8111-111111111111",
            )
            .match_body(mockito::Matcher::PartialJson(
                serde_json::json!({"state": "deactivated"}),
            ))
            .with_status(200)
            .with_body("{}")
            .create();
        let mut e = entry(&server.url());
        e.local_edits = true;
        assert!(process(&st, &e).unwrap());
        archive.assert();
        deactivate.assert();
        // A snapshot fetched before the archive still reads `installed`: the
        // confirmed row keeps holding it for a while, but is never re-sent.
        assert!(is_tombstoned(&st, "adam~pdf"), "held after confirmation");
        assert!(due(&st).is_empty(), "confirmed: never sent again");
        rusqlite::Connection::open(&st.db_path)
            .unwrap()
            .execute(
                "UPDATE own_uninstall_outbox SET confirmed_at = confirmed_at - ?1",
                [CONFIRMED_HOLD_SECS],
            )
            .unwrap();
        assert!(due(&st).is_empty());
        assert!(
            !is_tombstoned(&st, "adam~pdf"),
            "confirmed long enough ago: tombstone gone"
        );
    }

    fn rows(st: &AppState) -> i64 {
        rusqlite::Connection::open(&st.db_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM own_uninstall_outbox", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    #[test]
    fn the_prune_runs_once_per_tick_not_on_every_read() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        record(&st, &entry("http://x")).unwrap();
        rusqlite::Connection::open(&st.db_path)
            .unwrap()
            .execute(
                "UPDATE own_uninstall_outbox SET confirmed_at = ?1",
                [now_secs() - CONFIRMED_HOLD_SECS - 1],
            )
            .unwrap();
        // Reads (every snapshot record asks) see the row as gone but leave it.
        for _ in 0..3 {
            assert!(!is_tombstoned(&st, "adam~pdf"), "past its hold");
            let c = open(&st).unwrap();
            assert!(!is_tombstoned_on(&c, "adam~pdf"));
        }
        assert_eq!(rows(&st), 1, "a read never deletes");
        // The retry tick reads the due entries once: that deletes it.
        assert!(due(&st).is_empty());
        assert_eq!(rows(&st), 0, "the tick pruned it");
    }

    /// A tick with nothing past its hold starts no write transaction: it is
    /// not held up by another connection's write lock.
    #[test]
    fn a_tick_with_nothing_to_prune_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        record(&st, &entry("http://x")).unwrap();
        let mut lock = rusqlite::Connection::open(&st.db_path).unwrap();
        let tx = lock
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        let started = std::time::Instant::now();
        assert_eq!(due(&st).len(), 1);
        let took = started.elapsed();
        tx.rollback().unwrap();
        assert!(
            took < std::time::Duration::from_secs(2),
            "the tick waited {took:?} for a write lock"
        );
    }

    #[test]
    fn a_row_past_its_hold_is_not_cleared_twice_or_revived() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        record(&st, &entry("http://x")).unwrap();
        rusqlite::Connection::open(&st.db_path)
            .unwrap()
            .execute(
                "UPDATE own_uninstall_outbox SET confirmed_at = ?1",
                [now_secs() - CONFIRMED_HOLD_SECS - 1],
            )
            .unwrap();
        assert!(!clear(&st, "pdf"), "an expired row was already gone");
        assert_eq!(rows(&st), 0);
        // A new uninstall of the skill starts afresh.
        record(&st, &entry("http://x")).unwrap();
        record(&st, &entry("http://x")).unwrap();
        rusqlite::Connection::open(&st.db_path)
            .unwrap()
            .execute(
                "UPDATE own_uninstall_outbox SET confirmed_at = ?1",
                [now_secs() - CONFIRMED_HOLD_SECS - 1],
            )
            .unwrap();
        record(&st, &entry("http://x")).unwrap();
        assert!(is_tombstoned(&st, "adam~pdf"), "recorded again");
        assert_eq!(due(&st).len(), 1);
    }

    #[test]
    fn a_rejected_deactivate_keeps_the_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let mut server = Server::new();
        crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
        let _a = server
            .mock("POST", "/runner/skills/user-uninstall")
            .with_status(200)
            .with_body(r#"{"archived":true,"skill_id":"adam~pdf","reason":null}"#)
            .create();
        let _d = server
            .mock("PATCH", mockito::Matcher::Any)
            .with_status(500)
            .create();
        record(&st, &entry(&server.url())).unwrap();
        assert!(process(&st, &entry(&server.url())).is_err());
        assert!(is_tombstoned(&st, "adam~pdf"));
    }
}
