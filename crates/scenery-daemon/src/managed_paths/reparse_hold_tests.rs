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
        note(db, &p, &Hold::copied("copied", &copy, &p)),
        "another state"
    );
    assert!(!note(db, &p, &Hold::copied("again", &copy, &p)));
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
        state.db_path.as_std_path(),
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

// ── pass: three ticks per state ────────────────────────────────────────────

struct PassFixture {
    _t: tempfile::TempDir,
    state: scenery_core::state::AppState,
    src: PathBuf,
}

fn pass_fixture() -> PassFixture {
    let (t, state) = db();
    let src = t.path().join("home").join("skills").join("x");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("SKILL.md"), b"s").unwrap();
    std::fs::write(src.join("cloud.txt"), b"c").unwrap();
    PassFixture { _t: t, state, src }
}

impl PassFixture {
    fn tick(&self) -> (Pass, Vec<String>) {
        let journal = RestoreJournal::for_state(&self.state);
        seam::warnings_during(|| {
            pass(&Mover {
                db: self.state.db_path.as_std_path(),
                journal: &journal,
                slug: "x",
                src: &self.src,
                source: JournalSource::Adopted,
                extra: serde_json::json!({}),
                who: "test",
            })
        })
    }

    fn record(&self) -> Option<Hold> {
        recorded(self.state.db_path.as_std_path(), &self.src)
    }

    /// Backups made (each `restore-backups/<ts>/<kind>/<slug>` folder).
    fn backups(&self) -> usize {
        let root = RestoreJournal::for_state(&self.state).backups_root();
        let Ok(rd) = std::fs::read_dir(root.as_std_path()) else {
            return 0;
        };
        rd.flatten()
            .flat_map(|ts| std::fs::read_dir(ts.path()).into_iter().flatten().flatten())
            .flat_map(|kind| {
                std::fs::read_dir(kind.path())
                    .into_iter()
                    .flatten()
                    .flatten()
            })
            .count()
    }
}

#[test]
fn a_held_folder_that_cannot_move_stays_quietly_over_three_ticks() {
    let f = pass_fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let ticks: Vec<_> = (0..3).map(|_| f.tick()).collect();
    let newly: Vec<bool> = ticks
        .iter()
        .map(|(p, _)| match p {
            Pass::Stays { newly, .. } => *newly,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(newly, [true, false, false], "a change of state once");
    assert!(
        ticks.iter().all(|(_, w)| w.is_empty()),
        "the caller warns, once"
    );
    assert_eq!(seam::renames(), 3, "one rename try per tick");
    assert_eq!(f.backups(), 0, "no backup, no copy");
    assert!(RestoreJournal::for_state(&f.state)
        .read_all()
        .unwrap()
        .is_empty());
    assert_eq!(f.record().unwrap().state, "held");
    assert_eq!(std::fs::read(f.src.join("cloud.txt")).unwrap(), b"c");
    assert!(
        std::fs::symlink_metadata(
            RestoreJournal::for_state(&f.state)
                .journal_path()
                .as_std_path()
        )
        .is_err(),
        "a rename that keeps failing never writes the journal"
    );
}

#[test]
fn a_whole_move_cut_short_after_its_rename_is_journaled_on_the_next_pass() {
    let f = pass_fixture();
    let db = f.state.db_path.as_std_path();
    let journal = RestoreJournal::for_state(&f.state);
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    // The first try records where the folder goes, then fails.
    assert!(matches!(f.tick().0, Pass::Stays { .. }));
    let dest = PathBuf::from(f.record().unwrap().moving_to.unwrap());
    // A crash right after a rename that worked: no journal entry yet.
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::rename(&f.src, &dest).unwrap();
    drop(_seam);
    let (p, _) = f.tick();
    assert!(matches!(p, Pass::Moved(ref d) if *d == dest), "{p:?}");
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].backup_path.as_deref(),
        Some(dest.to_string_lossy().as_ref())
    );
    assert_eq!(entries[0].detail["reason"], REASON_HELD);
    assert!(recorded(db, &f.src).is_none());
}

#[test]
fn a_held_folder_is_moved_whole_once_the_rename_works() {
    let f = pass_fixture();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        assert!(matches!(f.tick().0, Pass::Stays { newly: true, .. }));
    }
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    let (moved, warned) = f.tick();
    let Pass::Moved(dest) = moved else {
        panic!("{moved:?}")
    };
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(std::fs::read(dest.join("cloud.txt")).unwrap(), b"c");
    assert!(f.record().is_none());
    assert_eq!(f.backups(), 1);
    let (third, warned) = f.tick();
    assert!(matches!(third, Pass::Gone), "{third:?}");
    assert!(warned.is_empty());
    assert_eq!(seam::renames(), 1);
    assert_eq!(f.backups(), 1, "never a second backup");
}

#[test]
fn a_folder_no_longer_held_is_cleared_and_handled_as_usual() {
    let f = pass_fixture();
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        f.tick();
    }
    // The online-only file is now a plain file: no stand-in.
    let ticks: Vec<_> = (0..3).map(|_| f.tick()).collect();
    assert!(ticks.iter().all(|(p, _)| matches!(p, Pass::Normal)));
    assert_eq!(ticks[0].1.len(), 1, "cleared: warned once {:?}", ticks[0].1);
    assert!(ticks[1].1.is_empty() && ticks[2].1.is_empty());
    assert!(f.record().is_none());
    assert_eq!(f.backups(), 0);
}

#[test]
fn a_held_folder_that_goes_away_is_cleared_and_a_return_is_new() {
    let f = pass_fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    assert!(matches!(f.tick().0, Pass::Stays { newly: true, .. }));
    std::fs::remove_dir_all(&f.src).unwrap();
    let (gone, warned) = f.tick();
    assert!(matches!(gone, Pass::Gone));
    assert_eq!(warned.len(), 1, "cleared: {warned:?}");
    assert!(f.record().is_none());
    let (again, warned) = f.tick();
    assert!(matches!(again, Pass::Gone) && warned.is_empty());
    // It comes back at the same path: a new hold, reported again.
    std::fs::create_dir_all(&f.src).unwrap();
    std::fs::write(f.src.join("cloud.txt"), b"c2").unwrap();
    assert!(matches!(f.tick().0, Pass::Stays { newly: true, .. }));
}

// Windows: a read-only folder does not stop a delete inside it there, so the
// failed removal is made with Unix modes (design section 4).
#[cfg(unix)]
#[test]
fn a_copied_folder_only_retries_its_removal_over_three_ticks() {
    use std::os::unix::fs::PermissionsExt;
    let f = pass_fixture();
    std::fs::remove_file(f.src.join("cloud.txt")).unwrap();
    let db = f.state.db_path.as_std_path();
    // A backup was made earlier; the removal failed part-way.
    let backup = RestoreJournal::for_state(&f.state)
        .backups_root()
        .as_std_path()
        .join("ts")
        .join("revoked-reappeared")
        .join("x");
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("SKILL.md"), b"s").unwrap();
    assert!(note(
        db,
        &f.src,
        &Hold::copied("could not remove", &backup, &f.src).at(&f.src, "x")
    ));
    let parent = f.src.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
    let stuck: Vec<_> = (0..2).map(|_| f.tick()).collect();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (p, w) in &stuck {
        assert!(matches!(p, Pass::Stays { newly: false, .. }), "{p:?}");
        assert!(w.is_empty(), "quiet: {w:?}");
    }
    assert_eq!(f.backups(), 1, "no second backup, no copy");
    assert_eq!(f.record().unwrap().state, "copied");
    let (third, warned) = f.tick();
    assert!(
        matches!(third, Pass::Removed(ref b) if *b == backup),
        "{third:?}"
    );
    assert_eq!(warned.len(), 1, "cleared: {warned:?}");
    assert!(std::fs::symlink_metadata(&f.src).is_err());
    assert!(f.record().is_none());
    assert_eq!(f.backups(), 1);
}

#[test]
fn a_copied_folder_changed_since_is_handled_as_usual() {
    let f = pass_fixture();
    std::fs::remove_file(f.src.join("cloud.txt")).unwrap();
    let db = f.state.db_path.as_std_path();
    let backup = f.src.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&backup).unwrap();
    note(
        db,
        &f.src,
        &Hold::copied("could not remove", &backup, &f.src).at(&f.src, "x"),
    );
    std::fs::write(f.src.join("SKILL.md"), b"edited since").unwrap();
    let (p, warned) = f.tick();
    assert!(matches!(p, Pass::Normal), "{p:?}");
    assert_eq!(warned.len(), 1);
    assert!(f.record().is_none());
    assert_eq!(
        std::fs::read(f.src.join("SKILL.md")).unwrap(),
        b"edited since",
        "nothing removed"
    );
}

#[test]
fn a_cut_short_move_whose_journal_keeps_failing_stays_held_until_it_is_written() {
    let f = pass_fixture();
    let journal = RestoreJournal::for_state(&f.state);
    {
        let _seam = seam::set(seam::cloud_txt_is_online_only, true);
        assert!(matches!(f.tick().0, Pass::Stays { .. }));
    }
    let dest = PathBuf::from(f.record().unwrap().moving_to.unwrap());
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::rename(&f.src, &dest).unwrap();
    seam::fail_journal(2);
    for _ in 0..2 {
        let (p, warned) = f.tick();
        assert!(matches!(p, Pass::Stays { newly: false, .. }), "{p:?}");
        assert!(warned.is_empty());
        assert_eq!(
            f.record().unwrap().moving_to.as_deref(),
            Some(dest.to_string_lossy().as_ref()),
            "the hold keeps its destination"
        );
        assert!(journal.read_all().unwrap_or_default().is_empty());
        assert!(
            dest.join("cloud.txt").exists(),
            "the folder stays in the backups"
        );
    }
    let (p, _) = f.tick();
    assert!(matches!(p, Pass::Moved(ref d) if *d == dest), "{p:?}");
    assert_eq!(journal.read_all().unwrap().len(), 1, "written once");
    assert!(f.record().is_none());
    let (p, _) = f.tick();
    assert!(matches!(p, Pass::Gone), "{p:?}");
    assert_eq!(journal.read_all().unwrap().len(), 1);
}

#[test]
fn a_copied_folder_edited_without_changing_size_or_mtime_is_never_deleted() {
    let f = pass_fixture();
    std::fs::remove_file(f.src.join("cloud.txt")).unwrap();
    let db = f.state.db_path.as_std_path();
    let backup = f.src.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("SKILL.md"), b"s").unwrap();
    let file = f.src.join("SKILL.md");
    let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
    note(
        db,
        &f.src,
        &Hold::copied("could not remove", &backup, &f.src).at(&f.src, "x"),
    );
    // Same size, mtime put back (`touch -r`): only the change stamp moves.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&file, b"t").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), mtime);
    let (p, _) = f.tick();
    assert!(matches!(p, Pass::Normal), "{p:?}");
    assert_eq!(std::fs::read(&file).unwrap(), b"t", "the edit is kept");
}

// ── copied: a fingerprint that cannot be read means unknown ────────────────

fn copied_backup(f: &PassFixture) -> PathBuf {
    let backup = RestoreJournal::for_state(&f.state)
        .backups_root()
        .as_std_path()
        .join("ts")
        .join("revoked-reappeared")
        .join("x");
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("SKILL.md"), b"s").unwrap();
    backup
}

/// The fingerprint could not be read when the copy was recorded: whether the
/// folder still is what the backup holds is unknown, so it is never deleted
/// (it was edited here) and never backed up again.
#[test]
fn a_copied_folder_whose_fingerprint_was_never_read_stays() {
    let f = pass_fixture();
    std::fs::remove_file(f.src.join("cloud.txt")).unwrap();
    let backup = copied_backup(&f);
    let hold = Hold {
        fingerprint: None,
        ..Hold::copied("could not remove", &backup, &f.src).at(&f.src, "x")
    };
    note(f.state.db_path.as_std_path(), &f.src, &hold);
    std::fs::write(f.src.join("SKILL.md"), b"edited since").unwrap();
    let ticks: Vec<_> = (0..3).map(|_| f.tick()).collect();
    for (p, _) in &ticks {
        assert!(matches!(p, Pass::Stays { .. }), "{p:?}");
    }
    let warned: usize = ticks
        .iter()
        .filter(|(p, _)| matches!(p, Pass::Stays { newly: true, .. }))
        .count();
    assert!(warned <= 1, "at most one change of state");
    assert_eq!(
        std::fs::read(f.src.join("SKILL.md")).unwrap(),
        b"edited since",
        "never deleted"
    );
    assert_eq!(f.backups(), 1, "never backed up again");
    assert!(f.record().is_some());
}

// Windows: an unreadable folder is made with Unix modes (design section 4).
#[cfg(unix)]
#[test]
fn a_copied_folder_that_cannot_be_read_later_stays_with_one_warning() {
    use std::os::unix::fs::PermissionsExt;
    let f = pass_fixture();
    std::fs::remove_file(f.src.join("cloud.txt")).unwrap();
    let sub = f.src.join("docs");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.md"), b"a").unwrap();
    let backup = copied_backup(&f);
    let hold = Hold::copied("could not remove", &backup, &f.src).at(&f.src, "x");
    assert!(hold.fingerprint.is_some());
    note(f.state.db_path.as_std_path(), &f.src, &hold);
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
    let ticks: Vec<_> = (0..3).map(|_| f.tick()).collect();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let news: Vec<bool> = ticks
        .iter()
        .map(|(p, _)| match p {
            Pass::Stays { newly, .. } => *newly,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        news,
        [true, false, false],
        "one warning per change of state"
    );
    assert_eq!(
        std::fs::read(sub.join("a.md")).unwrap(),
        b"a",
        "not deleted"
    );
    assert_eq!(f.backups(), 1, "not backed up again");
}

#[test]
fn same_folder_compares_identity_and_an_unreadable_one_is_unknown() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("MySkill");
    std::fs::create_dir_all(&a).unwrap();
    let b = t.path().join("myskill");
    // One folder under two spellings on a volume that ignores case, two
    // folders where it does not.
    std::fs::create_dir_all(&b).unwrap();
    let one_folder = std::fs::read_dir(t.path()).unwrap().count() == 1;
    assert_eq!(same_folder(&a, &b), Some(one_folder));
    assert_eq!(same_folder(&a, &t.path().join("other")), Some(false));

    // Names that only Unicode folding makes equal (the Kelvin sign), so
    // `path_key` cannot decide them on any platform and the identity is read.
    let kelvin = t.path().join("\u{212A}x");
    let plain = t.path().join("kx");
    let _fail = seam::fail_identity();
    assert_eq!(
        same_folder(&kelvin, &plain),
        None,
        "an unreadable identity is unknown"
    );
    assert_eq!(
        same_folder(&a, &a),
        Some(true),
        "the same place needs no read"
    );
}

#[test]
fn an_unknown_identity_never_lets_a_push_through_or_a_folder_move() {
    let (t, state) = db();
    let db = state.db_path.as_std_path();
    let skills = t.path().join("skills");
    // Names `path_key` cannot tell apart on any platform (see above).
    let old = skills.join("\u{212A}x");
    std::fs::create_dir_all(&old).unwrap();
    let hold = Hold::held("an online-only file")
        .at(&old, "kx")
        .with_marker(&old.to_string_lossy());
    note(db, &old, &hold);
    let new = skills.join("kx");
    let conn = open(db).unwrap();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, installation_id, source_sha256, migrated_at) \
         VALUES (?1, 'skill', 'kx', 'inst-1', 'h', '2026-12-26T00:00:00Z')",
        [new.to_string_lossy()],
    )
    .unwrap();

    let _fail = seam::fail_identity();
    assert!(
        owed_under_another_spelling(db, &new).is_some(),
        "the push waits while the folder may be the held one"
    );
    assert_eq!(
        active_under_another_spelling(db, &old),
        None,
        "nothing is moved while the folder may be the active skill's"
    );
}
