//! An IT removal (deactivate, purge, revoke) of a skill whose folder holds an
//! online-only file and cannot be moved whole: the folder stays as it is, its
//! marker row is kept, the removal is reported as incomplete (once, reason
//! `held_reparse_point`), and discovery never takes the folder for a new
//! skill of the user's. Runs everywhere: the home is a temp folder
//! (HomeOverride) and the online-only file is the classifier stand-in.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::marker::{
    insert_db_marker, set_marker_provenance, write_file_marker_with, ManagedPathMarker, Provenance,
};
use crate::managed_paths::reparse_hold::{self, seam};
use crate::managed_paths::ENV_MUTEX;

struct Fixture {
    _tmp: tempfile::TempDir,
    state: AppState,
    home: std::path::PathBuf,
    dir: std::path::PathBuf,
    _home: scenery_core::home::HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn fixture() -> Fixture {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let home_override = scenery_core::home::HomeOverride::set(&home);
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    let dir = home.join(".agents").join("skills").join("x");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), b"original").unwrap();
    std::fs::write(dir.join("cloud.txt"), b"in the cloud").unwrap();
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: dir.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "x".into(),
            installation_id: Some("inst-x".into()),
            source_sha256: "x".into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    let prov = Provenance {
        origin: Some("auto_managed".into()),
        tree_hash: Some(scenery_core::skill_tree::survey(&dir).unwrap().tree_hash),
        hash_version: Some(crate::managed_paths::marker::HASH_VERSION_TREE),
        ..Default::default()
    };
    set_marker_provenance(&conn, &dir.to_string_lossy(), &prov).unwrap();
    write_file_marker_with(&dir, Some("inst-x"), "x", "2026-01-01T00:00:00Z", &prov).unwrap();
    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('x','1.0.0',?1,'stable','active')",
        [state.root_dir.join("skills").join("x").to_string()],
    )
    .unwrap();
    Fixture {
        _tmp: tmp,
        state,
        home,
        dir,
        _home: home_override,
        _lock: lock,
    }
}

fn count(state: &AppState, sql: &str) -> i64 {
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn incomplete_reports(state: &AppState) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT payload FROM audit_events WHERE event_type = 'skill_removal_incomplete'")
        .unwrap();
    st.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect()
}

/// What every left-in-place removal must show, after two passes.
fn assert_left_in_place(f: &Fixture) {
    assert_eq!(
        std::fs::read(f.dir.join("cloud.txt")).unwrap(),
        b"in the cloud",
        "nothing deleted"
    );
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'"
        ),
        1,
        "the marker row is kept while the folder stays"
    );
    let reports = incomplete_reports(&f.state);
    assert_eq!(reports.len(), 1, "reported once: {reports:?}");
    assert_eq!(reports[0]["reason"], "held_reparse_point");
    assert_eq!(reports[0]["skill_id"], "x");
    assert!(
        reparse_hold::recorded(f.state.db_path.as_std_path(), &f.dir)
            .is_some_and(|h| h.marker.is_some())
    );
    // Discovery never takes the folder for a new skill of the user's.
    let items = crate::managed_paths::discoveries::collect_discoveries(
        &[f.home.join(".agents").join("skills")],
        &f.state,
    );
    assert!(
        items.iter().all(|i| i.slug != "x"),
        "not reported: {items:?}"
    );
}

#[test]
fn a_deactivate_that_meets_a_held_folder_is_reported_incomplete_once() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    deactivate_skill_blocking(&f.state, "x").unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    let outs: Vec<_> = (0..2)
        .map(|_| {
            teardown_after_deactivate(&f.state, &pusher, "x", false)
                .unwrap()
                .unwrap()
        })
        .collect();
    let inc = |i: usize| outs[i].incomplete.clone().unwrap();
    assert_eq!(inc(0).reason, "held_reparse_point");
    assert!(inc(0).newly && !inc(1).newly);
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'x' AND deactivated = 1"
        ),
        1,
        "the state row is deactivated"
    );
    assert_left_in_place(&f);
}

#[test]
fn a_purge_that_meets_a_held_folder_is_reported_incomplete_once() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    purge_skill_blocking(&f.state, "x").unwrap();
    purge_skill_blocking(&f.state, "x").unwrap();
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'x'"
        ),
        0,
        "the install rows are purged"
    );
    assert_left_in_place(&f);
}

#[test]
fn a_revoke_that_meets_a_held_folder_is_reported_incomplete_once() {
    let f = fixture();
    scenery_core::revocation::upsert_revocation(&f.state, "skill", "x", None).unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    revoke_skill_locally(&f.state, "x", None).unwrap();
    revoke_skill_locally(&f.state, "x", None).unwrap();
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM artifact_revocations WHERE artifact_key = 'x'"
        ),
        1,
        "the revocation stands"
    );
    assert_left_in_place(&f);
    // The revoke sweep's check does not list a folder whose marker row is
    // kept: the retry is `revisit_all`'s, quietly.
    assert!(
        crate::managed_paths::tracked::reappear::present(&f.state, "x")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_held_folder_left_by_a_removal_is_moved_later_and_its_marker_row_goes() {
    let f = fixture();
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    let db = f.state.db_path.as_std_path();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
        // Still held: each revisit tries one rename, copies nothing.
        reparse_hold::revisit_all(db, &journal);
        assert_eq!(seam::renames(), 2, "one try per pass");
        assert!(std::fs::symlink_metadata(&f.dir).is_ok());
    }
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(db, &journal);
    assert!(std::fs::symlink_metadata(&f.dir).is_err(), "moved whole");
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'"
        ),
        0
    );
    assert!(reparse_hold::recorded(db, &f.dir).is_none());
    let held: Vec<_> = journal
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some("held_reparse_point"))
        .collect();
    assert_eq!(held.len(), 1);
    let backup = std::path::PathBuf::from(held[0].backup_path.as_deref().unwrap());
    assert!(backup.components().any(|c| c.as_os_str() == "reparse-held"));
    assert_eq!(
        std::fs::read(backup.join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
    // A later pass has nothing left to do.
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(seam::renames(), 1);
}

// ── IT is told once per hold, through the audit queue ─────────────────────

fn completed_reports(state: &AppState) -> i64 {
    count(
        state,
        "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_removal_completed'",
    )
}

/// The one look drift (and the reappear sweep) takes at a held folder.
fn drift_pass(f: &Fixture) -> reparse_hold::Pass {
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    reparse_hold::pass(&reparse_hold::Mover {
        db: f.state.db_path.as_std_path(),
        journal: &journal,
        slug: "x",
        src: &f.dir,
        source: scenery_core::restore_journal::JournalSource::Adopted,
        extra: serde_json::json!({ "found_by": "drift" }),
        who: "drift",
    })
}

#[test]
fn a_hold_drift_noted_first_is_still_reported_once_by_a_later_revoke() {
    let f = fixture();
    scenery_core::revocation::upsert_revocation(&f.state, "skill", "x", None).unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    assert!(matches!(
        drift_pass(&f),
        reparse_hold::Pass::Stays { newly: true, .. }
    ));
    revoke_skill_locally(&f.state, "x", None).unwrap();
    revoke_skill_locally(&f.state, "x", None).unwrap();
    assert_left_in_place(&f);
}

#[test]
fn a_report_whose_audit_write_fails_is_sent_on_the_next_pass() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    seam::fail_audit(1);
    purge_skill_blocking(&f.state, "x").unwrap();
    assert!(incomplete_reports(&f.state).is_empty(), "the write failed");
    assert!(!reparse_hold::recorded(db, &f.dir).unwrap().it_told);
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(incomplete_reports(&f.state).len(), 1);
    assert!(reparse_hold::recorded(db, &f.dir).unwrap().it_told);
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(incomplete_reports(&f.state).len(), 1, "once");
}

#[test]
fn a_restart_between_passes_does_not_report_a_hold_twice() {
    let f = fixture();
    scenery_core::revocation::upsert_revocation(&f.state, "skill", "x", None).unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    revoke_skill_locally(&f.state, "x", None).unwrap();
    // A new daemon on the same data folder.
    let again = AppState::bootstrap_in(f.state.root_dir.clone()).unwrap();
    revoke_skill_locally(&again, "x", None).unwrap();
    reparse_hold::revisit_all(
        again.db_path.as_std_path(),
        &scenery_core::restore_journal::RestoreJournal::for_state(&again),
    );
    assert_left_in_place(&f);
}

#[test]
fn a_hold_it_was_told_about_reports_its_completion_once() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    assert_eq!(completed_reports(&f.state), 0);
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(db, &journal);
    assert!(std::fs::symlink_metadata(&f.dir).is_err(), "moved whole");
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(completed_reports(&f.state), 1);
    let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload FROM audit_events WHERE event_type = 'skill_removal_completed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(
        v,
        serde_json::json!({ "skill_id": "x", "reason": "held_reparse_point" }),
        "no path, user or host name"
    );
}

#[test]
fn a_hold_it_was_never_told_about_clears_without_a_report() {
    let f = fixture();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        drift_pass(&f);
    }
    // The rename works now: drift moves it whole and the hold clears.
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    assert!(matches!(drift_pass(&f), reparse_hold::Pass::Moved(_)));
    assert!(reparse_hold::recorded(f.state.db_path.as_std_path(), &f.dir).is_none());
    assert_eq!(completed_reports(&f.state), 0);
    assert!(incomplete_reports(&f.state).is_empty());
}

// ── A held folder is never installed into ──────────────────────────────────

fn reinstate_row(state: &AppState) {
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
             VALUES ('x','1.0.0',?1,'stable','active')",
            [state.root_dir.join("skills").join("x").to_string()],
        )
        .unwrap();
}

#[test]
fn an_active_tool_s_held_folder_is_never_moved_by_revisit_all() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    // IT reinstates the tool: it is installed and active again.
    reinstate_row(&f.state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(seam::renames(), 0, "no move tried");
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"original",
        "left where it is"
    );
    assert!(reparse_hold::recorded(db, &f.dir).is_some());
}

const NO_REGISTRY: &str = "http://127.0.0.1:9";

/// IT installs `x` again while its old folder is held: the real install
/// handler refuses it (nothing is fetched: the gate comes first) and records
/// the waiting install. Returns the installation id.
async fn refused_reinstall(f: &Fixture) -> Uuid {
    let state = Arc::new(AppState::bootstrap_in(f.state.root_dir.clone()).unwrap());
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
    let pusher = ManagedPathsPusher::new(&state);
    let id = Uuid::new_v4();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let changed = handle_install(
        id,
        "x",
        "1.0.0",
        None,
        &state,
        NO_REGISTRY,
        &stats,
        Some(&pusher),
    )
    .await;
    assert!(!changed);
    assert_eq!(stats.lock().unwrap().errors, 1, "a failed install");
    id
}

/// The removal left `x` held (IT was told).
fn held_after(f: &Fixture, removal: impl FnOnce(&AppState)) {
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    removal(&f.state);
    assert_eq!(incomplete_reports(&f.state).len(), 1);
}

fn purge(state: &AppState) {
    purge_skill_blocking(state, "x").unwrap();
}

fn deactivate(state: &AppState) {
    deactivate_skill_blocking(state, "x").unwrap();
    teardown_after_deactivate(state, &ManagedPathsPusher::new(state), "x", false).unwrap();
}

fn revoke(state: &AppState) {
    scenery_core::revocation::upsert_revocation(state, "skill", "x", None).unwrap();
    revoke_skill_locally(state, "x", None).unwrap();
}

/// After a removal command while an install waits: the folder clears, the
/// removal finishes (moved whole, one completion), nothing is installed.
fn assert_removal_finishes_and_nothing_installs(f: &Fixture) {
    let db = f.state.db_path.as_std_path();
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    assert!(
        reparse_hold::waits(db).is_empty(),
        "the removal cancelled the wait"
    );
    // The file is available offline now (no stand-in).
    reparse_hold::revisit_all(db, &journal);
    assert!(std::fs::symlink_metadata(&f.dir).is_err(), "moved whole");
    assert_eq!(completed_reports(&f.state), 1);
    assert!(
        build_derived_events_blocking(vec![], &f.state).is_empty(),
        "nothing installed"
    );
    reparse_hold::revisit_all(db, &journal);
    assert_eq!(completed_reports(&f.state), 1, "once");
    assert!(reparse_hold::recorded(db, &f.dir).is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn a_revoke_while_an_install_waits_finishes_the_removal_and_installs_nothing() {
    let f = fixture();
    held_after(&f, purge);
    refused_reinstall(&f).await;
    assert_eq!(reparse_hold::waits(f.state.db_path.as_std_path()).len(), 1);
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        revoke(&f.state);
    }
    assert_removal_finishes_and_nothing_installs(&f);
}

#[tokio::test(flavor = "current_thread")]
async fn a_deactivate_while_an_install_waits_finishes_the_removal_and_installs_nothing() {
    let f = fixture();
    held_after(&f, deactivate);
    refused_reinstall(&f).await;
    assert_eq!(reparse_hold::waits(f.state.db_path.as_std_path()).len(), 1);
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        deactivate(&f.state);
    }
    assert_removal_finishes_and_nothing_installs(&f);
}

/// Kill switch: a purged tool is never installed by an install that waited.
#[tokio::test(flavor = "current_thread")]
async fn a_purge_while_an_install_waits_never_installs_the_tool() {
    let f = fixture();
    held_after(&f, purge);
    refused_reinstall(&f).await;
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge(&f.state);
    }
    assert_removal_finishes_and_nothing_installs(&f);
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'x'"
        ),
        0
    );
}

/// The wait itself is checked against what IT wants now: a snapshot naming
/// the installation deactivated, or a revocation, drops it before it runs.
#[tokio::test(flavor = "current_thread")]
async fn a_waiting_install_no_longer_wanted_is_dropped_before_it_runs() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    let id = refused_reinstall(&f).await;
    reparse_hold::revisit_all(
        db,
        &scenery_core::restore_journal::RestoreJournal::for_state(&f.state),
    );
    assert!(std::fs::symlink_metadata(&f.dir).is_err());
    let deactivated = InstallationRecord {
        installation_id: id,
        skill_id: "x".into(),
        version: "1.0.0".into(),
        state: "deactivated".into(),
        ..serde_json::from_value(serde_json::json!({
            "installation_id": id, "skill_id": "x", "version": "1.0.0", "state": "deactivated"
        }))
        .unwrap()
    };
    let events = build_derived_events_blocking(vec![deactivated], &f.state);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SyncEvent::Install { .. })),
        "{events:?}"
    );
    assert!(reparse_hold::waits(db).is_empty(), "dropped");
}

#[tokio::test(flavor = "current_thread")]
async fn a_reinstall_waits_for_the_removal_to_finish_then_installs() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    let id = refused_reinstall(&f).await;
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"original",
        "nothing written into the held folder"
    );
    assert_eq!(
        std::fs::read(f.dir.join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'"
        ),
        1,
        "the marker row is intact"
    );
    let h = reparse_hold::recorded(db, &f.dir).unwrap();
    assert!(h.marker.is_some() && h.it_told, "the hold is intact: {h:?}");
    let waits = reparse_hold::waits(db);
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].1.slug, "x", "the folder's name");
    assert_eq!(waits[0].1.installation_id, id.to_string());
    // Still held: nothing is derived.
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        reparse_hold::revisit_all(
            db,
            &scenery_core::restore_journal::RestoreJournal::for_state(&f.state),
        );
        assert!(build_derived_events_blocking(vec![], &f.state).is_empty());
    }
    // Available offline: the removal finishes first (moved whole, one
    // completion), then the install runs on the next sync.
    reparse_hold::revisit_all(
        db,
        &scenery_core::restore_journal::RestoreJournal::for_state(&f.state),
    );
    assert!(std::fs::symlink_metadata(&f.dir).is_err());
    assert_eq!(completed_reports(&f.state), 1);
    let events = build_derived_events_blocking(vec![], &f.state);
    assert!(
        matches!(events.as_slice(), [SyncEvent::Install { installation_id, skill_id, .. }]
            if *installation_id == id && skill_id == "x"),
        "{events:?}"
    );
    // The wait stays until the install has run its course.
    assert_eq!(reparse_hold::waits(db).len(), 1);
    ManagedPathsPusher::new(&f.state)
        .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
        .unwrap();
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"new version"
    );
    assert!(reparse_hold::waits(db).is_empty(), "the install ended it");
    assert_eq!(completed_reports(&f.state), 1);
}

/// A retried install that fails keeps its wait and is derived again on the
/// next sync (the download fails here: no registry).
#[tokio::test(flavor = "current_thread")]
async fn a_retried_install_that_fails_keeps_its_wait_for_the_next_sync() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    let id = refused_reinstall(&f).await;
    reparse_hold::revisit_all(
        db,
        &scenery_core::restore_journal::RestoreJournal::for_state(&f.state),
    );
    assert_eq!(build_derived_events_blocking(vec![], &f.state).len(), 1);
    let state = Arc::new(AppState::bootstrap_in(f.state.root_dir.clone()).unwrap());
    let pusher = ManagedPathsPusher::new(&state);
    assert!(
        do_install(id, "x", "1.0.0", None, &state, NO_REGISTRY, Some(&pusher))
            .await
            .is_err()
    );
    assert!(reparse_hold::is_waiting(db, &id.to_string()), "kept");
    assert_eq!(
        build_derived_events_blocking(vec![], &f.state).len(),
        1,
        "retried on the next sync"
    );
}

/// A retried install that returned without installing (skipped: the copy
/// here has edits not uploaded yet) ends its wait and reports that reason,
/// not the held-folder sentence. One that installed ends it quietly.
#[test]
fn a_retried_install_that_was_skipped_reports_its_own_reason() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    let w = |id: Uuid| reparse_hold::WaitingInstall {
        installation_id: id.to_string(),
        skill_id: "x".into(),
        version: "2.0.0".into(),
        slug: "x".into(),
    };
    let skipped = Uuid::new_v4();
    reparse_hold::wait_install(db, &f.dir, &w(skipped));
    assert_eq!(
        end_waiting_install(&f.state, skipped, "x", "2.0.0"),
        Some(WAITING_INSTALL_SKIPPED_TEXT)
    );
    assert_ne!(WAITING_INSTALL_SKIPPED_TEXT, HELD_FOLDER_INSTALL_ERROR_TEXT);
    assert!(reparse_hold::waits(db).is_empty());
    let installed = Uuid::new_v4();
    reparse_hold::wait_install(db, &f.dir, &w(installed));
    rusqlite::Connection::open(&f.state.db_path)
        .unwrap()
        .execute(
            "UPDATE installed_skills SET active_version = '2.0.0' WHERE skill_id = 'x'",
            [],
        )
        .unwrap();
    assert_eq!(end_waiting_install(&f.state, installed, "x", "2.0.0"), None);
    assert!(reparse_hold::waits(db).is_empty());
    // No wait: nothing to report.
    assert_eq!(end_waiting_install(&f.state, installed, "x", "2.0.0"), None);
}

/// A reinstall that writes over the old folder (no longer held, not moved
/// yet) completes the removal: exactly one `skill_removal_completed`.
#[test]
fn a_reinstall_over_a_told_hold_reports_its_completion_once() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    ManagedPathsPusher::new(&f.state)
        .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
        .unwrap();
    assert_eq!(completed_reports(&f.state), 1);
    assert!(reparse_hold::recorded(db, &f.dir).is_none());
    reparse_hold::revisit_all(
        db,
        &scenery_core::restore_journal::RestoreJournal::for_state(&f.state),
    );
    assert_eq!(completed_reports(&f.state), 1);
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"new version"
    );
}

/// A hold drift recorded (an edit, not a removal) does not answer an install
/// with the removal's words: it is not a removal hold.
#[test]
fn a_drift_hold_is_not_a_removal_hold() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    drift_pass(&f);
    let db = f.state.db_path.as_std_path();
    assert!(reparse_hold::recorded(db, &f.dir).is_some());
    assert!(!reparse_hold::held_at(db, &f.dir));
}

#[test]
fn a_held_install_refusal_sends_one_fixed_sentence() {
    let body = held_folder_status_body();
    assert_eq!(body["state"], "error");
    assert_eq!(body["error_message"], HELD_FOLDER_INSTALL_ERROR_TEXT);
    assert_ne!(HELD_FOLDER_INSTALL_ERROR_TEXT, WINDOWS_INSTALL_ERROR_TEXT);
    for word in ["\\", "/", "Users", "home"] {
        assert!(!HELD_FOLDER_INSTALL_ERROR_TEXT.contains(word), "{word}");
    }
}

#[tokio::test]
async fn an_install_onto_a_held_folder_fails_with_its_own_outcome_before_any_other_check() {
    let f = fixture();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    reinstate_row(&f.state);
    let state = Arc::new(AppState::bootstrap_in(f.state.root_dir.clone()).unwrap());
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    // Unreachable registry: the refusal comes before any download.
    let err = install_verified_version(
        Uuid::new_v4(),
        "x",
        "1.0.0",
        &state,
        "http://127.0.0.1:9",
        None,
    )
    .await
    .unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
}
