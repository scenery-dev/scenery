//! A revoked skill's folder that holds an online-only file and cannot be
//! moved whole: two passes make no backup, copy nothing, delete nothing and
//! warn once. Runs everywhere: the home is a temp folder (HomeOverride) and
//! the online-only file is the classifier stand-in.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::reparse_hold::seam;
use crate::managed_paths::ENV_MUTEX;

struct Fixture {
    _tmp: tempfile::TempDir,
    state: AppState,
    dir: PathBuf,
    _home: scenery_core::home::HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn fixture() -> Fixture {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let home_override = scenery_core::home::HomeOverride::set(&home);
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    scenery_core::revocation::upsert_revocation(&state, "skill", "x", None).unwrap();
    let dir = home.join(".agents").join("skills").join("x");
    fs::create_dir_all(dir.join("docs")).unwrap();
    fs::write(dir.join("SKILL.md"), b"skill").unwrap();
    fs::write(dir.join("docs").join("cloud.txt"), b"in the cloud").unwrap();
    Fixture {
        _tmp: tmp,
        state,
        dir,
        _home: home_override,
        _lock: lock,
    }
}

/// Every file under `root`, relative.
fn files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
                dirs.push(p);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    out
}

#[test]
fn two_passes_over_a_held_folder_make_no_backup_and_warn_once() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, true);
    let (reports, warnings) = seam::warnings_during(|| [sweep(&f.state), sweep(&f.state)]);
    for r in &reports {
        assert!(r.moved.is_empty());
        assert_eq!(r.failed.len(), 1, "{:?}", r.failed);
    }
    assert_eq!(seam::renames(), 2, "each pass tries the rename");
    let held: Vec<_> = warnings
        .iter()
        .filter(|l| l.contains("cannot be moved out"))
        .collect();
    assert_eq!(held.len(), 1, "warned once: {warnings:#?}");
    // Nothing deleted, nothing copied: the backups hold no file at all.
    assert_eq!(
        fs::read(f.dir.join("docs").join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
    assert_eq!(fs::read(f.dir.join("SKILL.md")).unwrap(), b"skill");
    let backups = RestoreJournal::for_state(&f.state).backups_root();
    assert!(
        files(backups.as_std_path()).is_empty(),
        "no backup was made: {:?}",
        files(backups.as_std_path())
    );
    assert!(RestoreJournal::for_state(&f.state)
        .read_all()
        .unwrap()
        .is_empty());
    // Reported once (one audit event), and the revoke stays due.
    let conn = Connection::open(&f.state.db_path).unwrap();
    let audits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'revoked_skill_reappeared'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 1);
    assert_eq!(present(&f.state, "x").unwrap(), vec![f.dir.clone()]);
}

#[test]
fn a_held_folder_that_can_be_renamed_moves_whole() {
    let f = fixture();
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    let r = sweep(&f.state);
    assert_eq!(r.moved, vec![f.dir.clone()]);
    assert!(fs::symlink_metadata(&f.dir).is_err());
    let entry = RestoreJournal::for_state(&f.state).read_all().unwrap();
    assert_eq!(entry.len(), 1);
    let backup = PathBuf::from(entry[0].backup_path.as_deref().unwrap());
    assert_eq!(
        fs::read(backup.join("docs").join("cloud.txt")).unwrap(),
        b"in the cloud"
    );
    // Whichever path moves a held tree, it goes to `reparse-held/<slug>`,
    // tagged `held_reparse_point` (restore puts it back by rename only).
    assert_eq!(
        backup.parent().unwrap().file_name().unwrap(),
        "reparse-held"
    );
    assert_eq!(entry[0].detail["reason"], "held_reparse_point");
    assert_eq!(entry[0].detail["skill_id"], "x");
    assert_eq!(seam::renames(), 1);
    // IT is still told the revoked skill came back.
    let conn = Connection::open(&f.state.db_path).unwrap();
    let audits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'revoked_skill_reappeared'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 1);
}
