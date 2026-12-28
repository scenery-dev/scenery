//! Hand-over of free-mode skills to sync, against a mock backend and a fake
//! `$HOME`. As in `authoring_tests`, the registry version is seeded on disk
//! (`skills/<slug>/versions/<v>`, a different "COMPILED body" `SKILL.md`), so
//! no signed download is needed while the install, marker and rows are the
//! production code. Nothing touches the real home.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]
// Windows: most tests here build free-mode skills with the Unix-only free-mode
// helpers (`super::super::tests`), so their imports go unused there.
#![cfg_attr(windows, allow(unused_imports, dead_code))]

use super::super::super::auto_manage::get_attempt;
use super::super::super::conversion::Conversion;
use super::super::super::marker::{marker_provenance, ORIGIN_AUTO_MANAGED};
use super::super::super::ENV_MUTEX;
#[cfg(unix)]
use super::super::tests::snapshot;
use super::super::{
    disable_skill, enable_skill_under_runner, install_market_skill, manage_skill,
    project_synced_version, remove_skill, restore_all, LocalOutcome, MarketInstallRequest,
    SkillSource, SyncedInstall,
};
use super::*;
use mockito::{Mock, Server, ServerGuard};
use scenery_core::{
    local_state, restore_journal::RestoreJournal, skill_tree::survey, state::AutoManagePolicy,
};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::{fs, io::Read};

const UUID: &str = "11111111-2222-3333-4444-555555555555";
const INSTALLATION: &str = "8b3f6b8a-6e1e-4f39-9b8a-000000000001";

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    server: ServerGuard,
    home_override: Option<scenery_core::home::HomeOverride>,
    prev_killswitch: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    async fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prev_killswitch = std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let server = Server::new_async().await;
        Self {
            _tmp: tmp,
            home,
            state,
            server,
            home_override,
            prev_killswitch,
            _lock: lock,
        }
    }

    fn url(&self) -> String {
        self.server.url()
    }

    /// Signed in, paired, and the org has auto-management on.
    fn login(&self) {
        self.login_to(&self.url());
    }

    fn login_to(&self, url: &str) {
        scenery_core::auth::save_tokens(&self.state, url, "tok", "refresh").unwrap();
        self.state.set_sync_state("device_id", "dev-1").unwrap();
        self.policy(true);
    }

    fn policy(&self, on: bool) {
        self.state
            .cache_auto_manage_policy(&AutoManagePolicy {
                auto_manage_skills: on,
                auto_submit_mcp: true,
            })
            .unwrap();
    }

    fn agents(&self, slug: &str) -> PathBuf {
        self.home.join(".agents/skills").join(slug)
    }

    fn claude(&self, slug: &str) -> PathBuf {
        self.home.join(".claude/skills").join(slug)
    }

    fn root(&self) -> PathBuf {
        self.state.root_dir.as_std_path().to_path_buf()
    }

    fn conn(&self) -> Connection {
        Connection::open(&self.state.db_path).unwrap()
    }

    #[cfg(unix)]
    /// A skill the user wrote in `~/.claude/skills/<slug>`, managed by free
    /// mode, and old enough not to be deferred.
    fn free_mode(&self, slug: &str, extra: fn(&Path)) {
        let dir = self.claude(slug);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {slug}\ndescription: \"Use when testing\"\n---\n\nUSER body\n"),
        )
        .unwrap();
        extra(&dir);
        let r = manage_skill(
            &self.state,
            &self.home,
            slug,
            &[SkillSource {
                id: format!("skill:claude:{slug}"),
                path: dir,
                expected_hash: None,
            }],
            None,
        );
        assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
        age(&self.agents(slug));
    }

    fn seed_registry_version(&self, slug: &str, version: &str) {
        let v = self
            .root()
            .join("skills")
            .join(slug)
            .join("versions")
            .join(version);
        fs::create_dir_all(&v).unwrap();
        fs::write(
            v.join("SKILL.md"),
            format!("---\nname: {slug}\ndescription: \"Use when testing\"\nmetadata:\n  scenery:\n    version: {version}\n---\n\nCOMPILED body\n"),
        )
        .unwrap();
    }

    fn register(&mut self, idempotent: bool) -> Mock {
        self.server
            .mock("POST", "/runner/skills/register")
            .match_header("authorization", "Bearer tok")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(managed_body("a", idempotent))
    }

    fn row(&self, slug: &str) -> local_state::LocalItem {
        local_state::get(&self.conn(), &format!("skill:shared:{slug}"))
            .unwrap()
            .unwrap()
    }

    fn marker(&self, slug: &str) -> Provenance {
        marker_provenance(&self.conn(), &self.agents(slug).to_string_lossy())
    }

    fn sidecar_origin(&self, slug: &str) -> Option<String> {
        let t = fs::read_to_string(self.agents(slug).join(SIDECAR)).ok()?;
        let v: serde_json::Value = serde_json::from_str(&t).ok()?;
        v.get("origin").and_then(|o| o.as_str()).map(str::to_owned)
    }

    fn journal_len(&self) -> usize {
        RestoreJournal::for_state(&self.state)
            .read_all()
            .unwrap()
            .len()
    }

    fn backups(&self) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                out.push(e.path().strip_prefix(base).unwrap().display().to_string());
                if e.file_type().unwrap().is_dir() {
                    walk(&e.path(), base, out);
                }
            }
        }
        let b = self.root().join("restore-backups");
        walk(&b, &b, &mut out);
        out.sort();
        out
    }

    /// Every `local_items` row, marker row and `sync_state` key.
    fn rows(&self) -> Vec<String> {
        let conn = self.conn();
        let mut out = Vec::new();
        for r in local_state::list(&conn).unwrap() {
            out.push(format!("{r:?}"));
        }
        let mut st = conn
            .prepare("SELECT path, origin, skill_id, tree_hash, source_sha256 FROM managed_path_markers ORDER BY path")
            .unwrap();
        let m = st
            .query_map([], |r| {
                Ok(format!(
                    "{:?}",
                    (
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?
                    )
                ))
            })
            .unwrap();
        out.extend(m.map(Result::unwrap));
        let mut st = conn
            .prepare("SELECT key FROM sync_state WHERE key LIKE 'local_handover%' OR key LIKE 'auto_manage_owner%'")
            .unwrap();
        out.extend(
            st.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap),
        );
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM installed_skills", [], |r| r.get(0))
            .unwrap();
        out.push(format!("installed_skills={n}"));
        out
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        drop(self.home_override.take());
        if let Some(v) = &self.prev_killswitch {
            std::env::set_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER", v);
        }
    }
}

fn managed_body(slug: &str, idempotent: bool) -> String {
    serde_json::json!({
        "outcome": "managed", "mode": "manage", "reason": null,
        "skill_id": format!("ns~{slug}"),
        "skill_uuid": UUID,
        "owner_namespace": "ns", "version": "1.0.0",
        "installation_id": INSTALLATION,
        "installation_state": "desired", "idempotent": idempotent,
        "scan": {"verdict": "clean", "decision": "accept", "findings": []},
        "errors": [], "files": []
    })
    .to_string()
}

#[cfg(unix)]
/// Every entry under `dir` (not following links) three hours old.
fn age(dir: &Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
    fn walk(p: &Path, old: std::time::SystemTime) {
        let m = fs::symlink_metadata(p).unwrap();
        if m.file_type().is_symlink() {
            // The link itself, not its target.
            let secs = old.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as libc::time_t;
            let tv = [libc::timeval {
                tv_sec: secs,
                tv_usec: 0,
            }; 2];
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: a valid C string and two initialised timevals.
            assert_eq!(unsafe { libc::lutimes(c.as_ptr(), tv.as_ptr()) }, 0);
            return;
        }
        if m.is_dir() {
            for e in fs::read_dir(p).unwrap().flatten() {
                walk(&e.path(), old);
            }
        }
        fs::File::open(p).unwrap().set_modified(old).unwrap();
    }
    walk(dir, old);
}

#[cfg(unix)]
/// `snapshot` of `dir` without the sidecar.
fn content(dir: &Path) -> BTreeMap<String, String> {
    let mut s = snapshot(dir);
    s.remove(SIDECAR);
    s
}

#[cfg(unix)]
/// The tree a user ends up with: dot-files, `.git`, `node_modules`, a secret
/// file and an executable script.
fn rich(dir: &Path) {
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(dir.join("node_modules/x")).unwrap();
    fs::write(dir.join("node_modules/x/y.js"), "module.exports = 1;\n").unwrap();
    fs::write(dir.join(".DS_Store"), [0u8, 1, 2]).unwrap();
    fs::write(dir.join(".env"), "TOKEN=not-a-real-one\n").unwrap();
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    fs::set_permissions(
        dir.join("scripts/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
}

fn plain(_: &Path) {}

#[cfg(unix)]
/// A fresh sign-in has no cached policy: the first discoveries POST brings it,
/// and the hand-over of that same tick must see it.
#[tokio::test]
async fn first_tick_hands_over_free_mode_skills() {
    let mut env = Env::new().await;
    scenery_core::auth::save_tokens(&env.state, &env.url(), "tok", "refresh").unwrap();
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    for slug in ["a", "b"] {
        env.free_mode(slug, plain);
        env.seed_registry_version(slug, "1.0.0");
    }
    assert!(env.state.cached_auto_manage_policy().is_none());
    // Something discoverable, so the tick uploads (free-mode rows are not).
    let extra = env.claude("extra");
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("SKILL.md"), "---\nname: extra\n---\nbody\n").unwrap();
    age(&extra);
    let post = env
        .server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [], "deduped": [], "directives": [],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .create();
    let reg = env.register(false).expect(2).create();

    let client = reqwest::Client::new();
    crate::managed_paths::discoveries::run_once_with(Arc::clone(&env.state), env.url(), &client)
        .await
        .unwrap();

    post.assert();
    reg.assert();
    for slug in ["a", "b"] {
        assert_eq!(env.row(slug).state, "synced", "{slug}");
    }
}

#[cfg(unix)]
/// Only free-mode skills (never discovered): the tick still POSTs an empty
/// batch to learn the policy, then hands over.
#[tokio::test]
async fn first_tick_hands_over_when_nothing_is_discoverable() {
    let mut env = Env::new().await;
    scenery_core::auth::save_tokens(&env.state, &env.url(), "tok", "refresh").unwrap();
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    for slug in ["a", "b"] {
        env.free_mode(slug, plain);
        env.seed_registry_version(slug, "1.0.0");
    }
    assert!(env.state.cached_auto_manage_policy().is_none());
    let post = env
        .server
        .mock("POST", "/portal/managed-paths/discoveries")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"items": []}),
        ))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [], "deduped": [], "directives": [],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .expect(1)
        .create();
    let reg = env.register(false).expect(2).create();

    let client = reqwest::Client::new();
    crate::managed_paths::discoveries::run_once_with(Arc::clone(&env.state), env.url(), &client)
        .await
        .unwrap();

    post.assert();
    reg.assert();
    for slug in ["a", "b"] {
        assert_eq!(env.row(slug).state, "synced", "{slug}");
    }
}

#[cfg(unix)]
/// A policy cached by a previous sign-in ("off") is forgotten with the
/// identity, so the next sign-in's first tick fetches the policy and hands over.
#[tokio::test]
async fn a_stale_off_policy_from_a_previous_sign_in_does_not_block_first_tick_handover() {
    let mut env = Env::new().await;
    scenery_core::auth::save_tokens(&env.state, &env.url(), "tok", "refresh").unwrap();
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    for slug in ["a", "b"] {
        env.free_mode(slug, plain);
        env.seed_registry_version(slug, "1.0.0");
    }
    env.policy(false);
    scenery_core::auth::forget_identity(&env.state).unwrap();
    let post = env
        .server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "accepted": [], "deduped": [], "directives": [],
                "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
            })
            .to_string(),
        )
        .expect(1)
        .create();
    let reg = env.register(false).expect(2).create();

    let client = reqwest::Client::new();
    crate::managed_paths::discoveries::run_once_with(Arc::clone(&env.state), env.url(), &client)
        .await
        .unwrap();

    post.assert();
    reg.assert();
    for slug in ["a", "b"] {
        assert_eq!(env.row(slug).state, "synced", "{slug}");
    }
}

/// No free-mode rows and nothing discoverable: no network call at all.
#[tokio::test]
async fn a_tick_with_nothing_to_do_makes_no_network_call() {
    let mut env = Env::new().await;
    scenery_core::auth::save_tokens(&env.state, &env.url(), "tok", "refresh").unwrap();
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    let post = env
        .server
        .mock("POST", "/portal/managed-paths/discoveries")
        .expect(0)
        .create();
    let client = reqwest::Client::new();
    crate::managed_paths::discoveries::run_once_with(Arc::clone(&env.state), env.url(), &client)
        .await
        .unwrap();
    post.assert();
}

#[cfg(unix)]
#[tokio::test]
async fn hands_over_without_touching_files() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", rich);
    env.seed_registry_version("a", "1.0.0");
    let m = env.register(false).expect(1).create();
    let canonical = env.agents("a");
    let before = content(&canonical);
    let journal = env.journal_len();
    let backups = env.backups();

    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s.handed_over, 1, "{s:?}");

    assert_eq!(content(&canonical), before, "the user's tree changed");
    assert_eq!(
        env.sidecar_origin("a").as_deref(),
        Some(ORIGIN_AUTO_MANAGED)
    );
    let side: serde_json::Value =
        serde_json::from_slice(&fs::read(canonical.join(SIDECAR)).unwrap()).unwrap();
    assert_eq!(side["skill_id"], "ns~a");
    let prov = env.marker("a");
    assert_eq!(prov.origin.as_deref(), Some(ORIGIN_AUTO_MANAGED));
    assert_eq!(prov.skill_id.as_deref(), Some("ns~a"));
    assert_eq!(prov.skill_uuid.as_deref(), Some(UUID));
    assert_eq!(prov.tree_hash, Some(survey(&canonical).unwrap().tree_hash));
    assert_eq!(env.row("a").state, local_state::STATE_SYNCED);
    assert_eq!(env.journal_len(), journal, "a journal entry was added");
    assert_eq!(env.backups(), backups, "a backup was taken");
    let link = env.claude("a");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(scenery_core::path_key::same_place(
        &scenery_core::path_key::canonical(&link).unwrap(),
        &scenery_core::path_key::canonical(&canonical).unwrap()
    ));
    let active: String = env
        .conn()
        .query_row(
            "SELECT active_version FROM installed_skills WHERE skill_id = 'a'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, "1.0.0");
    assert!(is_handover_version(&env.state, "a", "1.0.0"));
    assert!(!is_handover_version(&env.state, "a", "1.0.1"));
    assert_eq!(env.state.skill_local_name("ns~a"), "a");
}

#[cfg(unix)]
#[tokio::test]
async fn pack_drops_noise_but_disk_keeps_it() {
    let env = Env::new().await;
    env.free_mode("a", rich);
    let canonical = env.agents("a");
    let gz = scenery_core::pack::pack_dir_to_tar_gz_no_links(&canonical).unwrap();
    let mut names = Vec::new();
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(&gz[..]));
    for e in ar.entries().unwrap() {
        let mut e = e.unwrap();
        names.push(e.path().unwrap().display().to_string());
        let mut sink = Vec::new();
        e.read_to_end(&mut sink).unwrap();
    }
    let has = |n: &str| names.iter().any(|x| x.trim_start_matches("./") == n);
    assert!(has("SKILL.md"), "{names:?}");
    assert!(has("scripts/run.sh"), "{names:?}");
    for gone in [".git/HEAD", ".DS_Store", ".env"] {
        assert!(!has(gone), "{gone} was packed: {names:?}");
        assert!(canonical.join(gone).exists(), "{gone} left the disk");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn second_tick_registers_nothing() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let m = env.register(false).expect(1).create();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    let s = run_handover_tick(&env.state, &env.url()).await;
    assert_eq!(s, HandoverSummary::default());
    m.assert();
}

#[tokio::test]
async fn no_free_mode_data_is_a_no_op() {
    let mut env = Env::new().await;
    env.login();
    let any = env
        .server
        .mock("POST", mockito::Matcher::Any)
        .expect(0)
        .create();
    let get = env
        .server
        .mock("GET", mockito::Matcher::Any)
        .expect(0)
        .create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    assert_eq!(s, HandoverSummary::default());
    any.assert();
    get.assert();
    assert!(
        !env.root().join("skill-removal.lock").exists(),
        "the command lock was taken with nothing to hand over"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn handover_skips_market_installed_skill() {
    let mut env = Env::new().await;
    env.login();
    let snap = env.root().join("snap/mk");
    fs::create_dir_all(&snap).unwrap();
    fs::write(
        snap.join("SKILL.md"),
        "---\nname: mk\ndescription: \"Use when testing\"\n---\n\nbody\n",
    )
    .unwrap();
    let hash = survey(&snap).unwrap().tree_hash;
    let r = install_market_skill(
        &env.state,
        &env.home,
        &MarketInstallRequest {
            item_id: "market:o/r:skill:mk",
            repo: "o/r",
            commit: "0123456789abcdef0123456789abcdef01234567",
            install_name: "mk",
            staged_from: &snap,
            expected_hash: &hash,
            accept_findings: false,
            part_of: None,
        },
    );
    assert_eq!(
        r.result,
        crate::market::MarketOutcome::Installed,
        "{}",
        r.message
    );
    age(&env.agents("mk"));
    let any = env
        .server
        .mock("POST", mockito::Matcher::Any)
        .expect(0)
        .create();
    let get = env
        .server
        .mock("GET", mockito::Matcher::Any)
        .expect(0)
        .create();
    let rows = env.rows();
    let s = run_handover_tick(&env.state, &env.url()).await;
    assert_eq!(s, HandoverSummary::default());
    any.assert();
    get.assert();
    assert_eq!(env.row("mk").state, "managed");
    assert_eq!(env.rows(), rows);
    assert_eq!(env.marker("mk").origin.as_deref(), Some("local_managed"));
}

#[cfg(unix)]
#[tokio::test]
async fn offline_changes_nothing() {
    let env = Env::new().await;
    let dead = "http://127.0.0.1:9";
    env.login_to(dead);
    env.free_mode("a", plain);
    let home = snapshot(&env.home);
    let rows = env.rows();

    let s = run_handover_tick(&env.state, dead).await;
    assert_eq!(s.failed, 1, "{s:?}");
    assert_eq!(snapshot(&env.home), home);
    assert_eq!(env.rows(), rows);
    let a = get_attempt(&env.state, "a", &env.agents("a").to_string_lossy()).unwrap();
    assert_eq!(a.status, "failed");
    assert!(a.next_try_at > scenery_core::timefmt::now_unix());
    // Backing off: the next tick does not try again.
    let s = run_handover_tick(&env.state, dead).await;
    assert_eq!(s.failed, 0, "{s:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn crash_after_registration_is_idempotent() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let first = env.register(false).expect(1).create();
    let home = snapshot(&env.home);
    let rows = env.rows();
    let hooks = HandoverHooks {
        crash: |st| st == HandoverStage::AfterRegister,
        after_register: |_| {},
        in_register: || {},
    };
    run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    first.assert();
    assert_eq!(snapshot(&env.home), home);
    assert_eq!(env.rows(), rows);
    assert_eq!(env.row("a").state, "managed");

    env.server.reset();
    let again = env.register(true).expect(1).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    again.assert();
    assert_eq!(s.handed_over, 1, "{s:?}");
    assert_eq!(env.row("a").state, "synced");
    assert_eq!(env.marker("a").skill_id.as_deref(), Some("ns~a"));
}

#[cfg(unix)]
/// A crash after each local write: the next tick converges, the user's tree
/// is the same throughout, and nothing is registered once the rows say
/// `synced`.
#[tokio::test]
async fn crash_after_each_local_write_converges() {
    for (stage, registers_again) in [
        (HandoverStage::AfterLocalName, true),
        (HandoverStage::AfterInstall, true),
        (HandoverStage::AfterCommit, false),
        (HandoverStage::AfterSidecar, false),
    ] {
        let mut env = Env::new().await;
        env.login();
        env.free_mode("a", rich);
        env.seed_registry_version("a", "1.0.0");
        let canonical = env.agents("a");
        let before = content(&canonical);
        let first = env.register(false).expect(1).create();
        let hooks = HandoverHooks {
            crash: match stage {
                HandoverStage::AfterLocalName => |s| s == HandoverStage::AfterLocalName,
                HandoverStage::AfterInstall => |s| s == HandoverStage::AfterInstall,
                HandoverStage::AfterCommit => |s| s == HandoverStage::AfterCommit,
                _ => |s| s == HandoverStage::AfterSidecar,
            },
            after_register: |_| {},
            in_register: || {},
        };
        run_handover_tick_with(&env.state, &env.url(), &hooks).await;
        first.assert();
        assert_eq!(content(&canonical), before, "{stage:?}");
        if registers_again {
            assert_eq!(env.row("a").state, "managed", "{stage:?}");
            assert!(env.marker("a").is_local_managed(), "{stage:?}");
        }
        env.server.reset();
        let again = env
            .register(true)
            .expect(usize::from(registers_again))
            .create();
        run_handover_tick(&env.state, &env.url()).await;
        again.assert();
        assert_eq!(content(&canonical), before, "{stage:?}");
        assert_eq!(env.row("a").state, "synced", "{stage:?}");
        assert_eq!(
            env.sidecar_origin("a").as_deref(),
            Some(ORIGIN_AUTO_MANAGED)
        );
        assert_eq!(env.marker("a").skill_id.as_deref(), Some("ns~a"));
        let n: i64 = env
            .conn()
            .query_row("SELECT COUNT(*) FROM installed_skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "{stage:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn crash_after_commit_finishes_the_sidecar() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let m = env.register(false).expect(1).create();
    let hooks = HandoverHooks {
        crash: |st| st == HandoverStage::AfterCommit,
        after_register: |_| {},
        in_register: || {},
    };
    run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    assert_eq!(env.row("a").state, "synced");
    assert_eq!(env.sidecar_origin("a").as_deref(), Some("local_managed"));

    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s.finished, 1, "{s:?}");
    assert_eq!(s.handed_over, 0, "{s:?}");
    assert_eq!(
        env.sidecar_origin("a").as_deref(),
        Some(ORIGIN_AUTO_MANAGED)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn edit_during_registration_defers() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).expect(1).create();
    let hooks = HandoverHooks {
        crash: |_| false,
        after_register: |dir| fs::write(dir.join("new.md"), "written while registering").unwrap(),
        in_register: || {},
    };
    let s = run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    assert_eq!(s.deferred, 1, "{s:?}");
    assert_eq!(s.handed_over, 0, "{s:?}");
    assert_eq!(env.row("a").state, "managed");
    assert!(env.marker("a").is_local_managed());
    assert_eq!(env.sidecar_origin("a").as_deref(), Some("local_managed"));
    assert_eq!(
        fs::read_to_string(env.agents("a").join("new.md")).unwrap(),
        "written while registering"
    );
    assert!(!is_handover_version(&env.state, "a", "1.0.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn disabled_skill_waits_until_enabled() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let r = disable_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    let none = env.register(false).expect(0).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    none.assert();
    assert_eq!(s.handed_over, 0);
    assert!(env.root().join("disabled/a").is_dir());
    assert_eq!(env.row("a").state, "disabled");

    let r = enable_skill_under_runner(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    age(&env.agents("a"));
    env.server.reset();
    let m = env.register(false).expect(1).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s.handed_over, 1, "{s:?}");
    assert_eq!(env.row("a").state, "synced");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_inside_is_held() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", |d| symlink("SKILL.md", d.join("alias.md")).unwrap());
    let canonical = env.agents("a");
    let before = snapshot(&canonical);
    let m = env.register(false).expect(0).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s.held, 1, "{s:?}");
    assert_eq!(snapshot(&canonical), before);
    assert!(env.marker("a").is_local_managed());
    assert_eq!(env.row("a").state, "managed");
    let a = get_attempt(&env.state, "a", &canonical.to_string_lossy()).unwrap();
    assert_eq!(a.status, "held");
    assert_eq!(a.reason.as_deref(), Some("contains_symlink"));
    // Listed for the user (`scenery doctor`).
    assert!(
        crate::managed_paths::auto_manage::attention_list(&env.state)
            .iter()
            .any(|x| x.slug == "a")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn org_auto_manage_off_does_nothing() {
    let mut env = Env::new().await;
    env.login();
    env.policy(false);
    env.free_mode("a", plain);
    let m = env.register(false).expect(0).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s, HandoverSummary::default());
    assert_eq!(env.row("a").state, "managed");
}

#[cfg(unix)]
#[tokio::test]
async fn unauthorized_stops_the_tick() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.free_mode("b", plain);
    let m = env
        .server
        .mock("POST", "/runner/skills/register")
        .with_status(401)
        .with_body(r#"{"code":"unauthorized","message":"no"}"#)
        .expect(1)
        .create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert!(s.unauthorized, "{s:?}");
    assert_eq!(env.row("a").state, "managed");
    assert_eq!(env.row("b").state, "managed");
}

#[cfg(unix)]
#[tokio::test]
async fn removed_rows_and_off_plugins_untouched() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    let r = remove_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    local_state::upsert(
        &env.conn(),
        &local_state::LocalItem {
            id: "plugin:claude-code:demo@acme".into(),
            kind: "plugin".into(),
            slug: "demo@acme".into(),
            state: "off".into(),
            canonical_path: None,
            original_paths: vec![],
            prev_value: Some("true".into()),
            changed_at: "2026-12-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    let home = snapshot(&env.home);
    let rows = env.rows();
    let m = env.register(false).expect(0).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s, HandoverSummary::default());
    assert_eq!(snapshot(&env.home), home);
    assert_eq!(env.rows(), rows);
}

#[cfg(unix)]
#[tokio::test]
async fn install_of_the_handover_version_writes_nothing() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    let canonical = env.agents("a");
    let before = snapshot(&canonical);

    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::parse_str(INSTALLATION).unwrap(),
        "a",
        "1.0.0",
        &env.state,
        &env.url(),
        Some(&pusher),
    )
    .await
    .unwrap();
    assert_eq!(snapshot(&canonical), before);
    assert!(fs::read_to_string(canonical.join("SKILL.md"))
        .unwrap()
        .contains("USER body"));
    assert_eq!(
        crate::managed_paths::projection_outcome::read_since(
            &env.state,
            "a",
            time::OffsetDateTime::UNIX_EPOCH
        )
        .unwrap(),
        Some(crate::managed_paths::projection_outcome::ProjectionOutcome::Ok)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_after_handover_returns_current_content() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    fs::write(env.agents("a").join("SKILL.md"), "EDITED after hand-over\n").unwrap();

    let report = restore_all(&env.state, &env.home);
    assert!(
        report
            .results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{:?}",
        report.results
    );
    let back = env.claude("a");
    assert!(fs::symlink_metadata(&back).unwrap().is_dir());
    assert_eq!(
        fs::read_to_string(back.join("SKILL.md")).unwrap(),
        "EDITED after hand-over\n"
    );
    assert!(!back.join(SIDECAR).exists());
    assert!(fs::symlink_metadata(env.agents("a")).is_err());
    assert_eq!(env.marker("a"), Provenance::default());
    let n: i64 = env
        .conn()
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0);
    assert!(local_state::list(&env.conn()).unwrap().is_empty());
    assert!(!is_handover_version(&env.state, "a", "1.0.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn disable_and_remove_refuse_synced() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    let home = snapshot(&env.home);
    let rows = env.rows();
    for r in [
        disable_skill(&env.state, &env.home, "skill:shared:a"),
        remove_skill(&env.state, &env.home, "skill:shared:a"),
    ] {
        assert_eq!(r.result, LocalOutcome::Refused, "{}", r.message);
        assert_eq!(
            r.message,
            "This skill syncs with your organization now; manage it in Scenery."
        );
    }
    assert_eq!(snapshot(&env.home), home);
    assert_eq!(env.rows(), rows);
}

#[cfg(unix)]
#[tokio::test]
async fn enable_under_runner_leaves_daemon_conversions_alone() {
    let env = Env::new().await;
    env.free_mode("a", plain);
    let r = disable_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    // The daemon is converting `b` right now.
    fs::create_dir_all(env.agents("b")).unwrap();
    fs::write(env.agents("b").join("SKILL.md"), "b").unwrap();
    let c = Conversion::begin(&env.root(), "b", &env.agents("b")).unwrap();
    fs::write(c.staging().join("SKILL.md"), "b staged").unwrap();
    let staging = c.staging().to_path_buf();
    let intent = env.root().join("conversions-in-progress/b.json");
    assert!(intent.exists());

    let r = enable_skill_under_runner(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Enabled, "{}", r.message);
    assert!(intent.exists(), "the daemon's conversion was rolled back");
    assert!(staging.exists(), "the daemon's staging dir was removed");
    drop(c);
}

#[cfg(unix)]
/// Daemon start-up recovery leaves a free-mode conversion (a `scenery local`
/// manage cut short) to free mode; the hand-over pass, holding the command
/// lock, undoes it the way the next free-mode command would.
#[tokio::test]
async fn daemon_start_leaves_free_mode_conversions_to_free_mode() {
    let env = Env::new().await;
    let dead = "http://127.0.0.1:9";
    env.login_to(dead);
    env.free_mode("a", plain);
    fs::create_dir_all(env.agents("x")).unwrap();
    fs::write(env.agents("x").join("SKILL.md"), "x original").unwrap();
    let c = Conversion::begin_with(&env.root(), "x", &env.agents("x"), true).unwrap();
    fs::write(c.staging().join("SKILL.md"), "half").unwrap();
    let staging = c.staging().to_path_buf();
    drop(c); // the `scenery local` process dies here
    let intent = env.root().join("conversions-in-progress/x.json");

    let report = crate::managed_paths::recover_interrupted_conversions(&env.state);
    assert!(report.rolled_back.is_empty(), "{report:?}");
    assert!(intent.exists());
    assert!(staging.exists());

    run_handover_tick(&env.state, dead).await;
    assert!(!intent.exists());
    assert!(!staging.exists());
    assert_eq!(
        fs::read_to_string(env.agents("x").join("SKILL.md")).unwrap(),
        "x original"
    );
}

#[cfg(unix)]
/// The step-11 transaction is where every free-mode guard lets go: before it
/// the skill is free mode's, after it an ordinary private skill.
#[tokio::test]
async fn guards_let_go_exactly_at_the_commit() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    let owned = |env: &Env| {
        let conn = env.conn();
        (
            crate::managed_paths::marker::free_mode_owns_slug(&conn, "a"),
            crate::managed_paths::marker::is_local_managed_path(&conn, &env.agents("a")),
        )
    };
    let hooks = HandoverHooks {
        crash: |st| st == HandoverStage::AfterInstall,
        after_register: |_| {},
        in_register: || {},
    };
    run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    assert_eq!(
        owned(&env),
        (true, true),
        "free mode let go before the commit"
    );

    run_handover_tick(&env.state, &env.url()).await;
    assert_eq!(env.row("a").state, "synced");
    assert_eq!(owned(&env), (false, false), "free mode still holds it");
    // Tracked by its `auto_managed` marker row: never rediscovered.
    let found = crate::managed_paths::discoveries::collect_discoveries(
        &[
            env.home.join(".agents/skills"),
            env.home.join(".claude/skills"),
        ],
        &env.state,
    );
    assert!(found.iter().all(|i| i.slug != "a"), "{found:?}");
}

// ── Fix round 1 ──────────────────────────────────────────────────────────────

#[cfg(unix)]
/// Hand `a` over (`rich` tree) and return the canonical path.
async fn handed_over(env: &mut Env) -> PathBuf {
    env.login();
    env.free_mode("a", rich);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    env.agents("a")
}

/// Edits the hash baseline never sees: `.git`, a secret-named file, a noise
/// file and `node_modules`.
fn edit_outside_the_baseline(canonical: &Path) {
    fs::write(canonical.join(".git/HEAD"), "ref: refs/heads/feature\n").unwrap();
    fs::write(canonical.join(".env"), "TOKEN=newer-not-real\n").unwrap();
    fs::write(canonical.join(".DS_Store"), [9u8, 9, 9]).unwrap();
    fs::write(canonical.join("node_modules/x/z.js"), "new\n").unwrap();
}

#[cfg(unix)]
/// C1: a revoke or `scenery skill uninstall` of a handed-over skill takes a
/// full backup first; restore brings every byte back.
#[tokio::test]
async fn teardown_after_handover_keeps_every_byte() {
    for how in ["revoke", "uninstall"] {
        let mut env = Env::new().await;
        let canonical = handed_over(&mut env).await;
        edit_outside_the_baseline(&canonical);
        let before = content(&canonical);
        match how {
            "revoke" => {
                let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
                pusher.remove_skill_for_revoke("a").unwrap();
            }
            _ => {
                crate::managed_paths::own_uninstall::uninstall_projection_detailed(
                    &env.state, "ns~a",
                )
                .unwrap();
            }
        }
        assert!(fs::symlink_metadata(&canonical).is_err(), "{how}");
        assert_eq!(env.row("a").state, "removed", "{how}");
        assert!(!is_handover_version(&env.state, "a", "1.0.0"), "{how}");

        let report = restore_all(&env.state, &env.home);
        assert!(
            report
                .results
                .iter()
                .all(|r| r.result == LocalOutcome::Restored),
            "{how}: {:?}",
            report.results
        );
        assert_eq!(content(&env.claude("a")), before, "{how}");
    }
}

#[cfg(unix)]
/// C1: when the backup cannot be taken, the tree is not removed.
#[tokio::test]
async fn teardown_without_a_backup_keeps_the_tree() {
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    let before = snapshot(&canonical);
    let backups = env.root().join("restore-backups");
    let aside = env.root().join("restore-backups.aside");
    scenery_core::fs_retry::rename(&backups, &aside).unwrap();
    fs::write(&backups, "not a folder").unwrap();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    assert!(pusher.remove_skill_for_revoke("a").is_err());
    assert_eq!(snapshot(&canonical), before);
    assert_eq!(env.row("a").state, "synced");
    fs::remove_file(&backups).unwrap();
    scenery_core::fs_retry::rename(&aside, &backups).unwrap();
}

#[cfg(unix)]
/// I1: a hard-coded key in the tree holds the skill; nothing is uploaded.
#[tokio::test]
async fn secret_in_the_tree_is_held() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", |d| {
        fs::create_dir_all(d.join("scripts")).unwrap();
        fs::write(
            d.join("scripts/deploy.sh"),
            format!("curl -H 'token ghp_{}'\n", "a".repeat(36)),
        )
        .unwrap();
    });
    let canonical = env.agents("a");
    let before = snapshot(&canonical);
    let m = env.register(false).expect(0).create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert_eq!(s.held, 1, "{s:?}");
    assert_eq!(snapshot(&canonical), before);
    assert!(env.marker("a").is_local_managed());
    let a = get_attempt(&env.state, "a", &canonical.to_string_lossy()).unwrap();
    assert_eq!(a.reason.as_deref(), Some("secrets_detected"));
    assert!(
        crate::managed_paths::auto_manage::attention_list(&env.state)
            .iter()
            .any(|x| x.slug == "a")
    );
}

#[cfg(unix)]
/// I2 (a): after a revoke, reinstalling the handed-over version writes it.
#[tokio::test]
async fn reinstall_after_revoke_writes_the_skill() {
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    pusher.remove_skill_for_revoke("a").unwrap();
    assert!(fs::symlink_metadata(&canonical).is_err());
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::parse_str(INSTALLATION).unwrap(),
        "a",
        "1.0.0",
        &env.state,
        &env.url(),
        Some(&pusher),
    )
    .await
    .unwrap();
    assert!(fs::read_to_string(canonical.join("SKILL.md"))
        .unwrap()
        .contains("COMPILED body"));
}

#[cfg(unix)]
/// I2 (b) and the edit path: an edit uploads as private version 1.0.1, whose
/// install writes nothing over the user's tree; a rollback to the handed-over
/// 1.0.0 puts back the files the user had at hand-over (never the registry's
/// compiled SKILL.md), after a backup of the tree it replaces.
#[tokio::test]
async fn edit_then_rollback_never_writes_the_compiled_copy() {
    let mut env = Env::new().await;
    let prev_settle = std::env::var_os("SCENERY_LOCAL_EDIT_SETTLE_SECS");
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
    let canonical = handed_over(&mut env).await;
    let original = fs::read(canonical.join("SKILL.md")).unwrap();

    // The edit, uploaded by drift as an own private version.
    fs::write(
        canonical.join("SKILL.md"),
        "---\nname: a\ndescription: \"Use when testing\"\n---\n\nUSER edit v2\n",
    )
    .unwrap();
    let up = env
        .server
        .mock("POST", "/runner/skills/ns~a/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"outcome":"stored","skill_id":"ns~a","authorship":"own","branch_state":"own","version":"1.0.1","version_id":"vid-1","head_version":"1.0.1","conflict":false,"update_available":false,"scan":{"verdict":"clean"}}"#)
        .expect(1)
        .create();
    let _patch = env
        .server
        .mock("PATCH", mockito::Matcher::Any)
        .with_status(200)
        .with_body("{}")
        .create();
    let stats = crate::managed_paths::drift::DriftScanner::new(Arc::clone(&env.state), env.url())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();
    up.assert();
    assert_eq!(stats.drifted, 1);
    let edited = content(&canonical);

    // The registry's copy of 1.0.1 is compiled; installing it writes nothing.
    let v = env.root().join("skills/a/versions/1.0.1");
    fs::create_dir_all(&v).unwrap();
    fs::write(v.join("SKILL.md"), "---\nname: a\n---\n\nCOMPILED 1.0.1\n").unwrap();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    let install = |version: &'static str| {
        let (state, url, pusher) = (Arc::clone(&env.state), env.url(), pusher.clone());
        async move {
            crate::sync::reconciler::install_verified_version(
                uuid::Uuid::parse_str(INSTALLATION).unwrap(),
                "a",
                version,
                &state,
                &url,
                Some(&pusher),
            )
            .await
            .unwrap()
        }
    };
    install("1.0.1").await;
    assert_eq!(
        content(&canonical),
        edited,
        "1.0.1 was written over the user's tree"
    );
    let rows: Vec<(String, String)> = env
        .conn()
        .prepare("SELECT skill_id, active_version FROM installed_skills")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, vec![("a".to_string(), "1.0.1".to_string())]);
    assert_eq!(env.state.skill_local_name("ns~a"), "a");
    assert!(fs::symlink_metadata(env.agents("ns~a")).is_err());
    assert!(!is_handover_version(&env.state, "a", "1.0.0"));

    // Rollback to the handed-over version.
    install("1.0.0").await;
    let now = fs::read(canonical.join("SKILL.md")).unwrap();
    assert_eq!(
        now, original,
        "the rollback did not put the user's SKILL.md back"
    );
    for f in [".git/HEAD", ".env", "node_modules/x/y.js", "scripts/run.sh"] {
        assert!(canonical.join(f).exists(), "{f} was lost");
    }
    // The 1.0.1 tree it replaced is backed up.
    let kept = RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|e| e.backup_path)
        .any(|b| {
            fs::read_to_string(Path::new(&b).join("SKILL.md"))
                .is_ok_and(|t| t.contains("USER edit v2"))
        });
    assert!(kept, "the replaced tree was not backed up");
    assert!(is_handover_version(&env.state, "a", "1.0.0"));
    assert_eq!(
        env.marker("a").tree_hash,
        Some(survey(&canonical).unwrap().tree_hash),
        "the baseline does not name the tree on disk"
    );
    match prev_settle {
        Some(v) => std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", v),
        None => std::env::remove_var("SCENERY_LOCAL_EDIT_SETTLE_SECS"),
    }
}

static LOCK_STATE: std::sync::Mutex<Option<AppState>> = std::sync::Mutex::new(None);
static REMOVED_WHILE_REGISTERING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
/// I3: the command lock is not held across the registration call: a skill
/// removal (which takes it, blocking) completes while the backend is busy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_completes_while_registering() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    *LOCK_STATE.lock().unwrap() = Some((*env.state).clone());
    REMOVED_WHILE_REGISTERING.store(false, std::sync::atomic::Ordering::SeqCst);
    let m = env
        .server
        .mock("POST", "/runner/skills/register")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body_from_request(|_| {
            let st = LOCK_STATE.lock().unwrap().clone().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let r = crate::managed_paths::ManagedPathsPusher::new(&st).remove_skill("other");
                let _ = tx.send(r.is_ok());
            });
            let done = rx.recv_timeout(std::time::Duration::from_secs(5));
            REMOVED_WHILE_REGISTERING.store(done == Ok(true), std::sync::atomic::Ordering::SeqCst);
            managed_body("a", false).into_bytes()
        })
        .expect(1)
        .create();
    let s = run_handover_tick(&env.state, &env.url()).await;
    m.assert();
    assert!(
        REMOVED_WHILE_REGISTERING.load(std::sync::atomic::Ordering::SeqCst),
        "a removal had to wait for the hand-over"
    );
    assert_eq!(s.handed_over, 1, "{s:?}");
    *LOCK_STATE.lock().unwrap() = None;
}

#[cfg(unix)]
/// I4: the registry id maps to the folder as soon as the backend registered,
/// so an Install for it never makes a second folder, even when the commit
/// is deferred.
#[tokio::test]
async fn name_is_recorded_before_a_deferred_commit() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).expect(1).create();
    let hooks = HandoverHooks {
        crash: |_| false,
        after_register: |dir| fs::write(dir.join("new.md"), "edited").unwrap(),
        in_register: || {},
    };
    let s = run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    assert_eq!(s.deferred, 1, "{s:?}");
    assert_eq!(env.state.skill_local_name("ns~a"), "a");

    let canonical = env.agents("a");
    let before = snapshot(&canonical);
    let event = crate::sync::reconciler::localize_skill_names(
        crate::sync::sse_client::SyncEvent::Install {
            installation_id: uuid::Uuid::parse_str(INSTALLATION).unwrap(),
            skill_id: "ns~a".into(),
            version: "1.0.0".into(),
            source: None,
        },
        &env.state,
    );
    let crate::sync::sse_client::SyncEvent::Install { skill_id, .. } = event else {
        panic!("not an install")
    };
    assert_eq!(skill_id, "a");
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::parse_str(INSTALLATION).unwrap(),
        &skill_id,
        "1.0.0",
        &env.state,
        &env.url(),
        Some(&pusher),
    )
    .await
    .unwrap();
    assert!(fs::symlink_metadata(env.agents("ns~a")).is_err());
    assert!(fs::symlink_metadata(env.claude("ns~a")).is_err());
    assert_eq!(snapshot(&canonical), before);
}

#[cfg(unix)]
/// M2/M3: with nothing left to hand over (everything synced, held and
/// unchanged, or turned off) a tick takes no lock and does no recovery.
#[tokio::test]
async fn nothing_to_hand_over_takes_no_lock() {
    let mut env = Env::new().await;
    let _ = handed_over(&mut env).await;
    env.free_mode("held", |d| symlink("SKILL.md", d.join("alias.md")).unwrap());
    env.free_mode("off", plain);
    let r = disable_skill(&env.state, &env.home, "skill:shared:off");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    assert_eq!(run_handover_tick(&env.state, &env.url()).await.held, 1);

    let held =
        crate::managed_paths::marker::try_lock_skill_removal(env.state.db_path.as_std_path())
            .unwrap()
            .unwrap();
    let s = run_handover_tick(&env.state, &env.url()).await;
    assert_eq!(s, HandoverSummary::default(), "the tick wanted the lock");
    drop(held);
}

// ── Fix round 2 ──────────────────────────────────────────────────────────────

#[cfg(unix)]
/// N1, the race: an Install of the handed-over version is projected while the
/// row still says `managed` (nothing to project), then the hand-over commit
/// lands, then the push runs. The pusher, deciding under the command lock,
/// refuses: the user's SKILL.md is untouched.
#[tokio::test]
async fn commit_between_projection_and_push_is_refused() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", rich);
    env.seed_registry_version("a", "1.0.0");
    let _m = env.register(false).create();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    // The reconciler's projection, before the commit.
    assert_eq!(
        project_synced_version(&env.state, Some(&pusher), "a", "1.0.0"),
        SyncedInstall::NotSynced
    );
    // The commit lands.
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await.handed_over,
        1
    );
    let canonical = env.agents("a");
    let before = snapshot(&canonical);
    // The push of the registry copy, as `push_skill_to_claude` does it.
    let compiled = fs::read(env.root().join("skills/a/versions/1.0.0/SKILL.md")).unwrap();
    let err = pusher
        .push_skill_files("a", Some(INSTALLATION), &compiled, &[], false)
        .unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::HandedOverSkill>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(snapshot(&canonical), before);
}

#[cfg(unix)]
/// N1, fail-open: a check on a `synced` row that cannot be completed refuses
/// (never "not synced"), and the install writes nothing over the tree.
#[tokio::test]
async fn failed_checks_on_a_synced_row_refuse() {
    for cause in ["invalid row", "marker origin"] {
        let mut env = Env::new().await;
        let canonical = handed_over(&mut env).await;
        let key = canonical.to_string_lossy().to_string();
        match cause {
            "invalid row" => {
                let mut row = env.row("a");
                row.canonical_path = Some("/elsewhere/a".into());
                local_state::upsert(&env.conn(), &row).unwrap();
            }
            _ => {
                env.conn()
                    .execute(
                        "UPDATE managed_path_markers SET origin = NULL WHERE path = ?1",
                        [&key],
                    )
                    .unwrap();
            }
        }
        let before = snapshot(&canonical);
        let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
        assert!(
            matches!(
                project_synced_version(&env.state, Some(&pusher), "a", "1.0.1"),
                SyncedInstall::Refused(_)
            ),
            "{cause}"
        );
        let v = env.root().join("skills/a/versions/1.0.1");
        fs::create_dir_all(&v).unwrap();
        fs::write(v.join("SKILL.md"), "---\nname: a\n---\n\nCOMPILED 1.0.1\n").unwrap();
        crate::sync::reconciler::install_verified_version(
            uuid::Uuid::parse_str(INSTALLATION).unwrap(),
            "a",
            "1.0.1",
            &env.state,
            &env.url(),
            Some(&pusher),
        )
        .await
        .unwrap();
        assert_eq!(snapshot(&canonical), before, "{cause}");
    }
}

#[cfg(unix)]
/// A handed-over skill whose folder the user deleted: nothing for the tick to
/// do (no lock taken), and listed for `scenery doctor`.
#[tokio::test]
async fn deleted_synced_folder_is_nothing_to_do() {
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    scenery_core::fs_retry::remove_dir_all(&canonical).unwrap();
    fs::remove_file(env.claude("a")).unwrap();
    let held =
        crate::managed_paths::marker::try_lock_skill_removal(env.state.db_path.as_std_path())
            .unwrap()
            .unwrap();
    assert_eq!(
        run_handover_tick(&env.state, &env.url()).await,
        HandoverSummary::default()
    );
    drop(held);
    assert_eq!(
        super::super::synced_folders_missing(&env.state, &env.home),
        vec!["a".to_string()]
    );
}

#[cfg(unix)]
/// M4: a registration task that panics records a failed attempt (backoff).
#[tokio::test]
async fn register_task_panic_records_a_failed_attempt() {
    let mut env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    let m = env.register(false).expect(0).create();
    let hooks = HandoverHooks {
        crash: |_| false,
        after_register: |_| {},
        in_register: || panic!("simulated register task panic"),
    };
    let s = run_handover_tick_with(&env.state, &env.url(), &hooks).await;
    m.assert();
    assert_eq!(s.failed, 1, "{s:?}");
    let a = get_attempt(&env.state, "a", &env.agents("a").to_string_lossy()).unwrap();
    assert_eq!(a.status, "failed");
    assert!(a.next_try_at > scenery_core::timefmt::now_unix());
    assert_eq!(env.row("a").state, "managed");
}

// ── Fix round 3 ──────────────────────────────────────────────────────────────

#[cfg(unix)]
/// Hand `a` over, edit it and let drift upload the edit as own 1.0.1, which
/// is then installed (nothing written). Leaves a rollback to 1.0.0 to do.
async fn handed_over_then_edited(env: &mut Env) -> (PathBuf, Vec<u8>) {
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
    let canonical = handed_over(env).await;
    let original = fs::read(canonical.join("SKILL.md")).unwrap();
    fs::write(
        canonical.join("SKILL.md"),
        "---\nname: a\ndescription: \"Use when testing\"\n---\n\nUSER edit v2\n",
    )
    .unwrap();
    let _up = env
        .server
        .mock("POST", "/runner/skills/ns~a/versions/local")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"outcome":"stored","skill_id":"ns~a","authorship":"own","branch_state":"own","version":"1.0.1","version_id":"vid-1","head_version":"1.0.1","conflict":false,"update_available":false,"scan":{"verdict":"clean"}}"#)
        .create();
    let _patch = env
        .server
        .mock("PATCH", mockito::Matcher::Any)
        .with_status(200)
        .with_body("{}")
        .create();
    crate::managed_paths::drift::DriftScanner::new(Arc::clone(&env.state), env.url())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();
    std::env::remove_var("SCENERY_LOCAL_EDIT_SETTLE_SECS");
    let v = env.root().join("skills/a/versions/1.0.1");
    fs::create_dir_all(&v).unwrap();
    fs::write(v.join("SKILL.md"), "---\nname: a\n---\n\nCOMPILED 1.0.1\n").unwrap();
    install(env, "1.0.1").await.unwrap();
    (canonical, original)
}

async fn install(env: &Env, version: &str) -> anyhow::Result<()> {
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    crate::sync::reconciler::install_verified_version(
        uuid::Uuid::parse_str(INSTALLATION).unwrap(),
        "a",
        version,
        &env.state,
        &env.url(),
        Some(&pusher),
    )
    .await
}

fn hold_lock(env: &Env) -> fs::File {
    crate::managed_paths::marker::try_lock_skill_removal(env.state.db_path.as_std_path())
        .unwrap()
        .unwrap()
}

#[cfg(unix)]
/// A slug free mode only has a `removed` record of installs while the
/// command lock is held elsewhere (no lock is taken for it).
#[tokio::test]
async fn removed_row_slug_installs_while_the_lock_is_held() {
    let env = Env::new().await;
    env.login();
    env.free_mode("a", plain);
    let r = remove_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);
    env.seed_registry_version("a", "1.0.0");
    let held = hold_lock(&env);
    install(&env, "1.0.0").await.unwrap();
    drop(held);
    assert!(fs::read_to_string(env.agents("a").join("SKILL.md"))
        .unwrap()
        .contains("COMPILED body"));
}

#[cfg(unix)]
/// A slug with a `synced` row waits for the lock; still busy, the install
/// fails in the retried way (an error, not a refusal), and the next attempt,
/// with the lock free, puts the user's source back.
#[tokio::test]
async fn busy_lock_is_a_retryable_failure() {
    let mut env = Env::new().await;
    let (canonical, original) = handed_over_then_edited(&mut env).await;
    let edited = content(&canonical);
    let held = hold_lock(&env);
    let err = install(&env, "1.0.0").await.unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::FreeModeBusy>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(content(&canonical), edited);
    drop(held);
    install(&env, "1.0.0").await.unwrap();
    assert_eq!(fs::read(canonical.join("SKILL.md")).unwrap(), original);
}

static GATE_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
/// The lock the gate decides under is still held while the tree is written.
#[tokio::test]
async fn gate_holds_the_lock_across_the_write() {
    let mut env = Env::new().await;
    let (canonical, original) = handed_over_then_edited(&mut env).await;
    GATE_HELD.store(false, std::sync::atomic::Ordering::SeqCst);
    crate::managed_paths::pusher::set_before_write_hook(Some(|db: &Path| {
        let busy = crate::managed_paths::marker::try_lock_skill_removal(db)
            .unwrap()
            .is_none();
        GATE_HELD.store(busy, std::sync::atomic::Ordering::SeqCst);
    }));
    let r = install(&env, "1.0.0").await;
    crate::managed_paths::pusher::set_before_write_hook(None);
    r.unwrap();
    assert_eq!(fs::read(canonical.join("SKILL.md")).unwrap(), original);
    assert!(
        GATE_HELD.load(std::sync::atomic::Ordering::SeqCst),
        "the lock was released before the write"
    );
}

#[cfg(unix)]
/// A read the gate cannot complete (the database is locked) refuses in the
/// retried way and writes nothing.
#[tokio::test]
async fn locked_database_is_a_retryable_failure() {
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    let before = snapshot(&canonical);
    let blocker = env.conn();
    blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    let err = pusher
        .push_skill_files("a", None, b"---\nname: a\n---\nCOMPILED\n", &[], false)
        .unwrap_err();
    blocker.execute_batch("ROLLBACK").unwrap();
    assert!(
        err.downcast_ref::<crate::managed_paths::pusher::FreeModeBusy>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(snapshot(&canonical), before);
}

#[cfg(unix)]
/// The user deletes a handed-over skill: drift confirms it, the row becomes
/// `removed` with every backup kept, a later push installs the skill, and
/// restore gives the original back exactly once.
#[tokio::test]
async fn deleted_handed_over_skill_becomes_removed() {
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    let backups = env.backups();
    let journal = env.journal_len();
    let manage_backup = RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .find(|e| e.target_path == env.claude("a").to_string_lossy())
        .and_then(|e| e.backup_path)
        .unwrap();
    let original_tree = content(Path::new(&manage_backup));
    scenery_core::fs_retry::remove_dir_all(&canonical).unwrap();
    fs::remove_file(env.claude("a")).unwrap();
    let _any = env
        .server
        .mock("POST", mockito::Matcher::Any)
        .with_status(200)
        .with_body("{}")
        .create();
    crate::managed_paths::drift::DriftScanner::new(Arc::clone(&env.state), env.url())
        .unwrap()
        .run_cycle()
        .await
        .unwrap();
    assert_eq!(env.row("a").state, "removed");
    assert_eq!(env.backups(), backups);
    assert_eq!(env.journal_len(), journal);
    assert!(!env.root().join("handover-sources/a").exists());

    install(&env, "1.0.0").await.unwrap();
    assert!(fs::read_to_string(canonical.join("SKILL.md"))
        .unwrap()
        .contains("COMPILED body"));

    let report = restore_all(&env.state, &env.home);
    assert!(
        report
            .results
            .iter()
            .all(|r| r.result == LocalOutcome::Restored),
        "{:?}",
        report.results
    );
    let mut copies = 0;
    let claude = env.claude("a");
    if fs::symlink_metadata(&claude).is_ok_and(|m| m.is_dir()) && content(&claude) == original_tree
    {
        copies += 1;
    }
    if let Ok(rd) = fs::read_dir(env.home.join("Scenery-restored")) {
        for e in rd.flatten() {
            if content(&e.path()) == original_tree {
                copies += 1;
            }
        }
    }
    assert_eq!(copies, 1, "{:?}", report);
}

#[cfg(unix)]
/// Task 4 carry-over: drift confirms the deletion of a handed-over skill
/// while another connection holds the write lock. The free-mode record
/// cannot be saved, so the deletion is not confirmed: the marker row stays
/// and the row stays `synced`. Once the lock is gone the next check makes
/// the row `removed` and confirms, so the row is never left `synced` with
/// its marker dropped.
#[tokio::test]
async fn deleted_handed_over_skill_retries_while_the_database_is_busy() {
    use crate::managed_paths::drift::{deletion_confirmed, DriftOutcome, DriftStatus};
    let mut env = Env::new().await;
    let canonical = handed_over(&mut env).await;
    scenery_core::fs_retry::remove_dir_all(&canonical).unwrap();
    fs::remove_file(env.claude("a")).unwrap();
    let outcome = DriftOutcome {
        slug: "a".into(),
        kind: "skill".into(),
        path: canonical.to_string_lossy().to_string(),
        expected_hash: String::new(),
        current_hash: None,
        status: DriftStatus::Deleted,
    };
    let marker_rows = |env: &Env| -> i64 {
        env.conn()
            .query_row(
                "SELECT COUNT(*) FROM managed_path_markers WHERE path = ?1",
                [canonical.to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap()
    };

    let holder = env.conn();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let confirmed = deletion_confirmed(&env.state, &outcome);
    holder.execute_batch("COMMIT").unwrap();
    drop(holder);

    assert!(
        !confirmed,
        "a deletion whose record could not be saved is retried"
    );
    assert_eq!(env.row("a").state, STATE_SYNCED);
    assert_eq!(marker_rows(&env), 1, "the marker is kept for the retry");

    assert!(deletion_confirmed(&env.state, &outcome));
    assert_eq!(env.row("a").state, "removed");
    assert!(!env.root().join("handover-sources/a").exists());
}
