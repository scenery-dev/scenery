use crate::{
    registry::{AuditEventPayload, AuditUpload, RegistryClient},
    state::AppState,
};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tracing::{debug, warn};

/// A single audit event to be recorded and (eventually) uploaded to the registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Category of event (e.g. `"tool_called"`, `"unmanaged_server_detected"`).
    pub event_type: String,
    /// Arbitrary JSON payload carrying event-specific fields.
    pub payload: serde_json::Value,
}

/// Abstraction over the audit buffer backend.
///
/// M0: `NoOpAuditBuffer` — events are accepted and silently dropped.
/// M1: `SqliteAuditBuffer` — events are persisted in the `audit_events` table
///     and flushed to the registry on the 300 s background tick (or after 100
///     events, whichever comes first).
pub trait AuditBuffer: Send + Sync {
    /// Record an event. Non-fatal: implementors should log on error, not panic.
    fn record(&self, event: &AuditEvent) -> Result<()>;

    /// Flush buffered events to the registry. Returns the count uploaded.
    ///
    /// Called on the background 300 s tick (or when the event count threshold
    /// is reached). For the no-op impl this is always 0.
    fn flush(&self, state: &AppState) -> Result<usize>;
}

// ── No-op implementation ──────────────────────────────────────────────────────

/// Audit buffer that accepts events but does nothing with them.
/// Used in tests that don't need audit verification.
pub struct NoOpAuditBuffer;

impl AuditBuffer for NoOpAuditBuffer {
    fn record(&self, _event: &AuditEvent) -> Result<()> {
        Ok(())
    }

    fn flush(&self, _state: &AppState) -> Result<usize> {
        Ok(0)
    }
}

// ── SQLite-backed implementation ──────────────────────────────────────────────

/// Audit buffer backed by the `audit_events` SQLite table.
///
/// Every `record()` call writes a row to SQLite via `spawn_blocking` at
/// the call site in the async daemon path. `flush()` reads all un-uploaded
/// rows, posts them to the registry's audit endpoint, and DELETEs the rows
/// on success (leaving them for retry on failure).
///
/// # spawn_blocking requirement (M1.6 audit)
///
/// Both `record()` and `flush()` issue synchronous SQLite I/O. They MUST
/// NOT be called directly from an async context running on a current-thread
/// Tokio executor. All call sites in the daemon's per-connection tasks or
/// background loops must wrap these calls in `tokio::task::spawn_blocking`.
///
/// The daemon's registry sync loop already does this correctly:
/// ```ignore
/// tokio::task::spawn_blocking(move || run_sync_tick(...)).await?;
/// ```
///
/// When M1.4 wires audit into the per-tool-call path (`socket_dispatch.rs`),
/// the same pattern must be applied. See the comment in `socket_dispatch.rs`.
///
/// Callers must invoke `flush()` on a background task — it issues synchronous
/// I/O and must not run on the async executor thread. Use
/// `tokio::task::spawn_blocking`.
///
/// The 100-event in-memory threshold is tracked here; the 30-second timer is
/// owned by the daemon's sync loop which calls `flush()` on each tick.
pub struct SqliteAuditBuffer {
    registry: Arc<RegistryClient>,
    db_path: camino::Utf8PathBuf,
    /// In-memory count of events written since the last flush. When this
    /// reaches `FLUSH_BATCH_SIZE` the next `record()` call triggers an
    /// inline flush before writing the new event.
    ///
    /// Guarded by a Mutex because `AuditBuffer::record` takes `&self`.
    /// Contention is negligible (serialised tool-call writes only).
    pending_count: Mutex<usize>,
}

/// Flush when this many events are pending, regardless of the 30-s timer.
const FLUSH_BATCH_SIZE: usize = 100;

/// Most rows sent in one audit POST.
const UPLOAD_BATCH: usize = 100;

/// Most audit POSTs one flush makes (a rejected batch split in half counts
/// each half), so a large backlog cannot stall a sync tick or the shutdown
/// flush: what is left goes on the next flush.
const MAX_POSTS_PER_FLUSH: usize = 20;

impl SqliteAuditBuffer {
    pub fn new(registry: Arc<RegistryClient>, state: &AppState) -> Self {
        Self {
            registry,
            db_path: state.db_path.clone(),
            pending_count: Mutex::new(0),
        }
    }

    /// Write one event row to SQLite.
    fn write_event(&self, event: &AuditEvent) -> Result<()> {
        let conn = Connection::open(&self.db_path).context("failed to open state DB for audit")?;
        let payload_json = serde_json::to_string(&event.payload)
            .context("failed to serialize audit event payload")?;
        let now = unix_now() as i64;
        conn.execute(
            "INSERT INTO audit_events (event_type, payload, created_at, uploaded) VALUES (?1, ?2, ?3, 0)",
            params![event.event_type, payload_json, now],
        )
        .context("failed to insert audit event")?;
        debug!(event_type = %event.event_type, "audit event recorded");
        Ok(())
    }

    /// Uploads un-uploaded rows, oldest first, at most [`UPLOAD_BATCH`] per
    /// POST and [`MAX_POSTS_PER_FLUSH`] POSTs per call; each batch the
    /// backend took is deleted before the next is sent. A batch refused for
    /// its content (400, 413, 422) is split in half and each half sent again;
    /// a single row still refused is dropped with one warn line naming its
    /// event type and row id (never its body). Any other failure keeps the
    /// rows and ends the flush with the error. Returns the rows uploaded.
    fn upload_pending(&self) -> Result<usize> {
        let conn =
            Connection::open(&self.db_path).context("failed to open state DB for audit flush")?;
        let mut posts = 0usize;
        let mut sent = 0usize;
        loop {
            let rows = pending_rows(&conn, UPLOAD_BATCH)?;
            if rows.is_empty() {
                break;
            }
            let full = rows.len() == UPLOAD_BATCH;
            // Work stack of row ranges; the first half is pushed last so the
            // oldest rows go first.
            let mut work: Vec<(usize, usize)> = vec![(0, rows.len())];
            while let Some((start, end)) = work.pop() {
                if posts >= MAX_POSTS_PER_FLUSH {
                    debug!(sent, "audit flush reached its batch cap; the rest waits");
                    return Ok(sent);
                }
                posts += 1;
                let chunk = &rows[start..end];
                let payloads: Vec<AuditEventPayload> =
                    chunk.iter().map(PendingRow::payload).collect();
                match self
                    .registry
                    .upload_audit_batch(&payloads)
                    .context("failed to upload audit batch to registry")?
                {
                    AuditUpload::Accepted => {
                        delete_rows(&conn, chunk)?;
                        sent += chunk.len();
                    }
                    AuditUpload::Rejected(status) if chunk.len() == 1 => {
                        warn!(
                            event_type = %chunk[0].event_type,
                            row_id = chunk[0].id,
                            status,
                            "registry rejected an audit event; dropping it"
                        );
                        delete_rows(&conn, chunk)?;
                    }
                    AuditUpload::Rejected(_) => {
                        let mid = start + chunk.len() / 2;
                        work.push((mid, end));
                        work.push((start, mid));
                    }
                }
            }
            if !full {
                break;
            }
        }
        if sent > 0 {
            debug!(count = sent, "audit batches uploaded and cleared");
        }
        Ok(sent)
    }
}

struct PendingRow {
    id: i64,
    event_type: String,
    payload_json: String,
    created_at: i64,
}

impl PendingRow {
    fn payload(&self) -> AuditEventPayload {
        AuditEventPayload {
            event_type: self.event_type.clone(),
            payload: serde_json::from_str(&self.payload_json).unwrap_or(serde_json::Value::Null),
            created_at: self.created_at,
        }
    }
}

/// The oldest `limit` un-uploaded rows.
fn pending_rows(conn: &Connection, limit: usize) -> Result<Vec<PendingRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, event_type, payload, created_at FROM audit_events \
             WHERE uploaded = 0 ORDER BY id LIMIT ?1",
        )
        .context("failed to prepare audit query")?;
    let rows = stmt
        .query_map(params![limit as i64], |row| {
            Ok(PendingRow {
                id: row.get(0)?,
                event_type: row.get(1)?,
                payload_json: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .context("failed to query audit events")?
        .collect::<rusqlite::Result<_>>()
        .context("failed to collect audit rows")?;
    Ok(rows)
}

/// Deletes `rows` (at most [`UPLOAD_BATCH`], well under SQLite's variable
/// limit).
fn delete_rows(conn: &Connection, rows: &[PendingRow]) -> Result<()> {
    let placeholders: String = (1..=rows.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let delete_sql = format!("DELETE FROM audit_events WHERE id IN ({placeholders})");
    let params_ref: Vec<&dyn rusqlite::ToSql> =
        rows.iter().map(|r| &r.id as &dyn rusqlite::ToSql).collect();
    conn.execute(&delete_sql, params_ref.as_slice())
        .context("failed to delete uploaded audit events")?;
    Ok(())
}

impl AuditBuffer for SqliteAuditBuffer {
    fn record(&self, event: &AuditEvent) -> Result<()> {
        // Check if we've hit the batch threshold.
        let should_flush = {
            let mut count = self
                .pending_count
                .lock()
                .expect("audit pending_count mutex poisoned");
            *count += 1;
            if *count >= FLUSH_BATCH_SIZE {
                *count = 0;
                true
            } else {
                false
            }
        };

        // Write the event first so it's durable before we attempt the flush.
        if let Err(e) = self.write_event(event) {
            warn!(error = %e, "failed to record audit event; continuing");
        }

        // Inline flush on threshold (best-effort — daemon won't crash on error).
        if should_flush {
            if let Err(e) = self.upload_pending() {
                warn!(error = %e, "threshold-triggered audit flush failed; will retry on next tick");
            }
        }

        Ok(())
    }

    fn flush(&self, _state: &AppState) -> Result<usize> {
        // Reset the pending counter so the threshold countdown restarts cleanly.
        {
            let mut count = self
                .pending_count
                .lock()
                .expect("audit pending_count mutex poisoned");
            *count = 0;
        }
        self.upload_pending()
    }
}

// ── Offline-safe direct write ─────────────────────────────────────────────────

/// Write one audit event row directly to the SQLite store at `db_path`.
///
/// This is the escape hatch for callers (CLI commands) that do not hold a
/// `SqliteAuditBuffer` — typically because the daemon is not running and there
/// is no `RegistryClient` in scope.  The row survives in `audit_events` with
/// `uploaded = 0`; the daemon's `SqliteAuditBuffer::flush()` on its next sync
/// tick will upload it and delete the row.
///
/// On failure the error is logged at WARN level and swallowed.  Audit recording
/// must never block or abort a CLI command.
pub fn write_audit_event_direct(db_path: &camino::Utf8Path, event: &AuditEvent) {
    let result = write_audit_event_direct_inner(db_path, event);
    if let Err(e) = result {
        warn!(error = %e, event_type = %event.event_type, "failed to record audit event to local store");
    }
}

fn write_audit_event_direct_inner(db_path: &camino::Utf8Path, event: &AuditEvent) -> Result<()> {
    let conn = Connection::open(db_path).context("failed to open state DB for audit")?;
    insert_audit_event(&conn, event)
}

/// [`write_audit_event_direct`] through an open connection (or transaction),
/// with the error returned: a caller that must know the event is queued (and
/// record that in the same transaction) uses this.
pub fn insert_audit_event(conn: &Connection, event: &AuditEvent) -> Result<()> {
    let payload_json =
        serde_json::to_string(&event.payload).context("failed to serialize audit event payload")?;
    let now = unix_now() as i64;
    conn.execute(
        "INSERT INTO audit_events (event_type, payload, created_at, uploaded) \
         VALUES (?1, ?2, ?3, 0)",
        params![event.event_type, payload_json, now],
    )
    .context("failed to insert audit event")?;
    debug!(event_type = %event.event_type, "audit event written directly to local store");
    Ok(())
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after Unix epoch")
        .as_secs()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use camino::Utf8PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_state(label: &str) -> (AppState, Utf8PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let root = Utf8PathBuf::from_path_buf(
            std::env::temp_dir().join(format!("vh-audit-test-{label}-{nanos}")),
        )
        .expect("temp path UTF-8");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        (state, root)
    }

    // ── NoOpAuditBuffer ───────────────────────────────────────────────────────

    #[test]
    fn no_op_buffer_accepts_any_event() {
        let buf = NoOpAuditBuffer;
        let event = AuditEvent {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({"tool": "github__create_issue"}),
        };
        assert!(buf.record(&event).is_ok());
    }

    #[test]
    fn no_op_buffer_flush_returns_zero() {
        let (state, root) = temp_state("noop");
        let buf = NoOpAuditBuffer;
        let flushed = buf.flush(&state).unwrap();
        assert_eq!(flushed, 0);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    // ── SqliteAuditBuffer ─────────────────────────────────────────────────────

    #[test]
    fn sqlite_buffer_records_events_in_db() {
        let (state, root) = temp_state("sqlite-record");
        let registry = Arc::new(RegistryClient::new("http://127.0.0.1:1"));
        let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);

        let event = AuditEvent {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({"tool": "stub__echo"}),
        };
        buf.record(&event).unwrap();

        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE event_type = 'tool_called'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "event should be in audit_events table");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn sqlite_buffer_flush_deletes_rows_on_success() {
        use mockito::Server;

        let (state, root) = temp_state("sqlite-flush");
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/api/runner/audit")
            .with_status(200)
            .create();

        let registry = Arc::new(RegistryClient::new(server.url()));
        let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);

        for i in 0..5u32 {
            buf.record(&AuditEvent {
                event_type: "tool_called".to_string(),
                payload: serde_json::json!({"seq": i}),
            })
            .unwrap();
        }

        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let before: i64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, 5);
        drop(conn);

        let flushed = buf.flush(&state).unwrap();
        assert_eq!(flushed, 5);

        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let after: i64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            after, 0,
            "all rows should be deleted after successful upload"
        );

        mock.assert();
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn sqlite_buffer_flush_leaves_rows_when_registry_unreachable() {
        let (state, root) = temp_state("sqlite-retry");
        // Point at a non-listening port.
        let registry = Arc::new(RegistryClient::new("http://127.0.0.1:1"));
        let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);

        buf.record(&AuditEvent {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({}),
        })
        .unwrap();

        let result = buf.flush(&state);
        assert!(result.is_err(), "should fail when registry is unreachable");

        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "row should remain for retry after flush failure");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Regression guard for the swallowed-error-context bug: the daemon's
    /// `run_sync_tick` logs `audit.flush()` failures with `warn!(error =
    /// format!("{e:#}"), ...)` so the HTTP status and response body excerpt
    /// from `upload_audit_batch` reach the log instead of being hidden
    /// behind the outer "failed to upload audit batch to registry" context
    /// message (which is all plain `%e` / `Display` would show). This test
    /// asserts the error produced by `flush()` still carries that detail
    /// through the full `anyhow` chain when formatted with `{:#}`.
    #[test]
    fn sqlite_buffer_flush_error_chain_includes_http_status_and_body() {
        use mockito::Server;

        let (state, root) = temp_state("sqlite-401-body");
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/api/runner/audit")
            .with_status(401)
            .with_body("Runner authentication required")
            .create();

        let registry = Arc::new(RegistryClient::new(server.url()));
        let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);

        buf.record(&AuditEvent {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({}),
        })
        .unwrap();

        let err = buf
            .flush(&state)
            .expect_err("401 should surface as an error");
        let full_chain = format!("{err:#}");
        assert!(
            full_chain.contains("401"),
            "chain should include the HTTP status, got: {full_chain}"
        );
        assert!(
            full_chain.contains("Runner authentication required"),
            "chain should include the response body excerpt, got: {full_chain}"
        );

        mock.assert();
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn sqlite_buffer_flush_returns_zero_when_empty() {
        use mockito::Server;

        let (state, root) = temp_state("sqlite-empty");
        let mut server = Server::new();
        // Should not be called at all.
        server.mock("POST", "/api/runner/audit").expect(0).create();

        let registry = Arc::new(RegistryClient::new(server.url()));
        let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);

        let flushed = buf.flush(&state).unwrap();
        assert_eq!(flushed, 0);

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn sqlite_buffer_survives_daemon_restart() {
        use mockito::Server;

        let (state, root) = temp_state("sqlite-persist");
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/api/runner/audit")
            .with_status(200)
            .create();

        {
            // Simulate first daemon run: write events, then "crash" without flushing.
            let registry = Arc::new(RegistryClient::new(server.url()));
            let buf = SqliteAuditBuffer::new(Arc::clone(&registry), &state);
            for i in 0..3u32 {
                buf.record(&AuditEvent {
                    event_type: "tool_called".to_string(),
                    payload: serde_json::json!({"seq": i}),
                })
                .unwrap();
            }
            // Drop buf without flushing — events survive in SQLite.
        }

        // Simulate second daemon run: events should still be there and flushable.
        let registry2 = Arc::new(RegistryClient::new(server.url()));
        let buf2 = SqliteAuditBuffer::new(Arc::clone(&registry2), &state);
        let flushed = buf2.flush(&state).unwrap();
        assert_eq!(flushed, 3, "events from previous run should be uploaded");

        mock.assert();
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    // ── Batched flush ─────────────────────────────────────────────────────────

    /// Queues `n` rows straight into `audit_events` (no threshold flush), with
    /// payload `{"seq": i}`, or `{"seq": i, "poison": true}` for `poison`.
    fn queue_rows(state: &AppState, n: u32, poison: Option<u32>) {
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        for i in 0..n {
            let mut payload = serde_json::json!({ "seq": i });
            if poison == Some(i) {
                payload["poison"] = serde_json::json!(true);
            }
            insert_audit_event(
                &conn,
                &AuditEvent {
                    event_type: "tool_called".to_string(),
                    payload,
                },
            )
            .unwrap();
        }
    }

    fn remaining(state: &AppState) -> i64 {
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        conn.query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .unwrap()
    }

    /// Every `seq` value in a request body, in order.
    fn seqs_in(body: &[u8]) -> Vec<u64> {
        fn walk(v: &serde_json::Value, out: &mut Vec<u64>) {
            match v {
                serde_json::Value::Object(m) => {
                    for (k, x) in m {
                        if k == "seq" {
                            if let Some(n) = x.as_u64() {
                                out.push(n);
                            }
                        } else {
                            walk(x, out);
                        }
                    }
                }
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&serde_json::from_slice(body).unwrap(), &mut out);
        out
    }

    /// A mock audit endpoint that records the `seq`s of every POST it took
    /// (accepted or not) and answers with `status(body)`.
    /// Every POST the mock took: its status and the `seq`s it carried.
    type Seen = Arc<Mutex<Vec<(usize, Vec<u64>)>>>;

    fn recording_server(
        status: impl Fn(&str) -> usize + Send + Sync + 'static,
    ) -> (mockito::ServerGuard, mockito::Mock, Seen) {
        let mut server = mockito::Server::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let mock = server
            .mock("POST", "/api/runner/audit")
            .with_status_code_from_request(move |req| {
                let body = req.body().unwrap();
                let code = status(&String::from_utf8_lossy(body));
                log.lock().unwrap().push((code, seqs_in(body)));
                code
            })
            .expect_at_least(0)
            .create();
        (server, mock, seen)
    }

    #[test]
    fn a_backlog_of_250_rows_goes_up_in_three_posts_oldest_first() {
        let (state, root) = temp_state("batch-250");
        queue_rows(&state, 250, None);
        let (server, _mock, seen) = recording_server(|_| 200);
        let buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(server.url())), &state);

        assert_eq!(buf.flush(&state).unwrap(), 250);

        let seen = seen.lock().unwrap();
        let sizes: Vec<usize> = seen.iter().map(|(_, s)| s.len()).collect();
        assert_eq!(sizes, vec![100, 100, 50]);
        let all: Vec<u64> = seen.iter().flat_map(|(_, s)| s.clone()).collect();
        assert_eq!(all, (0..250u64).collect::<Vec<_>>(), "oldest first");
        assert_eq!(remaining(&state), 0);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn a_poison_row_is_dropped_and_the_other_99_arrive() {
        let (state, root) = temp_state("batch-poison");
        queue_rows(&state, 100, Some(37));
        let (server, _mock, seen) =
            recording_server(|body| if body.contains("poison") { 422 } else { 200 });
        let buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(server.url())), &state);

        assert_eq!(buf.flush(&state).unwrap(), 99);

        let seen = seen.lock().unwrap();
        let mut accepted: Vec<u64> = seen
            .iter()
            .filter(|(code, _)| *code == 200)
            .flat_map(|(_, s)| s.clone())
            .collect();
        accepted.sort_unstable();
        let want: Vec<u64> = (0..100u64).filter(|i| *i != 37).collect();
        assert_eq!(accepted, want);
        assert_eq!(remaining(&state), 0, "the poison row is dropped");
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn a_server_error_keeps_every_row() {
        let (state, root) = temp_state("batch-500");
        queue_rows(&state, 150, None);
        let (server, _mock, seen) = recording_server(|_| 500);
        let buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(server.url())), &state);

        assert!(buf.flush(&state).is_err());
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "the flush stops at the failure"
        );
        assert_eq!(remaining(&state), 150);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn a_huge_backlog_is_sent_a_bounded_number_of_batches_per_flush() {
        let (state, root) = temp_state("batch-cap");
        let total = (MAX_POSTS_PER_FLUSH as u32 + 3) * UPLOAD_BATCH as u32;
        queue_rows(&state, total, None);
        let (server, _mock, seen) = recording_server(|_| 200);
        let buf = SqliteAuditBuffer::new(Arc::new(RegistryClient::new(server.url())), &state);

        let sent = buf.flush(&state).unwrap();
        assert_eq!(sent, MAX_POSTS_PER_FLUSH * UPLOAD_BATCH);
        assert_eq!(seen.lock().unwrap().len(), MAX_POSTS_PER_FLUSH);
        assert_eq!(remaining(&state), 3 * UPLOAD_BATCH as i64);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }
}
