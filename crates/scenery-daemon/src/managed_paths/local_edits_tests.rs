//! Phase 9a runner tests: whole-tree drift, own edits as private versions,
//! catalog edits as branches, strict modes, debounce, secrets, retry, v1
//! re-baseline, authorship from the snapshot. A mock registry and a fake
//! `$HOME`; the pusher, drift scanner and marker code are the production code.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::*;
use crate::managed_paths::{
    drift::{DriftScanner, DriftStatus},
    marker::marker_provenance,
    pusher::ManagedPathsPusher,
    ENV_MUTEX,
};
use mockito::{Matcher, Server, ServerGuard};
use std::fs;

struct Fx {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    server: ServerGuard,
    stored_at: Option<String>,
    reports: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    prev_home: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

const STORED_OWN: &str = r#"{"outcome":"stored","skill_id":"adam~mine","authorship":"own","branch_state":"own","version":"0.1.0+abc","version_id":"vid-1","head_version":"0.1.0","conflict":false,"update_available":false,"scan":{"verdict":"clean"}}"#;
const STORED_BRANCH: &str = r#"{"outcome":"stored","skill_id":"cat","authorship":"catalog","branch_state":"branch","version":"1.0.0+local.x.abc","version_id":"vid-2","head_version":"1.0.0","conflict":false,"update_available":false,"scan":{"verdict":"medium"}}"#;

impl Fx {
    async fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        // Edits made by the test are "settled" at once unless a test says otherwise.
        std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let server = Server::new_async().await;
        scenery_core::auth::save_tokens(&state, &server.url(), "tok", "refresh").unwrap();
        state.set_sync_state("device_id", "dev-1").unwrap();
        Self {
            _tmp: tmp,
            home,
            state,
            server,
            stored_at: None,
            reports: Arc::default(),
            prev_home,
            _lock: lock,
        }
    }

    /// Push `slug` the way the reconciler does; `own` stamps auto_managed
    /// provenance (and registry id `adam~<slug>`) through a pending takeover.
    fn push(&self, slug: &str, own: bool) -> PathBuf {
        let dir = self.home.join(".agents/skills").join(slug);
        if own {
            self.state
                .record_pending_auto_managed_takeover(
                    slug,
                    &dir.to_string_lossy(),
                    &format!("adam~{slug}"),
                    "uuid-1",
                )
                .unwrap();
        }
        ManagedPathsPusher::new(&self.state)
            .push_skill(
                slug,
                Some("inst-1"),
                b"---\nname: x\ndescription: d\n---\noriginal",
                &[("prompts/p.md".to_string(), b"my prompt".to_vec())],
            )
            .unwrap();
        dir
    }

    fn set_mode(&self, mode: &str) {
        self.state
            .set_sync_state("managed_paths_mode", mode)
            .unwrap();
    }

    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }

    async fn cycle(&self) -> crate::managed_paths::drift::CycleStats {
        DriftScanner::new(Arc::clone(&self.state), self.server.url())
            .unwrap()
            .run_cycle()
            .await
            .unwrap()
    }

    fn scan(&self) -> Vec<crate::managed_paths::drift::DriftOutcome> {
        DriftScanner::new(Arc::clone(&self.state), self.server.url())
            .unwrap()
            .scan_once()
            .unwrap()
    }

    async fn drift_sink(&mut self) {
        let seen = Arc::clone(&self.reports);
        self.server
            .mock("POST", "/portal/managed-paths/drift")
            .with_status(200)
            .with_body_from_request(move |req| {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(
                    req.body().map(|b| b.as_slice()).unwrap_or_default(),
                ) {
                    seen.lock().unwrap_or_else(|e| e.into_inner()).push(v);
                }
                b"{}".to_vec()
            })
            .expect_at_least(0)
            .create_async()
            .await;
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        std::env::remove_var("SCENERY_LOCAL_EDIT_SETTLE_SECS");
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn tree_of(dir: &Path) -> String {
    scenery_core::skill_tree::survey(dir).unwrap().tree_hash
}

// ── whole-tree drift ─────────────────────────────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn tree_hash_drift_sees_a_reference_file_edit_an_added_and_a_removed_file() {
    let f = Fx::new().await;
    let dir = f.push("mine", true);
    assert!(f.scan().iter().all(|o| o.status == DriftStatus::Clean));
    let prov = marker_provenance(&f.conn(), &dir.to_string_lossy());
    assert_eq!(prov.hash_version, Some(2));
    assert_eq!(prov.tree_hash.as_deref(), Some(tree_of(&dir).as_str()));

    // a reference file (SKILL.md untouched: v1 drift would have missed this)
    fs::write(dir.join("prompts/p.md"), "changed").unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::EditedOwn);
    fs::write(dir.join("prompts/p.md"), "my prompt").unwrap();
    assert_eq!(
        f.scan()[0].status,
        DriftStatus::Clean,
        "restoring the bytes is clean again"
    );

    // an added file
    fs::write(dir.join("extra.md"), "new").unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::EditedOwn);
    fs::remove_file(dir.join("extra.md")).unwrap();
    // a removed file
    fs::remove_file(dir.join("prompts/p.md")).unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::EditedOwn);
    // noise never counts
    fs::write(dir.join("prompts/p.md"), "my prompt").unwrap();
    fs::write(dir.join(".DS_Store"), "x").unwrap();
    fs::write(dir.join("notes.md.swp"), "x").unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::Clean);
    // SKILL.md gone is DELETED
    fs::remove_file(dir.join("SKILL.md")).unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::Deleted);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_v1_marker_is_rebaselined_once_if_skill_md_still_matches_else_it_is_an_edit() {
    let f = Fx::new().await;
    let a = f.push("untouched", false);
    let b = f.push("edited", false);
    // make both v1: no tree hash, no hash version
    f.conn()
        .execute(
            "UPDATE managed_path_markers SET tree_hash = NULL, hash_version = NULL",
            [],
        )
        .unwrap();
    // `edited` changed SKILL.md since the baseline; `untouched` changed only a reference file
    fs::write(b.join("SKILL.md"), "someone edited this").unwrap();
    fs::write(
        a.join("prompts/p.md"),
        "reference edit made before the upgrade",
    )
    .unwrap();

    let out: std::collections::HashMap<_, _> = f
        .scan()
        .into_iter()
        .map(|o| (o.slug.clone(), o.status))
        .collect();
    assert_eq!(
        out["untouched"],
        DriftStatus::Clean,
        "SKILL.md matches: re-baselined, not an edit"
    );
    assert_eq!(
        out["edited"],
        DriftStatus::EditedCatalog,
        "SKILL.md differs: an edit"
    );
    let prov = marker_provenance(&f.conn(), &a.to_string_lossy());
    assert_eq!(prov.hash_version, Some(2));
    assert_eq!(prov.tree_hash.as_deref(), Some(tree_of(&a).as_str()));
    // ...and from now on the whole tree counts
    fs::write(a.join("prompts/p.md"), "a later edit").unwrap();
    assert_eq!(
        f.scan()
            .into_iter()
            .find(|o| o.slug == "untouched")
            .unwrap()
            .status,
        DriftStatus::EditedCatalog
    );
    // the v1 marker of the edited skill was NOT silently re-baselined
    let pb = marker_provenance(&f.conn(), &b.to_string_lossy());
    assert_eq!(pb.hash_version, None);
}

// ── own edit -> private version ──────────────────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_own_edit_uploads_a_private_version_and_keeps_running_in_all_four_modes() {
    for mode in ["audit_only", "warn", "quarantine", "approve_required"] {
        let mut f = Fx::new().await;
        f.set_mode(mode);
        f.drift_sink().await;
        let dir = f.push("mine", true);
        // the runner's install row: installed at 0.1.0
        f.conn()
            .execute(
                "INSERT INTO installed_skills (skill_id, active_version, installed_at, install_path) VALUES ('adam~mine', '0.1.0', 'now', 'p')",
                [],
            )
            .ok();
        let up = f
            .server
            .mock("POST", "/runner/skills/adam~mine/versions/local")
            .match_header("authorization", "Bearer tok")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(STORED_OWN)
            .expect(1)
            .create_async()
            .await;
        let patch = f
            .server
            .mock("PATCH", "/api/installations/inst-1")
            .match_body(Matcher::PartialJsonString(
                r#"{"branch_state":"own","local_version_id":"vid-1"}"#.into(),
            ))
            .with_status(200)
            .with_body("{}")
            .expect(1)
            .create_async()
            .await;

        fs::write(dir.join("prompts/p.md"), "my edit, still running").unwrap();
        let stats = f.cycle().await;
        assert_eq!(stats.drifted, 1, "{mode}");
        up.assert_async().await;
        patch.assert_async().await;
        assert_eq!(
            fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
            "my edit, still running",
            "{mode}: keeps running in place"
        );
        assert!(dir.join(".scenery-managed.json").exists());
        assert!(
            !f.home.join(".claude/.scenery-quarantine").exists(),
            "{mode}: never moved aside"
        );
        // baseline moved: tree + SKILL.md hash; reported once
        let prov = marker_provenance(&f.conn(), &dir.to_string_lossy());
        assert_eq!(
            prov.tree_hash.as_deref(),
            Some(tree_of(&dir).as_str()),
            "{mode}"
        );
        let ls = load(&f.conn(), "adam~mine").unwrap();
        assert_eq!(ls.branch_state, "own");
        assert_eq!(ls.base_version.as_deref(), Some("0.1.0+abc"));
        assert_eq!(ls.local_version_id.as_deref(), Some("vid-1"));
        assert_eq!(ls.authorship.as_deref(), Some("own"));
        // the local pin followed the uploaded version (no registry re-download)
        let av: Option<String> = f
            .conn()
            .query_row(
                "SELECT active_version FROM installed_skills WHERE skill_id='adam~mine'",
                [],
                |r| r.get(0),
            )
            .ok();
        if let Some(v) = av {
            assert_eq!(v, "0.1.0+abc", "{mode}");
        }
        assert_eq!(
            f.cycle().await.drifted,
            0,
            "{mode}: the same edit is not uploaded twice"
        );
    }
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_registry_installed_own_skill_is_own_by_the_snapshot_not_by_the_marker() {
    let mut f = Fx::new().await;
    f.drift_sink().await;
    // a second device: installed from the registry, so the marker has no origin
    let dir = f.push("shared-mine", false);
    assert_eq!(f.scan()[0].status, DriftStatus::Clean);
    note_snapshot(&f.conn(), "shared-mine", Some("own"), Some("none"), None);
    fs::write(dir.join("SKILL.md"), "edited on the second device").unwrap();
    assert_eq!(f.scan()[0].status, DriftStatus::EditedOwn);
    // and the reverse: a catalog snapshot overrides an auto-managed marker
    let own_marker = f.push("odd", true);
    note_snapshot(&f.conn(), "adam~odd", Some("catalog"), None, None);
    fs::write(own_marker.join("SKILL.md"), "x").unwrap();
    let st = f
        .scan()
        .into_iter()
        .find(|o| o.slug == "odd")
        .unwrap()
        .status;
    assert_eq!(st, DriftStatus::EditedCatalog);
    // unknown authorship strings are ignored
    note_snapshot(&f.conn(), "bogus", Some("admin"), None, None);
    assert!(load(&f.conn(), "bogus").is_none());
}

// ── catalog edit -> branch / strict quarantine ───────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_catalog_edit_in_a_non_strict_mode_is_a_branch_that_keeps_running() {
    for mode in ["audit_only", "warn"] {
        let mut f = Fx::new().await;
        f.set_mode(mode);
        f.drift_sink().await;
        let dir = f.push("cat", false);
        f.conn()
            .execute(
                "INSERT INTO installed_skills (skill_id, active_version, installed_at, install_path) VALUES ('cat', '1.0.0', 'now', 'p')",
                [],
            )
            .ok();
        note_snapshot(&f.conn(), "cat", Some("catalog"), None, None);
        let up = f
            .server
            .mock("POST", "/runner/skills/cat/versions/local")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(STORED_BRANCH)
            .expect(1)
            .create_async()
            .await;
        let _patch = f
            .server
            .mock("PATCH", "/api/installations/inst-1")
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;
        fs::write(
            dir.join("prompts/p.md"),
            "my local tweak of a catalog skill",
        )
        .unwrap();
        assert_eq!(f.cycle().await.drifted, 1, "{mode}");
        up.assert_async().await;
        assert!(dir.join("prompts/p.md").exists(), "{mode}: still running");
        assert!(!f.home.join(".claude/.scenery-quarantine").exists());
        let ls = load(&f.conn(), "cat").unwrap();
        assert_eq!(
            (ls.branch_state.as_str(), ls.authorship.as_deref()),
            ("branch", Some("catalog")),
            "{mode}"
        );
        // a branch does not move the catalog base/pin locally
        let av: String = f
            .conn()
            .query_row(
                "SELECT active_version FROM installed_skills WHERE skill_id='cat'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "1.0.0".into());
        assert_eq!(av, "1.0.0");
        assert_eq!(f.cycle().await.drifted, 0, "{mode}: uploaded once");
    }
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn the_next_edit_after_an_approved_change_starts_from_the_new_catalog_version() {
    let mut f = Fx::new().await;
    f.set_mode("audit_only");
    f.drift_sink().await;
    let dir = f.push("cat", false);
    f.conn()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, installed_at, install_path) VALUES ('cat', '0.1.2', 'now', 'p')",
            [],
        )
        .ok();
    // The old branch was based on 0.1.1; approve promoted it to 0.1.2 and the
    // device installed that (the reconciler resets the branch to the new base).
    note_snapshot(&f.conn(), "cat", Some("catalog"), None, None);
    f.conn()
        .execute(
            "UPDATE skill_local_state SET branch_state='branch', base_version='0.1.1', \
             local_version='0.1.1+local.x.1', uploaded_tree='old' WHERE skill_id='cat'",
            [],
        )
        .unwrap();
    reset_branch(&f.conn(), "cat", Some("0.1.2"));
    let ls = load(&f.conn(), "cat").unwrap();
    assert_eq!(
        (ls.branch_state.as_str(), ls.base_version.as_deref()),
        ("none", Some("0.1.2"))
    );
    // A backend snapshot that still says 0.1.2 and no branch keeps it.
    note_snapshot(
        &f.conn(),
        "cat",
        Some("catalog"),
        Some("none"),
        Some("0.1.2"),
    );
    assert_eq!(
        load(&f.conn(), "cat").unwrap().base_version.as_deref(),
        Some("0.1.2")
    );

    let up = f
        .server
        .mock("POST", "/runner/skills/cat/versions/local")
        .match_body(mockito::Matcher::Regex(
            "name=\"base_version\"\r\n\r\n0\\.1\\.2".into(),
        ))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_BRANCH)
        .expect(1)
        .create_async()
        .await;
    let _patch = f
        .server
        .mock("PATCH", "/api/installations/inst-1")
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "first edit after the approval").unwrap();
    assert_eq!(f.cycle().await.drifted, 1);
    up.assert_async().await;
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_catalog_edit_in_strict_mode_is_uploaded_as_a_branch_then_quarantined_as_today() {
    for mode in ["quarantine", "approve_required"] {
        let mut f = Fx::new().await;
        f.set_mode(mode);
        f.drift_sink().await;
        let dir = f.push("cat", false);
        let up = f
            .server
            .mock("POST", "/runner/skills/cat/versions/local")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(STORED_BRANCH)
            .expect(1)
            .create_async()
            .await;
        let _patch = f
            .server
            .mock("PATCH", "/api/installations/inst-1")
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;
        // edited just now: strict mode does not wait for the settle window
        std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "3600");
        fs::write(dir.join("prompts/p.md"), "unapproved change").unwrap();
        f.cycle().await;
        up.assert_async().await;
        assert!(!dir.exists(), "{mode}: moved aside");
        assert!(f.home.join(".claude/.scenery-quarantine").exists());
    }
}

const STORED_BRANCH_MOCK_PATH: &str = "/runner/skills/cat/versions/local";

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn approve_required_moves_aside_once_and_uploads_only_once() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    let dir = f.push("cat", false);
    let up = f
        .server
        .mock("POST", STORED_BRANCH_MOCK_PATH)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_BRANCH)
        .expect(1)
        .create_async()
        .await;
    let _patch = f
        .server
        .mock("PATCH", "/api/installations/inst-1")
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "unapproved change").unwrap();
    assert_eq!(f.cycle().await.drifted, 1);
    assert!(!dir.exists(), "moved aside on the first scan");
    for cycle in 2..=3 {
        assert_eq!(
            f.cycle().await.drifted,
            0,
            "cycle {cycle}: nothing left to report"
        );
    }
    up.assert_async().await;
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn strict_quarantine_waits_for_the_upload_and_never_loses_an_unuploaded_edit() {
    let mut f = Fx::new().await;
    f.set_mode("quarantine");
    f.drift_sink().await;
    let dir = f.push("cat", false);
    let fail = f
        .server
        .mock("POST", STORED_BRANCH_MOCK_PATH)
        .with_status(503)
        .expect(2)
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "offline strict edit").unwrap();
    f.cycle().await;
    f.cycle().await;
    fail.assert_async().await;
    assert!(dir.exists(), "offline: the tree is not moved aside");
    assert!(!f.home.join(".claude/.scenery-quarantine").exists());
    let n: i64 = f
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM managed_path_markers WHERE path = ?1",
            [dir.to_string_lossy().to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "the marker stays so the next scan retries");
    // back online: uploaded, then quarantined
    fail.remove_async().await;
    let ok = f
        .server
        .mock("POST", STORED_BRANCH_MOCK_PATH)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_BRANCH)
        .expect(1)
        .create_async()
        .await;
    let _patch = f
        .server
        .mock("PATCH", "/api/installations/inst-1")
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    f.cycle().await;
    ok.assert_async().await;
    assert!(!dir.exists());
    assert!(f.home.join(".claude/.scenery-quarantine").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn strict_quarantine_does_not_wait_for_an_upload_that_can_never_succeed() {
    let mut f = Fx::new().await;
    f.set_mode("quarantine");
    let report = f
        .server
        .mock("POST", "/portal/managed-paths/drift")
        .match_body(Matcher::Regex("not_uploaded".into()))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    let dir = f.push("cat", false);
    // More files than the hard cap: the tree cannot be hashed, so no upload.
    let bulk = dir.join("bulk");
    fs::create_dir_all(&bulk).unwrap();
    for i in 0..10_001 {
        fs::write(bulk.join(format!("f{i}")), "x").unwrap();
    }
    f.cycle().await;
    report.assert_async().await;
    assert!(
        !dir.exists(),
        "quarantined at once, nothing silently kept running"
    );
    assert!(f.home.join(".claude/.scenery-quarantine").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn strict_quarantine_gives_up_waiting_for_a_transient_failure_after_the_grace_window() {
    let mut f = Fx::new().await;
    f.set_mode("quarantine");
    let report = f
        .server
        .mock("POST", "/portal/managed-paths/drift")
        .match_body(Matcher::Regex("not_uploaded".into()))
        .with_status(200)
        .with_body("{}")
        .expect_at_least(2)
        .create_async()
        .await;
    let _fail = f
        .server
        .mock("POST", STORED_BRANCH_MOCK_PATH)
        .with_status(503)
        .expect_at_least(2)
        .create_async()
        .await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "never uploaded").unwrap();
    f.cycle().await;
    assert!(dir.exists(), "inside the grace window it waits");
    // The first failure was 25 hours ago.
    let key = format!("edit_upload_first_fail:{}", dir.to_string_lossy());
    let old = now_secs() - 25 * 3600;
    f.state.set_sync_state(&key, &old.to_string()).unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(!dir.exists(), "quarantined anyway after 24h");
    let q = f.home.join(".claude/.scenery-quarantine");
    assert!(q.exists(), "the files are kept in the quarantine dir");
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_catalog_update_never_overwrites_an_edit_that_is_not_uploaded_yet() {
    let f = Fx::new().await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "offline edit, not uploaded").unwrap();
    // The reconciler guard: nothing is downloaded or written (the registry is
    // not even mocked, so touching it would be an error).
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::new_v4(),
        "cat",
        "1.1.0",
        &f.state,
        &f.server.url(),
        Some(&ManagedPathsPusher::new(&f.state)),
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "offline edit, not uploaded"
    );
    // Visible, not silent: listed for `scenery doctor` and the drift report.
    assert_eq!(
        crate::managed_paths::local_edits::update_blocked_slugs(&f.state),
        vec!["cat".to_string()]
    );
    let mut f = f;
    let blocked = f
        .server
        .mock("POST", "/portal/managed-paths/drift")
        .match_body(Matcher::Regex(
            "update_blocked_local_edits_not_uploaded".into(),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    f.cycle().await;
    blocked.assert_async().await;
    // And the pusher itself refuses as a backstop.
    let err = ManagedPathsPusher::new(&f.state)
        .push_skill("cat", None, b"---\nname: x\n---\nv2", &[])
        .unwrap_err();
    assert!(err
        .downcast_ref::<crate::managed_paths::pusher::DirtyLocalEdit>()
        .is_some());
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "offline edit, not uploaded"
    );
}

// ── debounce, secrets, retry ─────────────────────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_edit_still_being_typed_waits_and_offline_edits_collapse_to_the_newest() {
    let mut f = Fx::new().await;
    f.drift_sink().await;
    let dir = f.push("mine", true);
    let up = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "3600");
    fs::write(dir.join("prompts/p.md"), "edit 1").unwrap();
    f.cycle().await;
    fs::write(dir.join("prompts/p.md"), "edit 2").unwrap();
    f.cycle().await;
    assert!(
        load(&f.conn(), "adam~mine").map_or(true, |l| l.uploaded_tree.is_none()),
        "nothing uploaded while it is being edited"
    );
    // the user stops: only the newest tree is uploaded, once
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
    f.cycle().await;
    up.assert_async().await;
    assert_eq!(
        load(&f.conn(), "adam~mine")
            .unwrap()
            .uploaded_tree
            .as_deref(),
        Some(tree_of(&dir).as_str())
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_edit_holding_a_secret_is_never_uploaded_and_not_retried() {
    let mut f = Fx::new().await;
    f.drift_sink().await;
    let dir = f.push("mine", true);
    let up = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .expect(0)
        .create_async()
        .await;
    fs::write(
        dir.join("prompts/p.md"),
        "token = sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n-----BEGIN RSA PRIVATE KEY-----\n",
    )
    .unwrap();
    f.cycle().await;
    f.cycle().await;
    up.assert_async().await;
    let ls = load(&f.conn(), "adam~mine").unwrap();
    assert_eq!(ls.held_tree.as_deref(), Some(tree_of(&dir).as_str()));
    assert!(
        dir.join("prompts/p.md").exists(),
        "the skill itself keeps running"
    );
    // a changed tree is looked at again
    fs::write(dir.join("prompts/p.md"), "clean now").unwrap();
    let up2 = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    f.cycle().await;
    up2.assert_async().await;
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_failed_upload_changes_nothing_and_is_retried_on_the_next_scan() {
    let mut f = Fx::new().await;
    f.drift_sink().await;
    let dir = f.push("mine", true);
    let before = marker_provenance(&f.conn(), &dir.to_string_lossy()).tree_hash;
    let fail = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(503)
        .expect(2)
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "offline edit").unwrap();
    assert_eq!(f.cycle().await.drifted, 1);
    assert_eq!(f.cycle().await.drifted, 1, "still an edit: retried");
    fail.assert_async().await;
    assert_eq!(
        marker_provenance(&f.conn(), &dir.to_string_lossy()).tree_hash,
        before,
        "baseline untouched until the registry has it"
    );
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "offline edit"
    );
    // back online
    fail.remove_async().await;
    let ok = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .expect(1)
        .create_async()
        .await;
    f.cycle().await;
    ok.assert_async().await;
    assert_eq!(f.cycle().await.drifted, 0);
}

// ── uninstall: synced edits need no backup ───────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_uploaded_edit_is_not_an_unuploaded_edit_at_uninstall() {
    let mut f = Fx::new().await;
    f.drift_sink().await;
    let dir = f.push("mine", true);
    let _up = f
        .server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "synced edit").unwrap();
    let prov = marker_provenance(&f.conn(), &dir.to_string_lossy());
    assert!(crate::managed_paths::pusher::own_tree_has_unuploaded_edits(
        &dir, &prov
    ));
    f.cycle().await;
    let prov = marker_provenance(&f.conn(), &dir.to_string_lossy());
    assert!(
        !crate::managed_paths::pusher::own_tree_has_unuploaded_edits(&dir, &prov),
        "after the upload the tree matches the baseline: uninstall takes no removed-own backup"
    );
    // a later, not yet uploaded edit is still protected
    fs::write(dir.join("prompts/p.md"), "newer edit").unwrap();
    assert!(crate::managed_paths::pusher::own_tree_has_unuploaded_edits(
        &dir, &prov
    ));
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn restore_canonical_of_a_branch_forgets_the_branch_and_an_own_skill_is_refused() {
    let f = Fx::new().await;
    let cat = f.push("cat", false);
    let own = f.push("own", true);
    note_snapshot(&f.conn(), "cat", Some("catalog"), None, None);
    f.conn()
        .execute(
            "UPDATE skill_local_state SET branch_state = 'branch', local_version_id = 'v1', uploaded_tree = 'x' WHERE skill_id = 'cat'",
            [],
        )
        .unwrap();
    crate::managed_paths::drift::handle_drift_resolution(
        Arc::clone(&f.state),
        f.server.url(),
        "d1".into(),
        "cat".into(),
        "skill".into(),
        "restore_canonical".into(),
    )
    .await
    .unwrap();
    assert!(!cat.exists());
    let ls = load(&f.conn(), "cat").unwrap();
    assert_eq!(
        (ls.branch_state.as_str(), ls.local_version_id),
        ("none", None)
    );
    // own, even without an auto-managed marker once the snapshot says own
    note_snapshot(&f.conn(), "own", Some("own"), None, None);
    let res = crate::managed_paths::drift::handle_drift_resolution(
        Arc::clone(&f.state),
        f.server.url(),
        "d2".into(),
        "own".into(),
        "skill".into(),
        "restore_canonical".into(),
    )
    .await;
    assert!(res.is_err());
    assert!(own.join("SKILL.md").exists());
}

#[test]
fn the_snapshot_row_carries_authorship_and_branch_fields_and_old_backends_omit_them() {
    use crate::sync::sse_client::InstallationRecord;
    let r: InstallationRecord = serde_json::from_str(
        r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"adam~x","version":"0.1.0","state":"installed","authorship":"own","branch_state":"own","base_version":"0.1.0+abc"}"#,
    )
    .unwrap();
    assert_eq!(r.authorship.as_deref(), Some("own"));
    assert_eq!(r.branch_state.as_deref(), Some("own"));
    assert_eq!(r.base_version.as_deref(), Some("0.1.0+abc"));
    let old: InstallationRecord = serde_json::from_str(
        r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"x","version":"1","state":"installed"}"#,
    )
    .unwrap();
    assert!(old.authorship.is_none() && old.branch_state.is_none());
}

#[tokio::test]
async fn the_strict_not_uploaded_warning_fires_once_per_skill_per_grace_window() {
    let f = Fx::new().await;
    let state = &f.state;
    assert!(should_warn_not_uploaded(state, "/p/a"));
    assert!(
        !should_warn_not_uploaded(state, "/p/a"),
        "same window: quiet"
    );
    assert!(should_warn_not_uploaded(state, "/p/b"), "per skill");
    clear_first_upload_failure(state, "/p/a");
    assert!(
        should_warn_not_uploaded(state, "/p/a"),
        "after the upload recovered"
    );
    // A window that has passed warns again.
    state
        .set_sync_state(
            &warned_key("/p/b"),
            &(now_secs() - strict_upload_grace_secs() - 1).to_string(),
        )
        .unwrap();
    assert!(should_warn_not_uploaded(state, "/p/b"));
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_clean_scan_clears_a_stale_update_blocked_flag_and_only_that_one() {
    let f = Fx::new().await;
    f.push("cat", false);
    f.push("other", false);
    f.state.set_sync_state("update_blocked:cat", "1").unwrap();
    f.state
        .set_sync_state("update_blocked:not-installed", "1")
        .unwrap();
    f.cycle().await;
    assert_eq!(
        crate::managed_paths::local_edits::update_blocked_slugs(&f.state),
        vec!["not-installed".to_string()],
        "the clean skill's flag is cleared; a flag for a skill not scanned stays"
    );
}

// ── approve_required moves the item aside until IT approves it (R1) ──────────

const MOVED_AND_WAITING: &str = r#"(?s)"action":"awaiting_approval".*"moved_aside":true"#;

impl Fx {
    /// Accept the report only when it matches `body`, and count it.
    async fn report_matching(&mut self, body: &str) -> mockito::Mock {
        self.server
            .mock("POST", "/portal/managed-paths/drift")
            .match_body(Matcher::Regex(body.to_string()))
            .with_status(200)
            .with_body("{}")
            .expect(1)
            .create_async()
            .await
    }

    async fn branch_upload_ok(&mut self) {
        let body = match &self.stored_at {
            Some(t) => STORED_BRANCH.replacen('{', &format!(r#"{{"stored_at":"{t}","#), 1),
            None => STORED_BRANCH.to_string(),
        };
        self.server
            .mock("POST", STORED_BRANCH_MOCK_PATH)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body)
            .create_async()
            .await;
        self.server
            .mock("PATCH", "/api/installations/inst-1")
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;
    }

    fn quarantine_copy(&self, slug: &str) -> PathBuf {
        let root = self.home.join(".claude/.scenery-quarantine");
        let stamp = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .next()
            .unwrap()
            .path();
        stamp.join("skill").join(slug)
    }
}

/// The hash a drift report carries for a skill folder (the whole-tree hash).
fn skill_md_hash(dir: &Path) -> String {
    crate::managed_paths::drift::report_hash("skill", dir).unwrap()
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn approve_required_moves_a_whole_catalog_skill_aside_and_says_so() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.branch_upload_ok().await;
    let report = f.report_matching(MOVED_AND_WAITING).await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "edit").unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(!dir.exists());
    let copy = f.quarantine_copy("cat");
    assert_eq!(
        fs::read_to_string(copy.join("prompts/p.md")).unwrap(),
        "edit"
    );
    assert!(
        copy.with_file_name("cat.origin.json").exists(),
        "origin record"
    );
    let n: i64 = f
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'cat'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "marker dropped");
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn quarantine_mode_still_reports_quarantined_without_waiting_for_approval() {
    let mut f = Fx::new().await;
    f.set_mode("quarantine");
    f.branch_upload_ok().await;
    let report = f
        .report_matching(r#"(?s)"action":"quarantined".*"moved_aside":true"#)
        .await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "edit").unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(!dir.exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn approve_required_moves_a_single_file_skill_aside() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.branch_upload_ok().await;
    let report = f.report_matching(MOVED_AND_WAITING).await;
    let dir = f.push("cat", false);
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: x\ndescription: d\n---\nedited",
    )
    .unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(!dir.exists());
    assert!(f.quarantine_copy("cat").join("SKILL.md").exists());
}

#[tokio::test]
async fn approve_required_moves_a_drifted_plugin_aside() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    let report = f
        .report_matching(r#"(?s)"kind":"plugin".*"action":"awaiting_approval".*"moved_aside":true"#)
        .await;
    let dir = f.home.join(".claude/plugins/tool");
    fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    fs::write(
        dir.join(".claude-plugin/plugin.json"),
        "{\"name\":\"tool\"}",
    )
    .unwrap();
    let marker = crate::managed_paths::marker::ManagedPathMarker {
        path: dir.to_string_lossy().to_string(),
        kind: "plugin".into(),
        slug: "tool".into(),
        installation_id: None,
        source_sha256: "old".into(),
        migrated_at: "2026-12-17T00:00:00Z".into(),
    };
    crate::managed_paths::marker::insert_db_marker(&f.conn(), &marker).unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(!dir.exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn approve_required_waits_for_the_upload_like_quarantine_does() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    let dir = f.push("cat", false);
    let fail = f
        .server
        .mock("POST", STORED_BRANCH_MOCK_PATH)
        .with_status(503)
        .expect(2)
        .create_async()
        .await;
    let waiting = f.report_matching(r#"(?s)"action":"reported""#).await;
    f.server
        .mock("POST", "/portal/managed-paths/drift")
        .with_status(200)
        .with_body("{}")
        .expect_at_least(0)
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "offline edit").unwrap();
    f.cycle().await;
    f.cycle().await;
    fail.assert_async().await;
    drop(waiting);
    assert!(dir.exists(), "offline: not moved yet");
    assert!(!f.home.join(".claude/.scenery-quarantine").exists());
    fail.remove_async().await;
    f.branch_upload_ok().await;
    f.cycle().await;
    assert!(!dir.exists(), "uploaded, then moved aside");
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn when_the_move_fails_it_is_only_reported_and_stays_put() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.branch_upload_ok().await;
    let report = f.report_matching(r#"(?s)"action":"reported""#).await;
    let dir = f.push("cat", false);
    // a file where the quarantine folder has to go
    fs::create_dir_all(f.home.join(".claude")).unwrap();
    fs::write(f.home.join(".claude/.scenery-quarantine"), "in the way").unwrap();
    fs::write(dir.join("prompts/p.md"), "edit").unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(dir.join("prompts/p.md").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn approve_required_never_moves_an_own_skill() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    let dir = f.push("mine", true);
    f.server
        .mock("POST", "/runner/skills/adam~mine/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(STORED_OWN)
        .create_async()
        .await;
    f.server
        .mock("PATCH", "/api/installations/inst-1")
        .with_status(200)
        .with_body("{}")
        .create_async()
        .await;
    fs::write(dir.join("prompts/p.md"), "mine").unwrap();
    f.cycle().await;
    assert!(dir.join("prompts/p.md").exists());
    assert!(!f.home.join(".claude/.scenery-quarantine").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_replaced_link_is_reported_not_awaiting_approval_in_approve_required() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    let report = f
        .report_matching(r#"(?s)"action":"reported".*"reason":"link_replaced""#)
        .await;
    let dir = f.push("cat", false);
    let link = f.home.join(".claude/skills/cat");
    let _ = fs::remove_file(&link);
    let _ = fs::remove_dir_all(&link);
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), "something else").unwrap();
    f.cycle().await;
    report.assert_async().await;
    assert!(
        dir.exists() && link.exists(),
        "a link replacement moves nothing"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn full_round_edit_moved_aside_put_back_and_two_clean_scans() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    f.branch_upload_ok().await;
    let dir = f.push("cat", false);
    f.conn()
        .execute(
            "INSERT INTO installed_skills (skill_id, active_version, install_root, channel, current_status) VALUES ('cat', '1.0.0', 'x', 'stable', 'active')",
            [],
        )
        .unwrap();
    fs::write(dir.join("prompts/p.md"), "approved edit").unwrap();
    f.cycle().await;
    assert!(!dir.exists());
    let hash = skill_md_hash(&f.quarantine_copy("cat"));

    crate::managed_paths::put_back::put_back(&f.state, "cat", "skill", Some(&hash)).unwrap();

    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "approved edit"
    );
    for scan in 1..=2 {
        assert_eq!(f.cycle().await.drifted, 0, "scan {scan} is clean");
        assert!(dir.exists(), "scan {scan}: not moved aside again");
    }
    // a same-version desired-state event must not overwrite it
    let state = Arc::clone(&f.state);
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::nil(),
        "cat",
        "1.0.0",
        &state,
        "http://127.0.0.1:1",
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "approved edit"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn reject_leaves_the_moved_aside_copy_and_its_record() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    f.branch_upload_ok().await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "edit").unwrap();
    f.cycle().await;
    let copy = f.quarantine_copy("cat");
    let ack = f
        .server
        .mock("POST", "/portal/managed-paths/drift/d1/applied")
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    crate::managed_paths::drift::handle_drift_resolution(
        Arc::clone(&f.state),
        f.server.url(),
        "d1".into(),
        "cat".into(),
        "skill".into(),
        "reject".into(),
    )
    .await
    .unwrap();
    ack.assert_async().await;
    assert!(copy.exists() && copy.with_file_name("cat.origin.json").exists());
    assert!(!dir.exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn switching_modes_keeps_moved_copies_and_their_records() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    f.branch_upload_ok().await;
    let dir = f.push("cat", false);
    fs::write(dir.join("prompts/p.md"), "edit").unwrap();
    f.cycle().await;
    let copy = f.quarantine_copy("cat");
    for mode in ["quarantine", "audit_only", "approve_required", "warn"] {
        f.set_mode(mode);
        f.cycle().await;
        assert!(copy.exists(), "{mode}: copy kept");
        assert!(
            copy.with_file_name("cat.origin.json").exists(),
            "{mode}: record kept"
        );
    }
}

// ── Discard / rollback of an uploaded edit vs a routine install (R1) ─────────

impl Fx {
    /// The registry copy of `cat` 1.0.0 as the reconciler keeps it (versions
    /// dir, `active`, `installed_skills` row), so an install needs no network.
    fn registry_copy(&self) {
        let root = self.state.root_dir.join("skills").join("cat");
        let version = root.join("versions").join("1.0.0");
        fs::create_dir_all(version.join("prompts").as_std_path()).unwrap();
        fs::write(
            version.join("SKILL.md").as_std_path(),
            "---\nname: x\ndescription: d\n---\noriginal",
        )
        .unwrap();
        fs::write(version.join("prompts/p.md").as_std_path(), "my prompt").unwrap();
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO installed_skills (skill_id, active_version, install_root, channel, current_status) VALUES ('cat', '1.0.0', ?1, 'stable', 'active')",
                [root.as_str()],
            )
            .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(version.as_std_path(), root.join("active").as_std_path())
            .unwrap();
    }

    /// Edit `cat`, let the audit_only scan upload it as a branch.
    async fn edit_and_upload(&mut self, text: &str) -> PathBuf {
        self.drift_sink().await;
        self.branch_upload_ok().await;
        let dir = self.push("cat", false);
        self.registry_copy();
        fs::write(dir.join("prompts/p.md"), text).unwrap();
        self.cycle().await;
        let local = crate::managed_paths::local_edits::load(&self.conn(), "cat").unwrap();
        assert_eq!(local.branch_state, "branch");
        dir
    }

    async fn install_1_0_0(&self) {
        let state = Arc::clone(&self.state);
        crate::sync::reconciler::install_verified_version(
            uuid::Uuid::nil(),
            "cat",
            "1.0.0",
            &state,
            "http://127.0.0.1:1",
            Some(&ManagedPathsPusher::new(&state)),
        )
        .await
        .unwrap();
    }

    /// The snapshot the backend sends while an order is outstanding: row state
    /// `desired`, `restore_edit` set. Applies it the way the SSE handler does,
    /// then derives the events.
    fn order_snapshot(&self, desired_at: &str) -> Vec<crate::sync::sse_client::SyncEvent> {
        let data = format!(
            r#"{{"installations":[{{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"cat","version":"1.0.0","state":"desired","authorship":"catalog","branch_state":"none","restore_edit":true,"desired_at":"{desired_at}"}}]}}"#
        );
        for (skill, at) in crate::sync::sse_client::snapshot_restore_orders(&data) {
            crate::managed_paths::local_edits::apply_restore_order(
                &self.state,
                &skill,
                at.as_deref(),
            );
        }
        let record: crate::sync::sse_client::InstallationRecord = serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(&data).unwrap()["installations"][0].clone(),
        )
        .unwrap();
        crate::sync::reconciler::build_derived_events_blocking(vec![record], &self.state)
    }

    fn snapshot_events(&self, branch_state: &str) -> Vec<crate::sync::sse_client::SyncEvent> {
        let record: crate::sync::sse_client::InstallationRecord = serde_json::from_str(&format!(
            r#"{{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"cat","version":"1.0.0","state":"installed","authorship":"catalog","branch_state":"{branch_state}"}}"#
        ))
        .unwrap();
        crate::sync::reconciler::build_derived_events_blocking(vec![record], &self.state)
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_routine_same_version_install_or_snapshot_keeps_an_uploaded_edit() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("my uploaded edit").await;
    // the server still says branch: nothing to derive, and a plain install is skipped
    assert!(f.snapshot_events("branch").is_empty());
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "my uploaded edit"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_snapshot_row_with_restore_edit_puts_the_catalog_copy_back_at_once() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("my uploaded edit").await;
    // this device missed the live event; the snapshot after it reconnects carries
    // the standing order, given after the upload
    let events = f.order_snapshot("2999-01-01T00:00:00Z");
    assert_eq!(events.len(), 1, "{events:?}");
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "my prompt"
    );
    let local = crate::managed_paths::local_edits::load(&f.conn(), "cat").unwrap();
    assert_eq!(local.branch_state, "none");
    assert!(
        f.snapshot_events("none").is_empty(),
        "settled: nothing more to derive"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn branch_state_none_without_restore_edit_never_replaces_an_edit() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("my uploaded edit").await;
    // however often the snapshot says none (any row state), the edit stays
    for _ in 0..3 {
        assert!(f.snapshot_events("none").is_empty());
    }
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "my uploaded edit"
    );
    let local = crate::managed_paths::local_edits::load(&f.conn(), "cat").unwrap();
    assert_eq!(local.branch_state, "branch");
}

#[cfg(unix)]
#[tokio::test]
async fn a_live_install_event_that_says_replace_local_edit_puts_the_catalog_copy_back() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("my uploaded edit").await;
    let skill = crate::sync::sse_client::install_replaces_local_edit(
        r#"{"installation_id":"x","skill_id":"cat","version":"1.0.0","replace_local_edit":true}"#,
    )
    .unwrap();
    assert!(crate::managed_paths::local_edits::mark_branch_cleared(
        &f.state, &skill
    ));
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "my prompt"
    );
    // an event without the field is routine
    assert!(crate::sync::sse_client::install_replaces_local_edit(
        r#"{"installation_id":"x","skill_id":"cat","version":"1.0.0"}"#
    )
    .is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_typed_after_the_order_is_kept_and_uploaded() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("first edit").await;
    assert_eq!(f.order_snapshot("2999-01-01T00:00:00Z").len(), 1);
    // the person keeps typing before the install runs
    fs::write(dir.join("prompts/p.md"), "newer edit").unwrap();
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "newer edit"
    );
    // the next scan uploads it as a branch of its own; the old order no longer covers it
    f.cycle().await;
    assert!(f.snapshot_events("branch").is_empty());
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "newer edit"
    );
    assert!(!crate::managed_paths::local_edits::branch_cleared_for_current(&f.state, "cat"));
}

/// The order is given at `order`; the server stored the branch at `stored`. The
/// device clock (real now, 2026) is nowhere near either: ahead of the 2020 pair,
/// behind the 2030 pair. Returns the edit text left on disk.
async fn standing_order_result(stored: Option<&str>, order: &str) -> String {
    let mut f = Fx::new().await;
    f.stored_at = stored.map(str::to_string);
    let dir = f.edit_and_upload("the edit").await;
    f.order_snapshot(order);
    f.install_1_0_0().await;
    fs::read_to_string(dir.join("prompts/p.md")).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn the_order_is_judged_in_server_time_whatever_the_device_clock_says() {
    // device clock ahead of the server's time (orders in 2020): real discard applies
    assert_eq!(
        standing_order_result(Some("2020-06-01T11:50:00Z"), "2020-06-01T12:00:00Z").await,
        "my prompt"
    );
    // device clock ahead: an edit stored after the order survives
    assert_eq!(
        standing_order_result(Some("2020-06-01T12:10:00Z"), "2020-06-01T12:00:00Z").await,
        "the edit"
    );
    // device clock behind (orders in 2030): real discard applies
    assert_eq!(
        standing_order_result(Some("2030-06-01T11:50:00Z"), "2030-06-01T12:00:00Z").await,
        "my prompt"
    );
    // device clock behind: an edit stored after the order survives
    assert_eq!(
        standing_order_result(Some("2030-06-01T12:10:00Z"), "2030-06-01T12:00:00Z").await,
        "the edit"
    );
    // no stored_at from the backend: the order applies to the uploaded tree
    assert_eq!(
        standing_order_result(None, "2030-06-01T12:00:00Z").await,
        "my prompt"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn an_approved_change_request_installs_the_new_version_but_never_over_a_newer_edit() {
    let mut f = Fx::new().await;
    let dir = f.edit_and_upload("the approved edit").await;
    let approved = |f: &Fx| {
        let record: crate::sync::sse_client::InstallationRecord = serde_json::from_str(
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"cat","version":"1.1.0","state":"installed","authorship":"catalog","branch_state":"none"}"#,
        )
        .unwrap();
        crate::sync::reconciler::build_derived_events_blocking(vec![record], &f.state)
    };
    // the approved version contains the uploaded edit: it may be installed
    assert_eq!(approved(&f).len(), 1);
    // an edit typed since is not in the approved version: nothing is installed over it
    fs::write(dir.join("prompts/p.md"), "typed after the upload").unwrap();
    assert!(approved(&f).is_empty());
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "typed after the upload"
    );
}

// ── A portal-saved edit reaches the device (B2) ──────────────────────────────

const PORTAL_VERSION: &str = "1.0.0+local.abc123.def456789012";

impl Fx {
    /// What the backend serves for a portal-saved edit: the compiled artifact
    /// keeps the SKILL.md version of the tree it was saved from (`1.0.0`), while
    /// the version row and the install event carry the branch string.
    fn portal_cskill(&self, text: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        let files: [(&str, &[u8]); 2] = [
            (
                "bundle/SKILL.md",
                b"---\nname: cat\ndescription: d\nmetadata:\n  scenery:\n    version: 1.0.0\n    publisher: acme\n---\noriginal",
            ),
            ("bundle/prompts/p.md", text.as_bytes()),
        ];
        for (name, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            builder.append_data(&mut h, name, body).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    /// Mock the registry for the branch version: metadata, download, status PATCH.
    async fn mock_portal_edit(&mut self, text: &str) -> Vec<mockito::Mock> {
        use sha2::{Digest, Sha256};
        let bytes = self.portal_cskill(text);
        let sha = hex::encode(Sha256::digest(&bytes));
        let url = self.server.url();
        let meta = format!(
            r#"{{"skill_id":"cat","version":"{PORTAL_VERSION}","download_url":"{url}/artifacts/skills/cat/v.cskill?sig=1","sha256":"{sha}","size_bytes":{}}}"#,
            bytes.len()
        );
        vec![
            self.server
                .mock(
                    "GET",
                    "/skills/cat/versions/1.0.0%2Blocal.abc123.def456789012",
                )
                .with_status(200)
                .with_body(meta)
                .expect(1)
                .create_async()
                .await,
            self.server
                .mock("GET", "/artifacts/skills/cat/v.cskill?sig=1")
                .with_status(200)
                .with_body(bytes)
                .expect(1)
                .create_async()
                .await,
            self.server
                .mock("PATCH", mockito::Matcher::Any)
                .with_status(200)
                .with_body("{}")
                .create_async()
                .await,
        ]
    }

    async fn install_portal_edit(&self) -> anyhow::Result<()> {
        let state = Arc::clone(&self.state);
        crate::sync::reconciler::install_verified_version(
            uuid::Uuid::nil(),
            "cat",
            PORTAL_VERSION,
            &state,
            &self.server.url(),
            Some(&ManagedPathsPusher::new(&state)),
        )
        .await
    }

    fn portal_record(
        &self,
        version: &str,
        branch_state: &str,
    ) -> crate::sync::sse_client::InstallationRecord {
        serde_json::from_str(&format!(
            r#"{{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"cat","version":"{version}","state":"installed","authorship":"catalog","branch_state":"{branch_state}","base_version":"1.0.0"}}"#
        ))
        .unwrap()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_portal_saved_edit_lands_runs_and_is_not_downloaded_or_uploaded_again() {
    let mut f = Fx::new().await;
    std::env::set_var("SCENERY_INSECURE_UNSIGNED", "1");
    f.drift_sink().await;
    let dir = f.push("cat", false);
    f.registry_copy();
    let mocks = f.mock_portal_edit("typed in the portal").await;

    f.install_portal_edit().await.unwrap();

    // the edit is what runs and what Claude Code sees
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "typed in the portal"
    );
    mocks[0].assert_async().await;
    mocks[1].assert_async().await;
    // what the daemon recorded for the install
    let active: String = f
        .conn()
        .query_row(
            "SELECT active_version FROM installed_skills WHERE skill_id = 'cat'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, PORTAL_VERSION, "the version the backend delivered");
    // the catalog copy of 1.0.0 is not overwritten by the edit
    let versions = f.state.root_dir.join("skills/cat/versions");
    assert_eq!(
        fs::read_to_string(versions.join("1.0.0/prompts/p.md").as_std_path()).unwrap(),
        "my prompt"
    );
    assert!(versions.join(PORTAL_VERSION).is_dir());
    // the drift scan does not see the delivered files as an edit: no upload
    let upload = f
        .server
        .mock("POST", mockito::Matcher::Regex("local-version".into()))
        .expect(0)
        .create_async()
        .await;
    f.cycle().await;
    f.cycle().await;
    upload.assert_async().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "typed in the portal"
    );
    // the next snapshot (row: the branch version, installed) derives nothing
    let events = crate::sync::reconciler::build_derived_events_blocking(
        vec![f.portal_record(PORTAL_VERSION, "branch")],
        &f.state,
    );
    assert!(events.is_empty(), "no re-download loop: {events:?}");
    std::env::remove_var("SCENERY_INSECURE_UNSIGNED");
}

#[cfg(unix)]
#[tokio::test]
async fn discarding_a_portal_saved_edit_puts_the_catalog_version_back() {
    let mut f = Fx::new().await;
    std::env::set_var("SCENERY_INSECURE_UNSIGNED", "1");
    f.drift_sink().await;
    let dir = f.push("cat", false);
    f.registry_copy();
    let _mocks = f.mock_portal_edit("typed in the portal").await;
    f.install_portal_edit().await.unwrap();
    // the order: install 1.0.0 again (restore_edit); the version is local, so it is a flip
    f.install_1_0_0().await;
    assert_eq!(
        fs::read_to_string(dir.join("prompts/p.md")).unwrap(),
        "my prompt"
    );
    // byte for byte the approved version's files (no marker or extras compared)
    let approved = f.state.root_dir.join("skills/cat/versions/1.0.0");
    for name in ["SKILL.md", "prompts/p.md"] {
        assert_eq!(
            fs::read(dir.join(name)).unwrap(),
            fs::read(approved.join(name).as_std_path()).unwrap(),
            "{name}"
        );
    }
    let live: std::collections::BTreeSet<String> = ["SKILL.md", "prompts"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let names: std::collections::BTreeSet<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    assert_eq!(names, live, "no leftover files from the edit");
    std::env::remove_var("SCENERY_INSECURE_UNSIGNED");
}

// ── put_back takes the hash the drift report itself carried (F3) ─────────────

impl Fx {
    /// `current_hash` of the newest report item for `slug`, as the backend got it.
    fn reported_hash(&self, slug: &str) -> String {
        let reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
        reports
            .iter()
            .rev()
            .flat_map(|r| r["events"].as_array().cloned().unwrap_or_default())
            .find(|e| e["slug"] == slug && !e["current_hash"].as_str().unwrap_or("").is_empty())
            .map(|e| e["current_hash"].as_str().unwrap_or("").to_string())
            .expect("a report item with a hash")
    }

    /// An edit with extra files, a nested folder and an executable, moved aside.
    async fn moved_aside_with_extras(&mut self) -> (PathBuf, String) {
        self.set_mode("approve_required");
        self.drift_sink().await;
        self.branch_upload_ok().await;
        let dir = self.push("cat", false);
        fs::write(dir.join("prompts/p.md"), "approved edit").unwrap();
        fs::create_dir_all(dir.join("deep/er/still")).unwrap();
        fs::write(dir.join("deep/er/still/n.txt"), "nested").unwrap();
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::write(dir.join("notes.md"), "root note").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                dir.join("scripts/run.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        self.cycle().await;
        assert!(!dir.exists(), "moved aside");
        let hash = self.reported_hash("cat");
        (dir, hash)
    }
}

#[cfg(unix)]
#[tokio::test]
async fn put_back_with_exactly_the_hash_from_the_report_restores_every_file() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fx::new().await;
    let (dir, hash) = f.moved_aside_with_extras().await;
    let copy = f.quarantine_copy("cat");
    let before = tree_of(&copy);
    assert_eq!(hash, before, "the report carries the whole-tree hash");

    crate::managed_paths::put_back::put_back(&f.state, "cat", "skill", Some(&hash)).unwrap();

    assert_eq!(tree_of(&dir), before);
    assert_eq!(
        fs::read_to_string(dir.join("deep/er/still/n.txt")).unwrap(),
        "nested"
    );
    assert_eq!(
        fs::read_to_string(dir.join("notes.md")).unwrap(),
        "root note"
    );
    let mode = fs::metadata(dir.join("scripts/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "executable bit kept");
    for scan in 1..=2 {
        assert_eq!(f.cycle().await.drifted, 0, "scan {scan} is clean");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_copy_changed_after_it_was_moved_aside_is_not_put_back() {
    let mut f = Fx::new().await;
    let (dir, hash) = f.moved_aside_with_extras().await;
    let copy = f.quarantine_copy("cat");
    fs::write(copy.join("deep/er/still/n.txt"), "changed in quarantine").unwrap();

    let err = crate::managed_paths::put_back::put_back(&f.state, "cat", "skill", Some(&hash))
        .unwrap_err();
    assert!(format!("{err:#}").contains("changed"), "{err:#}");
    assert!(!dir.exists(), "nothing was put back");
    assert!(copy.exists(), "the copy is kept");
}

// ── Keep on an edited MCP entry: the report and the check use one hash ───────

impl Fx {
    /// An MCP entry `fs` in the home's `.claude.json` with a marker that
    /// differs from it (the person edited the entry).
    fn edited_mcp_entry(&self, entry: serde_json::Value) -> PathBuf {
        let claude_json = self.home.join(".claude.json");
        fs::write(
            &claude_json,
            serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": entry}})).unwrap(),
        )
        .unwrap();
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO managed_path_markers \
                 (path, kind, slug, installation_id, source_sha256, migrated_at) \
                 VALUES (?1, 'mcp', 'fs', NULL, 'old', 'now')",
                [format!("{}:fs", claude_json.display())],
            )
            .unwrap();
        claude_json
    }

    async fn keep(&self, hash: &str) -> anyhow::Result<()> {
        crate::managed_paths::drift::handle_drift_resolution_for(
            Arc::clone(&self.state),
            self.server.url(),
            "drift-1".to_string(),
            "fs".to_string(),
            "mcp".to_string(),
            "accept_local".to_string(),
            crate::managed_paths::drift::DriftResolutionExtras {
                current_hash: Some(hash.to_string()),
                failure_ack: false,
            },
        )
        .await
    }
}

#[tokio::test]
async fn keep_of_an_edited_mcp_entry_accepts_the_hash_the_report_carried() {
    let mut f = Fx::new().await;
    f.set_mode("approve_required");
    f.drift_sink().await;
    f.edited_mcp_entry(serde_json::json!({"command": "npx", "args": ["-y", "x"]}));
    f.cycle().await;
    let reported = f.reported_hash("fs");
    f.keep(&reported)
        .await
        .expect("one edit, reported once, is accepted");
    // The same decision again, after more scans, still matches: the hash is stable.
    f.cycle().await;
    assert_eq!(f.reported_hash("fs"), reported);
}

#[tokio::test]
async fn a_resolution_for_an_entry_this_computer_does_not_have_sends_no_ack_and_no_error() {
    let mut f = Fx::new().await;
    let ack = f
        .server
        .mock("POST", Matcher::Regex("/applied$".into()))
        .expect(0)
        .create_async()
        .await;
    f.keep("anything").await.expect("quiet no-op");
    ack.assert_async().await;
}
