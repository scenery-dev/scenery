//! A drifted skill whose folder holds an online-only file and cannot be
//! moved whole: two drift passes copy nothing, delete nothing, and report
//! the hold once. Runs everywhere (HomeOverride, classifier stand-in).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::reparse_hold::seam;
use crate::managed_paths::ENV_MUTEX;

fn files(root: &Path) -> usize {
    let mut n = 0;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir()) {
                dirs.push(e.path());
            } else {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn two_drift_passes_over_a_held_folder_copy_nothing_and_report_once() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::tempdir().unwrap();
    let home = td.path().join("home");
    let skill_dir = home.join(".claude").join("skills").join("hello");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), b"edited").unwrap();
    fs::write(skill_dir.join("cloud.txt"), b"in the cloud").unwrap();
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state =
        AppState::bootstrap_in(camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap())
            .unwrap();
    let outcome = DriftOutcome {
        slug: "hello".to_string(),
        kind: "skill".to_string(),
        path: skill_dir.to_string_lossy().to_string(),
        expected_hash: "abc".to_string(),
        current_hash: Some("def".to_string()),
        status: DriftStatus::Drifted,
    };
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);

    let first = quarantine_and_record(&state, &outcome).unwrap_err();
    let second = quarantine_and_record(&state, &outcome).unwrap_err();
    assert!(first.downcast_ref::<HeldInPlace>().unwrap().newly);
    assert!(
        !second.downcast_ref::<HeldInPlace>().unwrap().newly,
        "reported once"
    );
    let (_, warnings) = seam::warnings_during(|| warn_move_aside_failed("hello", &second));
    assert!(warnings.is_empty(), "{warnings:?}");

    assert_eq!(
        fs::read(skill_dir.join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
    assert_eq!(fs::read(skill_dir.join("SKILL.md")).unwrap(), b"edited");
    let qroot = home.join(".claude").join(".scenery-quarantine");
    assert_eq!(files(&qroot), 0, "nothing was copied aside");
}

#[test]
fn a_held_folder_that_can_be_renamed_is_moved_whole_into_reparse_held() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::tempdir().unwrap();
    let home = td.path().join("home");
    let skill_dir = home.join(".claude").join("skills").join("hello");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("cloud.txt"), b"in the cloud").unwrap();
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state =
        AppState::bootstrap_in(camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap())
            .unwrap();
    let outcome = DriftOutcome {
        slug: "hello".to_string(),
        kind: "skill".to_string(),
        path: skill_dir.to_string_lossy().to_string(),
        expected_hash: "abc".to_string(),
        current_hash: Some("def".to_string()),
        status: DriftStatus::Drifted,
    };
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    let (dest, warnings) = seam::warnings_during(|| quarantine_and_record(&state, &outcome));
    let dest = dest.unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains(&dest.display().to_string())),
        "the warning names the backup folder: {warnings:?}"
    );
    assert!(fs::symlink_metadata(&skill_dir).is_err());
    assert_eq!(fs::read(dest.join("cloud.txt")).unwrap(), b"in the cloud");
    assert!(dest.starts_with(state.root_dir.join("restore-backups").as_std_path()));
    assert_eq!(dest.parent().unwrap().file_name().unwrap(), "reparse-held");
    let entries = RestoreJournal::for_state(&state).read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].detail["reason"], "held_reparse_point");
    assert_eq!(seam::renames(), 1, "one rename, nothing copied");
    let qroot = home.join(".claude").join(".scenery-quarantine");
    assert_eq!(files(&qroot), 0, "nothing in the quarantine");
    // Put back (IT's decision on the drift) says where it went instead of
    // "nothing to put back".
    let err = super::super::put_back::put_back(&state, "hello", "skill", Some("def")).unwrap_err();
    let reason = super::super::put_back::failure_reason(&err);
    assert!(reason.contains("online-only"), "{reason}");
    assert!(
        !reason.contains(&home.display().to_string()),
        "no path: {reason}"
    );
    assert_eq!(fs::read(dest.join("cloud.txt")).unwrap(), b"in the cloud");
}
