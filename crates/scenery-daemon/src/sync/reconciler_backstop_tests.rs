//! The push's own backstop inside a real install (`handle_install`): the
//! pre-install folder checks pass, the layout makes the new version active,
//! then the push (on a blocking thread, reached by the carried test
//! classifier) refuses. Nothing is put back: the device keeps what the
//! layout made (one consistent `installed_skills` row, the new version
//! active), the backend's row ends `error`, and the next install command,
//! once the obstacle is gone, converges it. Runs everywhere: the
//! home is a temp folder (HomeOverride); the online-only file is the
//! classifier stand-in, which here only answers "online-only" once the
//! layout has made the new version active.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::marker::{
    insert_db_marker, set_marker_provenance, write_file_marker_with, ManagedPathMarker, Provenance,
};
use crate::managed_paths::reparse_hold::seam;
use crate::managed_paths::ENV_MUTEX;

/// The catalog `myskill` the first-install test downloads.
const SKILL_MD: &str = "---\nname: myskill\ndescription: A catalog skill\nmetadata:\n  scenery:\n    version: 1.0.0\n---\nbody\n";

/// The `active/SKILL.md` to watch and the text it holds once the layout ran.
static AFTER_LAYOUT: std::sync::Mutex<Option<(std::path::PathBuf, &'static str)>> =
    std::sync::Mutex::new(None);

/// What to do once the layout ran, for the entry being classified.
static ON_LATE: std::sync::Mutex<Option<fn(&std::path::Path)>> = std::sync::Mutex::new(None);

fn layout_ran() -> bool {
    let watch = AFTER_LAYOUT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    watch.is_some_and(|(path, text)| std::fs::read_to_string(path).is_ok_and(|t| t == text))
}

/// A classifier that reads everything as it is until the layout ran; then
/// `cloud.txt` is an online-only file and `ON_LATE` runs for every entry.
fn late(p: &std::path::Path) -> std::io::Result<scenery_core::reparse::Entry> {
    if layout_ran() {
        if let Some(f) = *ON_LATE.lock().unwrap_or_else(|e| e.into_inner()) {
            f(p);
        }
        if p.file_name().is_some_and(|n| n == "cloud.txt") {
            return Ok(scenery_core::reparse::Entry::OtherReparse {
                tag: scenery_core::reparse::TAG_CLOUD,
            });
        }
    }
    scenery_core::reparse::classify(p)
}

struct Fixture {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    home: std::path::PathBuf,
    _home: scenery_core::home::HomeOverride,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        *AFTER_LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *ON_LATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Versions 1.0.0 and 2.0.0 of `name` in Scenery's own store.
fn fixture(name: &str) -> Fixture {
    let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let home_override = scenery_core::home::HomeOverride::set(&home);
    let state = Arc::new(
        AppState::bootstrap_in(
            camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap(),
        )
        .unwrap(),
    );
    let root = state.root_dir.join("skills").join(name);
    for v in ["1.0.0", "2.0.0"] {
        let dir = root.join("versions").join(v);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("version {v}")).unwrap();
    }
    Fixture {
        _tmp: tmp,
        state,
        home,
        _home: home_override,
        _lock: lock,
    }
}

/// The obstacle is gone: the classifier reads everything as it is again.
fn obstacle_gone() {
    *AFTER_LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ON_LATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The backend sees `installed` once and nothing else.
async fn installed_only(id: Uuid) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new_async().await;
    let installed = server
        .mock("PATCH", format!("/api/installations/{id}").as_str())
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({ "state": "installed" }),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    (server, installed)
}

/// Every `installed_skills` row of `name`, all columns, as text.
fn full_rows(f: &Fixture, name: &str) -> Vec<Vec<String>> {
    let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT * FROM installed_skills WHERE skill_id = ?1")
        .unwrap();
    let n = st.column_count();
    st.query_map([name], |r| {
        Ok((0..n)
            .map(|i| format!("{:?}", r.get_ref(i).unwrap()))
            .collect())
    })
    .unwrap()
    .map(|v| v.unwrap())
    .collect()
}

fn watch(f: &Fixture, name: &str, text: &'static str) {
    let path = f
        .state
        .root_dir
        .join("skills")
        .join(name)
        .join("active")
        .join("SKILL.md");
    *AFTER_LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.into(), text));
}

/// The backend sees `installed` (from the layout), then `error` with `body`.
async fn server(
    id: Uuid,
    error_body: serde_json::Value,
) -> (mockito::ServerGuard, mockito::Mock, mockito::Mock) {
    let mut server = mockito::Server::new_async().await;
    let path = format!("/api/installations/{id}");
    let refused = server
        .mock("PATCH", path.as_str())
        .match_body(mockito::Matcher::Json(error_body))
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
        .expect(1)
        .create_async()
        .await;
    (server, refused, installed)
}

async fn install(f: &Fixture, id: Uuid, name: &str, version: &str, url: &str) -> bool {
    let stats = Arc::new(Mutex::new(ReconcilerStats::default()));
    let pusher = ManagedPathsPusher::new(&f.state);
    handle_install(
        id,
        name,
        version,
        None,
        &f.state,
        url,
        &stats,
        Some(&pusher),
    )
    .await
}

fn active_text(f: &Fixture, name: &str) -> Option<String> {
    std::fs::read_to_string(
        f.state
            .root_dir
            .join("skills")
            .join(name)
            .join("active")
            .join("SKILL.md"),
    )
    .ok()
}

fn rows(f: &Fixture, name: &str) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
    let mut st = conn
        .prepare("SELECT active_version, current_status FROM installed_skills WHERE skill_id = ?1")
        .unwrap();
    st.query_map([name], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|v| v.unwrap())
        .collect()
}

/// An update: version 1.0.0 is installed and in `~/.agents/skills/x`; the
/// file `cloud.txt` there becomes online-only while 2.0.0 is being laid out.
/// The refusal leaves 2.0.0 active with its row; the next install, once the
/// file is back, writes 2.0.0 into the client folder.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn a_held_folder_met_by_the_push_backstop_converges_on_the_next_install() {
    let f = fixture("x");
    let dir = f.home.join(".agents").join("skills").join("x");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), b"version 1.0.0").unwrap();
    std::fs::write(dir.join("cloud.txt"), b"in the cloud").unwrap();
    {
        let conn = rusqlite::Connection::open(&f.state.db_path).unwrap();
        insert_db_marker(
            &conn,
            &ManagedPathMarker {
                path: dir.to_string_lossy().to_string(),
                kind: "skill".into(),
                slug: "x".into(),
                installation_id: Some("inst-x".into()),
                source_sha256: "x".into(),
                migrated_at: "2026-01-01T00:00:00Z".into(),
            },
        )
        .unwrap();
        let prov = Provenance {
            tree_hash: Some(scenery_core::skill_tree::survey(&dir).unwrap().tree_hash),
            hash_version: Some(crate::managed_paths::marker::HASH_VERSION_TREE),
            ..Default::default()
        };
        set_marker_provenance(&conn, &dir.to_string_lossy(), &prov).unwrap();
        write_file_marker_with(&dir, Some("inst-x"), "x", "2026-01-01T00:00:00Z", &prov).unwrap();
    }
    let id = Uuid::new_v4();
    record_installed_row(&f.state, "x", "1.0.0", id).unwrap();
    flip_active_symlink(Arc::clone(&f.state), "x".into(), "1.0.0".into())
        .await
        .unwrap();
    watch(&f, "x", "version 2.0.0");
    let _seam = seam::set(late, false);
    let (server, refused, installed) = server(id, held_folder_status_body()).await;

    assert!(!install(&f, id, "x", "2.0.0", &server.url()).await);

    refused.assert_async().await;
    installed.assert_async().await;
    assert_eq!(rows(&f, "x"), [("2.0.0".to_string(), "active".to_string())]);
    assert_eq!(active_text(&f, "x").as_deref(), Some("version 2.0.0"));
    assert_eq!(
        std::fs::read(dir.join("SKILL.md")).unwrap(),
        b"version 1.0.0",
        "the client folder is untouched"
    );

    obstacle_gone();
    let (server, installed) = installed_only(id).await;
    assert!(install(&f, id, "x", "2.0.0", &server.url()).await);
    installed.assert_async().await;
    assert_eq!(rows(&f, "x"), [("2.0.0".to_string(), "active".to_string())]);
    assert_eq!(full_rows(&f, "x").len(), 1);
    assert_eq!(
        std::fs::read(dir.join("SKILL.md")).unwrap(),
        b"version 2.0.0"
    );
}

/// A first install: the user makes `~/.claude/skills/MySkill` while
/// `myskill` is being laid out (stand-in: the late classifier makes it).
/// Nothing of it is local: the layout downloads the signed artifact and
/// writes the row itself. The refusal leaves that row; once the user renamed their folder (what the
/// error says) the next install converges: one consistent row, `active`
/// right, the client folder written, and a later deactivate updates that
/// row.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "current_thread")]
async fn a_case_collision_met_by_the_push_backstop_converges_on_the_next_install() {
    let f = fixture("myskill");
    let claude = f.home.join(".claude").join("skills");
    std::fs::create_dir_all(&claude).unwrap();
    // Is the temp volume case-insensitive?
    std::fs::create_dir(claude.join("Probe")).unwrap();
    let insensitive = claude.join("probe").exists();
    std::fs::remove_dir(claude.join("Probe")).unwrap();
    if !insensitive {
        // A case-sensitive volume: `myskill` and `MySkill` are two entries,
        // so the backstop never refuses for this; nothing to test here.
        return;
    }
    fn user_makes_myskill(_: &std::path::Path) {
        let claude = scenery_core::home::home_dir()
            .unwrap()
            .join(".claude")
            .join("skills")
            .join("MySkill");
        let _ = std::fs::create_dir_all(&claude);
        let _ = std::fs::write(claude.join("SKILL.md"), b"mine");
    }
    // A real first install: nothing of `myskill` in Scenery's store.
    std::fs::remove_dir_all(f.state.root_dir.join("skills").join("myskill")).unwrap();
    let id = Uuid::new_v4();
    *ON_LATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(user_makes_myskill);
    watch(&f, "myskill", SKILL_MD);
    let _seam = seam::set(late, false);
    let expected = crate::managed_paths::pusher::NameCaseCollision {
        slug: "myskill".into(),
        existing: "MySkill".into(),
        root: claude.clone(),
    }
    .to_string();
    let (mut server, refused, installed) = server(
        id,
        serde_json::json!({ "state": "error", "error_message": expected }),
    )
    .await;
    let (meta, body) = crate::test_support::mock_skill_artifact(
        &mut server,
        &f.state,
        "myskill",
        "1.0.0",
        &[("SKILL.md", SKILL_MD.as_bytes())],
    );

    assert!(!install(&f, id, "myskill", "1.0.0", &server.url()).await);

    refused.assert_async().await;
    installed.assert_async().await;
    meta.assert_async().await;
    body.assert_async().await;
    assert_eq!(
        rows(&f, "myskill"),
        [("1.0.0".to_string(), "active".to_string())],
        "the layout's row stays"
    );
    assert_eq!(active_text(&f, "myskill").as_deref(), Some(SKILL_MD));
    let agents = f.home.join(".agents").join("skills");
    assert!(!agents.join("myskill").exists(), "nothing written");
    assert_eq!(
        std::fs::read(claude.join("MySkill").join("SKILL.md")).unwrap(),
        b"mine"
    );

    // The user renames their folder, as the error says; IT installs again.
    obstacle_gone();
    std::fs::rename(claude.join("MySkill"), claude.join("Mine")).unwrap();
    let (server, installed) = installed_only(id).await;
    assert!(install(&f, id, "myskill", "1.0.0", &server.url()).await);
    installed.assert_async().await;

    assert_eq!(full_rows(&f, "myskill").len(), 1, "one row");
    assert_eq!(
        rows(&f, "myskill"),
        [("1.0.0".to_string(), "active".to_string())]
    );
    assert_eq!(active_text(&f, "myskill").as_deref(), Some(SKILL_MD));
    assert_eq!(
        std::fs::read_to_string(agents.join("myskill").join("SKILL.md")).unwrap(),
        SKILL_MD
    );
    assert!(claude.join("myskill").join("SKILL.md").exists());
    assert_eq!(
        std::fs::read(claude.join("Mine").join("SKILL.md")).unwrap(),
        b"mine"
    );

    deactivate_skill_blocking(&f.state, "myskill").unwrap();
    let deactivated: i64 = rusqlite::Connection::open(&f.state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'myskill' AND deactivated = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(deactivated, 1, "the deactivate updates that row");
}

/// The pre-install checks run on a blocking thread and still see the
/// calling thread's test classifier.
#[tokio::test(flavor = "current_thread")]
async fn the_test_classifier_reaches_the_blocking_thread() {
    let _seam = seam::set(seam::cloud_txt_is_online_only, false);
    let carry = crate::managed_paths::reparse_hold::carry();
    let seen = tokio::task::spawn_blocking(move || {
        let _in = carry.enter();
        crate::managed_paths::reparse_hold::walks()
    })
    .await
    .unwrap();
    assert!(seen);
    // ...and it is gone again from that pooled thread afterwards (on Unix
    // nothing else installs one).
    if cfg!(unix) {
        let after = tokio::task::spawn_blocking(crate::managed_paths::reparse_hold::walks)
            .await
            .unwrap();
        assert!(!after);
    }
}
