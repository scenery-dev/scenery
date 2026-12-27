//! Turning an own skill off and on while a full runner manages the Mac.
//! Every test runs in a temporary HOME and data dir.
#![allow(clippy::unwrap_used)]

use super::super::marker::{
    insert_db_marker, marker_provenance, set_marker_provenance, ManagedPathMarker, Provenance,
    ORIGIN_AUTO_MANAGED, ORIGIN_LOCAL_MANAGED,
};
use super::super::pusher::{push_missing_active_skills, FreeModeSkill, ManagedPathsPusher};
use super::ops::{OpHooks, OpStage};
use super::tests::{snapshot, Env};
use super::*;
use scenery_core::local_state::{self, LocalItem};
use scenery_core::pack::TreeFile;
use std::os::unix::fs::{symlink, PermissionsExt};

const SLUG: &str = "notes";
const ID: &str = "skill:shared:notes";

/// Which kind of own skill a test builds.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Taken over by auto-manage: marker `auto_managed`, no `local_items` row.
    Auto,
    /// Handed over from free mode: marker `auto_managed` plus a `synced` row.
    Synced,
}

const OPAQUE_RECORD: &str = "{\"opaque\":\"free mode's own record\"}";

/// An own skill: canonical tree (nested folder, an executable file, the
/// sidecar), its marker row, a Claude Code link and, for `Synced`, the row.
fn own_skill(env: &Env, kind: Kind) -> PathBuf {
    let dir = env.agents(SLUG);
    fs::create_dir_all(dir.join("scripts/deep")).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: notes\ndescription: test\n---\nmine\n",
    )
    .unwrap();
    fs::write(dir.join("extra.txt"), "extra").unwrap();
    let run = dir.join("scripts/deep/run.sh");
    fs::write(&run, "#!/bin/sh\necho hi\n").unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
    let tree_hash = scenery_core::skill_tree::survey(&dir).unwrap().tree_hash;
    let prov = Provenance {
        origin: Some(ORIGIN_AUTO_MANAGED.into()),
        skill_id: Some("sk-notes".into()),
        skill_uuid: Some("uuid-1".into()),
        tree_hash: Some(tree_hash),
        hash_version: Some(2),
    };
    crate::managed_paths::marker::write_file_marker_with(
        &dir,
        Some("inst-1"),
        "abc",
        "2026-12-11T00:00:00Z",
        &prov,
    )
    .unwrap();
    let key = dir.to_string_lossy().to_string();
    let conn = env.conn();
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
    // The registry still stands behind it.
    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('sk-notes','1.0.0','/nowhere','stable','active')",
        [],
    )
    .unwrap();
    fs::create_dir_all(env.home.join(".claude/skills")).unwrap();
    symlink(&dir, env.claude(SLUG)).unwrap();
    if kind == Kind::Synced {
        local_state::upsert(
            &conn,
            &LocalItem {
                id: ID.into(),
                kind: "skill".into(),
                slug: SLUG.into(),
                state: "synced".into(),
                canonical_path: Some(key),
                original_paths: vec![env.claude(SLUG).to_string_lossy().to_string()],
                prev_value: Some(OPAQUE_RECORD.into()),
                changed_at: "2026-12-11T00:00:00Z".into(),
            },
        )
        .unwrap();
    }
    dir
}

fn row(env: &Env) -> Option<LocalItem> {
    local_state::get(&env.conn(), ID).unwrap()
}

fn prev(env: &Env) -> serde_json::Value {
    serde_json::from_str(row(env).unwrap().prev_value.as_deref().unwrap()).unwrap()
}

fn has_marker(env: &Env) -> bool {
    env.conn()
        .query_row(
            "SELECT 1 FROM managed_path_markers WHERE path = ?1",
            [env.agents(SLUG).to_string_lossy().to_string()],
            |_| Ok(()),
        )
        .is_ok()
}

fn each_kind(f: impl Fn(Kind)) {
    f(Kind::Auto);
    f(Kind::Synced);
}

#[test]
fn own_skill_can_be_turned_off_under_a_runner() {
    each_kind(|kind| {
        let env = Env::new();
        let canonical = own_skill(&env, kind);
        let before = snapshot(&canonical);

        let r = disable_own_skill(&env.state, &env.home, ID);

        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
        assert!(
            !r.message.contains(env.home.to_str().unwrap()),
            "{}",
            r.message
        );
        // No client folder holds it.
        assert!(fs::symlink_metadata(&canonical).is_err());
        assert!(fs::symlink_metadata(env.claude(SLUG)).is_err());
        // The canonical copy is whole, byte for byte, exec bit and sidecar included.
        assert_eq!(snapshot(&env.root().join("disabled").join(SLUG)), before);
        // The record: state, the user's mark, and nothing earlier lost.
        let row = row(&env).unwrap();
        assert_eq!(row.state, "disabled");
        assert_eq!(prev(&env)["by"], "user");
        if kind == Kind::Synced {
            assert_eq!(prev(&env)["manage_record"], OPAQUE_RECORD);
        }
        assert!(!has_marker(&env));
    });
}

#[test]
fn skill_from_the_catalog_cannot_be_turned_off_here() {
    // A catalog skill: a marker with no auto-managed origin and no row.
    let env = Env::new();
    let canonical = own_skill(&env, Kind::Auto);
    set_marker_provenance(
        &env.conn(),
        &canonical.to_string_lossy(),
        &Provenance {
            origin: None,
            skill_id: Some("catalog/x".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let before = snapshot(&env.home);

    let r = disable_own_skill(&env.state, &env.home, ID);

    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(snapshot(&env.home), before);
    assert!(row(&env).is_none());
    assert!(has_marker(&env));
}

#[test]
fn a_free_mode_skill_cannot_be_turned_off_here_either() {
    let env = Env::new();
    let canonical = own_skill(&env, Kind::Synced);
    set_marker_provenance(
        &env.conn(),
        &canonical.to_string_lossy(),
        &Provenance {
            origin: Some(ORIGIN_LOCAL_MANAGED.into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut item = row(&env).unwrap();
    item.state = "managed".into();
    local_state::upsert(&env.conn(), &item).unwrap();
    let before = snapshot(&env.home);

    let r = disable_own_skill(&env.state, &env.home, ID);

    assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
    assert_eq!(snapshot(&env.home), before);
    assert_eq!(row(&env).unwrap().state, "managed");
}

#[test]
fn sync_tick_does_not_link_it_back() {
    each_kind(|kind| {
        let env = Env::new();
        let canonical = own_skill(&env, kind);
        // The registry still says the skill is active.
        let root = env.root().join("skills/notes");
        fs::create_dir_all(root.join("active")).unwrap();
        fs::write(
            root.join("active/SKILL.md"),
            "---\nname: notes\n---\nregistry\n",
        )
        .unwrap();
        env.conn()
            .execute(
                "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
                 VALUES ('notes','1.0.0',?1,'stable','active')",
                [root.to_string_lossy()],
            )
            .unwrap();
        assert_eq!(
            disable_own_skill(&env.state, &env.home, ID).result,
            LocalOutcome::Disabled
        );
        let after_off = snapshot(&env.home);

        // The reconciler's own push, and the heal pass that re-pushes a
        // missing active skill.
        let pusher = ManagedPathsPusher::new(&env.state);
        let files: Vec<TreeFile> = Vec::new();
        let err = pusher
            .push_skill_files(
                SLUG,
                Some("inst-1"),
                b"---\nname: notes\n---\nregistry\n",
                &files,
                false,
            )
            .unwrap_err();
        assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");
        let healed = push_missing_active_skills(&env.state, &pusher).unwrap();

        assert_eq!(healed, 0);
        assert!(fs::symlink_metadata(&canonical).is_err());
        assert!(fs::symlink_metadata(env.claude(SLUG)).is_err());
        assert_eq!(snapshot(&env.home), after_off);
    });
}

#[test]
fn turn_on_restores_every_link() {
    each_kind(|kind| {
        let env = Env::new();
        let canonical = own_skill(&env, kind);
        // Antigravity is installed: it gets a link too.
        let anti = env.home.join(".gemini/config/skills");
        fs::create_dir_all(&anti).unwrap();
        symlink(&canonical, anti.join(SLUG)).unwrap();
        let before = snapshot(&canonical);
        let prov_before = marker_provenance(&env.conn(), &canonical.to_string_lossy());
        assert_eq!(
            disable_own_skill(&env.state, &env.home, ID).result,
            LocalOutcome::Disabled
        );
        assert!(fs::symlink_metadata(anti.join(SLUG)).is_err());

        let r = enable_skill_under_runner(&env.state, &env.home, ID);

        assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
        assert_eq!(snapshot(&canonical), before);
        assert_eq!(fs::read_link(env.claude(SLUG)).unwrap(), canonical);
        assert_eq!(fs::read_link(anti.join(SLUG)).unwrap(), canonical);
        assert!(!env.root().join("disabled").join(SLUG).exists());
        // The marker is the one it was, and the row is what it was.
        assert_eq!(
            marker_provenance(&env.conn(), &canonical.to_string_lossy()),
            prov_before
        );
        match kind {
            Kind::Auto => assert!(row(&env).is_none()),
            Kind::Synced => {
                let row = row(&env).unwrap();
                assert_eq!(row.state, "synced");
                assert_eq!(row.prev_value.as_deref(), Some(OPAQUE_RECORD));
            }
        }
        let n: String = env
            .conn()
            .query_row(
                "SELECT installation_id FROM managed_path_markers WHERE path = ?1",
                [canonical.to_string_lossy()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, "inst-1");
    });
}

fn crash_at(stage: OpStage) -> OpHooks {
    thread_local! { static AT: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) }; }
    // `crash` is a plain fn pointer: pick one per stage.
    let crash: fn(OpStage) -> bool = match stage {
        OpStage::AfterIntent => |s| s == OpStage::AfterIntent,
        OpStage::AfterUnlink => |s| s == OpStage::AfterUnlink,
        OpStage::AfterMove => |s| s == OpStage::AfterMove,
        _ => |s| s == OpStage::AfterMarker,
    };
    OpHooks {
        crash,
        ..OpHooks::real()
    }
}

#[test]
fn an_interrupted_turn_off_finishes_or_undoes_by_what_is_on_disk() {
    for (stage, expect_off) in [
        (OpStage::AfterIntent, false),
        (OpStage::AfterUnlink, false),
        (OpStage::AfterMove, true),
        (OpStage::AfterMarker, true),
    ] {
        each_kind(|kind| {
            let env = Env::new();
            let canonical = own_skill(&env, kind);
            let before = snapshot(&canonical);
            let r = ops::run_command_own(
                &env.state,
                &env.home,
                ID,
                &crash_at(stage),
                own_toggle::disable,
            );
            assert_eq!(r.result, LocalOutcome::Failed, "{}", r.message);

            // The next command recovers first.
            let again = enable_skill_under_runner(&env.state, &env.home, ID);

            if expect_off {
                assert_eq!(again.result, LocalOutcome::Enabled, "{}", again.message);
            } else {
                assert_eq!(again.result, LocalOutcome::NotFound, "{}", again.message);
            }
            // Either way the skill is whole, linked and recorded as it was.
            assert_eq!(snapshot(&canonical), before);
            assert_eq!(fs::read_link(env.claude(SLUG)).unwrap(), canonical);
            assert!(has_marker(&env));
            match kind {
                Kind::Auto => assert!(row(&env).is_none()),
                Kind::Synced => assert_eq!(row(&env).unwrap().state, "synced"),
            }
        });
    }
}

#[test]
fn restore_of_a_turned_off_handed_over_skill_forgets_the_paid_copy() {
    let env = Env::new();
    let canonical = own_skill(&env, Kind::Synced);
    // The paid side's copy that a hand-over leaves in the data dir.
    env.conn()
        .execute(
            "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
             VALUES ('notes','1.0.0','/nowhere','stable','active')",
            [],
        )
        .unwrap();
    let mut expected = snapshot(&canonical);
    expected.remove(".scenery-managed.json");
    assert_eq!(
        disable_own_skill(&env.state, &env.home, ID).result,
        LocalOutcome::Disabled
    );

    let report = restore_all(&env.state, &env.home);

    assert!(
        report
            .results
            .iter()
            .all(|r| r.result != LocalOutcome::Failed),
        "{:?}",
        report.results
    );
    // Back at its original path, without Scenery's sidecar.
    assert_eq!(snapshot(&env.claude(SLUG)), expected);
    assert!(row(&env).is_none());
    assert!(!env.root().join("disabled").join(SLUG).exists());
    let paid: i64 = env
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'notes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(paid, 0, "the paid copy must be forgotten");
}

#[test]
fn turn_on_refuses_a_deactivated_skill() {
    each_kind(|kind| {
        let env = Env::new();
        own_skill(&env, kind);
        assert_eq!(
            disable_own_skill(&env.state, &env.home, ID).result,
            LocalOutcome::Disabled
        );
        // IT deactivated it while it was off; the row is left by hand.
        env.conn()
            .execute(
                "UPDATE installed_skills SET deactivated = 1, current_status = 'deactivated'",
                [],
            )
            .unwrap();
        let before = (snapshot(&env.home), snapshot(&env.root().join("disabled")));

        let r = enable_skill_under_runner(&env.state, &env.home, ID);

        assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
        assert!(
            r.message.contains("removed by your IT team"),
            "{}",
            r.message
        );
        assert_eq!(
            (snapshot(&env.home), snapshot(&env.root().join("disabled"))),
            before
        );
        assert_eq!(row(&env).unwrap().state, "disabled");
        // A purged install (no row at all) is refused the same way.
        env.conn()
            .execute("DELETE FROM installed_skills", [])
            .unwrap();
        assert_eq!(
            enable_skill_under_runner(&env.state, &env.home, ID).result,
            LocalOutcome::Refused
        );
    });
}

#[test]
fn a_free_mode_skill_is_still_refused_by_the_gate() {
    // A genuine free-mode `disabled` row (no own-skill record) and a
    // `managed` one: IT removal of the same name is refused, nothing moves.
    for state in ["disabled", "managed"] {
        let env = Env::new();
        let dir = env.agents(SLUG);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "---\nname: notes\n---\nfree\n").unwrap();
        let (live, off) = (state == "managed", env.root().join("disabled").join(SLUG));
        if !live {
            fs::create_dir_all(&off).unwrap();
            scenery_core::fs_retry::rename(&dir.join("SKILL.md"), &off.join("SKILL.md")).unwrap();
            fs::remove_dir(&dir).unwrap();
        }
        local_state::upsert(
            &env.conn(),
            &LocalItem {
                id: ID.into(),
                kind: "skill".into(),
                slug: SLUG.into(),
                state: state.into(),
                canonical_path: Some(dir.to_string_lossy().to_string()),
                original_paths: vec![env.claude(SLUG).to_string_lossy().to_string()],
                prev_value: None,
                changed_at: "t".into(),
            },
        )
        .unwrap();
        fs::create_dir_all(env.home.join(".claude/skills")).unwrap();
        let before = snapshot(&env.home);
        let off_before = snapshot(&env.root().join("disabled"));

        let err = ManagedPathsPusher::new(&env.state)
            .remove_skill_for_revoke(SLUG)
            .unwrap_err();

        assert!(
            err.downcast_ref::<FreeModeSkill>().is_some(),
            "{state}: {err:#}"
        );
        assert_eq!(snapshot(&env.home), before);
        assert_eq!(snapshot(&env.root().join("disabled")), off_before);
        assert_eq!(row(&env).unwrap().state, state);
    }
}
