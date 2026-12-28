//! A catalog skill never takes a user's folder whose name differs from its
//! slug only in capital letters. Runs everywhere: the home is a temp folder
//! (HomeOverride). Whether the temp volume ignores case is read at run time
//! (macOS by default and Windows: the refusal arm; a case-sensitive volume,
//! such as Linux: both entries live side by side and nothing is refused).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::marker::{
    insert_db_marker, set_marker_provenance, write_file_marker_with, ManagedPathMarker, Provenance,
};
use crate::managed_paths::ENV_MUTEX;

struct Fixture {
    _tmp: tempfile::TempDir,
    state: AppState,
    agents: PathBuf,
    claude: PathBuf,
    _home: scenery_core::home::HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn fixture() -> Fixture {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let home_override = scenery_core::home::HomeOverride::set(&home);
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    let agents = home.join(".agents").join("skills");
    let claude = home.join(".claude").join("skills");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::create_dir_all(&claude).unwrap();
    Fixture {
        _tmp: tmp,
        state,
        agents,
        claude,
        _home: home_override,
        _lock: lock,
    }
}

/// The user's own folder `<root>/MySkill`, holding `SKILL.md` "mine".
/// Returns whether `<root>/myskill` opens it (the volume ignores case).
fn user_folder(root: &Path) -> bool {
    let dir = root.join("MySkill");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), b"mine").unwrap();
    root.join("myskill").exists()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn marker_rows(state: &AppState) -> i64 {
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap()
}

fn collision(err: &anyhow::Error) -> NameCaseCollision {
    err.downcast_ref::<NameCaseCollision>()
        .unwrap_or_else(|| panic!("not a NameCaseCollision: {err:#}"))
        .clone()
}

/// Scenery's own row and sidecar at `path` (written as `slug`), for `inst`.
fn scenery_row(state: &AppState, path: &Path, slug: &str, inst: &str, origin: Option<&str>) {
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: path.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: slug.into(),
            installation_id: Some(inst.into()),
            source_sha256: "x".into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    let prov = Provenance {
        origin: origin.map(str::to_string),
        tree_hash: Some(scenery_core::skill_tree::survey(path).unwrap().tree_hash),
        hash_version: Some(crate::managed_paths::marker::HASH_VERSION_TREE),
        ..Default::default()
    };
    set_marker_provenance(&conn, &path.to_string_lossy(), &prov).unwrap();
    write_file_marker_with(path, Some(inst), "x", "2026-01-01T00:00:00Z", &prov).unwrap();
}

#[test]
fn catalog_install_refuses_a_user_folder_differing_only_by_case() {
    let f = fixture();
    let insensitive = user_folder(&f.agents);
    let pusher = ManagedPathsPusher::new(&f.state);
    let result = pusher.push_skill("myskill", Some("inst-1"), b"catalog", &[]);
    if insensitive {
        let c = collision(&result.unwrap_err());
        assert_eq!(c.existing, "MySkill");
        assert_eq!(c.slug, "myskill");
        assert_eq!(
            std::fs::read(f.agents.join("MySkill").join("SKILL.md")).unwrap(),
            b"mine"
        );
        assert_eq!(names(&f.agents), ["MySkill"], "nothing added or renamed");
        assert_eq!(names(&f.agents.join("MySkill")), ["SKILL.md"], "no sidecar");
        assert!(names(&f.claude).is_empty(), "no link");
        assert_eq!(marker_rows(&f.state), 0, "no marker row");
        assert!(
            !f.state.root_dir.join("restore-backups").exists(),
            "no backup"
        );
    } else {
        result.unwrap();
        assert_eq!(names(&f.agents), ["MySkill", "myskill"]);
        assert_eq!(
            std::fs::read(f.agents.join("MySkill").join("SKILL.md")).unwrap(),
            b"mine"
        );
    }
}

#[test]
fn the_text_names_the_folder_and_the_masked_root() {
    let f = fixture();
    let c = NameCaseCollision {
        slug: "myskill".into(),
        existing: "MySkill".into(),
        root: f.agents.clone(),
    };
    let text = c.to_string();
    assert!(
        text.starts_with("A folder named MySkill is already in ~"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "and differs from myskill only in capital letters. Scenery left it alone; rename it to install myskill."
        ),
        "{text}"
    );
    let home = f.agents.parent().unwrap().parent().unwrap();
    assert!(!text.contains(&*home.to_string_lossy()), "{text}");
}

/// What a Windows device sends for this text: the guard masks the root and
/// leaves the sentence whole (it is not cut). A folder named after the
/// account (owner answer 8's ruled behaviour) has that word masked as `~`.
#[test]
fn the_text_passes_the_upload_guard_on_a_windows_shaped_context() {
    use scenery_core::mask_context::MaskContext;
    let ctx = MaskContext {
        homes: vec![r"C:\Users\alice".into()],
        user_names: vec!["alice".into()],
        host_names: vec!["DESKTOP-42".into()],
    };
    let root = scenery_core::path_mask::mask_paths_with(r"C:\Users\alice\.agents\skills", &ctx);
    assert_eq!(root, "~/.agents/skills");
    let text = NameCaseCollision::sentence("myskill", "MySkill", &root);
    let sent = scenery_core::path_mask::mask_free_text_with(&text, &ctx);
    assert_eq!(sent, text, "nothing in it is masked");
    assert!(!scenery_core::upload_guard::leaks(&sent, &ctx, true));

    let named = NameCaseCollision::sentence("alice", "Alice", &root);
    let sent = scenery_core::path_mask::mask_free_text_with(&named, &ctx);
    assert!(!scenery_core::upload_guard::leaks(&sent, &ctx, true));
    assert!(
        sent.starts_with("A folder named ~ is already in ~/.agents/skills"),
        "{sent}"
    );
}

#[test]
fn a_user_folder_at_the_claude_link_path_refuses_the_install_too() {
    let f = fixture();
    let insensitive = user_folder(&f.claude);
    let pusher = ManagedPathsPusher::new(&f.state);
    let result = pusher.push_skill("myskill", Some("inst-1"), b"catalog", &[]);
    if insensitive {
        let c = collision(&result.unwrap_err());
        assert_eq!(c.existing, "MySkill");
        assert_eq!(c.root, f.claude);
        assert!(names(&f.agents).is_empty(), "no canonical folder");
        assert_eq!(marker_rows(&f.state), 0);
        assert_eq!(
            std::fs::read(f.claude.join("MySkill").join("SKILL.md")).unwrap(),
            b"mine"
        );
    } else {
        result.unwrap();
        assert_eq!(names(&f.claude), ["MySkill", "myskill"]);
    }
}

#[test]
fn scenerys_own_folder_in_another_case_is_not_a_collision() {
    let f = fixture();
    let dir = f.agents.join("MySkill");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), b"v1").unwrap();
    // Scenery wrote `myskill`; the folder reads `MySkill` on disk.
    let written_as = f.agents.join("myskill");
    let insensitive = written_as.exists();
    if !insensitive {
        // A case-sensitive volume cannot hold one folder under both names.
        return;
    }
    scenery_row(&f.state, &written_as, "myskill", "inst-1", None);
    let pusher = ManagedPathsPusher::new(&f.state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"v2", &[])
        .unwrap();
    assert_eq!(std::fs::read(dir.join("SKILL.md")).unwrap(), b"v2");
}

/// The user's own skill that Scenery took over (its row is at `MySkill`,
/// written for that name) is not this catalog install's folder.
#[test]
fn the_users_own_managed_skill_in_another_case_is_not_this_install() {
    let f = fixture();
    let insensitive = user_folder(&f.agents);
    let own = f.agents.join("MySkill");
    scenery_row(&f.state, &own, "MySkill", "own-1", Some("auto_managed"));
    let pusher = ManagedPathsPusher::new(&f.state);
    let result = pusher.push_skill("myskill", Some("inst-1"), b"catalog", &[]);
    if insensitive {
        assert_eq!(collision(&result.unwrap_err()).existing, "MySkill");
        assert_eq!(std::fs::read(own.join("SKILL.md")).unwrap(), b"mine");
        assert_eq!(marker_rows(&f.state), 1);
    } else {
        result.unwrap();
    }
}

/// The self-heal goes through the same check: a user folder made in
/// another case after the catalog folder was deleted is never taken.
#[test]
fn the_self_heal_never_takes_a_user_folder_in_another_case() {
    let f = fixture();
    let insensitive = user_folder(&f.agents);
    let active = f
        .state
        .root_dir
        .join("skills")
        .join("myskill")
        .join("active");
    std::fs::create_dir_all(&active).unwrap();
    std::fs::write(active.join("SKILL.md"), b"catalog").unwrap();
    rusqlite::Connection::open(&f.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
             VALUES ('myskill','1.0.0',?1,'stable','active')",
            [f.state.root_dir.join("skills").join("myskill").to_string()],
        )
        .unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    let healed = push_missing_active_skills(&f.state, &pusher).unwrap_or(0);
    assert_eq!(
        std::fs::read(f.agents.join("MySkill").join("SKILL.md")).unwrap(),
        b"mine"
    );
    if insensitive {
        assert_eq!(healed, 0);
        assert_eq!(names(&f.agents), ["MySkill"]);
        assert_eq!(marker_rows(&f.state), 0);
    }
}

/// A removal of catalog `myskill` (never installed here) leaves the user's
/// `MySkill` and its link alone, also when Scenery manages it as the
/// user's own skill under that name.
#[test]
fn a_removal_of_the_catalog_name_never_removes_the_users_folder() {
    let f = fixture();
    user_folder(&f.agents);
    let own = f.agents.join("MySkill");
    scenery_row(&f.state, &own, "MySkill", "own-1", Some("auto_managed"));
    scenery_core::links::create_dir_link(&own, &f.claude.join("MySkill")).unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    let _ = pusher.remove_skill_for_revoke("myskill");
    let _ = pusher.remove_skill("myskill");
    assert_eq!(std::fs::read(own.join("SKILL.md")).unwrap(), b"mine");
    assert!(scenery_core::links::points_at(
        &f.claude.join("MySkill"),
        &own
    ));
    assert_eq!(marker_rows(&f.state), 1, "the own skill's row stays");
    assert_eq!(names(&f.agents), ["MySkill"]);
}

/// The same with no row at all: a plain user folder.
#[test]
fn a_removal_of_the_catalog_name_leaves_a_plain_user_folder() {
    let f = fixture();
    user_folder(&f.agents);
    user_folder(&f.claude);
    let pusher = ManagedPathsPusher::new(&f.state);
    let _ = pusher.remove_skill_for_revoke("myskill");
    let _ = pusher.remove_skill("myskill");
    for root in [&f.agents, &f.claude] {
        assert_eq!(
            std::fs::read(root.join("MySkill").join("SKILL.md")).unwrap(),
            b"mine"
        );
        assert_eq!(names(root), ["MySkill"]);
    }
}

/// Decision 23.2: ownership goes by the skill, not its spelling. IT
/// republishes `myskill` as `MySkill` (same installation): the install
/// writes into Scenery's own folder (its name on disk is kept, the record
/// follows the new spelling), and a removal under the new spelling removes
/// it.
#[test]
fn the_same_skill_under_a_new_spelling_installs_and_is_removed() {
    let f = fixture();
    let pusher = ManagedPathsPusher::new(&f.state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"v1", &[])
        .unwrap();
    let insensitive = f.agents.join("MySkill").exists();
    pusher
        .push_skill("MySkill", Some("inst-1"), b"v2", &[])
        .unwrap();
    if insensitive {
        assert_eq!(
            names(&f.agents),
            ["myskill"],
            "the folder is kept, not renamed"
        );
        assert_eq!(
            std::fs::read(f.agents.join("myskill").join("SKILL.md")).unwrap(),
            b"v2"
        );
        assert_eq!(marker_rows(&f.state), 1, "one row, not two");
        let row_path: String = rusqlite::Connection::open(&f.state.db_path)
            .unwrap()
            .query_row("SELECT path FROM managed_path_markers", [], |r| r.get(0))
            .unwrap();
        assert!(row_path.ends_with("MySkill"), "{row_path}");
    }
    let out = pusher.remove_skill_for_revoke("MySkill").unwrap();
    assert!(out.removed && out.left_in_place.is_none(), "{out:?}");
    let left: Vec<String> = names(&f.agents)
        .into_iter()
        .filter(|n| insensitive || n == "MySkill")
        .collect();
    assert!(left.is_empty(), "removed: {left:?}");
    assert!(
        names(&f.claude)
            .iter()
            .all(|n| !insensitive && n == "myskill"),
        "links gone: {:?}",
        names(&f.claude)
    );
    if insensitive {
        assert_eq!(marker_rows(&f.state), 0);
    }
}

/// Another skill's folder Scenery installed (another installation, another
/// registry id) in other capitals is still never this install's, and never
/// removed by it.
#[test]
fn another_scenery_skill_in_another_case_is_refused_and_kept() {
    let f = fixture();
    let insensitive = user_folder(&f.agents);
    let other = f.agents.join("MySkill");
    scenery_row(&f.state, &other, "MySkill", "inst-other", None);
    scenery_core::links::create_dir_link(&other, &f.claude.join("MySkill")).unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    let result = pusher.push_skill("myskill", Some("inst-1"), b"catalog", &[]);
    if insensitive {
        assert_eq!(collision(&result.unwrap_err()).existing, "MySkill");
        let out = pusher.remove_skill_for_revoke("myskill").unwrap();
        assert!(!out.removed, "{out:?}");
        assert_eq!(std::fs::read(other.join("SKILL.md")).unwrap(), b"mine");
        assert!(scenery_core::links::points_at(
            &f.claude.join("MySkill"),
            &other
        ));
        assert_eq!(marker_rows(&f.state), 1);
    } else {
        result.unwrap();
    }
}

/// Minor: a FILE where a client skills folder should be is an ordinary
/// install error, never a capital-letters clash.
#[test]
fn a_file_for_a_client_skills_folder_is_no_case_clash() {
    let f = fixture();
    std::fs::remove_dir(&f.claude).unwrap();
    std::fs::write(&f.claude, b"not a folder").unwrap();
    let pusher = ManagedPathsPusher::new(&f.state);
    if let Err(e) = pusher.push_skill("myskill", Some("inst-1"), b"catalog", &[]) {
        assert!(e.downcast_ref::<NameCaseCollision>().is_none(), "{e:#}");
        assert!(!format!("{e:#}").contains("capital"), "{e:#}");
    }
}

/// A stale row already sits at the new spelling: the move keeps that row and
/// drops the one under the old spelling, so one row is left, never two.
#[test]
fn a_rename_onto_an_existing_row_leaves_one_row() {
    let f = fixture();
    let pusher = ManagedPathsPusher::new(&f.state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"v1", &[])
        .unwrap();
    if !f.agents.join("MySkill").exists() {
        // A case-sensitive volume: the two spellings are two folders.
        return;
    }
    let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: f.agents.join("MySkill").to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "MySkill".into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "x".into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    // Unix keys rows by their text, so there are two rows now. Windows keys
    // them by place (`path_row_key`): the insert finds the one row and is
    // ignored, so only the plain move is shown there.
    assert_eq!(marker_rows(&f.state), if cfg!(windows) { 1 } else { 2 });
    pusher
        .push_skill("MySkill", Some("inst-1"), b"v2", &[])
        .unwrap();
    let paths: Vec<String> = {
        let mut st = conn
            .prepare("SELECT path FROM managed_path_markers")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(|p| p.unwrap())
            .collect()
    };
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(paths[0].ends_with("MySkill"), "{paths:?}");
    let out = pusher.remove_skill_for_revoke("MySkill").unwrap();
    assert!(out.removed && out.left_in_place.is_none(), "{out:?}");
    assert!(names(&f.agents).is_empty());
}

fn audit_count(state: &AppState, event: &str) -> i64 {
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = ?1",
            [event],
            |r| r.get(0),
        )
        .unwrap()
}

/// An IT removal left `myskill` held (its marker kept, IT told). The
/// online-only file is gone again and the same skill is installed under the
/// new spelling `MySkill`. On a volume that ignores case both spellings open
/// that one folder, so the install is refused while the old removal is owed
/// (the held-folder refusal), and nothing is moved or reported completed.
#[test]
fn a_hold_under_the_old_spelling_refuses_the_install() {
    let f = fixture();
    let pusher = ManagedPathsPusher::new(&f.state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"v1", &[])
        .unwrap();
    let old = f.agents.join("myskill");
    if !f.agents.join("MySkill").exists() {
        // A case-sensitive volume: the two spellings are two folders.
        return;
    }
    let db = f.state.db_path.as_std_path();
    let hold = super::super::reparse_hold::Hold::held("an online-only file")
        .at(&old, "myskill")
        .with_marker(&old.to_string_lossy());
    super::super::reparse_hold::note(db, &old, &hold);
    super::super::reparse_hold::tell_it(db, &old, "myskill", "myskill");
    let err = pusher
        .push_skill("MySkill", Some("inst-1"), b"v2", &[])
        .unwrap_err();
    assert!(err.downcast_ref::<HeldFolderAtPath>().is_some(), "{err:#}");
    assert_eq!(names(&f.agents), ["myskill"], "not moved");
    assert_eq!(std::fs::read(old.join("SKILL.md")).unwrap(), b"v1");
    assert_eq!(audit_count(&f.state, "skill_removal_completed"), 0);
}

/// `revisit_all` meets that hold while the skill is active under the other
/// spelling of the same folder: it leaves the folder alone, and the removal
/// counts as finished by the install, as for the same spelling (the hold is
/// cleared, so the skill's later pushes are not refused).
#[test]
fn revisit_never_moves_a_folder_active_under_another_spelling() {
    let f = fixture();
    let pusher = ManagedPathsPusher::new(&f.state);
    pusher
        .push_skill("MySkill", Some("inst-1"), b"v1", &[])
        .unwrap();
    let old = f.agents.join("myskill");
    if !old.exists() {
        // A case-sensitive volume: nothing to show here.
        return;
    }
    let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('MySkill','1.0.0',?1,'stable','active')",
        [f.state.root_dir.join("skills").join("MySkill").to_string()],
    )
    .unwrap();
    let db = f.state.db_path.as_std_path();
    let hold = super::super::reparse_hold::Hold::held("an online-only file")
        .at(&old, "myskill")
        .with_marker(&old.to_string_lossy());
    super::super::reparse_hold::note(db, &old, &hold);
    super::super::reparse_hold::tell_it(db, &old, "myskill", "myskill");
    super::super::reparse_hold::revisit_all(&f.state);
    assert_eq!(names(&f.agents), ["MySkill"], "not moved");
    assert_eq!(
        std::fs::read(f.agents.join("MySkill").join("SKILL.md")).unwrap(),
        b"v1"
    );
    assert_eq!(marker_rows(&f.state), 1, "the active row stays");
    assert!(super::super::reparse_hold::recorded(db, &old).is_none());
    pusher
        .push_skill("MySkill", Some("inst-1"), b"v2", &[])
        .unwrap();
    assert_eq!(
        std::fs::read(f.agents.join("MySkill").join("SKILL.md")).unwrap(),
        b"v2"
    );
}
