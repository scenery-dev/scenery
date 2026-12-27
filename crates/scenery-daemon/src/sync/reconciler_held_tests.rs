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

#[test]
fn a_reinstate_while_held_is_refused_and_installs_once_the_hold_clears() {
    let f = fixture();
    let db = f.state.db_path.as_std_path();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        purge_skill_blocking(&f.state, "x").unwrap();
    }
    reinstate_row(&f.state);
    let pusher = ManagedPathsPusher::new(&f.state);
    let id = Uuid::new_v4();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        let err = pusher
            .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
            .unwrap_err();
        assert!(
            err.downcast_ref::<crate::managed_paths::pusher::HeldFolderAtPath>()
                .is_some(),
            "its own outcome: {err:#}"
        );
        assert!(err
            .downcast_ref::<crate::managed_paths::pusher::DirtyLocalEdit>()
            .is_none());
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
        // What the install handler records for the refusal.
        reparse_hold::wait_install(
            db,
            &f.dir,
            "x",
            "an install waits",
            reparse_hold::WaitingInstall {
                installation_id: id.to_string(),
                skill_id: "x".into(),
                version: "1.0.0".into(),
            },
        );
        let h = reparse_hold::recorded(db, &f.dir).unwrap();
        assert!(h.marker.is_some() && h.it_told, "the hold is intact: {h:?}");
        // Still held: the retry costs one classify pass and derives nothing.
        assert!(build_derived_events_blocking(vec![], &f.state).is_empty());
        assert!(build_derived_events_blocking(vec![], &f.state).is_empty());
    }
    // The file is available offline now: the next sync installs it again.
    let events = build_derived_events_blocking(vec![], &f.state);
    assert!(
        matches!(events.as_slice(), [SyncEvent::Install { installation_id, skill_id, .. }]
            if *installation_id == id && skill_id == "x"),
        "{events:?}"
    );
    assert!(reparse_hold::recorded(db, &f.dir).is_none());
    assert!(
        build_derived_events_blocking(vec![], &f.state).is_empty(),
        "once"
    );
    pusher
        .push_skill_files("x", Some("inst-x"), b"new version", &[], false)
        .unwrap();
    assert_eq!(
        std::fs::read(f.dir.join("SKILL.md")).unwrap(),
        b"new version"
    );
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
