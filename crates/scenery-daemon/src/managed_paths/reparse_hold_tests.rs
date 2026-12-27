#![allow(clippy::unwrap_used)]

use super::*;

fn db() -> (tempfile::TempDir, scenery_core::state::AppState) {
    let t = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(t.path().join("data")).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    (t, state)
}

#[test]
fn a_hold_is_a_change_of_state_once() {
    let (t, state) = db();
    let db = state.db_path.as_std_path();
    let p = t.path().join("skills").join("x");
    assert!(note(db, &p, &Hold::held("first")));
    assert!(!note(db, &p, &Hold::held("same state, other words")));
    let copy = t.path().join("copy");
    assert!(
        note(db, &p, &Hold::copied("copied", &copy)),
        "another state"
    );
    assert!(!note(db, &p, &Hold::copied("again", &copy)));
    assert_eq!(
        recorded(db, &p).unwrap().backup.as_deref(),
        Some(copy.to_string_lossy().as_ref())
    );
    assert!(clear(db, &p));
    assert!(recorded(db, &p).is_none());
    assert!(!clear(db, &p));
}

#[test]
fn held_entry_finds_a_special_entry_without_going_into_a_link() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("x");
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("SKILL.md"), b"s").unwrap();
    assert_eq!(held_entry(&root).unwrap(), None, "a plain tree is not held");
    std::fs::write(root.join("a").join("cloud.txt"), b"c").unwrap();
    // Without the stand-in, macOS and Linux never hold a tree.
    #[cfg(unix)]
    assert_eq!(held_entry(&root).unwrap(), None);
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    assert_eq!(
        held_entry(&root).unwrap(),
        Some(root.join("a").join("cloud.txt"))
    );
    assert!(held_reason(&root).unwrap().contains("cloud.txt"));
}

#[test]
fn a_failed_whole_move_leaves_the_folder_and_no_backup_or_entry() {
    let (t, state) = db();
    let journal = RestoreJournal::for_state(&state);
    let src = t.path().join("x");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("cloud.txt"), b"c").unwrap();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let err = move_whole_into_backups(
        &journal,
        "x",
        &src,
        JournalSource::Adopted,
        serde_json::json!({}),
    )
    .unwrap_err();
    assert!(
        format!("{err:#}").contains(&src.display().to_string()),
        "{err:#}"
    );
    assert_eq!(std::fs::read(src.join("cloud.txt")).unwrap(), b"c");
    assert!(
        journal.read_all().unwrap().is_empty(),
        "the entry is taken back"
    );
    let backups = journal.backups_root();
    let left = std::fs::read_dir(backups.as_std_path())
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "no empty backup folders are left");
}
