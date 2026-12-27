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
