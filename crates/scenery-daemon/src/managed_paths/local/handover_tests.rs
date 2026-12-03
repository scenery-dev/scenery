//! Hand-over of free-mode skills to sync, against a mock backend and a fake
//! `$HOME`. As in `authoring_tests`, the registry version is seeded on disk
//! (`skills/<slug>/versions/<v>`, a different "COMPILED body" `SKILL.md`), so
//! no signed download is needed while the install, marker and rows are the
//! production code. Nothing touches the real home.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::super::super::auto_manage::get_attempt;
use super::super::super::conversion::Conversion;
use super::super::super::marker::{marker_provenance, ORIGIN_AUTO_MANAGED};
use super::super::super::ENV_MUTEX;
use super::super::tests::snapshot;
use super::super::{
    disable_skill, enable_skill_under_runner, manage_skill, remove_skill, restore_all,
    LocalOutcome, SkillSource,
};
use super::*;
use mockito::{Mock, Server, ServerGuard};
use scenery_core::{
    local_state, restore_journal::RestoreJournal, skill_tree::survey, state::AutoManagePolicy,
};
use std::collections::BTreeMap;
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
    prev_home: Option<std::ffi::OsString>,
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
        let prev_home = std::env::var_os("HOME");
        let prev_killswitch = std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        std::env::set_var("HOME", &home);
        std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        let server = Server::new_async().await;
        Self {
            _tmp: tmp,
            home,
            state,
            server,
            prev_home,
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
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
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

/// `snapshot` of `dir` without the sidecar.
fn content(dir: &Path) -> BTreeMap<String, String> {
    let mut s = snapshot(dir);
    s.remove(SIDECAR);
    s
}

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
    assert_eq!(
        fs::canonicalize(&link).unwrap(),
        fs::canonicalize(&canonical).unwrap()
    );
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
