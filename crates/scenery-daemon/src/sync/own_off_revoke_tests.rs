//! IT removes an own skill the user turned off: it must not come back when the
//! user turns it on. Real code paths: `handle_deactivate_with` (the revoke /
//! deactivate event), `purge_skill_blocking` (the purge event),
//! `disable_own_skill` and `enable_skill_under_runner`. Fake HOME, temp data dir.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;
use scenery_core::{local_state, state::AppState};
use uuid::Uuid;

use crate::managed_paths::local::{disable_own_skill, enable_skill_under_runner, LocalOutcome};
use crate::managed_paths::marker::{
    insert_db_marker, set_marker_provenance, write_file_marker_with, ManagedPathMarker, Provenance,
};
use crate::managed_paths::{ManagedPathsPusher, ENV_MUTEX};

const SLUG: &str = "notes";
const ID: &str = "skill:shared:notes";
const REGISTRY_ID: &str = "sk-notes";

struct Fx {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: AppState,
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
            let m = std::fs::symlink_metadata(&p).unwrap();
            if m.is_dir() {
                walk(base, &p, out);
            } else if m.is_file() {
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// An own skill the user has edited (so the removal must back it up), turned
/// off by the user. `synced`: handed over from free mode.
/// An own skill that is live (not turned off yet).
fn live_own(synced: bool) -> Fx {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    let dir = home.join(".agents/skills").join(SLUG);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "---\nname: notes\n---\nwritten\n").unwrap();
    let tree_hash = scenery_core::skill_tree::survey(&dir).unwrap().tree_hash;
    let prov = Provenance {
        origin: Some("auto_managed".into()),
        skill_id: Some(REGISTRY_ID.into()),
        skill_uuid: None,
        tree_hash: Some(tree_hash),
        hash_version: Some(2),
    };
    write_file_marker_with(&dir, Some("inst-1"), "abc", "2026-12-11T00:00:00Z", &prov).unwrap();
    // The user's edit since Scenery last wrote it.
    std::fs::write(dir.join("mine.txt"), "my own edit").unwrap();
    let conn = Connection::open(&state.db_path).unwrap();
    let key = dir.to_string_lossy().to_string();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: SLUG.into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "abc".into(),
            migrated_at: "2026-12-11T00:00:00Z".into(),
        },
    )
    .unwrap();
    set_marker_provenance(&conn, &key, &prov).unwrap();
    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES (?1,'1.0.0',?2,'stable','active')",
        rusqlite::params![
            REGISTRY_ID,
            state.root_dir.join("skills").join(REGISTRY_ID).to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO skill_local_names(registry_id, local_slug) VALUES (?1, ?2)",
        [REGISTRY_ID, SLUG],
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&dir, home.join(".claude/skills").join(SLUG)).unwrap();
    if synced {
        local_state::upsert(
            &conn,
            &local_state::LocalItem {
                id: ID.into(),
                kind: "skill".into(),
                slug: SLUG.into(),
                state: "synced".into(),
                canonical_path: Some(key),
                original_paths: vec![home
                    .join(".claude/skills")
                    .join(SLUG)
                    .to_string_lossy()
                    .to_string()],
                prev_value: None,
                changed_at: "t".into(),
            },
        )
        .unwrap();
    }
    drop(conn);
    let fx = Fx {
        _tmp: tmp,
        home,
        state,
        _lock: lock,
        prev_home,
    };
    fx
}

fn turned_off_own(synced: bool) -> Fx {
    let fx = live_own(synced);
    let r = disable_own_skill(&fx.state, &fx.home, ID);
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    fx
}

fn row_state(fx: &Fx) -> Option<String> {
    local_state::get(&Connection::open(&fx.state.db_path).unwrap(), ID)
        .unwrap()
        .map(|r| r.state)
}

/// What the user must still be able to get back: the edited file, found in a
/// backup the revoke path made (byte for byte).
fn assert_edit_recoverable(fx: &Fx) {
    let backups = fx.state.root_dir.as_std_path().join("restore-backups");
    let found = tree(&backups);
    let hit = found
        .iter()
        .find(|(k, _)| k.ends_with("mine.txt"))
        .unwrap_or_else(|| panic!("no backup of the user's edit: {:?}", found.keys()));
    assert_eq!(hit.1, b"my own edit");
    let skill_md = found
        .iter()
        .find(|(k, _)| k.ends_with("SKILL.md") && k.contains(SLUG))
        .unwrap();
    assert_eq!(skill_md.1, b"---\nname: notes\n---\nwritten\n");
}

fn assert_not_live(fx: &Fx) {
    assert!(!fx.home.join(".agents/skills").join(SLUG).exists());
    assert!(std::fs::symlink_metadata(fx.home.join(".claude/skills").join(SLUG)).is_err());
    assert!(!fx
        .state
        .root_dir
        .as_std_path()
        .join("disabled")
        .join(SLUG)
        .exists());
    assert_ne!(row_state(fx).as_deref(), Some("disabled"));
    let conn = Connection::open(&fx.state.db_path).unwrap();
    let markers: i64 = conn
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(markers, 0);
}

fn assert_turn_on_does_nothing(fx: &Fx) {
    let r = enable_skill_under_runner(&fx.state, &fx.home, ID);
    assert!(
        matches!(r.result, LocalOutcome::Refused | LocalOutcome::NotFound),
        "{:?} {}",
        r.result,
        r.message
    );
    assert_not_live(fx);
}

#[tokio::test]
async fn revoke_while_off_then_turn_on_is_not_live() {
    for synced in [false, true] {
        let fx = turned_off_own(synced);
        let state = Arc::new(fx.state.clone());
        let pusher = ManagedPathsPusher::new(&fx.state);
        let mut server = mockito::Server::new_async().await;
        let iid = Uuid::new_v4();
        let _m = server
            .mock("PATCH", format!("/api/installations/{iid}").as_str())
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;

        let changed = super::handle_deactivate_with(
            iid,
            REGISTRY_ID,
            false,
            &state,
            &server.url(),
            Some(&pusher),
        )
        .await;

        assert!(changed);
        assert_not_live(&fx);
        assert_edit_recoverable(&fx);
        assert_turn_on_does_nothing(&fx);
    }
}

#[test]
fn purge_while_off_then_turn_on_is_not_live() {
    for synced in [false, true] {
        let fx = turned_off_own(synced);

        super::purge_skill_blocking(&fx.state, REGISTRY_ID).expect("purge must complete");

        assert_not_live(&fx);
        assert_edit_recoverable(&fx);
        assert_turn_on_does_nothing(&fx);
    }
}

// ── Crash injection: the tree is never in a client-readable folder ────────────

fn crash_after_backup(slug: &str, at: &str) -> bool {
    slug == SLUG && at == "after_backup"
}
fn crash_after_delete(slug: &str, at: &str) -> bool {
    slug == SLUG && at == "after_delete"
}
fn crash_after_row_clear(slug: &str, at: &str) -> bool {
    slug == SLUG && at == "after_row_clear"
}

struct HookGuard;
impl Drop for HookGuard {
    fn drop(&mut self) {
        crate::managed_paths::pusher::set_remove_crash_hook(None);
    }
}

/// The user's edit, byte for byte, somewhere recoverable: still parked in the
/// data folder or in a backup.
fn assert_content_recoverable(fx: &Fx) {
    let root = fx.state.root_dir.as_std_path();
    let mut all = tree(&root.join("restore-backups"));
    all.extend(
        tree(&root.join("disabled"))
            .into_iter()
            .map(|(k, v)| (format!("disabled/{k}"), v)),
    );
    let hit = all
        .iter()
        .find(|(k, _)| k.ends_with("mine.txt"))
        .unwrap_or_else(|| panic!("the user's edit is nowhere: {:?}", all.keys()));
    assert_eq!(hit.1, b"my own edit");
}

/// Nothing a client reads: no tree in the shared folder, no link anywhere.
fn assert_nothing_client_readable(fx: &Fx) {
    assert!(std::fs::symlink_metadata(fx.home.join(".agents/skills").join(SLUG)).is_err());
    assert!(std::fs::symlink_metadata(fx.home.join(".claude/skills").join(SLUG)).is_err());
}

fn crash_run(synced: bool, purge: bool, hook: fn(&str, &str) -> bool) {
    let fx = turned_off_own(synced);
    {
        let conn = Connection::open(&fx.state.db_path).unwrap();
        if purge {
            conn.execute("DELETE FROM installed_skills", []).unwrap();
        } else {
            conn.execute(
                "UPDATE installed_skills SET deactivated = 1, current_status = 'deactivated'",
                [],
            )
            .unwrap();
        }
    }
    let _guard = HookGuard;
    crate::managed_paths::pusher::set_remove_crash_hook(Some(hook));
    let pusher = ManagedPathsPusher::new(&fx.state);
    let crashed = pusher.remove_skill_for_revoke(SLUG);
    crate::managed_paths::pusher::set_remove_crash_hook(None);
    assert!(crashed.is_err(), "the hook did not fire");

    assert_nothing_client_readable(&fx);
    assert_content_recoverable(&fx);
    // Turning it on leaves nothing live.
    let r = enable_skill_under_runner(&fx.state, &fx.home, ID);
    assert_ne!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_nothing_client_readable(&fx);
    assert_content_recoverable(&fx);
    // The daemon's own pass finishes the removal.
    let done = crate::managed_paths::local::complete_removals_of_turned_off(&fx.state);
    assert!(done <= 1);
    assert_nothing_client_readable(&fx);
    assert_content_recoverable(&fx);
    assert_not_live(&fx);
}

#[test]
fn a_crash_during_the_revoke_of_a_turned_off_skill_never_makes_it_live() {
    for synced in [false, true] {
        for hook in [
            crash_after_backup,
            crash_after_delete,
            crash_after_row_clear,
        ] {
            crash_run(synced, false, hook);
        }
    }
}

#[test]
fn a_crash_during_the_purge_of_a_turned_off_skill_never_makes_it_live() {
    for synced in [false, true] {
        for hook in [
            crash_after_backup,
            crash_after_delete,
            crash_after_row_clear,
        ] {
            crash_run(synced, true, hook);
        }
    }
}

/// `scenery skill uninstall` of a turned-off own skill: an ordinary own-skill
/// uninstall (removed, reported for the backend archive, edits backed up).
#[test]
fn user_uninstall_of_a_turned_off_own_skill_is_an_ordinary_own_uninstall() {
    for synced in [false, true] {
        let fx = turned_off_own(synced);

        let (removed, own) =
            crate::managed_paths::own_uninstall::uninstall_projection_detailed(&fx.state, SLUG)
                .unwrap();

        assert!(removed);
        let own = own.expect("reported as an own skill for the backend archive");
        assert!(own.local_edits, "the unuploaded edit is reported");
        assert_eq!(own.skill_id, REGISTRY_ID);
        assert_eq!(own.installation_id.as_deref(), Some("inst-1"));
        assert_nothing_client_readable(&fx);
        assert_not_live(&fx);
        assert_edit_recoverable(&fx);
    }
}

// ── Interleaving with a turn on / turn off that holds the lock first ──────────

static PAUSE_ACTION: std::sync::Mutex<Option<(AppState, bool)>> = std::sync::Mutex::new(None);

/// Runs at the removal's `before_lock` point: with `true` the user turns the
/// skill ON (and IT has deactivated it by now), with `false` OFF.
fn pause_hook(slug: &str, at: &str) {
    if slug != SLUG || at != "before_lock" {
        return;
    }
    let Some((state, turn_on)) = PAUSE_ACTION.lock().unwrap().take() else {
        return;
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    if turn_on {
        let r = enable_skill_under_runner(&state, &home, ID);
        assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    } else {
        let r = disable_own_skill(&state, &home, ID);
        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    }
    Connection::open(&state.db_path)
        .unwrap()
        .execute(
            "UPDATE installed_skills SET deactivated = 1, current_status = 'deactivated'",
            [],
        )
        .unwrap();
}

struct PauseGuard;
impl Drop for PauseGuard {
    fn drop(&mut self) {
        crate::managed_paths::pusher::set_remove_pause_hook(None);
        *PAUSE_ACTION.lock().unwrap() = None;
    }
}

/// `turn_on`: start turned off and let the user turn it on between the
/// removal's entry and its lock; else start live and let them turn it off.
fn interleaved(synced: bool, turn_on: bool) -> Fx {
    let fx = if turn_on {
        turned_off_own(synced)
    } else {
        live_own(synced)
    };
    if !turn_on {
        // IT deactivated it before the removal began (the user turns it off
        // meanwhile); `disable` does not look at the install.
        Connection::open(&fx.state.db_path)
            .unwrap()
            .execute(
                "UPDATE installed_skills SET deactivated = 1, current_status = 'deactivated'",
                [],
            )
            .unwrap();
    }
    *PAUSE_ACTION.lock().unwrap() = Some((fx.state.clone(), turn_on));
    crate::managed_paths::pusher::set_remove_pause_hook(Some(pause_hook));
    fx
}

#[test]
fn a_turn_on_that_wins_the_lock_never_leaves_a_revoked_skill_live() {
    for synced in [false, true] {
        let fx = interleaved(synced, true);
        let _g = PauseGuard;
        let pusher = ManagedPathsPusher::new(&fx.state);

        pusher.remove_skill_for_revoke(SLUG).unwrap();

        assert!(
            PAUSE_ACTION.lock().unwrap().is_none(),
            "the hook did not run"
        );
        assert_not_live(&fx);
        assert_nothing_client_readable(&fx);
        assert_edit_recoverable(&fx);
        assert_turn_on_does_nothing(&fx);
    }
}

#[test]
fn a_turn_off_that_wins_the_lock_has_its_parked_tree_removed() {
    for synced in [false, true] {
        let fx = interleaved(synced, false);
        let _g = PauseGuard;
        let pusher = ManagedPathsPusher::new(&fx.state);

        pusher.remove_skill_for_revoke(SLUG).unwrap();

        assert!(
            PAUSE_ACTION.lock().unwrap().is_none(),
            "the hook did not run"
        );
        assert_not_live(&fx);
        assert_nothing_client_readable(&fx);
        assert_edit_recoverable(&fx);
        assert_turn_on_does_nothing(&fx);
    }
}

#[test]
fn the_same_two_interleavings_for_a_user_uninstall() {
    for synced in [false, true] {
        for turn_on in [true, false] {
            let fx = interleaved(synced, turn_on);
            let _g = PauseGuard;

            let (removed, own) =
                crate::managed_paths::own_uninstall::uninstall_projection_detailed(&fx.state, SLUG)
                    .unwrap();

            assert!(removed);
            let own = own.expect("reported as an own skill");
            assert!(own.local_edits);
            assert_eq!(own.installation_id.as_deref(), Some("inst-1"));
            assert_not_live(&fx);
            assert_nothing_client_readable(&fx);
            assert_edit_recoverable(&fx);
        }
    }
}

// ── The daemon's own pass ─────────────────────────────────────────────────────

fn deactivate(fx: &Fx) {
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute(
            "UPDATE installed_skills SET deactivated = 1, current_status = 'deactivated'",
            [],
        )
        .unwrap();
}

#[test]
fn the_pass_does_nothing_when_the_install_cannot_be_read() {
    let fx = turned_off_own(false);
    deactivate(&fx);
    Connection::open(&fx.state.db_path)
        .unwrap()
        .execute("DROP TABLE skill_local_names", [])
        .unwrap();
    let before = tree(fx.state.root_dir.as_std_path().join("disabled").as_path());

    let done = crate::managed_paths::local::complete_removals_of_turned_off(&fx.state);

    assert_eq!(done, 0);
    assert_eq!(
        tree(fx.state.root_dir.as_std_path().join("disabled").as_path()),
        before
    );
    assert_eq!(row_state(&fx).as_deref(), Some("disabled"));
    assert_nothing_client_readable(&fx);
}

#[test]
fn the_pass_keeps_the_parked_tree_when_its_backup_fails() {
    let fx = turned_off_own(false);
    deactivate(&fx);
    // A file where the backup folder goes: no backup can be made.
    std::fs::write(fx.state.root_dir.as_std_path().join("restore-backups"), "x").unwrap();
    let before = tree(fx.state.root_dir.as_std_path().join("disabled").as_path());

    let done = crate::managed_paths::local::complete_removals_of_turned_off(&fx.state);

    assert_eq!(done, 0);
    assert_eq!(
        tree(fx.state.root_dir.as_std_path().join("disabled").as_path()),
        before
    );
    assert_eq!(row_state(&fx).as_deref(), Some("disabled"));
    assert_nothing_client_readable(&fx);
    assert_turn_on_does_nothing_but_keep(&fx);
}

fn assert_turn_on_does_nothing_but_keep(fx: &Fx) {
    let r = enable_skill_under_runner(&fx.state, &fx.home, ID);
    assert_ne!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert_nothing_client_readable(fx);
    assert_eq!(row_state(fx).as_deref(), Some("disabled"));
}

// ── A turned-off skill with no saved marker ───────────────────────────────────

/// Drop the saved marker snapshot from the row's record by hand.
fn forget_marker_snapshot(fx: &Fx) {
    let conn = Connection::open(&fx.state.db_path).unwrap();
    let mut row = local_state::get(&conn, ID).unwrap().unwrap();
    let mut v: serde_json::Value =
        serde_json::from_str(row.prev_value.as_deref().unwrap()).unwrap();
    v["own"].as_object_mut().unwrap().remove("marker");
    row.prev_value = Some(v.to_string());
    local_state::upsert(&conn, &row).unwrap();
}

#[test]
fn revoke_and_uninstall_of_a_turned_off_skill_without_a_marker_snapshot() {
    for synced in [false, true] {
        for uninstall in [false, true] {
            let fx = turned_off_own(synced);
            forget_marker_snapshot(&fx);
            deactivate(&fx);
            if uninstall {
                crate::managed_paths::own_uninstall::uninstall_projection_detailed(&fx.state, SLUG)
                    .unwrap();
            } else {
                ManagedPathsPusher::new(&fx.state)
                    .remove_skill_for_revoke(SLUG)
                    .unwrap();
            }
            assert_not_live(&fx);
            assert_nothing_client_readable(&fx);
            // No baseline counts as edited: the whole tree is backed up.
            assert_edit_recoverable(&fx);
            assert_turn_on_does_nothing(&fx);
        }
    }
}
