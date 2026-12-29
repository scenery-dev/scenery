#![allow(clippy::unwrap_used)]

use super::*;
use mockito::Server;

const IID: &str = "22222222-2222-4222-8222-222222222222";
const OLD_GEN: &str = "2026-12-01T10:00:00.123456+00:00";
const NEW_GEN: &str = "2026-12-01T10:05:00+00:00";

fn state(dir: &tempfile::TempDir) -> AppState {
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    AppState::bootstrap_in(root).unwrap()
}

fn item(ref_id: &str, iid: &str, active: bool, desired_at: Option<&str>) -> SnapshotItem {
    SnapshotItem {
        ref_id: ref_id.into(),
        installation_id: iid.into(),
        active,
        desired_at: desired_at.map(str::to_string),
    }
}

fn sql(st: &AppState, q: &str) {
    Connection::open(&st.db_path)
        .unwrap()
        .execute_batch(q)
        .unwrap();
}

/// A row recorded with a known generation and verified by a snapshot that
/// still shows the removed installation.
fn queued_and_verified(st: &AppState, kind: Kind, ref_id: &str, url: &str) -> Entry {
    let mut e = Entry::new(kind, IID, ref_id, ref_id, url);
    e.generation = Some(OLD_GEN.into());
    record(st, &e).unwrap();
    settle_snapshot(st, kind, Some(&[item(ref_id, IID, true, Some(OLD_GEN))])).unwrap();
    e
}

#[test]
fn a_recorded_row_survives_a_restart_and_is_pending_by_id_or_installation() {
    let dir = tempfile::tempdir().unwrap();
    record(
        &state(&dir),
        &Entry::new(Kind::Skill, IID, "pdf", "pdf", "http://x"),
    )
    .unwrap();
    let again = state(&dir);
    assert!(is_pending(&again, Kind::Skill, "pdf", "other"));
    assert!(is_pending(&again, Kind::Skill, "other", IID));
    assert!(
        !is_pending(&again, Kind::Mcp, "pdf", "other"),
        "kinds apart"
    );
    assert!(!is_pending(&again, Kind::Skill, "docx", "other"));
    assert!(
        due(&again).is_empty(),
        "not sent before a snapshot verified it"
    );
    settle_snapshot(&again, Kind::Skill, Some(&[])).unwrap();
    assert_eq!(due(&again).len(), 1);
    assert!(clear(&again, Kind::Skill, "pdf", "other").unwrap());
    assert!(!is_pending(&again, Kind::Skill, "pdf", IID));
}

#[test]
fn an_unreachable_backend_keeps_the_row_with_backoff_then_a_retry_confirms_it() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let dead = "http://127.0.0.1:9";
    crate::auth::save_tokens(&st, dead, "acc", "ref").unwrap();
    let e = queued_and_verified(&st, Kind::Mcp, "srv-1", dead);
    assert!(process(&st, &e).is_err());
    assert!(is_pending(&st, Kind::Mcp, "srv-1", IID), "still queued");
    assert!(due(&st).is_empty(), "backs off after a failure");

    let mut server = Server::new();
    crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
    let patch = server
        .mock("PATCH", format!("/api/mcp-installations/{IID}").as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"state": "deactivated"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create();
    let mut retry = e.clone();
    retry.registry_url = server.url();
    retry.attempts = 1;
    assert!(process(&st, &retry).unwrap());
    patch.assert();
    assert!(due(&st).is_empty(), "confirmed: never sent again");
}

#[test]
fn a_skill_row_patches_the_skill_installation_and_a_rejection_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let mut server = Server::new();
    crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
    let e = queued_and_verified(&st, Kind::Skill, "pdf", &server.url());
    let fail = server
        .mock("PATCH", format!("/api/installations/{IID}").as_str())
        .with_status(500)
        .expect(1)
        .create();
    assert!(process(&st, &e).is_err());
    fail.assert();
    fail.remove();
    assert!(is_pending(&st, Kind::Skill, "pdf", IID));

    let gone = server
        .mock("PATCH", format!("/api/installations/{IID}").as_str())
        .with_status(404)
        .create();
    assert!(process(&st, &e).unwrap(), "404: nothing left to tell");
    gone.assert();
}

/// Finding 3: a skill row in the backend's terminal `removed` state answers
/// 422, and a row of another user 403: both are done, not retried forever.
#[test]
fn a_skill_row_answered_422_or_403_is_done() {
    for code in [422, 403] {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let mut server = Server::new();
        crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
        let e = queued_and_verified(&st, Kind::Skill, "pdf", &server.url());
        let m = server
            .mock("PATCH", format!("/api/installations/{IID}").as_str())
            .with_status(code)
            .create();
        assert!(process(&st, &e).unwrap(), "HTTP {code} is done");
        m.assert();
        assert!(due(&st).is_empty(), "HTTP {code}: never retried");
    }
}

/// Finding 3: a row recorded under an earlier pairing is dropped.
#[test]
fn a_row_of_an_earlier_pairing_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    st.set_sync_state("device_id", "dev-old").unwrap();
    record(&st, &Entry::new(Kind::Skill, IID, "pdf", "pdf", "http://x")).unwrap();
    assert!(is_pending(&st, Kind::Skill, "pdf", IID));
    st.set_sync_state("device_id", "dev-new").unwrap();
    assert_eq!(drop_other_pairings(&st).unwrap(), 1);
    assert!(!is_pending(&st, Kind::Skill, "pdf", IID));

    // The drain drops one too (re-pair while the row waited).
    st.set_sync_state("device_id", "dev-a").unwrap();
    record(&st, &Entry::new(Kind::Mcp, IID, "srv", "srv", "http://x")).unwrap();
    settle_snapshot(&st, Kind::Mcp, Some(&[])).unwrap();
    st.set_sync_state("device_id", "dev-b").unwrap();
    assert!(due(&st).is_empty());
    assert!(!is_pending(&st, Kind::Mcp, "srv", IID));
}

#[tokio::test]
async fn a_plugin_row_patches_the_plugin_state_route() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let mut server = Server::new_async().await;
    crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
    queued_and_verified(&st, Kind::Plugin, "toolkit", &server.url());
    assert!(is_pending(&st, Kind::Plugin, "toolkit", "other"));
    assert!(!is_pending(&st, Kind::Skill, "toolkit", "other"));
    let m = server
        .mock(
            "PATCH",
            format!("/api/plugin-installations/{IID}/state").as_str(),
        )
        .match_body(mockito::Matcher::Json(
            serde_json::json!({"state": "deactivated"}),
        ))
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    let st2 = st.clone();
    let due_now = due(&st);
    assert_eq!(due_now.len(), 1);
    assert_eq!(due_now[0].kind, Kind::Plugin);
    let ok = tokio::task::spawn_blocking(move || process(&st2, &due_now[0]))
        .await
        .unwrap()
        .unwrap();
    assert!(ok);
    m.assert_async().await;
}

/// Finding 1: after the PATCH is confirmed, a snapshot fetched while the
/// server row was still `installed` must not reinstall: the row stays as a
/// tombstone until a snapshot shows the installation inactive, at least
/// TOMBSTONE_SETTLE_SECS after the confirmation.
#[test]
fn a_confirmed_row_holds_a_stale_snapshot_until_one_shows_it_inactive() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let mut server = Server::new();
    crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
    let e = queued_and_verified(&st, Kind::Mcp, "srv-1", &server.url());
    server
        .mock("PATCH", format!("/api/mcp-installations/{IID}").as_str())
        .with_status(200)
        .with_body("{}")
        .create();
    assert!(process(&st, &e).unwrap());

    // The stale snapshot (fetched before the PATCH) still reads `installed`.
    let stale = [item("srv-1", IID, true, Some(OLD_GEN))];
    assert!(settle_snapshot(&st, Kind::Mcp, Some(&stale))
        .unwrap()
        .is_empty());
    assert!(is_pending(&st, Kind::Mcp, "srv-1", IID), "held");

    // An inactive snapshot right after the confirmation keeps it (an older
    // in-flight snapshot may still be applied after it).
    let inactive = [item("srv-1", IID, false, Some(OLD_GEN))];
    settle_snapshot(&st, Kind::Mcp, Some(&inactive)).unwrap();
    assert!(is_pending(&st, Kind::Mcp, "srv-1", IID), "too soon to drop");

    // Later, the inactive snapshot drops the tombstone.
    sql(
        &st,
        &format!(
            "UPDATE device_uninstall_outbox SET confirmed_at = confirmed_at - {TOMBSTONE_SETTLE_SECS}"
        ),
    );
    settle_snapshot(&st, Kind::Mcp, Some(&inactive)).unwrap();
    assert!(!is_pending(&st, Kind::Mcp, "srv-1", IID));
}

#[test]
fn a_confirmed_row_expires_after_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    queued_and_verified(&st, Kind::Skill, "pdf", "http://x");
    sql(
        &st,
        &format!(
            "UPDATE device_uninstall_outbox SET confirmed_at = {}",
            now_secs() - TOMBSTONE_TTL_SECS - 1
        ),
    );
    assert!(due(&st).is_empty());
    assert!(!is_pending(&st, Kind::Skill, "pdf", IID));
}

/// Finding 2: a portal reinstall made while this device was offline (the
/// record is re-desired after the removed installation) drops the row before
/// the drain could deactivate the new install, and no PATCH is ever sent.
#[test]
fn a_reinstall_seen_in_a_snapshot_drops_the_row_and_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let mut server = Server::new();
    crate::auth::save_tokens(&st, &server.url(), "acc", "ref").unwrap();
    let never = server
        .mock("PATCH", mockito::Matcher::Any)
        .expect(0)
        .create();
    let mut e = Entry::new(Kind::Skill, IID, "pdf", "pdf", &server.url());
    e.generation = Some(OLD_GEN.into());
    record(&st, &e).unwrap();
    assert!(due(&st).is_empty(), "nothing is sent before a snapshot");
    let dropped = settle_snapshot(
        &st,
        Kind::Skill,
        Some(&[item("pdf", IID, true, Some(NEW_GEN))]),
    )
    .unwrap();
    assert_eq!(dropped, vec![IID.to_string()]);
    assert!(
        !is_pending(&st, Kind::Skill, "pdf", IID),
        "install proceeds"
    );
    assert!(due(&st).is_empty());
    // A drain that read the row before the snapshot settled it re-checks it.
    assert!(!process(&st, &e).unwrap());
    never.assert();
}

/// The removed installation's generation comes from the last snapshot.
#[test]
fn record_takes_the_generation_the_last_snapshot_carried() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    settle_snapshot(
        &st,
        Kind::Plugin,
        Some(&[item("toolkit", IID, true, Some(OLD_GEN))]),
    )
    .unwrap();
    record(
        &st,
        &Entry::new(Kind::Plugin, IID, "toolkit", "toolkit", "http://x"),
    )
    .unwrap();
    // The same generation is the removed one: held and verified.
    let same = [item("toolkit", IID, true, Some(OLD_GEN))];
    assert!(settle_snapshot(&st, Kind::Plugin, Some(&same))
        .unwrap()
        .is_empty());
    assert_eq!(due(&st).len(), 1);
    assert_eq!(due(&st)[0].generation.as_deref(), Some(OLD_GEN));
}

/// A live install forgets the installation's last seen generation, so a
/// removal before the next snapshot falls back to the removal time.
#[test]
fn a_live_install_forgets_the_generation() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    settle_snapshot(
        &st,
        Kind::Mcp,
        Some(&[item("srv", IID, true, Some(OLD_GEN))]),
    )
    .unwrap();
    assert!(!clear(&st, Kind::Mcp, "srv", IID).unwrap());
    record(&st, &Entry::new(Kind::Mcp, IID, "srv", "srv", "http://x")).unwrap();
    let row: Option<String> = Connection::open(&st.db_path)
        .unwrap()
        .query_row("SELECT generation FROM device_uninstall_outbox", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(row, None);
}

#[test]
fn is_reinstall_orders_by_generation_else_by_removal_time() {
    assert!(is_reinstall(Some(NEW_GEN), Some(OLD_GEN), 0));
    assert!(!is_reinstall(Some(OLD_GEN), Some(OLD_GEN), 0));
    assert!(!is_reinstall(Some(OLD_GEN), Some(NEW_GEN), 0));
    assert!(!is_reinstall(None, Some(OLD_GEN), 0), "older backend");
    let removed = crate::timefmt::parse_rfc3339(NEW_GEN)
        .unwrap()
        .unix_timestamp();
    assert!(is_reinstall(Some(NEW_GEN), None, removed), "same second");
    assert!(!is_reinstall(Some(OLD_GEN), None, removed));
}

/// A different installation of the same tool, active in the snapshot, is a
/// reinstall made after the removed one went away.
#[test]
fn another_active_installation_of_the_tool_is_a_reinstall() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    record(&st, &Entry::new(Kind::Skill, IID, "pdf", "pdf", "http://x")).unwrap();
    settle_snapshot(
        &st,
        Kind::Skill,
        Some(&[item(
            "pdf",
            "33333333-3333-4333-8333-333333333333",
            true,
            None,
        )]),
    )
    .unwrap();
    assert!(!is_pending(&st, Kind::Skill, "pdf", IID));
}

/// Finding 7: taking back one row never deletes an older row of the same
/// tool.
#[test]
fn forget_deletes_only_that_installation() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    record(&st, &Entry::new(Kind::Mcp, IID, "srv", "srv", "http://x")).unwrap();
    let other = "44444444-4444-4444-8444-444444444444";
    record(&st, &Entry::new(Kind::Mcp, other, "srv", "srv", "http://x")).unwrap();
    assert!(forget(&st, Kind::Mcp, other).unwrap());
    assert!(
        is_pending(&st, Kind::Mcp, "nope", IID),
        "the older row stays"
    );
}

/// Finding 6: a clear that meets the daemon holding the write lock waits for
/// it instead of failing at once.
#[test]
fn clear_waits_out_a_busy_database() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    record(&st, &Entry::new(Kind::Skill, IID, "pdf", "pdf", "http://x")).unwrap();
    let path = st.db_path.clone();
    let holder = std::thread::spawn(move || {
        let c = Connection::open(&path).unwrap();
        c.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        c.execute_batch("COMMIT").unwrap();
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(clear(&st, Kind::Skill, "pdf", IID).unwrap());
    holder.join().unwrap();
    assert!(!is_pending(&st, Kind::Skill, "pdf", IID));
}

/// A write by the daemon in flight while a snapshot settles must make the
/// settle wait, not fail with "database is locked" (seen twice on a real
/// device): the transaction takes the write lock when it starts, so the busy
/// wait covers it.
#[test]
fn settle_waits_for_a_concurrent_writer_instead_of_failing_busy() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    sql(
        &st,
        "INSERT OR REPLACE INTO sync_state (key, value) VALUES ('device_id', 'dev-1')",
    );
    let path = st.db_path.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let c = Connection::open(&path).unwrap();
        c.execute_batch("BEGIN IMMEDIATE").unwrap();
        c.execute(
            "INSERT OR REPLACE INTO sync_state (key, value) VALUES ('other', '1')",
            [],
        )
        .unwrap();
        ready_tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        c.execute_batch("COMMIT").unwrap();
    });
    ready_rx.recv().unwrap();
    let r = settle_snapshot(
        &st,
        Kind::Skill,
        Some(&[item("s", IID, true, Some(NEW_GEN))]),
    );
    writer.join().unwrap();
    r.unwrap();
}

/// The retry tick over an empty outbox starts no write transaction: it is
/// not held up by another connection's write lock (each write would wait out
/// the 5 s busy timeout).
#[test]
fn the_retry_tick_over_an_empty_outbox_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    let mut lock = Connection::open(&st.db_path).unwrap();
    let tx = lock
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let started = std::time::Instant::now();
    assert!(due(&st).is_empty());
    let took = started.elapsed();
    tx.rollback().unwrap();
    assert!(
        took < std::time::Duration::from_secs(2),
        "the tick waited {took:?} for a write lock"
    );
}
