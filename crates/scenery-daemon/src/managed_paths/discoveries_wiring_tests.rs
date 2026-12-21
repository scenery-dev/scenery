//! Discovery wiring: classification in the report, the runner-version header,
//! directive/policy parsing, the suspicious check, and a full tick against a
//! mock backend.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::*;
use crate::managed_paths::ENV_MUTEX;
use mockito::{Matcher, Server};
use std::fs;

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    prev: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        Self {
            _tmp: tmp,
            home,
            state,
            prev,
            _lock: lock,
        }
    }
    fn agents(&self) -> PathBuf {
        self.home.join(".agents/skills")
    }
    fn skill(&self, root: &Path, slug: &str) -> PathBuf {
        let d = root.join(slug);
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {slug}\n---\nbody\n"),
        )
        .unwrap();
        d
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn the_report_carries_the_local_verdict_in_detail_and_convert_is_explicit() {
    let env = Env::new();
    env.skill(&env.agents(), "plain");
    let git = env.skill(&env.agents(), "devrepo");
    fs::create_dir_all(git.join(".git")).unwrap();
    let leaky = env.skill(&env.agents(), "leaky");
    fs::write(leaky.join(".env"), "A=1").unwrap();

    let items = collect_discoveries(&[env.agents()], &env.state);
    let by = |slug: &str| items.iter().find(|i| i.slug == slug).unwrap();
    assert_eq!(
        by("plain").detail,
        Some(serde_json::json!({"treatment": "convert"})),
        "convert is sent explicitly, so a released hold is cleared server-side"
    );
    let d = by("devrepo").detail.as_ref().unwrap();
    assert_eq!(
        (d["treatment"].as_str(), d["tracked_reason"].as_str()),
        (Some("track"), Some("git_tracked"))
    );
    let h = by("leaky").detail.as_ref().unwrap();
    assert_eq!(
        (h["treatment"].as_str(), h["hold_reason"].as_str()),
        (Some("hold"), Some("secrets_detected"))
    );

    // `local` never reaches the wire.
    let wire = serde_json::to_value(by("plain")).unwrap();
    assert!(wire.get("local").is_none());
    assert!(by("plain").local.as_ref().unwrap().treatment.is_convert());
    assert_eq!(by("plain").local.as_ref().unwrap().tree_hash.len(), 64);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn edited_auto_managed_and_catalog_skills_are_not_reported_suspicious() {
    use crate::managed_paths::ManagedPathsPusher;
    let env = Env::new();
    env.state
        .record_pending_auto_managed_takeover(
            "mine",
            &env.agents().join("mine").to_string_lossy(),
            "adam~mine",
            "u",
        )
        .unwrap();
    let pusher = ManagedPathsPusher::new(&env.state);
    pusher
        .push_skill("mine", None, b"---\nname: mine\n---\nv1", &[])
        .unwrap();
    pusher
        .push_skill("catalog", None, b"---\nname: catalog\n---\nv1", &[])
        .unwrap();

    // Both edited after Scenery wrote them.
    fs::write(
        env.agents().join("mine/SKILL.md"),
        "---\nname: mine\n---\nedited",
    )
    .unwrap();
    fs::write(
        env.agents().join("catalog/SKILL.md"),
        "---\nname: catalog\n---\nedited",
    )
    .unwrap();

    let items = collect_discoveries(&[env.agents()], &env.state);
    assert!(
        items.is_empty(),
        "a plain local edit is never suspicious or held: {:?}",
        items.iter().map(|i| &i.slug).collect::<Vec<_>>()
    );
}

#[test]
fn a_forged_marker_file_without_a_row_is_still_suspicious() {
    let env = Env::new();
    let d = env.skill(&env.agents(), "forged");
    fs::write(
        d.join(".scenery-managed.json"),
        r#"{"installation_id":"inst-1","slug":"forged"}"#,
    )
    .unwrap();
    let items = collect_discoveries(&[env.agents()], &env.state);
    assert_eq!(items.len(), 1);
    let det = items[0].detail.as_ref().unwrap();
    assert_eq!(det["suspicious"], true);
    assert_eq!(det["treatment"], "hold");
}

#[test]
fn two_noncanonical_sources_for_one_slug_are_both_reported_held() {
    let env = Env::new();
    let extra_a = env.home.join("a");
    let extra_b = env.home.join("b");
    env.skill(&extra_a, "twin");
    env.skill(&extra_b, "Twin");
    let items = collect_discoveries(&[extra_a, extra_b], &env.state);
    assert_eq!(items.len(), 2);
    for i in &items {
        assert_eq!(i.detail.as_ref().unwrap()["hold_reason"], "duplicate_slug");
    }
}

#[tokio::test]
async fn the_upload_sends_the_runner_version_and_parses_directives_and_policy() {
    let env = Env::new();
    env.skill(&env.agents(), "alpha");
    let items = collect_discoveries(&[env.agents()], &env.state);
    let mut server = Server::new_async().await;
    let m = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .match_header("x-scenery-runner-version", env!("CARGO_PKG_VERSION"))
        .match_header("authorization", "Bearer tok")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "directives": [{"discovery_id": "d1", "source_path": "/x", "action": "manage", "reason": "ok"},
                               {"discovery_id": "d2", "source_path": "/y", "action": "track", "reason": "r", "tracked_reason": "git_tracked"}],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": false},
                "upserted": 1
            })
            .to_string(),
        )
        .create();
    let http = reqwest::Client::new();
    let resp = post_discoveries(&items, None, &server.url(), &http, "tok")
        .await
        .unwrap()
        .response;
    m.assert();
    let dirs = resp.directives.unwrap();
    assert_eq!(dirs.len(), 2);
    assert_eq!(dirs[1].tracked_reason.as_deref(), Some("git_tracked"));
    assert_eq!(
        resp.policy,
        Some(scenery_core::state::AutoManagePolicy {
            auto_manage_skills: true,
            auto_submit_mcp: false
        })
    );
}

#[tokio::test]
async fn an_old_backend_body_with_no_directives_parses_to_nothing_to_do() {
    let env = Env::new();
    env.skill(&env.agents(), "alpha");
    let items = collect_discoveries(&[env.agents()], &env.state);
    let mut server = Server::new_async().await;
    let _m = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_body(r#"{"items": [], "upserted": 1}"#)
        .create();
    let resp = post_discoveries(&items, None, &server.url(), &reqwest::Client::new(), "tok")
        .await
        .unwrap()
        .response;
    assert!(resp.directives.is_none() && resp.policy.is_none());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// A whole tick: scan, report, directive back, upload, convert. One token read.
#[tokio::test]
async fn run_once_scans_reports_and_converts_from_the_directive() {
    let env = Env::new();
    let dir = env.skill(&env.agents(), "e2e-plain");
    // Make the skill old enough to not be deferred.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
    for p in [dir.join("SKILL.md"), dir.clone()] {
        let f = fs::File::open(&p).unwrap();
        f.set_modified(old).unwrap();
    }
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    let mut server = Server::new_async().await;
    scenery_core::auth::save_tokens(&env.state, &server.url(), "tok", "refresh").unwrap();

    // Registry version already local (the reconciler's reuse path).
    let v = env.state.root_dir.join("skills/e2e-plain/versions/0.1.0");
    fs::create_dir_all(v.as_std_path()).unwrap();
    fs::write(
        v.join("SKILL.md").as_std_path(),
        "---\nname: e2e-plain\nmetadata:\n  scenery:\n    version: 0.1.0\n---\nCOMPILED\n",
    )
    .unwrap();

    let src = dir.to_string_lossy().to_string();
    let disc = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .match_header("x-scenery-runner-version", Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [{"id": "d1", "kind": "skill", "slug": "e2e-plain"}],
                "directives": [{"discovery_id": "d1", "source_path": src, "action": "manage", "reason": "ok"}],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .create();
    let am = server
        .mock("POST", "/runner/skills/auto-manage")
        .match_header("authorization", "Bearer tok")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "outcome": "managed", "mode": "manage", "skill_id": "adam~e2e-plain",
                "skill_uuid": "u-9", "owner_namespace": "adam", "version": "0.1.0",
                "installation_id": "8b3f6b8a-6e1e-4f39-9b8a-000000000002",
                "installation_state": "desired", "idempotent": false,
                "scan": {"verdict": "ALLOW"}, "errors": [], "files": []
            })
            .to_string(),
        )
        .create();

    // `extra_roots()` is `~/.agents/skills` + `~/.pi/agent/skills`.
    let n = run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    assert_eq!(n, 1, "one item the backend saw for the first time");
    disc.assert();
    am.assert();
    let body = fs::read_to_string(dir.join("SKILL.md")).unwrap();
    assert!(
        body.contains("COMPILED"),
        "converted to the registry copy: {body}"
    );
    let marker: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join(".scenery-managed.json")).unwrap()).unwrap();
    assert_eq!(marker["origin"], "auto_managed");
    assert_eq!(
        env.state
            .cached_auto_manage_policy()
            .map(|p| p.auto_manage_skills),
        Some(true)
    );
}

// ── Upload only on change ────────────────────────────────────────────────────

/// A paired env with one old (settled) skill and a token for `url`.
fn paired_with_skill(env: &Env, url: &str, slug: &str) -> PathBuf {
    let dir = env.skill(&env.agents(), slug);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
    for p in [dir.join("SKILL.md"), dir.clone()] {
        fs::File::open(&p).unwrap().set_modified(old).unwrap();
    }
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    scenery_core::auth::save_tokens(&env.state, url, "tok", "refresh").unwrap();
    dir
}

/// A discovery endpoint answering "skip" for every skill: nothing left to do.
fn skip_all(server: &mut mockito::ServerGuard, src: &str, hits: usize) -> mockito::Mock {
    server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [], "deduped": [{"id": "d1", "kind": "skill", "slug": "s"}],
                "directives": [{"discovery_id": "d1", "source_path": src, "action": "skip", "reason": "dev_skill"}],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .expect(hits)
        .create()
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_unchanged_batch_is_uploaded_once_and_a_restart_does_not_resend_it() {
    let env = Env::new();
    let mut server = Server::new_async().await;
    let dir = paired_with_skill(&env, &server.url(), "quiet");
    let m = skip_all(&mut server, &dir.to_string_lossy(), 1);

    for _ in 0..3 {
        let n = run_once(Arc::clone(&env.state), server.url())
            .await
            .unwrap();
        assert_eq!(n, 0, "a re-sighting is not a new item");
    }
    // A daemon restart: a fresh state handle on the same state dir.
    let again = Arc::new(AppState::bootstrap_in(env.state.root_dir.clone()).unwrap());
    run_once(again, server.url()).await.unwrap();
    m.assert();
    assert!(load_upload_memo(&env.state).is_some());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_edit_or_a_new_skill_is_uploaded_on_the_next_tick() {
    let env = Env::new();
    let mut server = Server::new_async().await;
    let dir = paired_with_skill(&env, &server.url(), "edited");
    let m = skip_all(&mut server, &dir.to_string_lossy(), 3);

    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    fs::write(dir.join("SKILL.md"), "---\nname: edited\n---\nnew body\n").unwrap();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    env.skill(&env.agents(), "brand-new");
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    m.assert();
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_failed_upload_is_retried_every_tick_until_it_succeeds() {
    let env = Env::new();
    let mut server = Server::new_async().await;
    let dir = paired_with_skill(&env, &server.url(), "retry");
    let down = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(503)
        .expect(2)
        .create();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    down.assert();
    assert!(
        load_upload_memo(&env.state).is_none(),
        "a failure is never memoised"
    );
    down.remove();

    let up = skip_all(&mut server, &dir.to_string_lossy(), 1);
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    up.assert();
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_unchanged_batch_is_re_sent_once_the_refresh_interval_passed() {
    let env = Env::new();
    let mut server = Server::new_async().await;
    let dir = paired_with_skill(&env, &server.url(), "stale");
    let m = skip_all(&mut server, &dir.to_string_lossy(), 2);
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    let mut memo = load_upload_memo(&env.state).unwrap();
    memo.uploaded_at -= refresh_secs();
    env.state
        .set_sync_state(UPLOAD_MEMO_KEY, &serde_json::to_string(&memo).unwrap())
        .unwrap();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    m.assert();
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn work_left_for_auto_manage_keeps_the_batch_uploading() {
    let env = Env::new();
    let mut server = Server::new_async().await;
    let dir = paired_with_skill(&env, &server.url(), "pending");
    // "manage", but the auto-manage upload fails: the attempt backs off, the
    // tick is not settled, and the memo is not written.
    let disc = server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "directives": [{"discovery_id": "d1", "source_path": dir.to_string_lossy(), "action": "manage"}],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .expect(2)
        .create();
    let am = server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(500)
        .expect_at_least(1)
        .create();
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    assert!(load_upload_memo(&env.state).is_none());
    // Next tick re-sends (fresh directives); the failed attempt is backing
    // off, so it is skipped and that tick settles with a retry time.
    run_once(Arc::clone(&env.state), server.url())
        .await
        .unwrap();
    disc.assert();
    am.assert();
    let memo = load_upload_memo(&env.state).unwrap();
    let retry = memo.retry_at.expect("the backoff end is remembered");
    assert!(!upload_due(&env.state, &memo.fingerprint, retry - 1));
    assert!(upload_due(&env.state, &memo.fingerprint, retry));
}

#[test]
fn the_fingerprint_ignores_listing_order_but_not_content_or_identity() {
    let item = |slug: &str, hash: &str| DiscoveryItem {
        kind: "skill".into(),
        slug: slug.into(),
        source_path: format!("/h/.agents/skills/{slug}"),
        canonical_hash: hash.into(),
        detail: None,
        local: None,
    };
    let a = vec![item("a", "1"), item("b", "2")];
    let b = vec![item("b", "2"), item("a", "1")];
    let fp = |v: &[DiscoveryItem], dev: &str, user: &str| {
        batch_fingerprint(v, Some(dev), "https://r", Some(user))
    };
    assert_eq!(fp(&a, "d", "u"), fp(&b, "d", "u"));
    assert_ne!(
        fp(&a, "d", "u"),
        fp(&[item("a", "1"), item("b", "3")], "d", "u")
    );
    assert_ne!(fp(&a, "d", "u"), fp(&a, "d2", "u"));
    assert_ne!(fp(&a, "d", "u"), fp(&a, "d", "u2"));
}

// ── Free-mode skills are never discovered ─────────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn free_mode_rows_are_never_discovered() {
    use crate::managed_paths::local::{self, LocalOutcome};
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "alpha");
    fm::free_mode_skill(&env, "beta");
    let conn = env.conn();
    let agents = env.home.join(".agents/skills");
    let roots = vec![agents.clone(), env.home.join(".claude/skills")];

    // The `enable` window: the tree is back, the marker row is not yet.
    conn.execute(
        "DELETE FROM managed_path_markers WHERE path = ?1",
        [agents.join("alpha").to_string_lossy()],
    )
    .unwrap();
    // A removed skill whose name the user then created again.
    let r = local::remove_skill(&env.state, &env.home, "skill:shared:beta");
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    fs::create_dir_all(agents.join("beta")).unwrap();
    fs::write(
        agents.join("beta/SKILL.md"),
        "---\nname: beta\ndescription: new\n---\nnew body\n",
    )
    .unwrap();

    let items = collect_discoveries_in(&conn, &roots);
    let slugs: Vec<&str> = items
        .iter()
        .filter(|i| i.kind == "skill")
        .map(|i| i.slug.as_str())
        .collect();
    assert!(
        !slugs.contains(&"alpha"),
        "free-mode skill discovered: {slugs:?}"
    );
    assert!(
        slugs.contains(&"beta"),
        "re-created skill missing: {slugs:?}"
    );
}

// ── ~/.claude/skills: only state.db hides a skill ─────────────────────────────

/// In Claude Code's folder a marker file or a symlink hides nothing by
/// itself: only a `state.db` row does. A link is skipped only when it
/// resolves to a Scenery-managed copy, and never reported twice.
#[test]
fn claude_skills_root_hides_only_what_state_db_records() {
    let env = Env::new();
    let claude = env.home.join(".claude/skills");
    fs::create_dir_all(&claude).unwrap();
    // A marker file with no row.
    let marked = env.skill(&claude, "marked");
    fs::write(marked.join(".scenery-managed.json"), "").unwrap();
    // A link to a folder outside every root.
    let outside = env.skill(&env.home.join("dev"), "linked");
    std::os::unix::fs::symlink(&outside, claude.join("linked")).unwrap();
    // A link to an unmanaged copy in `~/.agents/skills` (scanned there).
    let plain = env.skill(&env.agents(), "plain");
    std::os::unix::fs::symlink(&plain, claude.join("plain")).unwrap();
    // A genuine managed copy and its Claude Code link.
    let pusher = crate::managed_paths::pusher::ManagedPathsPusher::new(&env.state);
    pusher
        .push_skill(
            "managed-one",
            Some("inst-1"),
            b"---\nname: managed-one\n---\nbody\n",
            &[],
        )
        .unwrap();
    assert!(fs::symlink_metadata(claude.join("managed-one"))
        .unwrap()
        .file_type()
        .is_symlink());

    let roots = vec![env.agents(), claude.clone()];
    let items = collect_discoveries(&roots, &env.state);
    let mut found: Vec<(String, String)> = items
        .iter()
        .filter(|i| i.kind == "skill")
        .map(|i| (i.slug.clone(), i.source_path.clone()))
        .collect();
    found.sort();
    let at = |p: &Path| p.to_string_lossy().into_owned();
    assert_eq!(
        found,
        vec![
            ("linked".to_string(), at(&claude.join("linked"))),
            ("marked".to_string(), at(&claude.join("marked"))),
            ("plain".to_string(), at(&env.agents().join("plain"))),
        ]
    );
    // The marker file without a row reads as suspicious (held), not hidden.
    let m = items.iter().find(|i| i.slug == "marked").unwrap();
    assert_eq!(
        m.detail.as_ref().unwrap()["suspicious_reason"],
        "unverified_managed_marker"
    );
}

// ── A FIFO or device file never stalls the scan ───────────────────────────────

#[cfg(unix)]
use crate::test_support::mkfifo;
use crate::test_support::within_5s;

/// A `SKILL.md` that is a FIFO or a link to `/dev/zero` makes that one skill
/// held `unreadable`; the scan returns at once and reports the others.
#[cfg(unix)]
#[test]
fn a_fifo_or_device_skill_md_is_held_unreadable_and_the_scan_goes_on() {
    let env = Env::new();
    let agents = env.agents();
    fs::create_dir_all(agents.join("piped")).unwrap();
    mkfifo(&agents.join("piped/SKILL.md"));
    fs::create_dir_all(agents.join("zeroed")).unwrap();
    std::os::unix::fs::symlink("/dev/zero", agents.join("zeroed/SKILL.md")).unwrap();
    env.skill(&agents, "fine");

    let state = Arc::clone(&env.state);
    let roots = vec![agents.clone()];
    let items = within_5s(move || collect_discoveries(&roots, &state));
    let mut found: Vec<(String, Option<String>)> = items
        .iter()
        .filter(|i| i.kind == "skill")
        .map(|i| {
            (
                i.slug.clone(),
                i.detail
                    .as_ref()
                    .and_then(|d| d.get("hold_reason"))
                    .and_then(|r| r.as_str())
                    .map(str::to_string),
            )
        })
        .collect();
    found.sort();
    assert_eq!(found[0].0, "fine");
    assert_eq!(
        &found[1..],
        &[
            ("piped".to_string(), Some("unreadable".to_string())),
            ("zeroed".to_string(), Some("unreadable".to_string())),
        ]
    );
}
