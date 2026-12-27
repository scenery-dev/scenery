//! Kill switch vs. backup: a revoke removes the skill even when the safety
//! backup of an edited folder fails; a user-initiated removal fails closed.
#![allow(clippy::unwrap_used)]

use std::fs;

use rusqlite::Connection;
use scenery_core::state::AppState;

use super::*;
use crate::managed_paths::marker::{insert_db_marker, set_marker_provenance};
use crate::managed_paths::ENV_MUTEX;

/// An edited, Scenery-owned skill whose backup cannot be written (a file
/// squats where `restore-backups/` must be created).
fn edited_skill_with_broken_backups() -> (
    ManagedPathsPusher,
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
) {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(data.path().to_path_buf()).unwrap(),
    )
    .unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    let dir = home.path().join(".agents/skills/pdf");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), b"original").unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: dir.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "pdf".into(),
            installation_id: Some("inst-1".into()),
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
    // Every managed folder carries its sidecar; an edit in place keeps it.
    write_file_marker_with(&dir, Some("inst-1"), "x", "2026-01-01T00:00:00Z", &prov).unwrap();
    fs::write(dir.join("SKILL.md"), b"user edits").unwrap();
    fs::write(data.path().join("restore-backups"), "blocker").unwrap();
    (pusher, data, home, dir)
}

fn with_home<T>(home: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let home_override = scenery_core::home::HomeOverride::set(home);
    let out = f();
    drop(home_override);
    out
}

/// The kill switch takes the skill out of the clients, but edits are never
/// deleted without a backup: with the backup failing, the tree is set aside
/// whole in the data folder and the failure is reported.
#[test]
fn a_failing_backup_during_revoke_sets_the_edited_copy_aside_not_deletes_it() {
    let (pusher, data, home, dir) = edited_skill_with_broken_backups();
    let out = with_home(home.path(), || pusher.remove_skill_for_revoke("pdf")).unwrap();
    assert!(out.removed);
    assert!(
        !dir.exists(),
        "the kill switch still takes it out of the clients"
    );
    let kept: Vec<_> = fs::read_dir(data.path().join("kept-edits"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read(kept[0].path().join("SKILL.md")).unwrap(),
        b"user edits",
        "the edits survive"
    );
    let note = out.backup_failure.expect("the failure is reported");
    assert!(note.contains("back up") && note.contains("kept"), "{note}");
}

/// Even the set-aside fails: the copy stays where it is and the error says so.
#[test]
fn a_revoke_that_can_neither_back_up_nor_set_aside_keeps_the_copy() {
    let (pusher, data, home, dir) = edited_skill_with_broken_backups();
    fs::write(data.path().join("kept-edits"), "blocker").unwrap();
    let r = with_home(home.path(), || pusher.remove_skill_for_revoke("pdf"));
    assert!(r.is_err());
    assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"user edits");
}

#[test]
fn a_failing_backup_during_user_removal_keeps_the_skill() {
    let (pusher, _data, home, dir) = edited_skill_with_broken_backups();
    let r = with_home(home.path(), || pusher.remove_skill("pdf"));
    assert!(r.is_err());
    assert!(
        dir.join("SKILL.md").exists(),
        "user edits are not destroyed"
    );
}

/// An auto-managed own skill `x` installed by the pusher (marker row,
/// provenance and the sidecar naming the install: `proves_own_dir` holds),
/// with `extra` written into it afterwards by the user.
fn installed_own_skill(
    extra: impl FnOnce(&std::path::Path, &std::path::Path),
) -> (
    ManagedPathsPusher,
    AppState,
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
) {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(data.path().to_path_buf()).unwrap(),
    )
    .unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    let dir = home.path().join(".agents").join("skills").join("x");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), b"original").unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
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
    extra(home.path(), &dir);
    (pusher, state, data, home, dir)
}

fn backups_named(data: &std::path::Path, kind: &str) -> Vec<std::path::PathBuf> {
    let root = data.join("restore-backups");
    let Ok(rd) = fs::read_dir(&root) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|ts| ts.path().join(kind).join("x"))
        .filter(|p| fs::symlink_metadata(p).is_ok())
        .collect()
}

fn marker_rows(pusher: &ManagedPathsPusher) -> i64 {
    Connection::open(&pusher.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'x'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[cfg(windows)]
#[test]
fn revoke_never_deletes_through_an_inner_junction() {
    let (pusher, _state, data, home, dir) = installed_own_skill(|home, dir| {
        let keep = home.join("Documents").join("keep");
        fs::create_dir_all(&keep).unwrap();
        fs::write(keep.join("keep.txt"), b"keep").unwrap();
        scenery_core::links::create_dir_link(&keep, &dir.join("docs")).unwrap();
    });
    let out = with_home(home.path(), || pusher.remove_skill_for_revoke("x")).unwrap();
    assert!(out.removed);
    assert!(fs::symlink_metadata(&dir).is_err(), "the skill is gone");
    let keep = home.path().join("Documents").join("keep").join("keep.txt");
    assert_eq!(
        fs::read(&keep).unwrap(),
        b"keep",
        "nothing behind the junction was deleted"
    );
    // The edit (the added junction) was backed up as a junction, not a copy.
    let backups = backups_named(data.path(), "removed-own");
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(
        scenery_core::reparse::classify(&backups[0].join("docs")).unwrap(),
        scenery_core::reparse::Entry::Link(scenery_core::reparse::LinkKind::Junction)
    );
}

#[test]
fn removal_that_meets_a_held_reparse_point_moves_the_folder_whole() {
    use crate::managed_paths::reparse_hold::seam;
    let (pusher, state, data, home, dir) = installed_own_skill(|_, dir| {
        fs::create_dir_all(dir.join("notes")).unwrap();
        fs::write(dir.join("notes").join("cloud.txt"), b"in the cloud").unwrap();
    });
    let before = scenery_core::safe_copy::tree_fingerprint(&dir, &[]).unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    let out = with_home(home.path(), || pusher.remove_skill_for_revoke("x")).unwrap();
    assert!(out.removed);
    assert!(out.left_in_place.is_none());
    assert!(
        fs::symlink_metadata(&dir).is_err(),
        "the skill is gone from ~/.agents/skills"
    );
    let held = backups_named(data.path(), "reparse-held");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(
        scenery_core::safe_copy::tree_fingerprint(&held[0], &[]).unwrap(),
        before,
        "every file is there, the online-only one included: nothing deleted"
    );
    assert!(
        backups_named(data.path(), "removed-own").is_empty(),
        "nothing was copied"
    );
    let journal = RestoreJournal::for_state(&state).read_all().unwrap();
    let entry = journal
        .iter()
        .find(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some("held_reparse_point"))
        .expect("a journal entry for the move");
    assert_eq!(entry.op, JournalOp::FileDelete);
    assert_eq!(
        entry.backup_path.as_deref(),
        Some(held[0].to_string_lossy().as_ref())
    );
    assert_eq!(marker_rows(&pusher), 0);
}

#[test]
fn two_revokes_of_a_held_folder_that_cannot_move_make_no_backup_and_warn_once() {
    use crate::managed_paths::reparse_hold::seam;
    let (pusher, state, data, home, dir) = installed_own_skill(|_, dir| {
        fs::write(dir.join("cloud.txt"), b"in the cloud").unwrap();
    });
    let before = scenery_core::safe_copy::tree_fingerprint(&dir, &[]).unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let (outs, warnings) = seam::warnings_during(|| {
        with_home(home.path(), || {
            [
                pusher.remove_skill_for_revoke("x").unwrap(),
                pusher.remove_skill_for_revoke("x").unwrap(),
            ]
        })
    });
    // The removal is reported as incomplete (news once), and the marker row
    // is kept while the folder stays (discovery never takes it for the
    // user's own skill).
    assert_eq!(outs[0].left_in_place.as_deref(), Some(dir.as_path()));
    let inc: Vec<_> = outs.iter().map(|o| o.incomplete.clone().unwrap()).collect();
    assert_eq!(inc[0].reason, "held_reparse_point");
    assert!(inc[0].newly && !inc[1].newly);
    assert_eq!(marker_rows(&pusher), 1);
    let warned: Vec<_> = warnings
        .iter()
        .filter(|l| l.contains("special file") || l.contains("left in place"))
        .collect();
    assert_eq!(warned.len(), 1, "warned once: {warnings:#?}");
    assert_eq!(
        scenery_core::safe_copy::tree_fingerprint(&dir, &[]).unwrap(),
        before,
        "nothing deleted"
    );
    assert!(backups_named(data.path(), "reparse-held").is_empty());
    assert!(
        backups_named(data.path(), "removed-own").is_empty(),
        "nothing copied"
    );
    assert!(RestoreJournal::for_state(&state)
        .read_all()
        .unwrap()
        .iter()
        .all(|e| e.detail.get("reason").and_then(|v| v.as_str()) != Some("held_reparse_point")));
    // A user removal of a held folder that cannot move fails, nothing changed.
    let (pusher2, _s2, _d2, home2, dir2) = installed_own_skill(|_, dir| {
        fs::write(dir.join("cloud.txt"), b"c").unwrap();
    });
    assert!(with_home(home2.path(), || pusher2.remove_skill("x")).is_err());
    assert_eq!(fs::read(dir2.join("cloud.txt")).unwrap(), b"c");
    assert_eq!(marker_rows(&pusher2), 1);
}
