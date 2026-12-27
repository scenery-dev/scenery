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
        reparse_hold::revisit_all(&f.state);
        assert_eq!(seam::renames(), 2, "one try per pass");
        assert!(std::fs::symlink_metadata(&f.dir).is_ok());
    }
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(&f.state);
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
    reparse_hold::revisit_all(&f.state);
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
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    seam::fail_audit(1);
    purge_skill_blocking(&f.state, "x").unwrap();
    assert!(incomplete_reports(&f.state).is_empty(), "the write failed");
    assert!(!reparse_hold::recorded(db, &f.dir).unwrap().it_told);
    reparse_hold::revisit_all(&f.state);
    assert_eq!(incomplete_reports(&f.state).len(), 1);
    assert!(reparse_hold::recorded(db, &f.dir).unwrap().it_told);
    reparse_hold::revisit_all(&f.state);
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
    reparse_hold::revisit_all(&again);
    assert_left_in_place(&f);
}

#[test]
fn a_hold_it_was_told_about_reports_its_completion_once() {
    let f = fixture();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    assert_eq!(completed_reports(&f.state), 0);
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(&f.state);
    assert!(std::fs::symlink_metadata(&f.dir).is_err(), "moved whole");
    reparse_hold::revisit_all(&f.state);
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
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    // IT reinstates the tool: it is installed and active again.
    reinstate_row(&f.state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    reparse_hold::revisit_all(&f.state);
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
/// handler refuses it (nothing is fetched: the gate comes first). Returns the
/// installation id.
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

// ── The runner keeps no memory of a refused install ───────────────────────

fn revisit(f: &Fixture) {
    reparse_hold::revisit_all(&f.state);
}

/// Whatever happens after an install was refused, and however often the
/// runner looks again once the file is available offline (no stand-in):
/// the old folder is removed (one completion) and NOTHING is installed.
fn assert_nothing_is_ever_installed(f: &Fixture) {
    for _ in 0..3 {
        revisit(f);
        let events = build_derived_events_blocking(vec![], &f.state);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SyncEvent::Install { .. })),
            "{events:?}"
        );
    }
    assert!(
        std::fs::symlink_metadata(&f.dir).is_err(),
        "the old folder is removed and nothing is written in its place"
    );
    assert_eq!(completed_reports(&f.state), 1, "once");
    assert!(reparse_hold::recorded(f.state.db_path.as_std_path(), &f.dir).is_none());
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'x' AND COALESCE(deactivated, 0) = 0"
        ),
        0,
        "not installed"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_writes_nothing_and_leaves_no_record() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    let before = count(&f.state, "SELECT COUNT(*) FROM sync_state");
    refused_reinstall(&f).await;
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
    assert_eq!(
        count(&f.state, "SELECT COUNT(*) FROM sync_state"),
        before,
        "the refusal is not remembered"
    );
}

/// The purge event never reached the device (offline, a dropped stream):
/// the next snapshot simply lacks the row.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_then_a_purge_never_received_installs_nothing() {
    let f = fixture();
    held_after(&f, deactivate);
    refused_reinstall(&f).await;
    assert_nothing_is_ever_installed(&f);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_then_a_purge_installs_nothing() {
    let f = fixture();
    held_after(&f, deactivate);
    refused_reinstall(&f).await;
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge(&f.state);
    }
    assert_nothing_is_ever_installed(&f);
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'x'"
        ),
        0
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_then_a_revoke_installs_nothing() {
    let f = fixture();
    held_after(&f, purge);
    refused_reinstall(&f).await;
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        revoke(&f.state);
    }
    assert_nothing_is_ever_installed(&f);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_then_a_deactivate_installs_nothing() {
    let f = fixture();
    held_after(&f, deactivate);
    refused_reinstall(&f).await;
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        deactivate(&f.state);
    }
    assert_nothing_is_ever_installed(&f);
}

/// IT revokes the device and it is paired again as a new device (the
/// identity is cleared), or another user signs in.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_install_then_a_new_device_identity_installs_nothing() {
    let f = fixture();
    held_after(&f, purge);
    refused_reinstall(&f).await;
    f.state.mark_device_revoked().unwrap();
    f.state.clear_device_revoked().unwrap();
    assert_nothing_is_ever_installed(&f);
}

// ── A freed folder is always removed ───────────────────────────────────────

/// The folder no longer holds an online-only file, but it cannot be renamed
/// into the backups (they are on another drive): the removal finishes by the
/// pusher's normal path (its usual backup copy, then the delete).
#[test]
fn a_freed_folder_that_cannot_be_renamed_is_removed_by_the_normal_path() {
    let f = fixture();
    held_after(&f, purge);
    // The user's edit made while it was held.
    std::fs::write(f.dir.join("notes.md"), b"mine").unwrap();
    // Nothing is online-only any more; every whole-folder rename fails.
    let _seam = seam::set(scenery_core::reparse::classify, true);
    revisit(&f);
    assert!(std::fs::symlink_metadata(&f.dir).is_err(), "removed");
    assert_eq!(completed_reports(&f.state), 1);
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'"
        ),
        0
    );
    assert!(reparse_hold::recorded(f.state.db_path.as_std_path(), &f.dir).is_none());
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    let backups: Vec<_> = journal
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|e| e.backup_path)
        .filter(|b| std::fs::read(std::path::Path::new(b).join("notes.md")).is_ok())
        .collect();
    assert_eq!(backups.len(), 1, "the usual backup of an edited own skill");
    revisit(&f);
    assert_eq!(completed_reports(&f.state), 1, "once");
}

/// With a rename that works the freed folder is moved whole: what the user
/// put into it is in the backup, not deleted.
#[test]
fn a_freed_folder_is_moved_whole_when_it_can_be() {
    let f = fixture();
    held_after(&f, purge);
    std::fs::write(f.dir.join("mine.txt"), b"mine").unwrap();
    revisit(&f);
    assert!(std::fs::symlink_metadata(&f.dir).is_err());
    assert_eq!(completed_reports(&f.state), 1);
    let journal = scenery_core::restore_journal::RestoreJournal::for_state(&f.state);
    let backup = reparse_hold::held_backup_for(&journal, "x").unwrap();
    assert_eq!(std::fs::read(backup.join("mine.txt")).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(backup.join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
}

/// A hold never outlives the tool being installed and active again at its
/// path, whether or not the push that wrote it got to say so (a crash): the
/// next pass ends it, with its one completion, and moves nothing.
#[test]
fn a_hold_on_an_active_tool_s_freed_folder_ends_with_one_completion() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    held_after(&f, purge);
    ManagedPathsPusher::new(&f.state)
        .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
        .unwrap();
    reinstate_row(&f.state);
    revisit(&f);
    revisit(&f);
    assert_eq!(completed_reports(&f.state), 1);
    assert!(reparse_hold::recorded(db, &f.dir).is_none());
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"new version",
        "left where it is"
    );
    assert_eq!(
        count(
            &f.state,
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'"
        ),
        1,
        "the marker row is the install's"
    );
}

/// The same when no push wrote anything yet (the tool's row is active, the
/// old folder is still there, no longer held).
#[test]
fn a_hold_on_an_active_tool_ends_without_a_push() {
    let f = fixture();
    held_after(&f, purge);
    reinstate_row(&f.state);
    revisit(&f);
    revisit(&f);
    assert_eq!(completed_reports(&f.state), 1);
    assert!(reparse_hold::recorded(f.state.db_path.as_std_path(), &f.dir).is_none());
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
}

/// No hold is recorded (the user put an online-only file into an installed
/// tool's folder): a push still never writes into it.
#[test]
fn a_push_never_writes_into_a_folder_that_holds_an_online_only_file() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let err = ManagedPathsPusher::new(&f.state)
        .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
        .unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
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
    // Nothing retries it: the sentence says what the user does next.
    assert!(HELD_FOLDER_INSTALL_ERROR_TEXT.ends_with("install the tool again from the portal."));
    assert!(!HELD_FOLDER_INSTALL_ERROR_TEXT.contains("sync again"));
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

// ── A held client folder refuses the install before anything is active ────

/// Versions 1.0.0 and 2.0.0 of `name` are in Scenery's own store, 1.0.0
/// active when `active`. A second handle on the same data folder.
async fn stored_versions(f: &Fixture, name: &str, active: bool) -> Arc<AppState> {
    let root = f.state.root_dir.join("skills").join(name);
    for v in ["1.0.0", "2.0.0"] {
        let dir = root.join("versions").join(v);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("version {v}")).unwrap();
    }
    let state = Arc::new(AppState::bootstrap_in(f.state.root_dir.clone()).unwrap());
    if active {
        flip_active_symlink(Arc::clone(&state), name.into(), "1.0.0".into())
            .await
            .unwrap();
    }
    state
}

fn active_version(state: &AppState, name: &str) -> Option<String> {
    std::fs::read_to_string(
        state
            .root_dir
            .join("skills")
            .join(name)
            .join("active")
            .join("SKILL.md"),
    )
    .ok()
}

fn active_rows(state: &AppState, name: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT active_version FROM installed_skills WHERE skill_id = ?1 AND current_status = 'active'")
        .unwrap();
    st.query_map([name], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|v| v.unwrap())
        .collect()
}

/// The backend sees `error` with the fixed sentence, and never `installed`.
async fn refusal_only_server(id: Uuid) -> (mockito::ServerGuard, mockito::Mock, mockito::Mock) {
    let mut server = mockito::Server::new_async().await;
    let path = format!("/api/installations/{id}");
    let refused = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::Json(held_folder_status_body()))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    let installed = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "state": "installed" }),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(0)
        .create_async()
        .await;
    (server, refused, installed)
}

/// The user put an online-only file into an installed tool's folder (no
/// removal, no hold recorded), then IT publishes an update. Returns the
/// state handle after the refused update.
async fn refused_update(f: &Fixture) -> Arc<AppState> {
    let state = stored_versions(f, "x", true).await;
    let id = Uuid::new_v4();
    let (server, refused, installed) = refusal_only_server(id).await;
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
    let pusher = ManagedPathsPusher::new(&state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let changed = handle_install(
        id,
        "x",
        "2.0.0",
        None,
        &state,
        &server.url(),
        &stats,
        Some(&pusher),
    )
    .await;
    assert!(!changed);
    refused.assert_async().await;
    installed.assert_async().await;
    state
}

#[tokio::test(flavor = "current_thread")]
async fn an_update_refused_for_a_held_folder_leaves_the_old_version_active() {
    let f = fixture();
    let state = refused_update(&f).await;
    assert_eq!(active_rows(&state, "x"), ["1.0.0"], "the row is unchanged");
    assert_eq!(
        active_version(&state, "x").as_deref(),
        Some("version 1.0.0"),
        "the new version was not made active"
    );
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
    assert!(reparse_hold::recorded(state.db_path.as_std_path(), &f.dir).is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn a_first_install_refused_for_a_held_folder_makes_nothing_active() {
    let f = fixture();
    // The user's own folder `y`, holding an online-only file; Scenery has
    // never installed `y`.
    let dir = f.home.join(".agents").join("skills").join("y");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cloud.txt"), b"in the cloud").unwrap();
    let state = stored_versions(&f, "y", false).await;
    let id = Uuid::new_v4();
    let (server, refused, installed) = refusal_only_server(id).await;
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
    let pusher = ManagedPathsPusher::new(&state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    assert!(
        !handle_install(
            id,
            "y",
            "1.0.0",
            None,
            &state,
            &server.url(),
            &stats,
            Some(&pusher)
        )
        .await
    );
    refused.assert_async().await;
    installed.assert_async().await;
    assert!(active_rows(&state, "y").is_empty(), "nothing active");
    assert_eq!(active_version(&state, "y"), None, "no version made active");
    assert!(!dir.join("SKILL.md").exists(), "nothing written");
}

/// After the refused update the user deletes the folder, as the sentence
/// says, and the daemon starts again: the self-heal puts back the version
/// that is still installed, never the refused one.
#[tokio::test(flavor = "current_thread")]
async fn a_restart_after_a_refused_update_heals_the_old_version_only() {
    let f = fixture();
    let state = refused_update(&f).await;
    std::fs::remove_dir_all(&f.dir).unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    let healed = crate::managed_paths::pusher::push_missing_active_skills(&state, &pusher).unwrap();
    assert_eq!(healed, 1);
    assert_eq!(
        std::fs::read_to_string(f.dir.join("SKILL.md")).unwrap(),
        "version 1.0.0"
    );
    assert_eq!(active_rows(&state, "x"), ["1.0.0"]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_never_heals_a_tool_purged_after_a_refused_update() {
    let f = fixture();
    let state = refused_update(&f).await;
    purge(&state);
    let _ = std::fs::remove_dir_all(&f.dir);
    let pusher = ManagedPathsPusher::new(&state);
    assert_eq!(
        crate::managed_paths::pusher::push_missing_active_skills(&state, &pusher).unwrap(),
        0
    );
    assert!(std::fs::symlink_metadata(&f.dir).is_err());
}

/// The self-heal checks the revocation cache itself: a revoked tool whose
/// row is still active (its teardown has not run yet) is not pushed.
#[tokio::test(flavor = "current_thread")]
async fn a_restart_never_heals_a_tool_revoked_after_a_refused_update() {
    let f = fixture();
    let state = refused_update(&f).await;
    scenery_core::revocation::upsert_revocation(&state, "skill", "x", None).unwrap();
    std::fs::remove_dir_all(&f.dir).unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    assert_eq!(
        crate::managed_paths::pusher::push_missing_active_skills(&state, &pusher).unwrap(),
        0
    );
    assert!(std::fs::symlink_metadata(&f.dir).is_err());
}

/// The backstop: a push that meets an online-only file (it appeared after
/// the install's own check) writes nothing and fails the install.
#[tokio::test(flavor = "current_thread")]
async fn a_push_time_refusal_fails_the_install_and_writes_nothing() {
    let f = fixture();
    let state = stored_versions(&f, "x", true).await;
    let pusher = ManagedPathsPusher::new(&state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let err = push_skill_to_claude(Some(&pusher), "x", Some("inst-x"), &state).unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
}

/// A removal still owed at the path is being finished (its lock is busy):
/// the push fails as busy, an error the install passes on so that its
/// ordinary retry runs, never a push failure that nothing retries.
#[test]
fn a_push_that_meets_a_busy_removal_fails_the_install_for_its_retry() {
    let f = fixture();
    held_after(&f, revoke);
    let _lock =
        crate::managed_paths::marker::lock_skill_removal(f.state.db_path.as_std_path()).unwrap();
    let state = Arc::new(AppState::bootstrap_in(f.state.root_dir.clone()).unwrap());
    let active = state.root_dir.join("skills").join("x").join("active");
    std::fs::create_dir_all(&active).unwrap();
    std::fs::write(active.join("SKILL.md"), b"new version").unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    let err = push_skill_to_claude(Some(&pusher), "x", Some("inst-x"), &state).unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::RemovalBusy>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(install_error_body(&err)["state"], "error");
    assert_ne!(
        install_error_body(&err)["error_message"],
        HELD_FOLDER_INSTALL_ERROR_TEXT
    );
    assert_eq!(std::fs::read(f.dir.join("SKILL.md")).unwrap(), b"original");
}

/// A folder that cannot be read through is refused, but not with the
/// online-only sentence: nothing is known to be online-only there.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_refused_as_an_ordinary_error() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let closed = f.dir.join("closed");
    std::fs::create_dir(&closed).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let _seam = seam::set(scenery_core::reparse::classify, true);
    let err = ManagedPathsPusher::new(&f.state)
        .refuse_held_client_folders("x")
        .unwrap_err();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
            .is_none(),
        "{err:#}"
    );
    assert_ne!(
        install_error_body(&err)["error_message"],
        HELD_FOLDER_INSTALL_ERROR_TEXT
    );
}

/// The body is chosen by the error's type, on the first attempt and on the
/// retry alike.
#[test]
fn a_failed_install_s_report_is_chosen_by_the_error_s_type() {
    let held = anyhow::Error::new(crate::managed_paths::pusher::HeldFolderAtPath {
        path: std::path::PathBuf::from("x"),
    });
    assert_eq!(install_error_body(&held), held_folder_status_body());
    let other = anyhow::anyhow!("download failed");
    assert_eq!(install_error_body(&other)["state"], "error");
    assert_ne!(
        install_error_body(&other)["error_message"],
        HELD_FOLDER_INSTALL_ERROR_TEXT
    );
}

/// A folder at a client's link path that is not Scenery's is never written
/// by a push, so an online-only file in it does not refuse the install.
#[test]
fn a_user_s_folder_at_a_client_s_link_path_does_not_refuse_the_install() {
    let f = fixture();
    std::fs::remove_file(f.dir.join("cloud.txt")).unwrap();
    let link = f.home.join(".claude").join("skills").join("x");
    std::fs::create_dir_all(&link).unwrap();
    std::fs::write(link.join("cloud.txt"), b"in the cloud").unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    pusher.refuse_held_client_folders("x").unwrap();
}
