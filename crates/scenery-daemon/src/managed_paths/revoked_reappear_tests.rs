#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::auto_manage::{get_attempt, OWNER_NAMESPACE_KEY};
use crate::managed_paths::ENV_MUTEX;
use scenery_core::revocation;

struct Home {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: AppState,
    prev: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Home {
    fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        state.set_sync_state(OWNER_NAMESPACE_KEY, "adam").unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            prev,
            _lock: lock,
        }
    }
    fn agents(&self, slug: &str) -> PathBuf {
        self.home.join(".agents/skills").join(slug)
    }
    fn claude(&self, slug: &str) -> PathBuf {
        self.home.join(".claude/skills").join(slug)
    }
    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }
    fn revoke(&self, id: &str) {
        revocation::upsert_revocation(&self.state, "skill", id, None).unwrap();
    }
    fn audits(&self) -> i64 {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE event_type = 'revoked_skill_reappeared'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn journal(&self) -> Vec<JournalEntry> {
        RestoreJournal::for_state(&self.state).read_all().unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn write_skill(dir: &Path, body: &str) {
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("SKILL.md"), body).unwrap();
    fs::write(dir.join("scripts/run.sh"), "echo deploy").unwrap();
    // The sidecar a saved copy of a Scenery-managed skill carries: never
    // consulted either way.
    fs::write(dir.join(".scenery-managed.json"), "{}").unwrap();
}

fn tree(dir: &Path) -> String {
    scenery_core::safe_copy::tree_fingerprint(dir, &[]).unwrap()
}

/// What `scenery uninstall` does with an `adopted` `file_delete` entry: copy
/// the backup back to the target path.
fn replay(e: &JournalEntry) {
    assert_eq!(e.op, JournalOp::FileDelete);
    assert_eq!(e.source, JournalSource::Adopted);
    assert!(e.source.should_restore());
    let backup = PathBuf::from(e.backup_path.as_deref().unwrap());
    scenery_core::safe_copy::copy_tree(&backup, Path::new(&e.target_path)).unwrap();
}

#[test]
fn a_revoked_own_skill_copied_back_is_moved_out_of_every_client_folder_with_a_backup() {
    let h = Home::new();
    h.state
        .record_skill_local_name("adam~deploy-helper", "deploy-helper")
        .unwrap();
    h.revoke("adam~deploy-helper");
    write_skill(&h.agents("deploy-helper"), "deploy v1");
    write_skill(&h.claude("deploy-helper"), "deploy v1");
    let before = tree(&h.agents("deploy-helper"));

    let r = sweep(&h.state);
    assert_eq!(r.moved.len(), 2, "{r:?}");
    assert!(r.failed.is_empty());
    assert!(fs::symlink_metadata(h.agents("deploy-helper")).is_err());
    assert!(fs::symlink_metadata(h.claude("deploy-helper")).is_err());

    // Backed up through the restore journal, one entry per client folder.
    let entries = h.journal();
    assert_eq!(entries.len(), 2);
    for e in &entries {
        assert_eq!(e.detail["reason"], REASON_REAPPEARED);
        assert_eq!(e.detail["skill_id"], "adam~deploy-helper");
        assert_eq!(e.slug.as_deref(), Some("deploy-helper"));
        assert_eq!(tree(Path::new(e.backup_path.as_deref().unwrap())), before);
    }
    // Reported: an attempt row and an audit event per entry.
    let a = get_attempt(
        &h.state,
        "deploy-helper",
        &h.agents("deploy-helper").to_string_lossy(),
    )
    .unwrap();
    assert_eq!(a.status, "revoked");
    assert_eq!(a.reason.as_deref(), Some(REASON_REAPPEARED));
    assert_eq!(h.audits(), 2);

    // Restore brings both copies back, byte for byte.
    for e in &entries {
        replay(e);
    }
    assert_eq!(tree(&h.agents("deploy-helper")), before);
    assert_eq!(tree(&h.claude("deploy-helper")), before);
}

#[test]
fn every_copy_back_is_handled_again() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    for round in 1..=3 {
        write_skill(&h.agents("deploy-helper"), &format!("round {round}"));
        let r = sweep(&h.state);
        assert_eq!(r.moved.len(), 1, "round {round}");
        assert!(!h.agents("deploy-helper").exists(), "round {round}");
    }
    let entries = h.journal();
    assert_eq!(entries.len(), 3, "a fresh backup every time");
    let backups: std::collections::HashSet<_> =
        entries.iter().map(|e| e.backup_path.clone()).collect();
    assert_eq!(backups.len(), 3);
    assert_eq!(h.audits(), 3);
}

#[test]
fn nothing_back_means_nothing_done() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    h.revoke("pdf");
    fs::create_dir_all(h.home.join(".agents/skills/other")).unwrap();
    let r = sweep(&h.state);
    assert!(!r.changed() && r.failed.is_empty() && !r.busy);
    assert!(h.journal().is_empty());
    assert_eq!(h.audits(), 0);
    assert!(h.home.join(".agents/skills/other").exists());
    assert!(!h.state.root_dir.join("restore-backups").exists());
}

#[test]
fn a_free_mode_skill_of_the_same_name_is_never_touched() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    h.revoke("deploy-helper");
    let dir = h.agents("deploy-helper");
    write_skill(&dir, "my own free-mode skill");
    fs::create_dir_all(h.home.join(".claude/skills")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, h.claude("deploy-helper")).unwrap();
    let conn = h.conn();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin) \
         VALUES (?1, 'skill', 'deploy-helper', 'x', 'now', 'local_managed')",
        [dir.to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO local_items (id, kind, slug, state, original_paths, changed_at) \
         VALUES ('skill:shared:deploy-helper', 'skill', 'deploy-helper', 'managed', '[]', 'now')",
        [],
    )
    .unwrap();

    let r = sweep(&h.state);
    assert!(!r.changed(), "{r:?}");
    assert!(present(&h.state, "adam~deploy-helper").unwrap().is_empty());
    assert!(present(&h.state, "deploy-helper").unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(dir.join("SKILL.md")).unwrap(),
        "my own free-mode skill"
    );
    assert!(fs::symlink_metadata(h.claude("deploy-helper")).is_ok());
    assert!(h.journal().is_empty());
}

#[test]
fn a_folder_another_registry_skill_holds_is_not_the_revoked_catalog_skill() {
    let h = Home::new();
    // Catalog `pdf` is revoked; adam's own private `adam~pdf` lives in `pdf`.
    h.revoke("pdf");
    h.state.record_skill_local_name("adam~pdf", "pdf").unwrap();
    write_skill(&h.agents("pdf"), "adam's pdf");
    let r = sweep(&h.state);
    assert!(!r.changed());
    assert!(h.agents("pdf").exists());
    // ... unless that one is revoked too.
    h.revoke("adam~pdf");
    let r = sweep(&h.state);
    assert_eq!(r.moved.len(), 1);
}

#[test]
fn a_scenery_managed_folder_of_that_name_is_left_to_the_teardown() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    let dir = h.agents("deploy-helper");
    write_skill(&dir, "installed");
    h.conn()
        .execute(
            "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
             VALUES (?1, 'skill', 'deploy-helper', 'x', 'now')",
            [dir.to_string_lossy()],
        )
        .unwrap();
    assert!(!sweep(&h.state).changed());
    assert!(dir.exists());
}

#[test]
fn an_unrelated_skill_is_never_touched() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    write_skill(&h.agents("other"), "other");
    assert!(!sweep(&h.state).changed());
    assert!(h.agents("other").exists());
}

#[cfg(unix)]
#[test]
fn a_link_named_like_the_revoked_skill_is_moved_out_and_its_target_kept() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    let repo = h.home.join("code/deploy-helper");
    write_skill(&repo, "in my repo");
    fs::create_dir_all(h.home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&repo, h.claude("deploy-helper")).unwrap();
    let r = sweep(&h.state);
    assert_eq!(r.moved.len(), 1);
    assert!(fs::symlink_metadata(h.claude("deploy-helper")).is_err());
    assert_eq!(
        fs::read_to_string(repo.join("SKILL.md")).unwrap(),
        "in my repo"
    );
    let e = &h.journal()[0];
    let backup = PathBuf::from(e.backup_path.as_deref().unwrap());
    assert!(fs::symlink_metadata(&backup)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg(unix)]
#[test]
fn a_failed_backup_changes_nothing_and_the_next_pass_retries() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    let dir = h.agents("deploy-helper");
    write_skill(&dir, "copied back");
    let before = tree(&dir);
    let backups = h.state.root_dir.join("restore-backups");
    fs::create_dir_all(backups.as_std_path()).unwrap();
    fs::set_permissions(backups.as_std_path(), fs::Permissions::from_mode(0o500)).unwrap();

    let r = sweep(&h.state);
    fs::set_permissions(backups.as_std_path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!r.changed());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(tree(&dir), before, "nothing changed");
    assert!(h.journal().is_empty(), "no journal entry left behind");
    assert_eq!(h.audits(), 0);
    assert_eq!(
        present(&h.state, "adam~deploy-helper").unwrap(),
        vec![dir.clone()]
    );

    let r = sweep(&h.state);
    assert_eq!(r.moved.len(), 1);
    assert!(!dir.exists());
}

#[test]
fn a_removal_in_progress_makes_the_pass_wait() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    let dir = h.agents("deploy-helper");
    write_skill(&dir, "copied back");
    let held =
        crate::managed_paths::marker::lock_skill_removal(h.state.db_path.as_std_path()).unwrap();
    let r = sweep(&h.state);
    assert!(r.busy && !r.changed());
    assert!(dir.exists());
    drop(held);
    assert_eq!(sweep(&h.state).moved.len(), 1);
}

#[test]
fn a_lifted_revocation_leaves_the_folder_alone() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    revocation::clear_revocation(&h.state, "skill", "adam~deploy-helper", None).unwrap();
    write_skill(&h.agents("deploy-helper"), "allowed again");
    assert!(!sweep(&h.state).changed());
    assert!(h.agents("deploy-helper").exists());
}

#[test]
fn the_owner_namespace_names_the_folder_without_a_recorded_local_name() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    write_skill(&h.agents("deploy-helper"), "copied back");
    assert_eq!(
        revoked_id_for_slug(&h.state, "deploy-helper").unwrap(),
        Some("adam~deploy-helper".to_string())
    );
    assert_eq!(revoked_id_for_slug(&h.state, "other").unwrap(), None);
    // Another user's private skill of that name is not this user's folder.
    revocation::clear_revocation(&h.state, "skill", "adam~deploy-helper", None).unwrap();
    h.revoke("bob~deploy-helper");
    assert_eq!(
        revoked_id_for_slug(&h.state, "deploy-helper").unwrap(),
        None
    );
}

#[test]
fn a_case_variant_of_the_name_is_the_same_skill() {
    let h = Home::new();
    h.revoke("adam~deploy-helper");
    write_skill(&h.agents("Deploy-Helper"), "copied back");
    let r = sweep(&h.state);
    assert_eq!(r.moved.len(), 1);
}
