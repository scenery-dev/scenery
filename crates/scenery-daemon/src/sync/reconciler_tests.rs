//! Unit tests for the reconciler snapshot-diff logic.
#![allow(clippy::unwrap_used)]

use super::{
    build_derived_events_blocking, load_local_skill_state, localize_skill_names, skill_lock,
    SkillLockMap,
};
use crate::sync::sse_client::{InstallationRecord, SyncEvent};
use camino::Utf8PathBuf;
use rusqlite::Connection;
use scenery_core::state::AppState;
use uuid::Uuid;

fn temp_root(label: &str) -> Utf8PathBuf {
    // Token, not the clock alone: parallel tests may read the same nanosecond.
    let token = scenery_core::safe_copy::unique_token();
    Utf8PathBuf::from_path_buf(
        std::env::temp_dir().join(format!("vh-reconciler-tests-{label}-{token}")),
    )
    .expect("temp path utf-8")
}

fn cleanup(root: &Utf8PathBuf) {
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

fn install_id() -> Uuid {
    Uuid::new_v4()
}

/// Seed an installed_skills row with optional deactivated flag.
fn seed_skill(conn: &Connection, skill_id: &str, version: &str, deactivated: bool) {
    conn.execute(
        "INSERT OR REPLACE INTO installed_skills \
         (skill_id, active_version, install_root, current_status, deactivated) \
         VALUES (?1, ?2, '/fake', 'active', ?3)",
        rusqlite::params![skill_id, version, if deactivated { 1i64 } else { 0i64 }],
    )
    .unwrap();
}

/// Seed a skill plus its on-disk active/ symlink under the state root so
/// the build_derived_events filesystem check sees it as installed.
fn seed_skill_with_fs(state: &AppState, skill_id: &str, version: &str, deactivated: bool) {
    let conn = Connection::open(&state.db_path).unwrap();
    seed_skill(&conn, skill_id, version, deactivated);

    let install_root = state.root_dir.join("skills").join(skill_id);
    let version_dir = install_root.join("versions").join(version);
    let active_dir = install_root.join("active");
    std::fs::create_dir_all(version_dir.as_std_path()).unwrap();
    // Active symlink only exists when not deactivated.
    if !deactivated {
        if active_dir.exists() || active_dir.is_symlink() {
            let _ = std::fs::remove_file(active_dir.as_std_path());
        }
        scenery_core::links::set_active(version_dir.as_std_path(), active_dir.as_std_path())
            .unwrap();
    }
}

// ── load_local_skill_state tests ──────────────────────────────────────────────

#[test]
fn local_state_empty_when_no_skills() {
    let root = temp_root("local-empty");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = Connection::open(&state.db_path).unwrap();

    let local = load_local_skill_state(&conn);
    assert!(local.is_empty(), "no skills → empty map");

    cleanup(&root);
}

#[test]
fn local_state_reflects_active_skill() {
    let root = temp_root("local-active");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = Connection::open(&state.db_path).unwrap();

    seed_skill(&conn, "skill-a", "1.0.0", false);
    let local = load_local_skill_state(&conn);

    assert!(local.contains_key("skill-a"));
    let (ver, deactivated) = &local["skill-a"];
    assert_eq!(ver, "1.0.0");
    assert!(!deactivated);

    cleanup(&root);
}

#[test]
fn local_state_reflects_deactivated_skill() {
    let root = temp_root("local-deactivated");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = Connection::open(&state.db_path).unwrap();

    seed_skill(&conn, "skill-b", "2.0.0", true);
    let local = load_local_skill_state(&conn);

    let (ver, deactivated) = &local["skill-b"];
    assert_eq!(ver, "2.0.0");
    assert!(deactivated);

    cleanup(&root);
}

// ── build_derived_events_blocking tests ──────────────────────────────────────

#[test]
fn snapshot_installs_missing_desired_skill() {
    let root = temp_root("snapshot-install");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // No locally installed skills.

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "new-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "desired".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            ..
        } => {
            assert_eq!(*installation_id, iid);
            assert_eq!(skill_id, "new-skill");
            assert_eq!(version, "1.0.0");
        }
        other => panic!("expected Install, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_no_op_when_skill_already_installed() {
    let root = temp_root("snapshot-noop");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "installed-skill", "1.0.0", false);

    // Both sides already agree (backend's row is "installed" and the skill
    // is locally present) — nothing to converge.
    let installations = vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "installed-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert!(
        events.is_empty(),
        "already-installed skill with backend row in 'installed' → no events"
    );

    cleanup(&root);
}

#[test]
fn snapshot_emits_install_when_locally_present_but_backend_not_yet_installed() {
    // Cross-registry reconciliation: the daemon previously paired with a
    // different backend and has the skill on disk. The new backend's
    // desired-state row is still "desired" (Queued in the portal) because
    // it has never received an "installed" PATCH from this daemon. The
    // reconciler must emit an Install event so the install handler short-
    // circuits via check_version_local and PATCHes "installed" with the
    // new installation_id.
    let root = temp_root("snapshot-cross-registry");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "carryover-skill", "1.0.0", false);

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "carryover-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "desired".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            ..
        } => {
            assert_eq!(*installation_id, iid);
            assert_eq!(skill_id, "carryover-skill");
            assert_eq!(version, "1.0.0");
        }
        other => panic!("expected Install, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_deactivates_active_skill_when_state_is_deactivated() {
    let root = temp_root("snapshot-deactivate");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = Connection::open(&state.db_path).unwrap();
    seed_skill(&conn, "active-skill", "1.0.0", false);
    drop(conn);

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "active-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "deactivated".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Deactivate { skill_id, .. } => {
            assert_eq!(skill_id, "active-skill");
        }
        other => panic!("expected Deactivate, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_purges_present_skill_when_state_is_removed() {
    let root = temp_root("snapshot-purge");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let conn = Connection::open(&state.db_path).unwrap();
    seed_skill(&conn, "old-skill", "1.0.0", false);
    drop(conn);

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "old-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "removed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Purge { skill_id, .. } => {
            assert_eq!(skill_id, "old-skill");
        }
        other => panic!("expected Purge, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_no_purge_when_skill_not_locally_present() {
    let root = temp_root("snapshot-no-purge");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // Skill not in local DB.

    let installations = vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "ghost-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "removed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);
    assert!(events.is_empty(), "ghost skill already absent → no events");

    cleanup(&root);
}

#[test]
fn snapshot_mixed_batch_generates_correct_events() {
    let root = temp_root("snapshot-mixed");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // install-me is not local (desired → Install)
    seed_skill_with_fs(&state, "deactivate-me", "1.0.0", false); // active → Deactivate
    seed_skill_with_fs(&state, "purge-me", "1.0.0", false); // present → Purge
    seed_skill_with_fs(&state, "keep-me", "2.0.0", false); // active, installed → no-op

    let installations = vec![
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "install-me".to_string(),
            version: "1.0.0".to_string(),
            state: "desired".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "deactivate-me".to_string(),
            version: "1.0.0".to_string(),
            state: "deactivated".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "purge-me".to_string(),
            version: "1.0.0".to_string(),
            state: "removed".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "keep-me".to_string(),
            version: "2.0.0".to_string(),
            state: "installed".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
    ];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 3, "3 action events expected (no-op skipped)");

    let installs: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SyncEvent::Install { .. }))
        .collect();
    let deactivates: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SyncEvent::Deactivate { .. }))
        .collect();
    let purges: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SyncEvent::Purge { .. }))
        .collect();

    assert_eq!(installs.len(), 1, "one Install expected");
    assert_eq!(deactivates.len(), 1, "one Deactivate expected");
    assert_eq!(purges.len(), 1, "one Purge expected");

    cleanup(&root);
}

#[test]
fn snapshot_installed_state_treated_like_desired_when_missing_locally() {
    // Backend sees the row as "installed" but locally it isn't — the daemon
    // should install it. Previously this state was logged as "unknown" and
    // skipped, which meant a fresh-from-install device could not converge
    // until the snapshot was re-sent with state="desired" (never happens).
    let root = temp_root("snapshot-installed-state");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "needs-install".to_string(),
        version: "1.2.3".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Install {
            installation_id,
            skill_id,
            version,
            ..
        } => {
            assert_eq!(*installation_id, iid);
            assert_eq!(skill_id, "needs-install");
            assert_eq!(version, "1.2.3");
        }
        other => panic!("expected Install, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_installed_state_noop_when_already_present_locally() {
    let root = temp_root("snapshot-installed-noop");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "already-here", "1.0.0", false);

    let installations = vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "already-here".to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);
    assert!(events.is_empty(), "installed + locally present → no events");

    cleanup(&root);
}

#[test]
fn snapshot_skips_rows_with_unresolved_latest_version() {
    // Legacy rows that bypassed POST version resolution may carry
    // version="latest"; the artifact-metadata endpoint requires a concrete
    // semver and would 404. Skip rather than spin in retries.
    let root = temp_root("snapshot-unresolved");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let installations = vec![
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "latest-row".to_string(),
            version: "latest".to_string(),
            state: "desired".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
        InstallationRecord {
            installation_id: install_id(),
            skill_id: "empty-row".to_string(),
            version: String::new(),
            state: "desired".to_string(),
            source: None,
            local_slug: None,
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        },
    ];

    let events = build_derived_events_blocking(installations, &state);
    assert!(events.is_empty(), "unresolved-version rows → no events");

    cleanup(&root);
}

#[test]
fn snapshot_skips_error_state_rows() {
    let root = temp_root("snapshot-error-state");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let installations = vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "errored".to_string(),
        version: "1.0.0".to_string(),
        state: "error".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);
    assert!(events.is_empty(), "error-state rows → no auto-retry");

    cleanup(&root);
}

// ── Phantom-artifact source propagation tests ────────────────────────────────

#[test]
fn snapshot_propagates_migrated_local_source_to_install_event() {
    // When a snapshot record carries source="migrated:local", the derived
    // Install event must carry the same value so the do_install backstop can
    // use the explicit signal rather than falling back to the version sentinel.
    let root = temp_root("snapshot-migrated-local-source");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // No local skill present — should derive an Install event.

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "handoff".to_string(),
        version: "0.0.0".to_string(),
        state: "installed".to_string(),
        source: Some("migrated:local".to_string()),
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1, "should derive one Install event");
    match &events[0] {
        SyncEvent::Install {
            skill_id,
            version,
            source,
            ..
        } => {
            assert_eq!(skill_id, "handoff");
            assert_eq!(version, "0.0.0");
            assert_eq!(
                source.as_deref(),
                Some("migrated:local"),
                "source must be propagated from InstallationRecord to Install event"
            );
        }
        other => panic!("expected Install, got {other:?}"),
    }

    cleanup(&root);
}

#[test]
fn snapshot_propagates_none_source_when_backend_omits_it() {
    // Old backends do not include source in snapshot records.  The Install
    // event must carry source=None so the backstop falls back to the version
    // sentinel / marker checks.
    let root = temp_root("snapshot-none-source");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let iid = install_id();
    let installations = vec![InstallationRecord {
        installation_id: iid,
        skill_id: "normal-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "desired".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert_eq!(events.len(), 1);
    match &events[0] {
        SyncEvent::Install { source, .. } => {
            assert!(
                source.is_none(),
                "source must be None when backend omits it"
            );
        }
        other => panic!("expected Install, got {other:?}"),
    }

    cleanup(&root);
}

// ── Per-skill mutex tests ─────────────────────────────────────────────────────

#[test]
fn skill_lock_returns_same_mutex_for_same_id() {
    let map: SkillLockMap =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let a = skill_lock(&map, "hello-world");
    let b = skill_lock(&map, "hello-world");
    assert!(
        std::sync::Arc::ptr_eq(&a, &b),
        "same skill_id must yield the same Arc<Mutex>",
    );
}

#[test]
fn skill_lock_returns_distinct_mutex_for_different_ids() {
    let map: SkillLockMap =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let a = skill_lock(&map, "alpha");
    let b = skill_lock(&map, "beta");
    assert!(
        !std::sync::Arc::ptr_eq(&a, &b),
        "different skill_ids must yield different mutexes",
    );
}

#[tokio::test]
async fn skill_lock_serializes_same_skill_fifo() {
    // Two tasks racing for the same skill's mutex must run sequentially in
    // submission order, not interleave. This is the property that prevents
    // the install/deactivate race the snapshot cross-check used to catch
    // reactively.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{sleep, Duration};

    let map: SkillLockMap =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let interleave = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));

    let lock1 = skill_lock(&map, "shared");
    let lock2 = skill_lock(&map, "shared");
    let i1 = interleave.clone();
    let i2 = interleave.clone();
    let o1 = observed.clone();
    let o2 = observed.clone();

    let t1 = tokio::spawn(async move {
        let _g = lock1.lock_owned().await;
        // Bump entry counter; if anyone else entered concurrently we'd see 2.
        let in_count = i1.fetch_add(1, Ordering::SeqCst) + 1;
        o1.lock().unwrap().push("t1-start");
        assert_eq!(in_count, 1, "t1 must hold the lock exclusively");
        sleep(Duration::from_millis(40)).await;
        i1.fetch_sub(1, Ordering::SeqCst);
        o1.lock().unwrap().push("t1-end");
    });

    // Submit t2 a moment later so the FIFO ordering is unambiguous.
    sleep(Duration::from_millis(5)).await;

    let t2 = tokio::spawn(async move {
        let _g = lock2.lock_owned().await;
        let in_count = i2.fetch_add(1, Ordering::SeqCst) + 1;
        o2.lock().unwrap().push("t2-start");
        assert_eq!(in_count, 1, "t2 must hold the lock exclusively");
        sleep(Duration::from_millis(5)).await;
        i2.fetch_sub(1, Ordering::SeqCst);
        o2.lock().unwrap().push("t2-end");
    });

    t1.await.unwrap();
    t2.await.unwrap();

    let seen = observed.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec!["t1-start", "t1-end", "t2-start", "t2-end"],
        "same-skill tasks must execute end-to-end in submission order",
    );
}

#[tokio::test]
async fn skill_lock_does_not_serialize_different_skills() {
    use tokio::time::{sleep, Duration};

    let map: SkillLockMap =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));

    let alpha = skill_lock(&map, "alpha");
    let beta = skill_lock(&map, "beta");

    let start = std::time::Instant::now();

    let t1 = tokio::spawn(async move {
        let _g = alpha.lock_owned().await;
        sleep(Duration::from_millis(50)).await;
    });
    let t2 = tokio::spawn(async move {
        let _g = beta.lock_owned().await;
        sleep(Duration::from_millis(50)).await;
    });

    t1.await.unwrap();
    t2.await.unwrap();

    let elapsed = start.elapsed();
    // If they were serialized this would be ~100ms; running in parallel
    // it lands well under 90ms even on a busy CI box.
    assert!(
        elapsed < Duration::from_millis(90),
        "different-skill locks should not serialize (took {elapsed:?})",
    );
}

// ── marker_present_for_slug short-circuit (v1.0.53) ──────────────────────────

/// `marker_row_at` is true only for a `kind='skill'` row for the slug AT the
/// given path. A row for the same slug elsewhere, or of another kind, does not
/// prove Scenery owns the canonical directory.
#[tokio::test]
async fn marker_present_returns_true_only_for_the_canonical_path() {
    use std::sync::Arc;
    let root = temp_root("marker-present");
    let state = Arc::new(AppState::bootstrap_in(root.clone()).unwrap());
    let conn = Connection::open(&state.db_path).unwrap();

    assert!(!super::marker_row_at(
        &conn,
        "demo",
        "/h/.agents/skills/demo"
    ));

    // A user's own copy of the same name, somewhere else.
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
         VALUES ('/elsewhere/demo', 'skill', 'demo', 'abc', 't')",
        [],
    )
    .unwrap();
    assert!(!super::marker_row_at(
        &conn,
        "demo",
        "/h/.agents/skills/demo"
    ));
    assert!(super::marker_row_at(&conn, "demo", "/elsewhere/demo"));

    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
         VALUES ('/h/.agents/skills/demo', 'skill', 'demo', 'abc', 't')",
        [],
    )
    .unwrap();
    assert!(super::marker_row_at(
        &conn,
        "demo",
        "/h/.agents/skills/demo"
    ));
    assert!(!super::marker_row_at(
        &conn,
        "other",
        "/h/.agents/skills/demo"
    ));

    // Wrong kind doesn't match.
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
         VALUES ('/x/mcp-slug', 'mcp', 'mcp-only', 'def', 't')",
        [],
    )
    .unwrap();
    assert!(!super::marker_row_at(&conn, "mcp-only", "/x/mcp-slug"));

    cleanup(&root);
}

// ── Bug A regression: F2 (`~/.claude/skills/<id>`) projection cleanup on
// Purge / per-device kill-switch Deactivate ───────────────────────────────────
//
// `purge_skill_blocking` and `handle_deactivate` already invoke
// `ManagedPathsPusher::remove_skill` (wired in since v1.0.51, commit
// 896dafb) — but until now nothing exercised that wiring above the
// pusher-unit level (`managed_paths/pusher_tests.rs` tests `remove_skill`
// directly, never through the reconciler handlers that are the documented
// call site). These tests close that gap end-to-end and pin the required
// invariant: the F2 projection comes down on Purge/Deactivate regardless of
// `managed_paths_mode` — that KV only gates F3's drift scanner
// (`managed_paths/drift.rs`), never F2's `remove_skill`, so "warn" must not
// suppress removal.

/// Set `HOME` to a fresh temp dir for the duration of `f`, holding the
/// crate-wide `ENV_MUTEX` so parallel tests never race on the env var, and
/// always restoring the previous value afterward even if `f` panics.
fn with_fake_home<T>(f: impl FnOnce(&std::path::Path) -> T) -> T {
    let _guard = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let home_override = scenery_core::home::HomeOverride::set(fake_home.path());

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(fake_home.path())));

    drop(home_override);

    match result {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e),
    }
}

#[test]
fn purge_skill_blocking_removes_f2_claude_skills_projection() {
    let root = temp_root("purge-f2-removes");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }

    with_fake_home(|home| {
        let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
        pusher
            .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
            .unwrap();

        let canonical = home.join(".agents/skills/demo");
        let link = home.join(".claude/skills/demo");
        assert!(
            canonical.is_dir(),
            "precondition: F2 projection must exist before purge"
        );
        assert!(
            link.is_symlink(),
            "precondition: Claude Code link must exist before purge"
        );

        super::purge_skill_blocking(&state, "demo").expect("purge_skill_blocking should succeed");

        assert!(
            !canonical.exists(),
            "BUG: Purge left the F2 skill dir orphaned at ~/.agents/skills/demo"
        );
        assert!(
            !link.exists() && !link.is_symlink(),
            "BUG: Purge left the ~/.claude/skills/demo link orphaned"
        );
    });

    cleanup(&root);
}

#[test]
fn purge_removes_an_edited_skill_when_its_backup_fails_and_tells_it() {
    let root = temp_root("purge-backup-fails");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }
    with_fake_home(|home| {
        let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
        pusher
            .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
            .unwrap();
        let canonical = home.join(".agents/skills/demo");
        let conn = Connection::open(&state.db_path).unwrap();
        let key = canonical.to_string_lossy().to_string();
        let mut prov = crate::managed_paths::marker::marker_provenance(&conn, &key);
        prov.origin = Some("auto_managed".into());
        crate::managed_paths::marker::set_marker_provenance(&conn, &key, &prov).unwrap();
        std::fs::write(canonical.join("SKILL.md"), b"user edits").unwrap();
        // A file where `restore-backups/` must go: the backup cannot be made.
        std::fs::write(root.join("restore-backups"), "blocker").unwrap();

        super::purge_skill_blocking(&state, "demo").unwrap();

        assert!(!canonical.exists(), "the revoke removes it regardless");
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_revoke_backup_failed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "IT is told through the audit pipeline");
    });
    cleanup(&root);
}

#[test]
fn purge_skill_blocking_removes_f2_projection_even_when_mode_is_warn() {
    let root = temp_root("purge-f2-warn-mode");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }
    // F4's org-level policy mode — must not gate F2 removal on an explicit
    // security action (Purge). Only F3's drift scanner reads this key.
    state.set_sync_state("managed_paths_mode", "warn").unwrap();

    with_fake_home(|home| {
        let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
        pusher
            .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
            .unwrap();

        let canonical = home.join(".agents/skills/demo");
        let link = home.join(".claude/skills/demo");

        super::purge_skill_blocking(&state, "demo").expect("purge_skill_blocking should succeed");

        assert!(
            !canonical.exists(),
            "BUG: managed_paths_mode=warn suppressed F2 removal during Purge"
        );
        assert!(
            !link.exists() && !link.is_symlink(),
            "BUG: managed_paths_mode=warn left the Claude Code link in place after Purge"
        );
    });

    cleanup(&root);
}

#[test]
fn purge_skill_blocking_does_not_touch_foreign_unmanaged_projection() {
    let root = temp_root("purge-f2-foreign-untouched");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    with_fake_home(|home| {
        // A real, unmanaged directory at the canonical path — e.g. left by
        // `npx skills`, Cursor, or Codex — never carrying Scenery's
        // `.scenery-managed.json` marker. Purge must never touch it.
        let agents_skills = home.join(".agents").join("skills");
        std::fs::create_dir_all(&agents_skills).unwrap();
        let foreign = agents_skills.join("demo");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("SKILL.md"), b"the user's own SKILL.md").unwrap();

        super::purge_skill_blocking(&state, "demo").expect(
            "purge_skill_blocking must not fail just because F2 refused to remove a foreign dir",
        );

        assert!(
            foreign.is_dir(),
            "BUG: Purge deleted a directory Scenery never marked as managed"
        );
        assert_eq!(
            std::fs::read(foreign.join("SKILL.md")).ok().as_deref(),
            Some(b"the user's own SKILL.md".as_ref()),
            "BUG: Purge modified content inside a foreign, unmanaged directory"
        );
    });

    cleanup(&root);
}

/// `handle_deactivate` is async and must hold `HOME` steady across its one
/// `.await` (the blocking `deactivate_skill_blocking` task plus the PATCH
/// status report), so — unlike the sync Purge tests above — this can't go
/// through the sync `with_fake_home` helper. `#[tokio::test]` defaults to a
/// current-thread runtime and this test has no other concurrent task, so
/// holding the std `ENV_MUTEX` across the single `.await` below cannot
/// deadlock or block a worker pool; same justification already used in
/// `managed_paths/adopt_publish_tests.rs`.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn handle_deactivate_removes_f2_claude_skills_projection() {
    use std::sync::Arc;

    let _guard = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let home_override = scenery_core::home::HomeOverride::set(fake_home.path());

    let root = temp_root("deactivate-f2-removes");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }
    let state_arc = Arc::new(state.clone());

    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    pusher
        .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
        .unwrap();

    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");
    assert!(
        canonical.is_dir(),
        "precondition: F2 projection must exist before deactivate"
    );

    let mut mock_server = mockito::Server::new_async().await;
    let iid = install_id();
    let url_path = format!("/api/installations/{iid}");
    let _m = mock_server
        .mock("PATCH", url_path.as_str())
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;

    let changed =
        super::handle_deactivate(iid, "demo", &state_arc, &mock_server.url(), Some(&pusher)).await;

    let canonical_gone = !canonical.exists();
    let link_gone = !link.exists() && !link.is_symlink();

    drop(home_override);

    assert!(
        changed,
        "handle_deactivate should report a tool-list change on success"
    );
    assert!(
        canonical_gone,
        "BUG: per-device kill-switch Deactivate left the F2 skill dir orphaned"
    );
    assert!(
        link_gone,
        "BUG: per-device kill-switch Deactivate left the Claude Code link orphaned"
    );

    cleanup(&root);
}

/// See `handle_deactivate_removes_f2_claude_skills_projection` above for the
/// `await_holding_lock` justification.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn handle_deactivate_removes_f2_projection_even_when_mode_is_warn() {
    use std::sync::Arc;

    let _guard = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let home_override = scenery_core::home::HomeOverride::set(fake_home.path());

    let root = temp_root("deactivate-f2-warn-mode");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }
    // F4's org-level policy mode — must not gate F2 removal on an explicit
    // security action (the per-device kill switch). Only F3's drift scanner
    // reads this key.
    state.set_sync_state("managed_paths_mode", "warn").unwrap();
    let state_arc = Arc::new(state.clone());

    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    pusher
        .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
        .unwrap();

    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");

    let mut mock_server = mockito::Server::new_async().await;
    let iid = install_id();
    let url_path = format!("/api/installations/{iid}");
    let _m = mock_server
        .mock("PATCH", url_path.as_str())
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;

    let changed =
        super::handle_deactivate(iid, "demo", &state_arc, &mock_server.url(), Some(&pusher)).await;

    let canonical_gone = !canonical.exists();
    let link_gone = !link.exists() && !link.is_symlink();

    drop(home_override);

    assert!(
        changed,
        "handle_deactivate should report a tool-list change on success"
    );
    assert!(
        canonical_gone,
        "BUG: managed_paths_mode=warn suppressed F2 removal during the per-device kill-switch Deactivate"
    );
    assert!(
        link_gone,
        "BUG: managed_paths_mode=warn left the Claude Code link in place after Deactivate"
    );

    cleanup(&root);
}

// ── Registry name → local folder name ──────────────────────────────────────

/// An adopted skill registered under its own name (another user's private
/// skill held the folder name) arrives as `x-bob` with `local_slug: x`. The
/// snapshot records the mapping, and every later event — snapshot, deactivate,
/// revoke — is translated to the folder name the rest of the reconciler uses.
#[test]
fn snapshot_records_folder_name_and_later_events_use_it() {
    let root = temp_root("local-names");
    let state = AppState::bootstrap_in(root.clone()).unwrap();

    let snapshot = SyncEvent::Snapshot {
        installations: vec![InstallationRecord {
            installation_id: install_id(),
            skill_id: "x-bob".to_string(),
            version: "0.0.0".to_string(),
            state: "installed".to_string(),
            source: Some("migrated:local".to_string()),
            local_slug: Some("x".to_string()),
            authorship: None,
            branch_state: None,
            base_version: None,
            desired_at: None,
        }],
        mcp_installations: None,
        plugin_installations: vec![],
        revocations: Some(vec![crate::sync::sse_client::RevocationRecord {
            artifact_type: "skill".to_string(),
            artifact_key: "x-bob".to_string(),
            version: None,
            signed: None,
        }]),
        org_policy: None,
        org_id: None,
    };
    match localize_skill_names(snapshot, &state) {
        SyncEvent::Snapshot {
            installations,
            revocations,
            ..
        } => {
            assert_eq!(installations[0].skill_id, "x");
            // Revocations stay keyed by REGISTRY id; the teardown maps them.
            assert_eq!(revocations.unwrap()[0].artifact_key, "x-bob");
        }
        other => panic!("unexpected {other:?}"),
    }

    let iid = install_id();
    match localize_skill_names(
        SyncEvent::Deactivate {
            installation_id: iid,
            skill_id: "x-bob".to_string(),
            user_uninstall: false,
        },
        &state,
    ) {
        SyncEvent::Deactivate { skill_id, .. } => assert_eq!(skill_id, "x"),
        other => panic!("unexpected {other:?}"),
    }
    cleanup(&root);
}

#[test]
fn names_without_a_mapping_pass_through_unchanged() {
    let root = temp_root("local-names-none");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    match localize_skill_names(
        SyncEvent::Revoke {
            artifact_type: "skill".to_string(),
            artifact_key: "caveman".to_string(),
            version: None,
        },
        &state,
    ) {
        SyncEvent::Revoke { artifact_key, .. } => assert_eq!(artifact_key, "caveman"),
        other => panic!("unexpected {other:?}"),
    }
    cleanup(&root);
}

// ── .cskill tar.gz unpacking ─────────────────────────────────────────────────

/// Build `<dir>/bundle.cskill` (tar.gz, wrapped in a `bundle/` dir) holding a
/// regular `SKILL.md` and, optionally, a hard-link entry `prompts/system.txt`.
fn write_cskill(dir: &Utf8PathBuf, hard_link_to: Option<&Utf8PathBuf>) -> Utf8PathBuf {
    let archive_path = dir.join("bundle.cskill");
    let file = std::fs::File::create(&archive_path).expect("create archive");
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(gz);

    let body = b"---\nname: T\ndescription: T.\n---\n\nBody.\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder
        .append_data(&mut header, "bundle/SKILL.md", &body[..])
        .expect("append SKILL.md");

    if let Some(target) = hard_link_to {
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Link);
        link.set_size(0);
        link.set_mode(0o644);
        builder
            .append_link(&mut link, "bundle/prompts/system.txt", target.as_std_path())
            .expect("append hard link");
    }

    builder
        .into_inner()
        .expect("finish tar")
        .finish()
        .expect("finish gzip");
    archive_path
}

#[test]
fn unpack_cskill_archive_refuses_a_hard_link_entry() {
    let root = temp_root("unpack-hard-link");
    std::fs::create_dir_all(&root).unwrap();
    let secret = root.join("secret.txt");
    std::fs::write(&secret, "TOP SECRET").unwrap();
    let archive = write_cskill(&root, Some(&secret));
    let dest = root.join("unpacked");

    let err =
        super::unpack_cskill_archive(&archive, &dest).expect_err("hard-link entry must be refused");
    assert!(err.to_string().contains("hard link"), "got: {err:#}");
    assert!(
        !dest.join("prompts/system.txt").exists(),
        "hard link must not be created"
    );

    cleanup(&root);
}

#[test]
fn unpack_cskill_archive_still_unpacks_regular_entries() {
    let root = temp_root("unpack-regular");
    std::fs::create_dir_all(&root).unwrap();
    let archive = write_cskill(&root, None);
    let dest = root.join("unpacked");

    super::unpack_cskill_archive(&archive, &dest).expect("regular archive unpacks");
    assert!(std::fs::read_to_string(dest.join("SKILL.md"))
        .unwrap()
        .contains("Body."));

    cleanup(&root);
}

// ── No F2 resurrection after uninstall ───────────────────────────────────────

/// A leftover F2 marker (no pending adopt takeover) must NOT make a real
/// registry version look phantom; the pending-takeover adopt flow still does.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn f2_marker_alone_is_not_phantom_but_pending_takeover_is() {
    // The check reads `~/.agents/skills` from $HOME, which other tests change:
    // hold the env lock and use a home of our own.
    let _env = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = temp_root("phantom-guard");
    let _restore = scenery_core::home::HomeOverride::set(root.as_std_path());
    let state = std::sync::Arc::new(AppState::bootstrap_in(root.clone()).unwrap());
    {
        let canonical = crate::managed_paths::paths::agents_skills_dir()
            .unwrap()
            .join("demo");
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
             VALUES (?1, 'skill', 'demo', 'h', '2026-01-01T00:00:00Z')",
            [canonical.to_string_lossy().to_string()],
        )
        .unwrap();
    }
    assert!(
        !super::is_phantom_artifact(None, "0.1.1", &state, "demo").await,
        "leftover marker must not resurrect an uninstalled registry skill"
    );
    assert!(super::is_phantom_artifact(None, "0.0.0", &state, "demo").await);
    assert!(super::is_phantom_artifact(Some("migrated:local"), "1.0.0", &state, "demo").await);

    state
        .record_pending_adopt_takeover("demo", "/orig/demo")
        .unwrap();
    assert!(
        super::is_phantom_artifact(None, "1.0.0", &state, "demo").await,
        "marker + pending adopt takeover is the legitimate phantom case"
    );
    cleanup(&root);
}

/// End to end: install + push + uninstall leaves nothing the phantom check
/// (marker row or local content) could latch onto.
#[tokio::test]
async fn nothing_for_phantom_check_remains_after_uninstall() {
    let root = temp_root("phantom-after-uninstall");
    let state = std::sync::Arc::new(AppState::bootstrap_in(root.clone()).unwrap());
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "0.1.0", false);
    }
    let marker_gone = {
        let st = state.clone();
        tokio::task::spawn_blocking(move || {
            with_fake_home(|_home| {
                crate::managed_paths::register_core_hooks();
                crate::managed_paths::ManagedPathsPusher::new(&st)
                    .push_skill("demo", Some("i"), b"---\nname: demo\n---\n", &[])
                    .unwrap();
                scenery_core::installer::uninstall_skill(&st, "demo").unwrap();
                let conn = Connection::open(&st.db_path).unwrap();
                let n: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM managed_path_markers WHERE slug='demo'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                n == 0
            })
        })
        .await
        .unwrap()
    };
    assert!(marker_gone, "uninstall must delete the F2 marker row");
    cleanup(&root);
}

// ── Bundled files survive adopt → publish → install ──────────────────────────

/// Every file of a skill tree, root SKILL.md included, as
/// `rel -> (sha256 of the bytes, executable)`.
#[cfg(unix)]
fn snapshot_tree(dir: &std::path::Path) -> std::collections::BTreeMap<String, (String, bool)> {
    use sha2::{Digest, Sha256};
    let digest = |b: &[u8]| hex::encode(Sha256::digest(b));
    let mut m: std::collections::BTreeMap<String, (String, bool)> =
        scenery_core::pack::collect_tree_files(dir)
            .into_iter()
            .map(|f| (f.rel, (digest(&f.bytes), f.executable)))
            .collect();
    m.insert(
        "SKILL.md".into(),
        (digest(&std::fs::read(dir.join("SKILL.md")).unwrap()), false),
    );
    m
}

/// The user's skill at `~/.agents/skills/<slug>/` has scripts/ (executable),
/// references/, root notes and a binary asset. It is packed the way the daemon
/// uploads it, unpacked and installed the way the reconciler installs the
/// published `.cskill`, and converted in place by the F2 push. The live
/// directory must equal the original byte for byte, with the script still
/// executable. (The registry's compile step is covered by the backend tests:
/// it ships every file of the uploaded tree.)
#[cfg(unix)]
#[test]
fn adopted_skill_with_bundled_files_round_trips_byte_for_byte() {
    use scenery_core::installer::{install_unpacked_skill, InstallMode};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let root = temp_root("adopt-roundtrip");
    let state = Arc::new(AppState::bootstrap_in(root.clone()).unwrap());

    with_fake_home(|home| {
        let slug = "extras-skill";
        let dir = home.join(".agents/skills").join(slug);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::create_dir_all(dir.join("references/deep")).unwrap();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {slug}\ndescription: Round trip.\nmetadata:\n  scenery:\n    version: 0.1.0\n    publisher: acme\n---\n\nSee notes.md and scripts/run.sh.\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("notes.md"), "root level notes\n").unwrap();
        std::fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\necho ok\n").unwrap();
        std::fs::set_permissions(
            dir.join("scripts/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(dir.join("references/deep/api.md"), "# api\n").unwrap();
        let binary: Vec<u8> = (0..=255u8).chain([0x89, 0x50, 0x00, 0xff]).collect();
        std::fs::write(dir.join("assets/logo.bin"), &binary).unwrap();
        // Includes a file whose name would collide under `with_extension("tmp")`.
        std::fs::write(dir.join("scripts/helper.tmp"), "kept\n").unwrap();
        std::fs::write(dir.join("scripts/helper.sh"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(
            dir.join("scripts/helper.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let before = snapshot_tree(&dir);
        assert!(
            before["scripts/run.sh"].1,
            "precondition: script is executable"
        );

        // Daemon upload -> registry stores the tree -> runner downloads it.
        let tgz = scenery_core::pack::pack_dir_to_tar_gz(&dir).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cskill = camino::Utf8PathBuf::from_path_buf(tmp.path().join("a.cskill")).unwrap();
        std::fs::write(&cskill, tgz).unwrap();
        let unpacked = camino::Utf8PathBuf::from_path_buf(tmp.path().join("unpacked")).unwrap();
        scenery_core::safe_unpack::unpack_cskill_archive(&cskill, &unpacked).unwrap();
        let pkg = scenery_manifest::SkillPackage::load_from_dir(&unpacked).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        // Adopt of the canonical directory: converted to managed in place.
        state
            .record_pending_adopt_takeover(slug, &dir.to_string_lossy())
            .unwrap();
        let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
        super::push_skill_to_claude(Some(&pusher), slug, Some("inst-1"), &state).unwrap();

        let after = snapshot_tree(&dir);
        assert_eq!(
            after, before,
            "the converted directory must equal the original"
        );
        assert!(after["scripts/run.sh"].1, "script must stay executable");
        assert!(after["scripts/helper.sh"].1);
        assert!(
            dir.join(".scenery-managed.json").is_file(),
            "converted to managed"
        );
        // Claude Code sees the same tree through its link.
        let claude = home.join(".claude/skills").join(slug);
        assert!(claude.join("scripts/run.sh").is_file());
        assert_eq!(
            std::fs::read(claude.join("assets/logo.bin")).unwrap(),
            binary
        );
    });

    cleanup(&root);
}

// ── Tracked skills are never overwritten by a registry install ────────────────

#[tokio::test]
async fn a_registry_install_is_skipped_while_the_owner_tracks_that_folder() {
    use super::{handle_install, ReconcilerStats};
    let root = temp_root("tracked-skip");
    let state = std::sync::Arc::new(AppState::bootstrap_in(root.clone()).unwrap());
    crate::managed_paths::tracked::upsert(
        &state,
        "/h/.agents/skills/pdf",
        "pdf",
        "git_tracked",
        Some("adam~pdf"),
        None,
        Some("0.1.0"),
        "h",
    )
    .unwrap();
    let stats = std::sync::Arc::new(std::sync::Mutex::new(ReconcilerStats {
        pending: 1,
        ..Default::default()
    }));

    let ok = handle_install(
        install_id(),
        "pdf",
        "9.9.9",
        None,
        &state,
        "http://127.0.0.1:1",
        &stats,
        None,
    )
    .await;

    assert!(!ok);
    assert_eq!(stats.lock().unwrap().errors, 1);
    // Nothing was fetched or written: no install dir for the registry copy.
    assert!(!root.join("skills/pdf").exists());
    cleanup(&root);
}

#[test]
fn a_private_skill_is_fetched_by_its_registry_id_not_the_bare_folder_name() {
    let root = temp_root("registry-id-fetch");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    state.record_skill_local_name("adam~pdf", "pdf").unwrap();
    let mut server = mockito::Server::new();
    let private = server
        .mock("GET", "/skills/adam~pdf/versions/0.1.0")
        .with_status(404)
        .expect(1)
        .create();
    let catalog = server
        .mock("GET", "/skills/pdf/versions/0.1.0")
        .with_status(404)
        .expect(0)
        .create();

    // Local folder `pdf`; the install fails (404), but only after asking for
    // the PRIVATE id: the org catalog's `pdf` must never be fetched instead.
    let err = super::install_from_registry_blocking(
        &state,
        &server.url(),
        "pdf",
        None,
        "0.1.0",
        install_id(),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("adam~pdf"), "{err:#}");
    private.assert();
    catalog.assert();
    cleanup(&root);
}

// ── user-uninstalled own skill: tombstone vs snapshot / portal reinstall ─────

fn tombstone(state: &AppState, skill_id: &str, slug: &str) {
    scenery_core::own_uninstall_outbox::record(
        state,
        &scenery_core::own_uninstall_outbox::Entry {
            skill_id: skill_id.to_string(),
            local_slug: slug.to_string(),
            installation_id: Some(install_id().to_string()),
            local_edits: false,
            registry_url: "http://127.0.0.1:9".to_string(),
            attempts: 0,
            next_try_at: 0,
        },
    )
    .unwrap();
}

fn desired_pdf() -> Vec<InstallationRecord> {
    vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "adam~pdf".to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }]
}

#[test]
fn failed_archive_then_reconnect_snapshot_does_not_reinstall_the_skill() {
    let root = temp_root("tombstone-snapshot");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // Before the uninstall the stale backend row would install it.
    assert_eq!(
        build_derived_events_blocking(desired_pdf(), &state).len(),
        1,
        "control: without a tombstone the snapshot installs it"
    );
    tombstone(&state, "adam~pdf", "pdf");
    assert!(
        build_derived_events_blocking(desired_pdf(), &state).is_empty(),
        "a tombstoned skill is never derived as an Install"
    );
    // Same after a daemon restart (a fresh AppState on the same state dir).
    let again = AppState::bootstrap_in(root.clone()).unwrap();
    assert!(build_derived_events_blocking(desired_pdf(), &again).is_empty());
    cleanup(&root);
}

#[test]
fn tombstone_lifts_once_confirmed_or_cleared() {
    let root = temp_root("tombstone-clear");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    tombstone(&state, "adam~pdf", "pdf");
    assert!(scenery_core::own_uninstall_outbox::clear(&state, "pdf"));
    assert_eq!(
        build_derived_events_blocking(desired_pdf(), &state).len(),
        1
    );
    cleanup(&root);
}

#[test]
fn snapshot_never_installs_a_different_catalog_version_over_a_local_branch() {
    let root = temp_root("snapshot-branch");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "cat-skill", "1.0.0", false);
    let conn = Connection::open(&state.db_path).unwrap();
    crate::managed_paths::local_edits::note_snapshot(
        &conn,
        "cat-skill",
        Some("catalog"),
        None,
        None,
    );
    conn.execute(
        "UPDATE skill_local_state SET branch_state = 'branch' WHERE skill_id = 'cat-skill'",
        [],
    )
    .unwrap();
    let rec = |branch: Option<&str>| InstallationRecord {
        installation_id: install_id(),
        skill_id: "cat-skill".to_string(),
        version: "1.1.0".to_string(),
        state: "desired".to_string(),
        source: None,
        local_slug: None,
        authorship: Some("catalog".into()),
        branch_state: branch.map(str::to_string),
        base_version: None,
        desired_at: None,
    };
    // the backend still says branch: the new catalog version waits
    assert!(build_derived_events_blocking(vec![rec(Some("branch"))], &state).is_empty());
    // after a rollback/discard the backend says none: it installs
    let events = build_derived_events_blocking(vec![rec(Some("none"))], &state);
    assert_eq!(events.len(), 1);
    cleanup(&root);
}

// ── an edit named by another id than the one the tool was installed under ────

fn row_under(state: &AppState, folder: &str, installation: Uuid) {
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    conn.execute(
        "INSERT INTO installed_skills (skill_id, active_version, install_root, channel, current_status, installation_id) \
         VALUES (?1, '0.1.0', ?3, NULL, 'active', ?2)",
        rusqlite::params![
            folder,
            installation.to_string(),
            state.root_dir.join("skills").join(folder).as_str()
        ],
    )
    .unwrap();
}

#[test]
fn an_edit_delivered_under_the_private_id_is_found_in_the_folder_it_was_installed_under() {
    let root = temp_root("edit-other-id");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let iid = install_id();
    row_under(&state, "scntest2-written", iid);
    // The server names the edit by the author's private id.
    assert_eq!(
        super::installed_folder_for(&state, iid, "acc-a~scntest2-written"),
        "scntest2-written"
    );
    // Another installation (or none) keeps the id as sent.
    assert_eq!(
        super::installed_folder_for(&state, Uuid::new_v4(), "acc-a~other"),
        "acc-a~other"
    );
    // Deactivate and purge find the same folder.
    let ev = super::localize_skill_names(
        SyncEvent::Deactivate {
            installation_id: iid,
            skill_id: "acc-a~scntest2-written".to_string(),
            user_uninstall: false,
        },
        &state,
    );
    assert!(matches!(ev, SyncEvent::Deactivate { skill_id, .. } if skill_id == "scntest2-written"));
    let ev = super::localize_skill_names(
        SyncEvent::Purge {
            installation_id: iid,
            skill_id: "acc-a~scntest2-written".to_string(),
        },
        &state,
    );
    assert!(matches!(ev, SyncEvent::Purge { skill_id, .. } if skill_id == "scntest2-written"));
    cleanup(&root);
}

#[test]
fn the_edit_is_fetched_by_the_private_id_into_the_installed_folder() {
    let root = temp_root("edit-other-id-fetch");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let mut server = mockito::Server::new();
    let private = server
        .mock("GET", "/skills/acc-a~scntest2-written/versions/0.2.0")
        .with_status(404)
        .expect(1)
        .create();
    let share = server
        .mock("GET", "/skills/scntest2-written/versions/0.2.0")
        .with_status(404)
        .expect(0)
        .create();
    let err = super::install_from_registry_blocking(
        &state,
        &server.url(),
        "scntest2-written",
        Some("acc-a~scntest2-written"),
        "0.2.0",
        install_id(),
    )
    .unwrap_err();
    assert!(
        format!("{err:#}").contains("acc-a~scntest2-written"),
        "{err:#}"
    );
    private.assert();
    share.assert();
    cleanup(&root);
}

/// The server's live `install` event for a portal edit now names the install
/// row's id (the share copy's), not the private original's: the folder and
/// the artifact are both that id, and the two ways of finding the folder agree.
#[test]
fn the_servers_live_install_event_by_the_share_copy_id_agrees_with_the_installation_lookup() {
    let root = temp_root("edit-share-id");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let iid = install_id();
    row_under(&state, "scntest2-written", iid);
    let event = SyncEvent::Install {
        installation_id: iid,
        skill_id: "scntest2-written".to_string(),
        version: "0.2.0+f104".to_string(),
        source: None,
    };
    let SyncEvent::Install {
        skill_id,
        installation_id,
        ..
    } = super::localize_skill_names(event, &state)
    else {
        panic!("an install event stays an install event");
    };
    assert_eq!(skill_id, "scntest2-written");
    assert_eq!(
        super::installed_folder_for(&state, installation_id, &skill_id),
        "scntest2-written"
    );
    cleanup(&root);
}

/// `installation_id` is not unique. An uninstall or purge must never become a
/// no-op because of it: the record whose folder the event names wins, else every
/// Scenery-managed match (inside the skills root) is acted on; a row stored
/// outside the skills root is never touched.
#[test]
fn an_installation_id_on_two_rows_still_uninstalls_the_right_folders() {
    let root = temp_root("edit-ambiguous");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let iid = install_id();
    row_under(&state, "folder-a", iid);
    row_under(&state, "folder-b", iid);
    // a record that claims the id from outside the skills root
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, install_root, channel, current_status, installation_id) \
             VALUES ('stranger', '0.1.0', '/elsewhere/stranger', NULL, 'active', ?1)",
            [iid.to_string()],
        )
        .unwrap();
    // the event names no known folder: every managed match, none outside
    assert_eq!(
        super::removal_targets(&state, iid, "acc~x"),
        vec!["folder-a".to_string(), "folder-b".to_string()]
    );
    // the event names one record's own folder: just that one
    assert_eq!(
        super::removal_targets(&state, iid, "folder-b"),
        vec!["folder-b".to_string()]
    );
    // the install side never guesses between two: the id as sent
    assert_eq!(super::installed_folder_for(&state, iid, "acc~x"), "acc~x");
    // one managed record: that folder
    let single = install_id();
    row_under(&state, "only-one", single);
    assert_eq!(
        super::removal_targets(&state, single, "acc~y"),
        vec!["only-one".to_string()]
    );
    cleanup(&root);
}

/// A crash between `links::set_active`'s two renames (Windows) leaves no
/// `active` and the two side links. The next snapshot reads the skill as not
/// installed here and derives an Install, whose `install_layout` finds the
/// version local and calls `flip_active_symlink` -> `set_active`, which
/// clears the side links first (`links_tests::set_active_clears_side_links_a_crash_left`).
#[test]
fn snapshot_reinstalls_after_a_crash_between_the_active_renames() {
    let root = temp_root("snapshot-active-crash");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "crashed-skill", "1.0.0", true);
    let conn = Connection::open(&state.db_path).unwrap();
    seed_skill(&conn, "crashed-skill", "1.0.0", false);
    let install_root = state.root_dir.join("skills").join("crashed-skill");
    let version_dir = install_root.join("versions").join("1.0.0");
    for side in [".active.scenery-old", ".active.scenery-new"] {
        scenery_core::links::create_dir_link(
            version_dir.as_std_path(),
            install_root.join(side).as_std_path(),
        )
        .unwrap();
    }

    let installations = vec![InstallationRecord {
        installation_id: install_id(),
        skill_id: "crashed-skill".to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }];

    let events = build_derived_events_blocking(installations, &state);

    assert!(
        matches!(events.as_slice(), [SyncEvent::Install { skill_id, .. }] if skill_id == "crashed-skill"),
        "a missing active link must derive an install: {events:?}"
    );
    cleanup(&root);
}

/// Runs `handle_deactivate` (an IT revoke) on a pushed skill `demo` whose
/// `active` entry is made by `make_active`; returns (changed, deactivated
/// flag, client folders gone, install root).
#[allow(clippy::await_holding_lock)]
async fn deactivate_with_active(
    label: &str,
    make_active: impl FnOnce(&std::path::Path),
) -> (bool, i64, bool, Utf8PathBuf, Utf8PathBuf) {
    use std::sync::Arc;
    let _guard = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let home_override = scenery_core::home::HomeOverride::set(fake_home.path());
    let root = temp_root(label);
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", false);
    }
    let install_root = state.root_dir.join("skills").join("demo");
    std::fs::create_dir_all(install_root.as_std_path()).unwrap();
    make_active(install_root.join("active").as_std_path());
    let state_arc = Arc::new(state.clone());
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    pusher
        .push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[])
        .unwrap();
    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");
    assert!(canonical.is_dir(), "precondition: pushed");

    let mut mock_server = mockito::Server::new_async().await;
    let iid = install_id();
    let url_path = format!("/api/installations/{iid}");
    let _m = mock_server
        .mock("PATCH", url_path.as_str())
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    let changed =
        super::handle_deactivate(iid, "demo", &state_arc, &mock_server.url(), Some(&pusher)).await;
    let torn_down = !canonical.exists() && !link.exists() && !link.is_symlink();
    drop(home_override);
    let conn = Connection::open(&state.db_path).unwrap();
    let flag: i64 = conn
        .query_row(
            "SELECT deactivated FROM installed_skills WHERE skill_id = 'demo'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    (changed, flag, torn_down, install_root, root)
}

/// A kill switch never stops on what sits at `active`: an entry Scenery will
/// not move (here a FIFO, like an online-only file on Windows) is left as it
/// is, and the skill is still deactivated and taken out of every client.
// Unix only: the test makes a FIFO, which a test cannot make on Windows.
#[cfg(unix)]
#[tokio::test]
async fn deactivate_goes_on_when_active_cannot_be_cleared() {
    let (changed, flag, torn_down, install_root, root) =
        deactivate_with_active("deactivate-fifo-active", |active| {
            let c = std::ffi::CString::new(active.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: `c` is a NUL-terminated path alive for the call.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        })
        .await;

    assert!(changed, "the revoke must report success");
    assert_eq!(flag, 1, "the row must be marked deactivated");
    assert!(torn_down, "the client folders must be torn down");
    assert_eq!(
        scenery_core::reparse::classify(install_root.join("active").as_std_path()).unwrap(),
        scenery_core::reparse::Entry::OtherReparse { tag: 0 },
        "the entry is left as it was"
    );
    cleanup(&root);
}

/// A real folder at `active` is moved aside whole (never deleted) and the
/// skill is deactivated.
#[tokio::test]
async fn deactivate_moves_a_real_folder_at_active_aside() {
    let (changed, flag, torn_down, install_root, root) =
        deactivate_with_active("deactivate-folder-active", |active| {
            std::fs::create_dir(active).unwrap();
            std::fs::write(active.join("keep.txt"), b"keep").unwrap();
        })
        .await;

    assert!(changed && flag == 1 && torn_down);
    assert!(!install_root.join("active").exists());
    let aside: Vec<_> = std::fs::read_dir(install_root.as_std_path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| scenery_core::links::is_side_name(&e.file_name()))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read(aside[0].path().join("keep.txt")).unwrap(),
        b"keep"
    );
    cleanup(&root);
}

/// After such a deactivation the next snapshot does not ask again for an
/// entry it cannot clear, so a revoke is not repeated forever.
// Unix only: the test makes a FIFO, which a test cannot make on Windows.
#[cfg(unix)]
#[test]
fn snapshot_does_not_redo_a_deactivation_it_cannot_finish() {
    let root = temp_root("snapshot-fifo-active");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    {
        let conn = Connection::open(&state.db_path).unwrap();
        seed_skill(&conn, "demo", "1.0.0", true);
    }
    let install_root = state.root_dir.join("skills").join("demo");
    std::fs::create_dir_all(install_root.as_std_path()).unwrap();
    let c = std::ffi::CString::new(install_root.join("active").as_str()).unwrap();
    // SAFETY: `c` is a NUL-terminated path alive for the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let record = |state: &str| InstallationRecord {
        installation_id: install_id(),
        skill_id: "demo".to_string(),
        version: "1.0.0".to_string(),
        state: state.to_string(),
        source: None,
        local_slug: None,
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    };

    assert!(build_derived_events_blocking(vec![record("deactivated")], &state).is_empty());

    // A link left there is still cleared on the next snapshot.
    std::fs::remove_file(install_root.join("active").as_std_path()).unwrap();
    std::fs::create_dir_all(install_root.join("versions/1.0.0").as_std_path()).unwrap();
    scenery_core::links::create_dir_link(
        install_root.join("versions/1.0.0").as_std_path(),
        install_root.join("active").as_std_path(),
    )
    .unwrap();
    assert!(matches!(
        build_derived_events_blocking(vec![record("deactivated")], &state).as_slice(),
        [SyncEvent::Deactivate { .. }]
    ));
    cleanup(&root);
}

// ── a private registry skill on a device that did not create it ──────────────

/// `adam~notes` as the backend sends it to a freshly paired device: no
/// `local_slug`, and nothing about it recorded here yet.
fn private_notes(installation_id: Uuid) -> InstallationRecord {
    InstallationRecord {
        installation_id,
        skill_id: "adam~notes".to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: None,
        authorship: Some("own".into()),
        branch_state: None,
        base_version: None,
        desired_at: None,
    }
}

fn snapshot_of(installations: Vec<InstallationRecord>) -> SyncEvent {
    SyncEvent::Snapshot {
        installations,
        mcp_installations: None,
        plugin_installations: vec![],
        revocations: None,
        org_policy: None,
        org_id: None,
    }
}

fn localized(state: &AppState, installations: Vec<InstallationRecord>) -> Vec<InstallationRecord> {
    match localize_skill_names(snapshot_of(installations), state) {
        SyncEvent::Snapshot { installations, .. } => installations,
        other => panic!("a snapshot stays a snapshot: {other:?}"),
    }
}

const NOTES_MD: &str = "---\nname: notes\ndescription: Adam's notes\nmetadata:\n  scenery:\n    version: 1.0.0\n---\nbody\n";

/// The whole round: the snapshot settles the folder `notes` before anything is
/// installed, the install lands there with its installation id, the push
/// reaches the client folders, the updater leaves it alone, and the next
/// snapshot asks for nothing.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn private_snapshot_install_without_local_slug_lands_mapped_and_survives_updater() {
    use super::{handle_install, ReconcilerStats};
    use std::sync::{Arc, Mutex};
    let _lock = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude").join("skills")).unwrap();
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state = Arc::new(
        AppState::bootstrap_in(Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap())
            .unwrap(),
    );
    let iid = install_id();
    let mut server = mockito::Server::new_async().await;
    let (meta, body) = crate::test_support::mock_skill_artifact(
        &mut server,
        &state,
        "adam~notes",
        "1.0.0",
        &[("SKILL.md", NOTES_MD.as_bytes())],
    );
    let _patch = server
        .mock("PATCH", format!("/api/installations/{iid}").as_str())
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;

    let records = localized(&state, vec![private_notes(iid)]);
    assert_eq!(state.skill_local_name("adam~notes"), "notes");
    let events = build_derived_events_blocking(records, &state);
    let [SyncEvent::Install { skill_id, .. }] = events.as_slice() else {
        panic!("one install expected: {events:?}");
    };
    assert_eq!(skill_id, "notes");

    let since = scenery_core::timefmt::now() - time::Duration::seconds(1);
    let stats = Arc::new(Mutex::new(ReconcilerStats {
        pending: 1,
        ..Default::default()
    }));
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    assert!(
        handle_install(
            iid,
            skill_id,
            "1.0.0",
            None,
            &state,
            &server.url(),
            &stats,
            Some(&pusher),
        )
        .await
    );
    meta.assert_async().await;
    body.assert_async().await;

    let (row_iid, source): (Option<String>, Option<String>) = Connection::open(&state.db_path)
        .unwrap()
        .query_row(
            "SELECT installation_id, source FROM installed_skills WHERE skill_id = 'notes'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(row_iid.as_deref(), Some(iid.to_string().as_str()));
    assert_eq!(source.as_deref(), Some("registry"));
    assert_eq!(
        crate::managed_paths::projection_outcome::read_since(&state, "notes", since).unwrap(),
        Some(crate::managed_paths::projection_outcome::ProjectionOutcome::Ok)
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/skills/notes/SKILL.md")).unwrap(),
        NOTES_MD
    );

    // The updater: the status endpoint would answer "unknown" for everything,
    // and must never be asked about the bare folder name.
    let status = server
        .mock("POST", "/skills/status")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"statuses":{},"unknown":["notes","adam~notes"]}"#)
        .expect(0)
        .create_async()
        .await;
    let (st, url) = (Arc::clone(&state), server.url());
    tokio::task::spawn_blocking(move || {
        scenery_core::updater::check_skill_updates(
            &st,
            &scenery_core::registry::RegistryClient::new(url),
            &scenery_core::policy::MockPolicyClient::new(),
        )
        .unwrap()
    })
    .await
    .unwrap();
    status.assert_async().await;
    assert!(state
        .root_dir
        .join("skills/notes/active/SKILL.md")
        .as_std_path()
        .is_file());
    assert!(home.join(".agents/skills/notes/SKILL.md").is_file());

    // The same snapshot again: nothing to do.
    let again = localized(&state, vec![private_notes(iid)]);
    assert!(build_derived_events_blocking(again, &state).is_empty());
}

/// Owner decision 6 on a settled private record: the user's own folder
/// `Notes` is already there, and a private `adam~notes` arrives and settles
/// on the folder name `notes`. Its folder differs from the user's only by
/// capitals, so it is not installed, and the user's folder is left as it is.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn a_settled_private_record_is_not_installed_over_the_users_folder_in_other_capitals() {
    use super::{handle_install, ReconcilerStats};
    use std::sync::{Arc, Mutex};
    let _lock = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let users = home.join(".claude").join("skills").join("Notes");
    std::fs::create_dir_all(&users).unwrap();
    std::fs::write(users.join("SKILL.md"), b"my own notes").unwrap();
    if !users.with_file_name("notes").exists() {
        // A case-sensitive volume: `Notes` and `notes` are two folders, and
        // the rule does not apply.
        return;
    }
    let names = |dir: &std::path::Path| -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state = Arc::new(
        AppState::bootstrap_in(Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap())
            .unwrap(),
    );
    let iid = install_id();
    let mut server = mockito::Server::new_async().await;
    let (meta, body) = crate::test_support::mock_skill_artifact(
        &mut server,
        &state,
        "adam~notes",
        "1.0.0",
        &[("SKILL.md", NOTES_MD.as_bytes())],
    );
    // Refused before anything is downloaded, and IT is told it failed.
    let meta = meta.expect(0);
    let body = body.expect(0);
    let patch = server
        .mock("PATCH", format!("/api/installations/{iid}").as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "state": "error" }),
        ))
        .with_status(200)
        .with_body("{}")
        .expect_at_least(1)
        .create_async()
        .await;

    let records = localized(&state, vec![private_notes(iid)]);
    assert_eq!(state.skill_local_name("adam~notes"), "notes");
    let events = build_derived_events_blocking(records, &state);
    let [SyncEvent::Install { skill_id, .. }] = events.as_slice() else {
        panic!("one install expected: {events:?}");
    };
    let stats = Arc::new(Mutex::new(ReconcilerStats {
        pending: 1,
        ..Default::default()
    }));
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    let _ = handle_install(
        iid,
        skill_id,
        "1.0.0",
        None,
        &state,
        &server.url(),
        &stats,
        Some(&pusher),
    )
    .await;
    meta.assert_async().await;
    body.assert_async().await;
    patch.assert_async().await;

    assert_eq!(names(&home.join(".claude").join("skills")), ["Notes"]);
    assert_eq!(
        std::fs::read(users.join("SKILL.md")).unwrap(),
        b"my own notes"
    );
    assert!(names(&home.join(".agents").join("skills")).is_empty());
    let active: i64 = Connection::open(&state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE current_status = 'active'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, 0, "nothing is installed");
}

/// A bundle whose manifest names another skill than the folder it was asked
/// to be installed as is refused, and nothing of it is left behind.
#[test]
fn a_bundle_named_differently_from_its_local_name_is_refused_and_leaves_nothing() {
    let root = temp_root("bundle-name-mismatch");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let mut server = mockito::Server::new();
    let other = NOTES_MD.replace("name: notes", "name: other");
    let (meta, body) = crate::test_support::mock_skill_artifact(
        &mut server,
        &state,
        "adam~notes",
        "1.0.0",
        &[("SKILL.md", other.as_bytes())],
    );
    let err = super::install_from_registry_blocking(
        &state,
        &server.url(),
        "notes",
        Some("adam~notes"),
        "1.0.0",
        install_id(),
    )
    .unwrap_err();
    meta.assert();
    body.assert();
    assert!(format!("{err:#}").contains("other"), "{err:#}");
    assert!(!root.join("skills/other").exists());
    assert!(!root.join("skills/notes").exists());
    let rows: i64 = Connection::open(&state.db_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM installed_skills", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
    let left: Vec<_> = std::fs::read_dir(root.join("tmp"))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "nothing left in tmp: {left:?}");
    cleanup(&root);
}

/// The folder name a private record would take is already a different
/// installed skill (or asked for by another record of the same snapshot):
/// the private record is not installed, nothing is mapped, and the installed
/// skill is untouched.
#[test]
fn a_private_record_whose_name_is_taken_by_another_installed_skill_is_not_installed() {
    let root = temp_root("private-name-taken");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    seed_skill_with_fs(&state, "notes", "2.0.0", false);
    let catalog = install_id();
    Connection::open(&state.db_path)
        .unwrap()
        .execute(
            "UPDATE installed_skills SET installation_id = ?1, source = 'registry' WHERE skill_id = 'notes'",
            [catalog.to_string()],
        )
        .unwrap();

    let records = localized(&state, vec![private_notes(install_id())]);
    assert!(records.is_empty(), "{records:?}");
    assert_eq!(state.skill_local_name("adam~notes"), "adam~notes");
    assert_eq!(state.registry_name_for_local("notes"), None);
    let (version, row_iid): (String, String) = Connection::open(&state.db_path)
        .unwrap()
        .query_row(
            "SELECT active_version, installation_id FROM installed_skills WHERE skill_id = 'notes'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((version.as_str(), row_iid), ("2.0.0", catalog.to_string()));
    assert!(root.join("skills/notes/active").exists());

    // Not installed anywhere yet, but the catalog's `notes` comes in the same
    // snapshot: the private record does not take its folder.
    let fresh_root = temp_root("private-name-peer");
    let fresh = AppState::bootstrap_in(fresh_root.clone()).unwrap();
    let mut catalog_notes = private_notes(install_id());
    catalog_notes.skill_id = "notes".into();
    let records = localized(&fresh, vec![private_notes(install_id()), catalog_notes]);
    let ids: Vec<_> = records.iter().map(|r| r.skill_id.as_str()).collect();
    assert_eq!(ids, ["notes"]);
    assert_eq!(fresh.skill_local_name("adam~notes"), "adam~notes");
    assert_eq!(fresh.registry_name_for_local("notes"), None);
    cleanup(&fresh_root);
    cleanup(&root);
}

/// Records that already say where they go behave as before: a recorded
/// mapping wins, a `local_slug` is recorded as sent, and a catalog id passes
/// through unmapped.
#[test]
fn private_records_with_a_mapping_or_local_slug_and_catalog_records_are_unchanged() {
    let root = temp_root("private-name-unchanged");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    state
        .record_skill_local_name("adam~notes", "notes-2")
        .unwrap();
    let mut with_slug = private_notes(install_id());
    with_slug.skill_id = "adam~pdf".into();
    with_slug.local_slug = Some("pdf-mine".into());
    let mut catalog = private_notes(install_id());
    catalog.skill_id = "caveman".into();

    let records = localized(
        &state,
        vec![private_notes(install_id()), with_slug, catalog],
    );
    let ids: Vec<_> = records.iter().map(|r| r.skill_id.as_str()).collect();
    assert_eq!(ids, ["notes-2", "pdf-mine", "caveman"]);
    assert_eq!(state.skill_local_name("adam~notes"), "notes-2");
    assert_eq!(state.registry_name_for_local("notes"), None);
    assert_eq!(state.skill_local_name("adam~pdf"), "pdf-mine");
    assert_eq!(state.registry_name_for_local("caveman"), None);
    cleanup(&root);
}
