//! Tests for the adopt-publish takeover flow (`perform_if_pending`).
//!
//! All tests run against temp directories and never touch the developer's
//! real `~` or `~/.claude/`.
#![allow(clippy::unwrap_used)]

use std::fs;
use tempfile::TempDir;

use super::*;
use crate::managed_paths::ENV_MUTEX;
use scenery_core::state::AppState;

/// Bootstrap a real `AppState` (full schema, including
/// `adopt_pending_takeovers`) backed by a temp directory.
fn make_state(root: &TempDir) -> AppState {
    let root_dir =
        camino::Utf8PathBuf::from_path_buf(root.path().join("vh-root")).expect("utf8 path");
    AppState::bootstrap_in(root_dir).expect("state bootstrap should succeed")
}

/// Point `HOME` at `fake_home` and create `~/.agents/skills/<slug>/SKILL.md`
/// (the canonical managed-skill root) so `managed_skill_present(slug)`
/// returns `true`.
fn seed_managed_copy(fake_home: &Path, slug: &str) {
    let skill_dir = fake_home.join(".agents").join("skills").join(slug);
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), b"---\nname: x\n---\n").unwrap();
}

/// A discovery `source_path` that is genuinely **not** Scenery's own write
/// location: an extra scan root supplied via `SCENERY_EXTRA_SKILL_ROOTS`
/// (see [`crate::managed_paths::discoveries::extra_roots`]).
///
/// This is the only shape of discovery whose takeover legitimately removes
/// anything. Since the pivot, the other scan root — `~/.agents/skills` — is
/// also `push_skill`'s destination, so a discovery found *there* has
/// `source_path == destination` and takeover must no-op; that case is pinned
/// separately by
/// `perform_if_pending_noops_when_source_is_the_canonical_destination`.
///
/// These tests used to seed `<fake_home>/agents-skills/<slug>`, an invented
/// path that matched no production root at all — which is exactly why the
/// same-path bug went unnoticed.
fn extra_root_source(fake_home: &Path, slug: &str) -> std::path::PathBuf {
    fake_home
        .join(".config")
        .join("other-agent")
        .join("skills")
        .join(slug)
}

struct HomeGuard {
    prev: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HomeGuard {
    fn set(path: &Path) -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", path);
        Self { prev, _lock: lock }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.prev {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
}

// ── perform_if_pending ───────────────────────────────────────────────────────

/// No pending record for the slug — no-op, no error, nothing removed.
#[test]
fn perform_if_pending_noop_when_nothing_pending() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let result = perform_if_pending(&state, "never-adopted");
    assert!(result.is_ok(), "should succeed with nothing to do");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A pending record exists, but the managed copy has not landed on disk yet
/// (e.g. `outcome == "pending_review"`, still awaiting IT approval). The
/// original source_path must be left untouched and the record must remain.
#[test]
fn perform_if_pending_defers_when_managed_copy_absent() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    // Original discovered source_path — still exists, untouched.
    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(&source_dir).unwrap();
    fs::write(source_dir.join("SKILL.md"), b"original content").unwrap();

    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();

    // Intentionally do NOT seed ~/.agents/skills/hello-world/SKILL.md.
    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "deferring is not an error");

    assert!(
        source_dir.exists(),
        "original source_path must survive while the managed copy is absent"
    );
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        Some(source_dir.to_string_lossy().to_string()),
        "pending record must remain so a later install can retry the takeover"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The managed copy is confirmed present — the original directory
/// source_path is removed and the pending record is cleared.
#[test]
fn perform_if_pending_removes_source_dir_once_managed_copy_present() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(&source_dir).unwrap();
    fs::write(source_dir.join("SKILL.md"), b"original content").unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");

    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");

    assert!(
        !source_dir.exists(),
        "original discovered source_path must be removed after takeover"
    );
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        None,
        "pending record must be cleared after takeover"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// **Regression (adopt-discovery self-destruct).** Since the pivot,
/// `~/.agents/skills` is both the discoveries scan root
/// (`discoveries::extra_roots`) and `push_skill`'s destination
/// (`pusher::resolve_skills_dir`). Adopting a discovery found there records a
/// `source_path` that is *the very directory the managed copy gets written
/// to*, so the "managed copy is present — remove the original" rule would
/// delete the skill it just installed: the skill vanishes from every client,
/// the Claude link dangles, and drift retires the marker on the next cycle.
///
/// Takeover is meaningless when source **is** destination. It must no-op and
/// retire the pending record.
///
/// This test uses the real production path deliberately — the previous
/// fixtures all used an invented `<fake_home>/agents-skills/<slug>`, which is
/// why nothing caught this.
#[test]
fn perform_if_pending_noops_when_source_is_the_canonical_destination() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    // The discovery was found at ~/.agents/skills/hello-world — which is also
    // where push_skill writes. Simulate the post-push state: the managed copy
    // now occupies that exact path, marker and all.
    let canonical = fake_home
        .path()
        .join(".agents")
        .join("skills")
        .join("hello-world");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(
        canonical.join("SKILL.md"),
        b"---\nname: hello-world\n---\nfreshly pushed managed content\n",
    )
    .unwrap();
    fs::write(canonical.join(".scenery-managed.json"), b"{}").unwrap();

    // The SSE handler recorded this path back when it was still the user's
    // own discovered copy.
    state
        .record_pending_adopt_takeover("hello-world", &canonical.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "identity no-op is not an error: {result:?}");

    assert!(
        canonical.join("SKILL.md").exists(),
        "BUG: takeover deleted the freshly-pushed managed skill at {}",
        canonical.display()
    );
    assert_eq!(
        fs::read(canonical.join("SKILL.md")).unwrap(),
        b"---\nname: hello-world\n---\nfreshly pushed managed content\n",
        "the managed copy must be byte-for-byte untouched"
    );
    assert!(
        canonical.join(".scenery-managed.json").exists(),
        "the marker must survive so drift keeps recognising the skill as ours"
    );
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        None,
        "the record must be retired, not left to fire again on every install"
    );

    // Nothing was deleted, so nothing should have been journalled either.
    let journal = RestoreJournal::for_state(&state);
    assert!(
        journal.read_all().unwrap().is_empty(),
        "an identity no-op must not write a delete entry to the restore journal"
    );
}

#[cfg(unix)]
/// A pre-Scenery installer left a *symlink* at the discovered
/// `source_path` (e.g. pointing into a shared marketplace checkout). Takeover
/// must unlink the symlink itself, never follow it and delete the target.
#[test]
fn perform_if_pending_unlinks_symlink_source_without_deleting_target() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let real_target = fake_home
        .path()
        .join("shared-marketplace")
        .join("hello-world");
    fs::create_dir_all(&real_target).unwrap();
    fs::write(real_target.join("SKILL.md"), b"shared content").unwrap();

    let source_symlink = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(source_symlink.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real_target, &source_symlink).unwrap();
    assert!(source_symlink.is_symlink(), "test precondition");

    seed_managed_copy(fake_home.path(), "hello-world");

    state
        .record_pending_adopt_takeover("hello-world", &source_symlink.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");

    assert!(
        !source_symlink.exists() && !source_symlink.is_symlink(),
        "the symlink itself must be removed"
    );
    assert!(
        real_target.join("SKILL.md").exists(),
        "the symlink target must survive — only the link is owned by this takeover"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Idempotent: if the original source_path was already removed by a prior
/// successful takeover, re-invoking (e.g. a redelivered SSE event, or a
/// second install completing) must not error.
#[test]
fn perform_if_pending_is_idempotent_when_source_already_removed() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    // Record a pending takeover whose source_path does not (or no longer) exist.
    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");

    let result = perform_if_pending(&state, "hello-world");
    assert!(
        result.is_ok(),
        "removing an already-absent source_path must not error: {result:?}"
    );
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        None,
        "pending record should still be cleared"
    );

    // Calling it again must also be a clean no-op (nothing pending anymore).
    let second = perform_if_pending(&state, "hello-world");
    assert!(second.is_ok());
}

/// The killswitch disables the whole flow: even with a pending record and a
/// present managed copy, nothing is removed and the record survives.
#[test]
fn perform_if_pending_noop_under_killswitch() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(&source_dir).unwrap();
    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();
    seed_managed_copy(fake_home.path(), "hello-world");

    let prev = std::env::var_os(ENV_DISABLE);
    std::env::set_var(ENV_DISABLE, "1");
    let result = perform_if_pending(&state, "hello-world");
    if let Some(v) = prev {
        std::env::set_var(ENV_DISABLE, v);
    } else {
        std::env::remove_var(ENV_DISABLE);
    }

    assert!(result.is_ok());
    assert!(source_dir.exists(), "killswitch must prevent removal");
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        Some(source_dir.to_string_lossy().to_string())
    );
}

// ── Data-loss guard: backup before delete ───────────────────────────────────

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Adopting a skill directory must copy it byte-for-byte into the restore
/// journal's backup area BEFORE deleting it, and record a journal entry with
/// `source = adopted` pointing at that copy.
#[test]
fn perform_if_pending_backs_up_directory_before_removing_it() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(source_dir.join("prompts")).unwrap();
    fs::write(source_dir.join("SKILL.md"), b"original SKILL.md content").unwrap();
    fs::write(source_dir.join("prompts").join("p.txt"), b"a prompt").unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");
    assert!(
        !source_dir.exists(),
        "original must be removed once backed up"
    );

    // Exactly one journal entry, describing the adopt-takeover backup.
    let journal = RestoreJournal::for_state(&state);
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1, "expected exactly one journal entry");
    let entry = &entries[0];
    assert_eq!(entry.source, JournalSource::Adopted);
    assert_eq!(entry.op, JournalOp::FileDelete);
    assert_eq!(entry.slug.as_deref(), Some("hello-world"));
    assert_eq!(entry.target_path, source_dir.to_string_lossy());

    let backup_path = entry
        .backup_path
        .as_ref()
        .expect("adopt backups must always set a real backup_path");
    let backup_path = std::path::PathBuf::from(backup_path);

    // Byte-identical copy, including the nested file.
    assert_eq!(
        fs::read(backup_path.join("SKILL.md")).unwrap(),
        b"original SKILL.md content"
    );
    assert_eq!(
        fs::read(backup_path.join("prompts").join("p.txt")).unwrap(),
        b"a prompt"
    );

    // Layout contract: <root_dir>/restore-backups/<ts>/adopted/<slug>/.
    assert!(
        backup_path.starts_with(root.path().join("vh-root").join("restore-backups")),
        "backup must live under the journal's restore-backups area: {}",
        backup_path.display()
    );
    assert_eq!(backup_path.file_name().unwrap(), "hello-world");
    assert_eq!(
        backup_path.parent().unwrap().file_name().unwrap(),
        "adopted"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The single most important guarantee: if the backup step fails for any
/// reason (here, an unwritable/unreachable backup destination), the adopt
/// takeover must ABORT rather than delete the user's original. The pending
/// record must also survive so a later retry can succeed.
#[test]
fn perform_if_pending_aborts_and_preserves_original_when_backup_fails() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let source_dir = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(&source_dir).unwrap();
    fs::write(source_dir.join("SKILL.md"), b"irreplaceable original").unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_dir.to_string_lossy())
        .unwrap();

    // Sabotage the backup destination: put a regular FILE where the
    // `restore-backups` directory needs to be created, so every attempt to
    // create a subdirectory under it fails.
    fs::write(
        state.root_dir.join("restore-backups").as_std_path(),
        b"not a dir",
    )
    .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(
        result.is_err(),
        "backup failure must surface as an error, not be swallowed"
    );

    assert!(
        source_dir.exists(),
        "original source_path must survive a failed backup"
    );
    assert_eq!(
        fs::read(source_dir.join("SKILL.md")).unwrap(),
        b"irreplaceable original",
        "original content must be untouched"
    );
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        Some(source_dir.to_string_lossy().to_string()),
        "pending record must remain so a later call can retry"
    );

    // No journal entry should have been recorded for a backup that never
    // completed.
    let journal = RestoreJournal::for_state(&state);
    assert!(journal.read_all().unwrap().is_empty());
}

#[cfg(unix)]
/// Symlink sources: removing the symlink must not destroy the user's data.
/// The takeover still backs up the symlink's target content (so the record
/// of what once lived at `source_path` is preserved even though the target
/// itself also survives independently), then unlinks just the symlink.
#[test]
fn perform_if_pending_backs_up_symlink_source_before_unlinking() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let real_target = fake_home
        .path()
        .join("shared-marketplace")
        .join("hello-world");
    fs::create_dir_all(&real_target).unwrap();
    fs::write(real_target.join("SKILL.md"), b"shared content").unwrap();

    let source_symlink = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(source_symlink.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real_target, &source_symlink).unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_symlink.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");

    assert!(
        !source_symlink.exists() && !source_symlink.is_symlink(),
        "the symlink itself must be removed"
    );
    assert!(
        real_target.join("SKILL.md").exists(),
        "the symlink target must survive independently"
    );

    let journal = RestoreJournal::for_state(&state);
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].source, JournalSource::Adopted);
    assert_eq!(entries[0].target_path, source_symlink.to_string_lossy());

    let backup_path = std::path::PathBuf::from(entries[0].backup_path.as_ref().unwrap());
    assert_eq!(
        fs::read(backup_path.join("SKILL.md")).unwrap(),
        b"shared content",
        "backup must contain the symlink's target content"
    );
}

#[cfg(unix)]
/// A dangling symlink (target already gone) has no data behind it — takeover
/// must still succeed by unlinking it directly, without requiring (or being
/// able to perform) a backup.
#[test]
fn perform_if_pending_removes_dangling_symlink_without_backup() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let missing_target = fake_home.path().join("gone").join("hello-world");
    let source_symlink = extra_root_source(fake_home.path(), "hello-world");
    fs::create_dir_all(source_symlink.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&missing_target, &source_symlink).unwrap();
    assert!(source_symlink.is_symlink() && fs::metadata(&source_symlink).is_err());

    seed_managed_copy(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_symlink.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");
    assert!(!source_symlink.exists() && !source_symlink.is_symlink());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Single-file (non-directory) sources must also be backed up before
/// deletion, exercising the `fs::copy` (not `copy_tree_recursive`) path.
#[test]
fn perform_if_pending_backs_up_single_file_source_before_removing_it() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());

    let source_file = extra_root_source(fake_home.path(), "hello-world.md");
    fs::create_dir_all(source_file.parent().unwrap()).unwrap();
    fs::write(&source_file, b"a lone SKILL.md, no directory wrapper").unwrap();

    seed_managed_copy(fake_home.path(), "hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &source_file.to_string_lossy())
        .unwrap();

    let result = perform_if_pending(&state, "hello-world");
    assert!(result.is_ok(), "takeover should succeed: {result:?}");
    assert!(!source_file.exists(), "original file must be removed");

    let journal = RestoreJournal::for_state(&state);
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].source, JournalSource::Adopted);
    let backup_path = entries[0].backup_path.as_ref().unwrap();
    assert_eq!(
        fs::read(backup_path).unwrap(),
        b"a lone SKILL.md, no directory wrapper"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// When the canonical source directory is still unmanaged (the push that
/// should have converted it did not happen or failed), takeover must NOT
/// claim the adoption completed: the pending record stays so a later install
/// retries, and the user's directory is untouched.
#[test]
fn perform_if_pending_keeps_record_when_canonical_source_is_not_managed() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let fake_home = tempfile::tempdir().unwrap();
    let _home = HomeGuard::set(fake_home.path());
    seed_managed_copy(fake_home.path(), "hello-world");
    let canonical = fake_home
        .path()
        .join(".agents")
        .join("skills")
        .join("hello-world");
    state
        .record_pending_adopt_takeover("hello-world", &canonical.to_string_lossy())
        .unwrap();

    perform_if_pending(&state, "hello-world").unwrap();

    assert!(canonical.join("SKILL.md").exists());
    assert_eq!(
        state.pending_adopt_takeover_source("hello-world").unwrap(),
        Some(canonical.to_string_lossy().to_string()),
        "pending record must be kept while the directory is not managed"
    );
}

// ── backup safety (symlinks, special files, unique names) ────────────────────

fn journal_for(root: &TempDir) -> RestoreJournal {
    RestoreJournal::new(camino::Utf8PathBuf::from_path_buf(root.path().join("vh-root")).unwrap())
}

/// Two backups of the same slug in the same second land in different
/// directories; the second (of a possibly half-written tree) can never shadow
/// or merge into the first (the original).
#[test]
fn back_up_before_delete_never_reuses_a_backup_directory() {
    let root = tempfile::tempdir().unwrap();
    let journal = journal_for(&root);
    let src = root.path().join("skill");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("SKILL.md"), "original").unwrap();

    let first = back_up_before_delete(&journal, "demo", &src).unwrap();
    fs::write(src.join("SKILL.md"), "half written").unwrap();
    let second = back_up_before_delete(&journal, "demo", &src).unwrap();

    assert_ne!(first, second);
    assert_eq!(
        fs::read(first.join("SKILL.md").as_std_path()).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(second.join("SKILL.md").as_std_path()).unwrap(),
        b"half written"
    );
    assert_eq!(journal.read_all().unwrap().len(), 2);
}

/// A symlink loop and a FIFO in the user's directory: the backup must finish
/// (no stack overflow, no blocking on the FIFO), keep the link as a link, and
/// leave the FIFO out.
#[cfg(unix)]
#[test]
fn back_up_before_delete_handles_symlink_loops_and_fifos() {
    let root = tempfile::tempdir().unwrap();
    let journal = journal_for(&root);
    let src = root.path().join("skill");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("SKILL.md"), "x").unwrap();
    std::os::unix::fs::symlink("..", src.join("sub/up")).unwrap();
    std::os::unix::fs::symlink(&src, src.join("self")).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(src.join("pipe"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let dest = back_up_before_delete(&journal, "demo", &src).unwrap();

    assert_eq!(fs::read(dest.join("SKILL.md").as_std_path()).unwrap(), b"x");
    assert_eq!(
        fs::read_link(dest.join("sub/up").as_std_path()).unwrap(),
        std::path::PathBuf::from("..")
    );
    assert!(fs::symlink_metadata(dest.join("self").as_std_path())
        .unwrap()
        .file_type()
        .is_symlink());
    if made {
        assert!(fs::symlink_metadata(dest.join("pipe").as_std_path()).is_err());
    }
}

/// A symlink at the discovered path is backed up as a link (not as the
/// possibly-huge tree it points at) and then only the link is unlinked.
#[cfg(unix)]
#[test]
fn remove_source_path_backs_up_a_symlink_as_a_symlink() {
    let root = tempfile::tempdir().unwrap();
    let state = make_state(&root);
    let target_dir = root.path().join("real-skill");
    fs::create_dir_all(&target_dir).unwrap();
    fs::write(target_dir.join("SKILL.md"), "real").unwrap();
    let link = root.path().join("linked-skill");
    std::os::unix::fs::symlink(&target_dir, &link).unwrap();

    remove_source_path(&state, "demo", &link).unwrap();

    assert!(fs::symlink_metadata(&link).is_err(), "link removed");
    assert_eq!(
        fs::read(target_dir.join("SKILL.md")).unwrap(),
        b"real",
        "target untouched"
    );
    let entries = RestoreJournal::for_state(&state).read_all().unwrap();
    let backup = std::path::PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert!(fs::symlink_metadata(&backup)
        .unwrap()
        .file_type()
        .is_symlink());
}
