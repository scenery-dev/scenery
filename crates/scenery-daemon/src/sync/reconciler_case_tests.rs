//! A catalog install whose name differs only in capital letters from a
//! folder of the user's is refused before anything is made active, and
//! reported to the backend with the folder's name. Runs everywhere: the home
//! is a temp folder (HomeOverride); whether the temp volume ignores case is
//! read at run time.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::pusher::NameCaseCollision;
use crate::managed_paths::ENV_MUTEX;

// The home is process-wide (HomeOverride), so the lock that serialises it
// is held for the whole test, as the held-folder fixture does; one thread.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn case_collision_is_reported_failed_with_the_folder_name() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state = Arc::new(
        AppState::bootstrap_in(
            camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
        )
        .unwrap(),
    );
    let agents = home.join(".agents").join("skills");
    let mine = agents.join("MySkill");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("SKILL.md"), b"mine").unwrap();
    // The version is already in Scenery's own store: no download is needed
    // for the install to reach its pre-layout checks.
    let version_dir = state
        .root_dir
        .join("skills")
        .join("myskill")
        .join("versions")
        .join("1.0.0");
    std::fs::create_dir_all(&version_dir).unwrap();
    std::fs::write(version_dir.join("SKILL.md"), b"catalog").unwrap();
    let pusher = ManagedPathsPusher::new(&state);

    if !agents.join("myskill").exists() {
        // A case-sensitive volume: `myskill` and `MySkill` are two entries,
        // so nothing is refused.
        pusher.refuse_case_collisions("myskill", None).unwrap();
        return;
    }

    let expected = NameCaseCollision {
        slug: "myskill".into(),
        existing: "MySkill".into(),
        root: agents.clone(),
    }
    .to_string();
    assert!(
        expected.contains("MySkill") && expected.contains("~"),
        "{expected}"
    );
    let id = Uuid::new_v4();
    let mut server = mockito::Server::new_async().await;
    let path = format!("/api/installations/{id}");
    let refused = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::Json(serde_json::json!({
            "state": "error",
            "error_message": expected,
        })))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    let installed = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "state": "installed" }),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(0)
        .create_async()
        .await;
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
    let changed = handle_install(
        id,
        "myskill",
        "1.0.0",
        None,
        &state,
        &server.url(),
        &stats,
        Some(&pusher),
    )
    .await;
    assert!(!changed);
    refused.assert_async().await;
    installed.assert_async().await;

    // Nothing made active, nothing written.
    let active: i64 = rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'myskill'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, 0);
    assert!(std::fs::symlink_metadata(
        state.root_dir.join("skills").join("myskill").join("active")
    )
    .is_err());
    assert_eq!(std::fs::read(mine.join("SKILL.md")).unwrap(), b"mine");
    let names: Vec<_> = std::fs::read_dir(&agents)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["MySkill"]);
}

/// The body is chosen by the error's type on every attempt: the collision's
/// own text, also on Windows (where other install errors are replaced by a
/// fixed sentence).
#[test]
fn a_case_collision_body_is_its_own_text() {
    let e = anyhow::Error::new(NameCaseCollision {
        slug: "myskill".into(),
        existing: "MySkill".into(),
        root: std::path::PathBuf::from("skills"),
    });
    let body = install_error_body(&e);
    assert_eq!(body["state"], "error");
    assert_eq!(body["error_message"], e.to_string());
    assert_ne!(body["error_message"], WINDOWS_INSTALL_ERROR_TEXT);
}

/// Decision 23.1: a client skills folder that cannot be listed never means
/// "the user's folder". The removal unlinks what the exact-path proofs show
/// is Scenery's (a link to the canonical folder), leaves what they cannot
/// prove, tells IT once (`unreadable_client_folder`), and the state row is
/// deactivated regardless.
#[cfg(unix)]
#[test]
fn a_removal_with_an_unlistable_client_folder_removes_what_it_proves() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    let claude = home.join(".claude").join("skills");
    let anti = home.join(".gemini").join("config").join("skills");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::create_dir_all(&anti).unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"catalog", &[])
        .unwrap();
    assert!(claude.join("myskill").is_symlink());
    // Antigravity's entry is a folder Scenery cannot prove is its own.
    let _ = std::fs::remove_file(anti.join("myskill"));
    let _ = std::fs::remove_dir_all(anti.join("myskill"));
    std::fs::create_dir_all(anti.join("myskill")).unwrap();
    std::fs::write(anti.join("myskill").join("SKILL.md"), b"unknown").unwrap();
    rusqlite::Connection::open(&state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
             VALUES ('myskill','1.0.0',?1,'stable','active')",
            [state.root_dir.join("skills").join("myskill").to_string()],
        )
        .unwrap();
    // Both client folders: entries reachable, the folder itself not listable.
    for d in [&claude, &anti] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o300)).unwrap();
    }
    if std::fs::read_dir(&claude).is_ok() {
        // Run as root: permissions do not apply, nothing to show here.
        for d in [&claude, &anti] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        return;
    }
    deactivate_skill_blocking(&state, "myskill").unwrap();
    let outs: Vec<_> = (0..2)
        .map(|_| teardown_after_deactivate(&state, &pusher, "myskill", false))
        .collect();
    for d in [&claude, &anti] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let first = outs[0].as_ref().unwrap().as_ref().unwrap();
    assert_eq!(
        first.unreadable.as_deref(),
        Some(anti.join("myskill").as_path())
    );
    assert!(
        claude.join("myskill").symlink_metadata().is_err(),
        "the proven link is removed"
    );
    assert_eq!(
        std::fs::read(anti.join("myskill").join("SKILL.md")).unwrap(),
        b"unknown",
        "the unprovable entry is left"
    );
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT payload FROM audit_events WHERE event_type = 'skill_removal_incomplete'")
        .unwrap();
    let reports: Vec<serde_json::Value> = st
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect();
    assert_eq!(
        reports,
        [serde_json::json!({"skill_id": "myskill", "reason": "unreadable_client_folder"})],
        "told once, no path or names"
    );
    let deactivated: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'myskill' AND deactivated = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(deactivated, 1, "the state row is deactivated");
    assert!(
        !home.join(".agents").join("skills").join("myskill").exists(),
        "the canonical folder is removed"
    );
}

/// A client skills folder with no search permission (`0o600`): not even the
/// entry in it can be looked at, so nothing proves it absent. Scenery's
/// recorded copy there is left (it cannot be removed), its record is KEPT
/// (it is still Scenery's), and IT is told once.
#[cfg(unix)]
#[test]
fn a_removal_with_an_untraversable_client_folder_keeps_the_copy_record() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let _home = scenery_core::home::HomeOverride::set(&home);
    let state = AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
    )
    .unwrap();
    let claude = home.join(".claude").join("skills");
    std::fs::create_dir_all(&claude).unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    pusher
        .push_skill("myskill", Some("inst-1"), b"catalog", &[])
        .unwrap();
    // Claude Code's entry is a copy Scenery made and recorded.
    let link = claude.join("myskill");
    let canonical = home.join(".agents").join("skills").join("myskill");
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir(&link).unwrap();
    std::fs::write(link.join("SKILL.md"), b"catalog").unwrap();
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    crate::managed_paths::marker::record_link_copy(&conn, &link, &canonical);
    let copies = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row("SELECT COUNT(*) FROM skill_link_copies", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(copies(&conn), 1);
    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('myskill','1.0.0',?1,'stable','active')",
        [state.root_dir.join("skills").join("myskill").to_string()],
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o600)).unwrap();
    if link.symlink_metadata().is_ok() {
        // Run as root: permissions do not apply, nothing to show here.
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    deactivate_skill_blocking(&state, "myskill").unwrap();
    let outs: Vec<_> = (0..2)
        .map(|_| teardown_after_deactivate(&state, &pusher, "myskill", false))
        .collect();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let first = outs[0].as_ref().unwrap().as_ref().unwrap();
    assert_eq!(first.unreadable.as_deref(), Some(link.as_path()));
    assert_eq!(
        std::fs::read(link.join("SKILL.md")).unwrap(),
        b"catalog",
        "the entry is left"
    );
    assert_eq!(copies(&conn), 1, "the copy record is kept");
    let reports: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_removal_incomplete' \
             AND payload LIKE '%unreadable_client_folder%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reports, 1, "told once");
}
