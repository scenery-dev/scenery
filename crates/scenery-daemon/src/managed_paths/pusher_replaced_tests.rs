//! `remove_skill` deletes only a folder it can prove is Scenery's at that
//! moment: a marker row alone says what WAS written there, not what is there
//! now. A folder the user put at the path since is left alone, and the stale
//! row goes.
//!
//! Unix only: these tests fake the home folder through HOME, which Windows
//! ignores, and Claude Code's skill links need symlinks.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;
use std::sync::MutexGuard;

const SLUG: &str = "demo";
const SHIPPED: &[u8] = b"---\nname: demo\n---\nshipped\n";
const SIDECAR: &str = ".scenery-managed.json";

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: AppState,
    pusher: ManagedPathsPusher,
    home_override: Option<scenery_core::home::HomeOverride>,
    _lock: MutexGuard<'static, ()>,
}

impl Env {
    /// A home where Scenery has installed the skill (two files and a link).
    fn installed() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        let pusher = ManagedPathsPusher::new(&state);
        let refs = [("ref.md".to_string(), b"shipped ref".to_vec())];
        pusher
            .push_skill(SLUG, Some("inst-1"), SHIPPED, &refs)
            .unwrap();
        let env = Self {
            _tmp: tmp,
            home,
            state,
            pusher,
            home_override,
            _lock: lock,
        };
        assert!(env.dir().join(SIDECAR).is_file() && env.has_row());
        env
    }
    fn dir(&self) -> PathBuf {
        self.home.join(".agents").join("skills").join(SLUG)
    }
    fn link(&self) -> PathBuf {
        self.home.join(".claude").join("skills").join(SLUG)
    }
    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }
    fn has_row(&self) -> bool {
        is_already_marked(&self.conn(), &self.dir().to_string_lossy()).unwrap()
    }
    /// The user deletes Scenery's folder and puts their own at the same path.
    fn replace_with(&self, files: &[(&str, &[u8])]) {
        scenery_core::fs_retry::remove_dir_all(&self.dir()).unwrap();
        fs::create_dir_all(self.dir()).unwrap();
        for (name, bytes) in files {
            fs::write(self.dir().join(name), bytes).unwrap();
        }
    }
    fn assert_kept(&self, files: &[(&str, &[u8])]) {
        for (name, bytes) in files {
            assert_eq!(
                fs::read(self.dir().join(name)).ok().as_deref(),
                Some(*bytes),
                "the user's {name} must survive"
            );
        }
        assert!(!self.has_row(), "the stale marker row must be gone");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        drop(self.home_override.take());
    }
}

const OWN: &[(&str, &[u8])] = &[("SKILL.md", b"my own skill"), ("notes.md", b"my notes")];

#[test]
fn a_folder_the_user_put_there_survives_and_the_row_goes() {
    let env = Env::installed();
    env.replace_with(OWN);

    let out = env.pusher.remove_skill_outcome(SLUG).unwrap();

    env.assert_kept(OWN);
    assert_eq!(out.left_in_place, Some(env.dir()));
    let note = left_in_place_note(SLUG).unwrap();
    assert!(note.contains("left as it is"), "{note}");
    assert!(
        env.link().symlink_metadata().is_err(),
        "Scenery's own link goes"
    );
    // Nothing vouches for the folder any more: a second removal is a no-op.
    assert!(!env.pusher.remove_skill(SLUG).unwrap());
    env.assert_kept(OWN);
}

#[test]
fn a_revoke_does_not_delete_the_users_folder_either() {
    let env = Env::installed();
    env.replace_with(OWN);
    let out = env.pusher.remove_skill_for_revoke(SLUG).unwrap();
    env.assert_kept(OWN);
    assert!(out.backup_failure.is_none());
}

/// The kill switch still takes a replaced folder of a revoked skill out of the
/// clients: once the row is gone the reappear pass moves it whole to a backup.
#[test]
fn a_revoked_skills_replaced_folder_is_moved_out_whole_not_deleted() {
    let env = Env::installed();
    env.replace_with(OWN);
    scenery_core::revocation::upsert_revocation(&env.state, "skill", SLUG, None).unwrap();

    env.pusher.remove_skill_for_revoke(SLUG).unwrap();
    assert!(crate::managed_paths::tracked::on_skill_revoked(
        &env.state, SLUG, None
    ));

    assert!(!env.dir().exists(), "out of the client folder");
    let entry = scenery_core::restore_journal::RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .find(|e| e.target_path == env.dir().to_string_lossy() && e.backup_path.is_some())
        .unwrap();
    let backup = PathBuf::from(entry.backup_path.unwrap());
    for (name, bytes) in OWN {
        assert_eq!(&fs::read(backup.join(name)).unwrap(), bytes);
    }
}

/// The user's own skill (auto-managed row) replaced by hand: same rule, and it
/// is not reported as an own skill that was removed (nothing to archive).
#[test]
fn a_replaced_own_skill_is_kept_and_not_reported_as_removed() {
    let env = Env::installed();
    let key = env.dir().to_string_lossy().to_string();
    let mut prov = marker_provenance(&env.conn(), &key);
    prov.origin = Some(ORIGIN_AUTO_MANAGED.into());
    set_marker_provenance(&env.conn(), &key, &prov).unwrap();
    env.replace_with(OWN);

    let out = env.pusher.remove_skill_outcome(SLUG).unwrap();

    env.assert_kept(OWN);
    assert!(out.own.is_none());
}

/// Same `SKILL.md`, but a file Scenery never wrote and no sidecar: the row's
/// `SKILL.md` hash alone must not unlock the delete.
#[test]
fn the_same_skill_md_beside_the_users_files_proves_nothing() {
    let env = Env::installed();
    let files: &[(&str, &[u8])] = &[("SKILL.md", SHIPPED), ("notes.md", b"my notes")];
    env.replace_with(files);
    env.pusher.remove_skill(SLUG).unwrap();
    env.assert_kept(files);
}

/// A file the tree hash does not cover (`.env`) beside otherwise shipped
/// content is the user's too.
#[test]
fn a_file_the_tree_hash_skips_proves_nothing() {
    let env = Env::installed();
    let files: &[(&str, &[u8])] = &[
        ("SKILL.md", SHIPPED),
        ("ref.md", b"shipped ref"),
        (".env", b"TOKEN=mine"),
    ];
    env.replace_with(files);
    env.pusher.remove_skill(SLUG).unwrap();
    env.assert_kept(files);
}

/// A sidecar that names another installation came with the user's folder.
#[test]
fn another_installs_sidecar_proves_nothing() {
    let env = Env::installed();
    env.replace_with(OWN);
    write_file_marker_with(
        &env.dir(),
        Some("inst-other"),
        &hex_sha256(b"my own skill"),
        "2026-01-01T00:00:00Z",
        &Provenance::default(),
    )
    .unwrap();
    env.pusher.remove_skill(SLUG).unwrap();
    env.assert_kept(OWN);
}

/// Scenery writes a real folder, never a link: a link here is the user's. It
/// is not unlinked and its target is untouched.
#[test]
fn a_link_the_user_put_there_survives() {
    let env = Env::installed();
    let target = env.home.join("dev/demo");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), b"my dev copy").unwrap();
    scenery_core::fs_retry::remove_dir_all(&env.dir()).unwrap();
    scenery_core::links::create_dir_link(&target, &env.dir()).unwrap();

    let out = env.pusher.remove_skill_outcome(SLUG).unwrap();

    assert_eq!(out.left_in_place, Some(env.dir()));
    assert!(scenery_core::links::points_at(&env.dir(), &target));
    assert_eq!(fs::read(target.join("SKILL.md")).unwrap(), b"my dev copy");
    assert!(!env.has_row());
}

// ── Scenery's own folder still goes ─────────────────────────────────────────

fn assert_removed(env: &Env) {
    let out = env.pusher.remove_skill_outcome(SLUG).unwrap();
    assert!(out.removed && out.left_in_place.is_none());
    assert!(!env.dir().exists() && left_in_place_note(SLUG).is_none());
    assert!(env.link().symlink_metadata().is_err());
    assert!(!env.has_row());
}

#[test]
fn sceneries_own_folder_is_removed() {
    assert_removed(&Env::installed());
}

/// Edited in place: the sidecar still says it is Scenery's folder.
#[test]
fn an_edited_managed_folder_is_removed() {
    let env = Env::installed();
    fs::write(env.dir().join("SKILL.md"), b"edited").unwrap();
    assert_removed(&env);
}

/// Exactly what Scenery wrote, sidecar deleted: the tree hash proves it.
#[test]
fn an_untouched_folder_without_its_sidecar_is_removed() {
    let env = Env::installed();
    fs::remove_file(env.dir().join(SIDECAR)).unwrap();
    assert_removed(&env);
}

/// A delete cut short part-way leaves the sidecar (it goes last), so the
/// retry still knows the rest is Scenery's.
// Unix only: the delete is cut short with a read-only Unix folder mode.
#[cfg(unix)]
#[test]
fn a_delete_cut_short_leaves_the_sidecar_and_the_retry_finishes() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::installed();
    let stuck = env.dir().join("zz-stuck");
    fs::create_dir_all(&stuck).unwrap();
    fs::write(stuck.join("f"), b"x").unwrap();
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o555)).unwrap();

    assert!(env.pusher.remove_skill(SLUG).is_err());
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(env.has_row());
    assert!(env.dir().join(SIDECAR).is_file(), "the sidecar goes last");
    assert_removed(&env);
}
