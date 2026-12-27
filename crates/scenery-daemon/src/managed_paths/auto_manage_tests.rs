//! Auto-manage orchestration against a mock backend and a fake `$HOME`.
//!
//! Installs go through the real `install_verified_version`; each test seeds the
//! registry version on disk first (`skills/<slug>/versions/<v>`), which is the
//! reconciler's "already local" path, so no signed artifact download is needed
//! while the conversion, marker, links and takeover are the production code.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use super::*;
use crate::managed_paths::{discoveries::collect_discoveries, ENV_MUTEX};
use mockito::{Matcher, Server, ServerGuard};
use scenery_core::state::AppState;
use std::{fs, path::Path, time::Duration};

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    server: ServerGuard,
    home_override: Option<scenery_core::home::HomeOverride>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Env {
    async fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let home_override = Some(scenery_core::home::HomeOverride::set(&home));
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        state.set_sync_state("device_id", "dev-1").unwrap();
        let server = Server::new_async().await;
        Self {
            _tmp: tmp,
            home,
            state,
            server,
            home_override,
            _lock: lock,
        }
    }

    fn agents(&self) -> PathBuf {
        self.home.join(".agents/skills")
    }
    fn claude(&self) -> PathBuf {
        self.home.join(".claude/skills")
    }
    fn pi(&self) -> PathBuf {
        self.home.join(".pi/agent/skills")
    }

    /// A user skill: `SKILL.md` (name == slug) plus `references/x.md`.
    fn user_skill(&self, root: &Path, slug: &str) -> PathBuf {
        let d = root.join(slug);
        fs::create_dir_all(d.join("references")).unwrap();
        fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {slug}\ndescription: mine\n---\nORIGINAL body\n"),
        )
        .unwrap();
        fs::write(d.join("references/x.md"), "my reference").unwrap();
        d
    }

    /// The version the registry would install (compiled: policy injected).
    fn seed_registry_version(&self, slug: &str, version: &str) {
        let v = self
            .state
            .root_dir
            .join("skills")
            .join(slug)
            .join("versions")
            .join(version);
        fs::create_dir_all(v.join("references").as_std_path()).unwrap();
        fs::write(
            v.join("SKILL.md").as_std_path(),
            format!("---\nname: {slug}\ndescription: mine\nmetadata:\n  scenery:\n    version: {version}\n---\nCOMPILED body\n"),
        )
        .unwrap();
        fs::write(v.join("references/x.md").as_std_path(), "my reference").unwrap();
    }

    fn ctx(&self, future_clock: bool) -> TickCtx {
        TickCtx {
            state: Arc::clone(&self.state),
            registry_url: self.server.url(),
            token: "tok".into(),
            device_id: "dev-1".into(),
            classify: ClassifyContext {
                canonical_root: Some(self.agents()),
                home: Some(self.home.clone()),
                now: future_clock
                    .then(|| std::time::SystemTime::now() + Duration::from_secs(86_400)),
                canonical_index: None,
                scan_facts: None,
            },
        }
    }

    fn scan(&self) -> Vec<DiscoveryItem> {
        collect_discoveries(
            &crate::managed_paths::discoveries::extra_roots(),
            &self.state,
        )
    }

    fn managed_response(
        &mut self,
        skill_id: &str,
        version: &str,
        mode: &str,
        expect: usize,
    ) -> mockito::Mock {
        let body = serde_json::json!({
            "outcome": "managed", "mode": mode, "reason": null,
            "skill_id": skill_id, "skill_uuid": "11111111-2222-3333-4444-555555555555",
            "owner_namespace": "adam", "version": version,
            "installation_id": if mode == "manage" { serde_json::json!("8b3f6b8a-6e1e-4f39-9b8a-000000000001") } else { serde_json::Value::Null },
            "installation_state": if mode == "manage" { "desired" } else { "none" },
            "idempotent": false,
            "scan": {"verdict": "ALLOW", "decision": "accept", "findings": []},
            "errors": [], "files": []
        });
        self.server
            .mock("POST", "/runner/skills/auto-manage")
            .match_header("authorization", "Bearer tok")
            .match_body(Matcher::Regex(format!("name=\"mode\"\r\n\r\n{mode}")))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body.to_string())
            .expect(expect)
            .create()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        drop(self.home_override.take());
    }
}

fn directive(path: &Path, action: &str) -> Directive {
    Directive {
        discovery_id: "disc-1".into(),
        source_path: path.to_string_lossy().to_string(),
        action: action.into(),
        reason: None,
        tracked_reason: None,
    }
}

fn on() -> Option<AutoManagePolicy> {
    Some(AutoManagePolicy {
        auto_manage_skills: true,
        auto_submit_mcp: true,
    })
}

fn response(directives: Vec<Directive>) -> DiscoveryResponse {
    DiscoveryResponse {
        directives: Some(directives),
        policy: on(),
    }
}

fn dir_names(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn marker_file(dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(dir.join(".scenery-managed.json")).unwrap()).unwrap()
}

// ── happy paths ─────────────────────────────────────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn converts_a_canonical_skill_in_place_with_provenance_backup_and_links() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "pdf");
    env.seed_registry_version("pdf", "0.1.0");
    let m = env.managed_response("adam~pdf", "0.1.0", "manage", 1);

    let items = env.scan();
    assert_eq!(items.len(), 1);
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");

    // The directory is now the registry copy, marked auto_managed.
    let body = fs::read_to_string(dir.join("SKILL.md")).unwrap();
    assert!(
        body.contains("COMPILED body"),
        "installs the registry bytes: {body}"
    );
    let mk = marker_file(&dir);
    assert_eq!(mk["origin"], "auto_managed");
    assert_eq!(mk["skill_id"], "adam~pdf");
    assert_eq!(mk["skill_uuid"], "11111111-2222-3333-4444-555555555555");
    assert_eq!(mk["hash_version"], 2);
    assert!(mk["tree_hash"].as_str().unwrap().len() == 64);

    // DB row carries the same provenance (the trusted copy).
    let conn = Connection::open(&env.state.db_path).unwrap();
    let prov = super::super::marker::marker_provenance(&conn, &dir.to_string_lossy());
    assert!(prov.is_auto_managed());
    assert_eq!(prov.skill_id.as_deref(), Some("adam~pdf"));
    assert_eq!(prov.tree_hash.as_deref(), mk["tree_hash"].as_str());

    // The original is backed up byte-for-byte and journaled.
    let entry = scenery_core::restore_journal::RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .find(|e| e.source == scenery_core::restore_journal::JournalSource::Adopted)
        .expect("adopted journal entry");
    let backup = PathBuf::from(entry.backup_path.unwrap());
    assert_eq!(
        fs::read_to_string(backup.join("SKILL.md")).unwrap(),
        "---\nname: pdf\ndescription: mine\n---\nORIGINAL body\n"
    );
    assert_eq!(
        fs::read(backup.join("references/x.md")).unwrap(),
        b"my reference"
    );

    // The journal's push entry records the origin uninstall keys its own-skill
    // rule on, plus the fingerprint of what Scenery wrote.
    let push = scenery_core::restore_journal::RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.op == scenery_core::restore_journal::JournalOp::ArtifactPush)
        .unwrap();
    assert_eq!(push.detail["origin"], "auto_managed");
    assert_eq!(push.detail["skill_id"], "adam~pdf");
    assert!(push.detail["tree_sha256"].as_str().is_some());

    // Claude Code link, local-name mapping, namespace, attempt, audit, no leftovers.
    assert!(fs::read_link(env.claude().join("pdf")).is_ok());
    assert_eq!(env.state.skill_local_name("adam~pdf"), "pdf");
    assert_eq!(
        env.state.registry_name_for_local("pdf").as_deref(),
        Some("adam~pdf")
    );
    assert_eq!(
        env.state
            .get_sync_state(OWNER_NAMESPACE_KEY)
            .unwrap()
            .as_deref(),
        Some("adam")
    );
    assert_eq!(
        get_attempt(&env.state, "pdf", &dir.to_string_lossy())
            .unwrap()
            .status,
        "managed"
    );
    assert!(env
        .state
        .pending_adopt_takeover_source("pdf")
        .unwrap()
        .is_none());
    assert_eq!(
        dir_names(&env.agents()),
        vec!["pdf"],
        "no staging/old siblings"
    );
    let audits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_auto_managed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 1);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Same name, different content in `~/.agents/skills` and `~/.claude/skills`,
/// neither managed: the user must choose, so both are held and nothing moves.
#[tokio::test]
async fn differing_copies_hold_the_canonical_copy_too() {
    let mut env = Env::new().await;
    let a = env.user_skill(&env.agents(), "notes");
    let c = env.user_skill(&env.claude(), "notes");
    fs::write(
        c.join("SKILL.md"),
        "---\nname: notes\ndescription: other\n---\nDIFFERENT\n",
    )
    .unwrap();
    let (snap_a, snap_c) = (snapshot(&a), snapshot(&c));
    let (agents_ls, claude_ls) = (dir_names(&env.agents()), dir_names(&env.claude()));
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 0);

    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&a, "manage"), directive(&c, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.held, 2, "{s:?}");
    assert_eq!(s.managed, 0, "{s:?}");

    let att = attention_list(&env.state);
    assert_eq!(att.len(), 2, "{att:?}");
    for row in &att {
        assert_eq!(row.slug, "notes");
        assert_eq!(row.status, "held");
        assert_eq!(row.reason.as_deref(), Some("slug_collision"));
    }
    let mut paths: Vec<_> = att.iter().map(|r| r.source_path.clone()).collect();
    paths.sort();
    let mut want = vec![
        a.to_string_lossy().to_string(),
        c.to_string_lossy().to_string(),
    ];
    want.sort();
    assert_eq!(paths, want);

    assert_eq!(snapshot(&a), snap_a);
    assert_eq!(snapshot(&c), snap_c);
    assert_eq!(dir_names(&env.agents()), agents_ls);
    assert_eq!(dir_names(&env.claude()), claude_ls);
    assert!(!a.join(".scenery-managed.json").exists());
    assert!(!c.join(".scenery-managed.json").exists());
    assert!(!fs::symlink_metadata(&a).unwrap().file_type().is_symlink());
    assert!(!fs::symlink_metadata(&c).unwrap().file_type().is_symlink());
}

/// One discovery tick as the daemon runs it: note local holds, then act.
async fn tick(env: &mut Env, paths: &[&Path]) -> (TickSummary, Vec<DiscoveryItem>) {
    let items = env.scan();
    note_local_holds(&env.state, &items);
    let s = process_response(
        &env.ctx(true),
        response(paths.iter().map(|p| directive(p, "manage")).collect()),
        &items,
    )
    .await;
    (s, items)
}

fn differing_pair(env: &Env) -> (PathBuf, PathBuf) {
    let a = env.user_skill(&env.agents(), "notes");
    let c = env.user_skill(&env.claude(), "notes");
    fs::write(
        c.join("SKILL.md"),
        "---\nname: notes\ndescription: other\n---\nDIFFERENT\n",
    )
    .unwrap();
    (a, c)
}

fn held_rows(env: &Env) -> usize {
    attention_list(&env.state)
        .iter()
        .filter(|r| r.status == "held")
        .count()
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_unresolved_pair_stays_held_on_the_second_tick() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 0);
    tick(&mut env, &[&a, &c]).await;
    tick(&mut env, &[&a, &c]).await;
    m.assert();
    assert_eq!(held_rows(&env), 2);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn deleting_the_stray_copy_releases_the_hold() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    env.seed_registry_version("notes", "0.1.0");
    tick(&mut env, &[&a, &c]).await;
    assert_eq!(held_rows(&env), 2);

    scenery_core::fs_retry::remove_dir_all(&c).unwrap();
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 1);
    let (s, _) = tick(&mut env, &[&a]).await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");
    assert_eq!(held_rows(&env), 0, "{:?}", attention_list(&env.state));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// After the user sets one copy aside the kept copy is a plain convert: it is
/// reported as `{"treatment":"convert"}` (not an absent detail, which the
/// backend reads as "keep the stored hold"), and the backend's stale echo of
/// the runner's own `slug_collision` hold is not written back as a held row.
#[tokio::test]
async fn a_released_hold_reports_convert_and_ignores_the_stale_echo() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 0);
    tick(&mut env, &[&a, &c]).await;
    assert_eq!(held_rows(&env), 2);

    scenery_core::fs_retry::remove_dir_all(&c).unwrap();
    let items = env.scan();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].detail,
        Some(serde_json::json!({"treatment": "convert"})),
        "a released hold is reported as an explicit convert"
    );
    note_local_holds(&env.state, &items);
    let mut echo = directive(&a, "hold");
    echo.reason = Some("slug_collision".into());
    let s = process_response(&env.ctx(true), response(vec![echo]), &items).await;
    m.assert();
    assert_eq!(s.held, 0, "{s:?}");
    assert_eq!(held_rows(&env), 0, "{:?}", attention_list(&env.state));
}

fn held_row(env: &Env, slug: &str, path: &Path, reason: &str) {
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO auto_manage_attempts (slug, source_path, last_hash, status, reason, fail_count, last_try, next_try_at) \
             VALUES (?1, ?2, 'h', 'held', ?3, 0, ?4, 0)",
            rusqlite::params![slug, path.to_string_lossy(), reason, scenery_core::timefmt::now_rfc3339()],
        )
        .unwrap();
}

/// One discovery tick in the daemon's order: the relinked-collision release
/// (before collection, so it also runs on a tick with nothing to report),
/// then scan, note holds and act on a `manage` directive for every item.
async fn full_tick(env: &mut Env) -> TickSummary {
    release_relinked_collisions(&env.state);
    let items = env.scan();
    note_local_holds(&env.state, &items);
    let ds = items
        .iter()
        .filter(|i| i.kind == "skill")
        .map(|i| directive(Path::new(&i.source_path), "manage"))
        .collect();
    process_response(&env.ctx(true), response(ds), &items).await
}

fn skill_held_events(env: &Env) -> i64 {
    Connection::open(&env.state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_held'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[cfg(unix)]
/// The stray at `~/.claude/skills/notes` was set aside and Scenery's link to
/// the canonical copy of the same name sits there now: its `slug_collision`
/// row goes (the link is deduped out of the scan, so the older rules never see
/// it).
#[tokio::test]
async fn a_stray_replaced_by_scenerys_link_is_released() {
    let env = Env::new().await;
    let canonical = env.user_skill(&env.agents(), "notes");
    let link = env.claude().join("notes");
    held_row(&env, "notes", &link, "slug_collision");
    fs::create_dir_all(env.claude()).unwrap();
    std::os::unix::fs::symlink(&canonical, &link).unwrap();
    release_relinked_collisions(&env.state);
    assert_eq!(held_rows(&env), 0, "{:?}", attention_list(&env.state));
}

#[cfg(unix)]
/// Nothing else is released by that rule: a real folder, a link elsewhere, a
/// link to another name's canonical copy, or another hold reason.
#[tokio::test]
async fn only_a_link_to_the_same_names_canonical_copy_releases_a_collision() {
    let env = Env::new().await;
    fs::create_dir_all(env.claude()).unwrap();
    let real = env.user_skill(&env.claude(), "real");
    held_row(&env, "real", &real, "slug_collision");
    let elsewhere = env.home.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let away = env.claude().join("away");
    std::os::unix::fs::symlink(&elsewhere, &away).unwrap();
    held_row(&env, "away", &away, "slug_collision");
    let other = env.user_skill(&env.agents(), "other");
    let wrong = env.claude().join("wrong");
    std::os::unix::fs::symlink(&other, &wrong).unwrap();
    held_row(&env, "wrong", &wrong, "slug_collision");
    let secret = env.user_skill(&env.agents(), "secret");
    let secret_link = env.claude().join("secret");
    std::os::unix::fs::symlink(&secret, &secret_link).unwrap();
    held_row(&env, "secret", &secret_link, "secrets_detected");
    release_relinked_collisions(&env.state);
    assert_eq!(held_rows(&env), 4, "{:?}", attention_list(&env.state));
}

#[cfg(unix)]
/// The canonical copy is itself a link (a dev skill linked into
/// `~/.agents/skills`) and a differing stray copy exists: the canonical link is
/// held for `slug_collision` at its own path. That row is not "a stray replaced
/// by Scenery's link": it stays, with one audit event across two ticks.
#[tokio::test]
async fn a_held_canonical_link_is_not_released_and_does_not_flap() {
    let mut env = Env::new().await;
    let dev = env.home.join("code/notes");
    fs::create_dir_all(&dev).unwrap();
    fs::write(
        dev.join("SKILL.md"),
        "---\nname: notes\ndescription: dev\n---\nDEV\n",
    )
    .unwrap();
    fs::create_dir_all(env.agents()).unwrap();
    let canonical = env.agents().join("notes");
    std::os::unix::fs::symlink(&dev, &canonical).unwrap();
    let stray = env.user_skill(&env.claude(), "notes");
    fs::write(
        stray.join("SKILL.md"),
        "---\nname: notes\ndescription: other\n---\nSTRAY\n",
    )
    .unwrap();
    let _m = env.managed_response("adam~notes", "0.1.0", "manage", 0);
    full_tick(&mut env).await;
    let held_canonical = |env: &Env| {
        attention_list(&env.state)
            .into_iter()
            .filter(|r| Path::new(&r.source_path) == canonical && r.status == "held")
            .count()
    };
    assert_eq!(held_canonical(&env), 1, "{:?}", attention_list(&env.state));
    let events = skill_held_events(&env);
    full_tick(&mut env).await;
    assert_eq!(held_canonical(&env), 1, "{:?}", attention_list(&env.state));
    assert_eq!(
        skill_held_events(&env),
        events,
        "no new hold, no new audit event"
    );
}

#[cfg(unix)]
/// A held row whose path is a link to a canonical folder that does not exist
/// is not released by the relink rule.
#[tokio::test]
async fn a_dangling_link_to_the_canonical_path_is_not_released() {
    let env = Env::new().await;
    fs::create_dir_all(env.claude()).unwrap();
    let link = env.claude().join("ghost");
    std::os::unix::fs::symlink(env.agents().join("ghost"), &link).unwrap();
    held_row(&env, "ghost", &link, "slug_collision");
    release_relinked_collisions(&env.state);
    assert_eq!(held_rows(&env), 1);
}

#[cfg(unix)]
/// Regression (round 4): a skill held for an inner link is not re-tried every
/// tick. Two ticks: one hold, one `skill_held` audit event, the row stays.
#[tokio::test]
async fn a_contains_symlink_hold_is_not_retried_every_tick() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "linky");
    std::os::unix::fs::symlink("/etc/hosts", dir.join("hosts")).unwrap();
    let m = env.managed_response("adam~linky", "0.1.0", "manage", 0);
    full_tick(&mut env).await;
    let first = attention_list(&env.state);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].status, "held");
    let reason = first[0].reason.clone();
    full_tick(&mut env).await;
    m.assert();
    let second = attention_list(&env.state);
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].reason, reason);
    assert_eq!(second[0].last_try, first[0].last_try, "not attempted again");
    assert_eq!(
        skill_held_events(&env),
        1,
        "one audit event, not one per tick"
    );
}

/// Regression (round 4): a free-mode hand-over hold (the scan skips free-mode
/// paths) survives ticks and stays visible.
#[tokio::test]
async fn a_free_mode_handover_hold_survives_ticks() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "mine");
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at) \
             VALUES ('skill:shared:mine', 'skill', 'mine', 'managed', ?1, '[]', NULL, 'now')",
            [dir.to_string_lossy()],
        )
        .unwrap();
    held_row(&env, "mine", &dir, "secrets_detected");
    full_tick(&mut env).await;
    full_tick(&mut env).await;
    let att = attention_list(&env.state);
    assert_eq!(att.len(), 1, "{att:?}");
    assert_eq!(att[0].reason.as_deref(), Some("secrets_detected"));
}

#[cfg(unix)]
/// A `slug_collision` stray that cannot be read this tick keeps its row.
#[tokio::test]
async fn an_unreadable_stray_keeps_its_collision_row() {
    use std::os::unix::fs::PermissionsExt;
    let mut env = Env::new().await;
    let (_a, c) = differing_pair(&env);
    let _m = env.managed_response("adam~notes", "0.1.0", "manage", 0);
    full_tick(&mut env).await;
    assert_eq!(held_rows(&env), 2);
    fs::set_permissions(&c, fs::Permissions::from_mode(0o000)).unwrap();
    full_tick(&mut env).await;
    let rows: Vec<_> = attention_list(&env.state)
        .into_iter()
        .filter(|r| Path::new(&r.source_path) == c)
        .collect();
    fs::set_permissions(&c, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(rows.len(), 1, "the unreadable copy is still held");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The once-only log of a stale echo is forgotten when the item is next held
/// locally or is gone, so the set stays bounded and a later echo logs again.
#[tokio::test]
async fn the_stale_echo_log_set_forgets_items_held_again_or_gone() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "echo-once");
    let path = dir.to_string_lossy().to_string();
    assert!(super::first_stale_echo(&path, Some("slug_collision")));
    assert!(!super::first_stale_echo(&path, Some("slug_collision")));
    // Still present and not held: remembered.
    note_local_holds(&env.state, &env.scan());
    assert!(!super::first_stale_echo(&path, Some("slug_collision")));
    // Gone from the scan: forgotten.
    note_local_holds(&env.state, &[]);
    assert!(super::first_stale_echo(&path, Some("slug_collision")));
    // Held locally again: forgotten.
    fs::write(dir.join(".env"), "T=1").unwrap();
    note_local_holds(&env.state, &env.scan());
    assert!(super::first_stale_echo(&path, Some("slug_collision")));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A hold the backend decided on (not one of the runner's own reasons) is
/// still written as a held row although the local classifier converts.
#[tokio::test]
async fn a_backend_originated_hold_is_still_recorded() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "plain");
    let items = env.scan();
    for reason in ["suspicious_managed_hash_mismatch", "held_by_admin"] {
        let mut d = directive(&dir, "hold");
        d.reason = Some(reason.into());
        let s = process_response(&env.ctx(true), response(vec![d]), &items).await;
        assert_eq!(s.held, 1, "{s:?}");
        let att = attention_list(&env.state);
        assert_eq!(att.len(), 1, "{att:?}");
        assert_eq!(att[0].reason.as_deref(), Some(reason));
    }
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "hold")]),
        &items,
    )
    .await;
    assert_eq!(s.held, 1);
    assert_eq!(
        attention_list(&env.state)[0].reason.as_deref(),
        Some("held_by_backend")
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn deleting_the_canonical_copy_releases_the_hold() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    env.seed_registry_version("notes", "0.1.0");
    tick(&mut env, &[&a, &c]).await;
    assert_eq!(held_rows(&env), 2);

    scenery_core::fs_retry::remove_dir_all(&a).unwrap();
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 1);
    let (s, _) = tick(&mut env, &[&c]).await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");
    assert_eq!(held_rows(&env), 0, "{:?}", attention_list(&env.state));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn making_the_copies_identical_releases_the_hold() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    env.seed_registry_version("notes", "0.1.0");
    tick(&mut env, &[&a, &c]).await;
    assert_eq!(held_rows(&env), 2);

    fs::copy(a.join("SKILL.md"), c.join("SKILL.md")).unwrap();
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 1);
    let (s, _) = tick(&mut env, &[&a, &c]).await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");
    // The canonical copy is acted on; only the stray one stays held, as before.
    let att = attention_list(&env.state);
    assert!(
        att.iter().all(|r| Path::new(&r.source_path) != a),
        "{att:?}"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Byte-identical copies are not a conflict: the canonical one is converted
/// as before and the stray one is held.
#[tokio::test]
async fn identical_copies_are_not_held() {
    let env = Env::new().await;
    let a = env.user_skill(&env.agents(), "notes");
    env.user_skill(&env.claude(), "notes");
    let items = env.scan();
    let canonical = items
        .iter()
        .find(|i| Path::new(&i.source_path) == a)
        .unwrap();
    assert_eq!(
        canonical.local.as_ref().unwrap().treatment,
        Treatment::Convert
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A canonical copy that is already managed is not an unresolved conflict; a
/// stray differing copy is held alone, as before.
#[tokio::test]
async fn managed_canonical_copy_is_not_held_by_a_stray_copy() {
    let mut env = Env::new().await;
    let a = env.user_skill(&env.agents(), "notes");
    env.seed_registry_version("notes", "0.1.0");
    let m = env.managed_response("adam~notes", "0.1.0", "manage", 1);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&a, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");

    // A differing stray copy appears afterwards (replacing Scenery's link).
    let link = env.claude().join("notes");
    if fs::symlink_metadata(&link).is_ok() {
        let _ = fs::remove_file(&link).or_else(|_| scenery_core::fs_retry::remove_dir_all(&link));
    }
    let c = env.user_skill(&env.claude(), "notes");
    fs::write(
        c.join("SKILL.md"),
        "---\nname: notes\ndescription: other\n---\nSTRAY\n",
    )
    .unwrap();
    let items = env.scan();
    assert_eq!(items.len(), 1, "only the stray copy is reported");
    assert_eq!(Path::new(&items[0].source_path), c);
    assert_eq!(
        items[0].local.as_ref().unwrap().treatment,
        Treatment::Hold("slug_collision".into())
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_noncanonical_root_is_taken_over_after_backup() {
    let mut env = Env::new().await;
    let src = env.user_skill(&env.pi(), "pi-only");
    env.seed_registry_version("pi-only", "0.1.0");
    let m = env.managed_response("adam~pi-only", "0.1.0", "manage", 1);

    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&src, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");

    assert!(
        !src.exists(),
        "the original is removed from the pi root after backup"
    );
    let canonical = env.agents().join("pi-only");
    assert_eq!(marker_file(&canonical)["origin"], "auto_managed");
    let backups = env.state.root_dir.join("restore-backups");
    assert!(backups.as_std_path().exists());
}

#[tokio::test]
async fn the_local_folder_name_and_frontmatter_name_never_change() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "keepname");
    env.seed_registry_version("keepname", "0.1.0");
    let _m = env.managed_response("adam~keepname", "0.1.0", "manage", 1);
    let items = env.scan();
    process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(dir_names(&env.agents()), vec!["keepname"]);
    assert!(fs::read_to_string(dir.join("SKILL.md"))
        .unwrap()
        .contains("name: keepname"));
}

// ── gating ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn missing_directives_or_policy_off_do_nothing() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "quiet");
    let m = env.managed_response("adam~quiet", "0.1.0", "manage", 0);
    let items = env.scan();

    // Older backend: no directives.
    let s = process_response(&env.ctx(true), DiscoveryResponse::default(), &items).await;
    assert_eq!(s, TickSummary::default());

    // Policy off in the response.
    let off = DiscoveryResponse {
        directives: Some(vec![directive(&dir, "manage")]),
        policy: Some(AutoManagePolicy {
            auto_manage_skills: false,
            auto_submit_mcp: true,
        }),
    };
    assert_eq!(
        process_response(&env.ctx(true), off, &items).await,
        TickSummary::default()
    );

    // The off policy is cached: a later response WITHOUT a policy stays off.
    let later = DiscoveryResponse {
        directives: Some(vec![directive(&dir, "manage")]),
        policy: None,
    };
    assert_eq!(
        process_response(&env.ctx(true), later, &items).await,
        TickSummary::default()
    );
    assert_eq!(
        env.state.cached_auto_manage_policy(),
        Some(AutoManagePolicy {
            auto_manage_skills: false,
            auto_submit_mcp: true
        })
    );

    // Never told a policy at all: nothing either.
    let env2 = Env::new_drop_policy(&env);
    assert!(!skills_enabled(env2));
    m.assert();
    assert!(!dir.join(".scenery-managed.json").exists());
}

impl Env {
    fn new_drop_policy(env: &Env) -> Option<AutoManagePolicy> {
        env.state
            .delete_sync_state(scenery_core::state::AUTO_MANAGE_POLICY_KEY)
            .unwrap();
        env.state.cached_auto_manage_policy()
    }
}

#[tokio::test]
async fn a_directive_for_a_path_outside_this_scan_is_ignored() {
    let mut env = Env::new().await;
    env.user_skill(&env.agents(), "real");
    let m = env.managed_response("adam~real", "0.1.0", "manage", 0);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(Path::new("/etc"), "manage")]),
        &items,
    )
    .await;
    assert_eq!(s, TickSummary::default());
    m.assert();
}

// ── local safety wins over the directive ────────────────────────────────────

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_changed_tree_aborts_and_a_recent_edit_defers_with_no_upload() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "busy");
    let m = env.managed_response("adam~busy", "0.1.0", "manage", 0);
    let items = env.scan();

    // Reported, then edited before the directive was acted on.
    fs::write(dir.join("references/x.md"), "edited just now").unwrap();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.deferred, 1, "{s:?}");

    // Unchanged since the report, but touched within 10 minutes (real clock).
    let items = env.scan();
    let s = process_response(
        &env.ctx(false),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.deferred, 1, "{s:?}");
    m.assert();
    assert!(!dir.join(".scenery-managed.json").exists());
    assert!(get_attempt(&env.state, "busy", &dir.to_string_lossy()).is_none());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_held_skill_is_never_uploaded_and_is_listed_for_the_user() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "leaky");
    fs::write(dir.join(".env"), "TOKEN=1").unwrap();
    let m = env.managed_response("adam~leaky", "0.1.0", "manage", 0);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.held, 1, "{s:?}");
    assert!(dir.join(".env").exists() && !dir.join(".scenery-managed.json").exists());

    let attention = attention_list(&env.state);
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0].slug, "leaky");
    assert_eq!(attention[0].status, "held");
    assert_eq!(attention[0].reason.as_deref(), Some("secrets_detected"));

    // Told once per tree, not every tick.
    process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    let n: i64 = Connection::open(&env.state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_held'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn any_link_in_an_upload_holds_the_skill_instead_of_uploading() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "linky");
    std::os::unix::fs::symlink("references/x.md", dir.join("alias.md")).unwrap();
    // Classified `track` (symlink in tree); the track-mode pack still refuses links.
    let m = env.managed_response("adam~linky", "0.1.0", "track", 0);
    let items = env.scan();
    assert_eq!(
        items[0].detail.as_ref().unwrap()["tracked_reason"],
        "symlink_in_tree"
    );
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "track")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.held, 1, "{s:?}");
    assert_eq!(
        attention_list(&env.state)[0].reason.as_deref(),
        Some("contains_symlink")
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn the_directive_cannot_convert_what_the_local_classifier_tracks() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "devrepo");
    fs::create_dir_all(dir.join(".git")).unwrap();
    // Backend says manage; the machine says git_tracked: the upload is track-mode
    // and nothing is converted or marked.
    let m = env.managed_response("adam~devrepo", "0.3.0", "track", 1);
    let items = env.scan();
    assert_eq!(items[0].detail.as_ref().unwrap()["treatment"], "track");
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.tracked, 1, "{s:?}");

    assert!(
        !dir.join(".scenery-managed.json").exists(),
        "no marker in a tracked skill"
    );
    assert!(fs::read_to_string(dir.join("SKILL.md"))
        .unwrap()
        .contains("ORIGINAL body"));
    assert!(
        env.claude().join("devrepo").symlink_metadata().is_err(),
        "no client link"
    );
    let row = tracked::get(&env.state, &dir.to_string_lossy())
        .unwrap()
        .unwrap();
    assert_eq!(row.skill_id.as_deref(), Some("adam~devrepo"));
    assert_eq!(row.version.as_deref(), Some("0.3.0"));
    assert_eq!(row.reason, "git_tracked");
    assert!(env
        .state
        .pending_adopt_takeover_source("devrepo")
        .unwrap()
        .is_none());
    assert_eq!(
        get_attempt(&env.state, "devrepo", &dir.to_string_lossy())
            .unwrap()
            .status,
        "tracked"
    );

    // Dev skills are not re-uploaded on edits.
    fs::write(dir.join("references/x.md"), "edited").unwrap();
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "track")]),
        &items,
    )
    .await;
    assert_eq!(s.tracked, 0);
    m.assert();
}

// ── ~/.claude/skills is a scan root (real dirs only) ────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_fresh_claude_skill_is_converted_once_and_tracked_or_managed_ones_survive_restarts() {
    let mut env = Env::new().await;
    // Scenery's own link into the claude root must never be reported.
    let own = env.user_skill(&env.agents(), "linked");
    env.seed_registry_version("linked", "0.1.0");
    let _m0 = env.managed_response("adam~linked", "0.1.0", "manage", 1);
    let items = env.scan();
    process_response(
        &env.ctx(true),
        response(vec![directive(&own, "manage")]),
        &items,
    )
    .await;
    assert!(fs::read_link(env.claude().join("linked")).is_ok());

    // A dev skill in the claude root is tracked in place; a fresh one is new.
    let dev = env.user_skill(&env.claude(), "devrepo");
    fs::create_dir_all(dev.join(".git")).unwrap();
    let fresh = env.user_skill(&env.claude(), "fresh");
    env.seed_registry_version("fresh", "0.1.0");
    let m_manage = env.managed_response("adam~fresh", "0.1.0", "manage", 1);
    let m_track = env.managed_response("adam~devrepo", "0.3.0", "track", 1);

    let items = env.scan();
    let mut slugs: Vec<_> = items.iter().map(|i| i.slug.as_str()).collect();
    slugs.sort();
    assert_eq!(slugs, vec!["devrepo", "fresh"], "own links are skipped");
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&fresh, "manage"), directive(&dev, "track")]),
        &items,
    )
    .await;
    assert_eq!((s.managed, s.tracked), (1, 1), "{s:?}");
    m_manage.assert();
    m_track.assert();

    // Fresh: converted in place into the canonical root, then linked back.
    let canonical = env.agents().join("fresh");
    assert_eq!(marker_file(&canonical)["origin"], "auto_managed");
    assert_eq!(
        fs::read_link(env.claude().join("fresh")).unwrap(),
        canonical,
        "the claude path is now a link to the managed copy"
    );
    // Tracked: untouched, no marker.
    assert!(!dev.join(".scenery-managed.json").exists());
    assert!(fs::read_to_string(dev.join("SKILL.md"))
        .unwrap()
        .contains("ORIGINAL body"));

    // Restarts: nothing is converted or uploaded again, bytes unchanged.
    let before = (snapshot(&canonical), snapshot(&dev));
    for _ in 0..2 {
        let items = env.scan();
        assert!(
            items.iter().all(|i| i.slug == "devrepo"),
            "only the tracked dev skill is re-reported"
        );
        let s = process_response(
            &env.ctx(true),
            response(vec![directive(&dev, "track")]),
            &items,
        )
        .await;
        assert_eq!((s.managed, s.tracked), (0, 0), "{s:?}");
    }
    assert_eq!(before, (snapshot(&canonical), snapshot(&dev)));
    m_manage.assert();
    m_track.assert();
}

// ── failure and crash safety ────────────────────────────────────────────────

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_upload_failure_leaves_the_disk_untouched_and_backs_off() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "offline");
    let m = env
        .server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(503)
        .expect(1)
        .create();
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.failed, 1, "{s:?}");
    assert!(!dir.join(".scenery-managed.json").exists());
    assert!(fs::read_to_string(dir.join("SKILL.md"))
        .unwrap()
        .contains("ORIGINAL body"));
    assert_eq!(dir_names(&env.agents()), vec!["offline"]);
    assert!(env
        .state
        .pending_adopt_takeover_source("offline")
        .unwrap()
        .is_none());

    // Backing off: the next tick does not call the server again.
    let a = get_attempt(&env.state, "offline", &dir.to_string_lossy()).unwrap();
    assert_eq!(a.status, "failed");
    assert!(a.next_try_at > now_unix());
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.skipped, 1, "{s:?}");
    m.assert();
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Disk-full shape: the backup cannot be written. The conversion refuses to
/// replace an un-backed-up directory, rolls back, and the original survives
/// byte-for-byte with no staging leftovers. Once the disk is fine again the
/// next attempt converts it.
#[tokio::test]
async fn a_failed_backup_mid_conversion_rolls_back_and_a_later_tick_converts() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "fragile");
    env.seed_registry_version("fragile", "0.1.0");
    let m = env.managed_response("adam~fragile", "0.1.0", "manage", 2);
    let items = env.scan();

    // restore-backups is a FILE, so no backup can be created.
    let blocker = env.state.root_dir.join("restore-backups");
    fs::write(blocker.as_std_path(), "not a dir").unwrap();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.failed, 1, "{s:?}");
    assert_eq!(
        fs::read_to_string(dir.join("SKILL.md")).unwrap(),
        "---\nname: fragile\ndescription: mine\n---\nORIGINAL body\n"
    );
    assert_eq!(
        fs::read(dir.join("references/x.md")).unwrap(),
        b"my reference"
    );
    assert!(!dir.join(".scenery-managed.json").exists());
    assert_eq!(
        dir_names(&env.agents()),
        vec!["fragile"],
        "no staging/old leftovers"
    );
    assert_eq!(
        get_attempt(&env.state, "fragile", &dir.to_string_lossy())
            .unwrap()
            .reason
            .as_deref(),
        Some("conversion_incomplete")
    );
    // A stale pending takeover is cleared (the next attempt re-records it).
    assert!(env
        .state
        .pending_adopt_takeover_source("fragile")
        .unwrap()
        .is_none());

    // Disk is healthy again; backoff elapsed.
    fs::remove_file(blocker.as_std_path()).unwrap();
    let conn = Connection::open(&env.state.db_path).unwrap();
    conn.execute("UPDATE auto_manage_attempts SET next_try_at = 0", [])
        .unwrap();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.managed, 1, "{s:?}");
    m.assert();
    assert_eq!(marker_file(&dir)["origin"], "auto_managed");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A crash after the swap (process killed before the marker is written) is
/// rolled back at the next daemon start: the user's original is whole again.
#[tokio::test]
async fn a_crash_mid_conversion_is_recovered_at_startup_and_nothing_is_rediscovered() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "crashy");
    let mut c = super::super::conversion::Conversion::begin(
        env.state.root_dir.as_std_path(),
        "crashy",
        &dir,
    )
    .unwrap();
    fs::write(c.staging().join("SKILL.md"), "half").unwrap();
    c.swap(&scenery_core::restore_journal::RestoreJournal::for_state(
        &env.state,
    ))
    .unwrap();
    drop(c); // killed here: new tree live, original aside, no marker

    // While it is in that state, discovery must not see the half-written
    // sibling dirs as user skills.
    let names: Vec<String> = env.scan().into_iter().map(|i| i.slug).collect();
    assert_eq!(names, vec!["crashy"]);

    let report = crate::managed_paths::recover_interrupted_conversions(&env.state);
    assert_eq!(report.rolled_back, vec!["crashy"]);
    assert!(fs::read_to_string(dir.join("SKILL.md"))
        .unwrap()
        .contains("ORIGINAL body"));
    assert_eq!(dir_names(&env.agents()), vec!["crashy"]);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_scan_reject_blocks_and_is_not_retried_for_the_same_tree() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "rejected");
    let m = env
        .server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({"outcome": "blocked", "mode": "manage", "reason": "scan_rejected",
                "errors": [], "files": []})
            .to_string(),
        )
        .expect(1)
        .create();
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.blocked, 1, "{s:?}");
    assert!(
        !dir.join(".scenery-managed.json").exists(),
        "original untouched"
    );
    let att = attention_list(&env.state);
    assert_eq!(att[0].status, "blocked");
    assert_eq!(att[0].reason.as_deref(), Some("scan_rejected"));

    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.skipped, 1);
    m.assert();

    // A changed tree is retried.
    fs::write(dir.join("references/x.md"), "fixed").unwrap();
    assert!(should_attempt(
        &env.state,
        "rejected",
        &dir.to_string_lossy(),
        &env.scan()[0].local.as_ref().unwrap().tree_hash
    ));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn protocol_refusals_are_handled_without_touching_disk() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "refused");
    let items = env.scan();

    // 401: stop the tick.
    let m = env
        .server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(401)
        .with_body(r#"{"detail":"nope"}"#)
        .expect(1)
        .create();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert!(s.unauthorized);
    m.assert();
    drop(m);

    // 403 auto_manage_disabled: the policy cache flips off.
    let m = env
        .server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"auto_manage_disabled","message":"off"}}"#)
        .expect(1)
        .create();
    process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert!(
        !env.state
            .cached_auto_manage_policy()
            .unwrap()
            .auto_manage_skills
    );
    assert!(!dir.join(".scenery-managed.json").exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn at_most_five_conversions_per_tick() {
    let mut env = Env::new().await;
    let mut ds = Vec::new();
    for i in 0..7 {
        let slug = format!("bulk{i}");
        let d = env.user_skill(&env.agents(), &slug);
        env.seed_registry_version(&slug, "0.1.0");
        ds.push(directive(&d, "manage"));
    }
    let _m = env.managed_response("adam~bulk", "0.1.0", "manage", 5);
    // The mock answers every call with the same skill_id; that is fine here,
    // we only count conversions attempted.
    let items = env.scan();
    let s = process_response(&env.ctx(true), response(ds), &items).await;
    assert_eq!(s.managed + s.failed, MAX_CONVERSIONS_PER_TICK, "{s:?}");
}

// ── attempts bookkeeping ────────────────────────────────────────────────────

#[tokio::test]
async fn attempt_rules_terminal_failed_and_changed_hash() {
    let env = Env::new().await;
    let st = &env.state;
    assert!(should_attempt(st, "a", "/p", "h1"), "never tried");

    record_attempt(
        st,
        "a",
        "/p",
        "h1",
        AttemptStatus::Skipped,
        Some("already_managed"),
    );
    assert!(
        !should_attempt(st, "a", "/p", "h1"),
        "terminal for this tree"
    );
    assert!(
        should_attempt(st, "a", "/p", "h2"),
        "changed tree is retried"
    );

    record_attempt(
        st,
        "a",
        "/p",
        "h1",
        AttemptStatus::Failed,
        Some("upload_failed"),
    );
    assert!(!should_attempt(st, "a", "/p", "h1"), "backing off");
    let first = get_attempt(st, "a", "/p").unwrap();
    record_attempt(
        st,
        "a",
        "/p",
        "h1",
        AttemptStatus::Failed,
        Some("upload_failed"),
    );
    let second = get_attempt(st, "a", "/p").unwrap();
    assert_eq!(second.fail_count, first.fail_count + 1);
    assert!(
        second.next_try_at > first.next_try_at,
        "exponential backoff"
    );

    record_attempt(st, "a", "/p", "h1", AttemptStatus::Managed, None);
    assert_eq!(get_attempt(st, "a", "/p").unwrap().fail_count, 0);

    // Stale terminal answers are retried after a day.
    Connection::open(&st.db_path)
        .unwrap()
        .execute(
            "UPDATE auto_manage_attempts SET last_try = '2000-01-01T00:00:00+00:00'",
            [],
        )
        .unwrap();
    assert!(should_attempt(st, "a", "/p", "h1"));
}

#[test]
fn skip_stickiness_follows_the_contract() {
    for sticky in [
        "already_managed",
        "revoked",
        "scan_rejected",
        "secrets_detected",
    ] {
        assert!(skip_is_sticky(Some(sticky)), "{sticky}");
    }
    for fleeting in ["auto_manage_disabled", "status_pending", "status_blocked"] {
        assert!(!skip_is_sticky(Some(fleeting)), "{fleeting}");
    }
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn local_revocation_of_the_private_id_blocks_the_upload() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "pdf");
    env.state
        .set_sync_state(OWNER_NAMESPACE_KEY, "adam")
        .unwrap();
    scenery_core::revocation::upsert_revocation(&env.state, "skill", "adam~pdf", None).unwrap();
    let m = env.managed_response("adam~pdf", "0.1.0", "manage", 0);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.skipped, 1, "{s:?}");
    m.assert();
    assert_eq!(
        get_attempt(&env.state, "pdf", &dir.to_string_lossy())
            .unwrap()
            .status,
        "revoked"
    );
    assert!(!dir.join(".scenery-managed.json").exists());
}

/// A folder named like a revoked catalog skill that nothing on this device
/// maps to another registry id cannot be told apart from a copy of the revoked
/// skill: it is never uploaded, and it is taken out of the client folders with
/// a backup (`tracked::reappear`). It used to be converted to the user's
/// private `adam~pdf`.
// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_unconverted_folder_named_like_a_revoked_catalog_skill_is_taken_out_with_a_backup() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "pdf");
    env.state
        .set_sync_state(OWNER_NAMESPACE_KEY, "adam")
        .unwrap();
    env.seed_registry_version("pdf", "0.1.0");
    scenery_core::revocation::upsert_revocation(&env.state, "skill", "pdf", None).unwrap();
    let m = env.managed_response("adam~pdf", "0.1.0", "manage", 0);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.skipped, 1, "{s:?}");
    assert!(!dir.exists(), "out of the client folder");
    let backups: Vec<_> = scenery_core::restore_journal::RestoreJournal::for_state(&env.state)
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|e| e.detail["reason"] == "revoked_skill_reappeared")
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        std::path::Path::new(backups[0].backup_path.as_deref().unwrap())
            .join("SKILL.md")
            .exists()
    );
}

/// The user's own skill already converted as `adam~pdf` (mapped to `pdf`) is
/// not the revoked catalog `pdf`, and stays.
#[tokio::test]
async fn a_revoked_catalog_skill_does_not_touch_the_users_converted_skill_of_that_name() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "pdf");
    env.state
        .set_sync_state(OWNER_NAMESPACE_KEY, "adam")
        .unwrap();
    env.state
        .record_skill_local_name("adam~pdf", "pdf")
        .unwrap();
    scenery_core::revocation::upsert_revocation(&env.state, "skill", "pdf", None).unwrap();
    assert_eq!(
        crate::managed_paths::tracked::reappear::revoked_id_for_slug(&env.state, "pdf").unwrap(),
        None
    );
    assert!(!crate::managed_paths::tracked::reappear::sweep(&env.state).changed());
    assert!(dir.join("SKILL.md").exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn local_holds_are_surfaced_without_any_directive_and_pruned_when_the_skill_is_gone() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "silent");
    fs::write(dir.join("id_ed25519"), "key").unwrap();
    let items = env.scan();

    // An older backend (no directives at all) must not make the hold silent.
    note_local_holds(&env.state, &items);
    let att = attention_list(&env.state);
    assert_eq!(att.len(), 1);
    assert_eq!(att[0].reason.as_deref(), Some("secrets_detected"));

    // The user removes the skill: the stale row goes away.
    scenery_core::fs_retry::remove_dir_all(&dir).unwrap();
    note_local_holds(&env.state, &[]);
    assert!(attention_list(&env.state).is_empty());
}

// ── The periodic sync must never treat a private skill as "unknown" ─────────

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Regression: `check_skill_updates` used to send the FOLDER name (`pdf`) to
/// `/skills/status`; the registry only knows `adam~pdf`, answered "unknown", and
/// the lifecycle phase uninstalled the skill every sync tick (destroying the
/// owner's edits, dropping provenance and, in strict mode, bypassing the
/// drift guard through a reinstall storm).
#[tokio::test]
async fn two_sync_ticks_leave_a_mapped_private_skill_installed_edited_and_marked() {
    let mut env = Env::new().await;
    env.state
        .set_sync_state("managed_paths_mode", "quarantine")
        .unwrap();
    env.state
        .record_skill_local_name("adam~pdf", "pdf")
        .unwrap();
    env.state
        .record_pending_auto_managed_takeover(
            "pdf",
            &env.agents().join("pdf").to_string_lossy(),
            "adam~pdf",
            "uuid-7",
        )
        .unwrap();
    ManagedPathsPusher::new(&env.state)
        .push_skill("pdf", None, b"---\nname: pdf\n---\nconverted", &[])
        .unwrap();
    env.state.clear_pending_adopt_takeover("pdf").unwrap();
    // The internal install row the reconciler keeps for it.
    env.seed_registry_version("pdf", "0.1.0");
    let root = env.state.root_dir.join("skills/pdf");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        root.join("versions/0.1.0").as_std_path(),
        root.join("active").as_std_path(),
    )
    .unwrap();
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO installed_skills \
             (skill_id, active_version, install_root, current_status, deactivated) \
             VALUES ('pdf', '0.1.0', ?1, 'active', 0)",
            [root.as_str()],
        )
        .unwrap();

    // The owner keeps working.
    let dir = env.agents().join("pdf");
    fs::write(dir.join("SKILL.md"), "---\nname: pdf\n---\nMY EDITS").unwrap();

    // The registry answers "unknown" for every id it is asked about, including
    // the private one: that is what an anonymous status call gets.
    let status = env
        .server
        .mock("POST", "/skills/status")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"statuses":{},"unknown":["pdf","adam~pdf"]}"#)
        .expect(0) // private skills are never sent to the anonymous endpoint
        .create();
    let detail = env
        .server
        .mock("GET", Matcher::Regex("^/skills/pdf".into()))
        .with_status(404)
        .expect(0)
        .create();
    for _tick in 0..2 {
        let state = Arc::clone(&env.state);
        let url = env.server.url();
        let changes = tokio::task::spawn_blocking(move || {
            let registry = RegistryClient::new(url);
            let policy = scenery_core::policy::MockPolicyClient::new();
            scenery_core::updater::check_skill_updates(&state, &registry, &policy).unwrap()
        })
        .await
        .unwrap();
        assert_eq!(changes, 0);

        assert_eq!(
            fs::read_to_string(dir.join("SKILL.md")).unwrap(),
            "---\nname: pdf\n---\nMY EDITS",
            "the owner's edits survive"
        );
        assert!(root.join("versions/0.1.0").exists(), "install not removed");
        let row: i64 = Connection::open(&env.state.db_path)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'pdf'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(row, 1);
        let mk = marker_file(&dir);
        assert_eq!(mk["origin"], "auto_managed");
        assert_eq!(mk["skill_id"], "adam~pdf");
    }
    status.assert();
    detail.assert();
}

#[tokio::test]
async fn a_mapped_non_private_skill_is_asked_about_by_registry_id_and_never_uninstalled_on_unknown()
{
    let mut env = Env::new().await;
    env.state.record_skill_local_name("x-bob", "x").unwrap();
    env.seed_registry_version("x", "1.0.0");
    let root = env.state.root_dir.join("skills/x");
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO installed_skills \
             (skill_id, active_version, install_root, current_status, deactivated) \
             VALUES ('x', '1.0.0', ?1, 'active', 0)",
            [root.as_str()],
        )
        .unwrap();
    let status = env
        .server
        .mock("POST", "/skills/status")
        .match_body(Matcher::Regex(r#""x-bob""#.into()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"statuses":{},"unknown":["x-bob"]}"#)
        .expect(1)
        .create();
    let state = Arc::clone(&env.state);
    let url = env.server.url();
    let changes = tokio::task::spawn_blocking(move || {
        scenery_core::updater::check_skill_updates(
            &state,
            &RegistryClient::new(url),
            &scenery_core::policy::MockPolicyClient::new(),
        )
        .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(changes, 0);
    status.assert();
    assert!(root.join("versions/1.0.0").exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_backend_skip_or_hold_never_downgrades_a_local_hold_and_is_noted_once() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "held-one");
    fs::write(dir.join(".env"), "T=1").unwrap();
    let items = env.scan();
    for action in ["skip", "hold", "skip", "skip"] {
        let mut d = directive(&dir, action);
        d.reason = Some("secrets_detected".into());
        process_response(&env.ctx(true), response(vec![d]), &items).await;
        let att = attention_list(&env.state);
        assert_eq!(att.len(), 1, "still listed as held after {action}");
        assert_eq!(att[0].status, "held");
        assert_eq!(att[0].reason.as_deref(), Some("secrets_detected"));
    }
    let n: i64 = Connection::open(&env.state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE event_type = 'skill_held'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "one audit event per hold, not per tick");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn caps_count_attempts_so_a_failing_backend_gets_at_most_five_calls_per_tick() {
    let mut env = Env::new().await;
    let mut ds = Vec::new();
    for i in 0..9 {
        let d = env.user_skill(&env.agents(), &format!("storm{i}"));
        ds.push(directive(&d, "manage"));
    }
    let m = env
        .server
        .mock("POST", "/runner/skills/auto-manage")
        .with_status(503)
        .expect(MAX_CONVERSIONS_PER_TICK)
        .create();
    let items = env.scan();
    let s = process_response(&env.ctx(true), response(ds), &items).await;
    m.assert();
    assert_eq!(s.failed, MAX_CONVERSIONS_PER_TICK, "{s:?}");
    assert_eq!(s.capped, 9 - MAX_CONVERSIONS_PER_TICK, "{s:?}");
    assert!(!s.settled());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn an_identical_skip_is_not_rewritten_every_tick() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "skipped-one");
    let items = env.scan();
    let mut d = directive(&dir, "skip");
    d.reason = Some("already_managed".into());
    let s = process_response(&env.ctx(true), response(vec![d.clone()]), &items).await;
    assert!(s.settled(), "a skip leaves nothing to do: {s:?}");
    let conn = Connection::open(&env.state.db_path).unwrap();
    conn.execute(
        "UPDATE auto_manage_attempts SET last_try = '2000-01-01T00:00:00+00:00'",
        [],
    )
    .unwrap();
    process_response(&env.ctx(true), response(vec![d.clone()]), &items).await;
    let last: String = conn
        .query_row("SELECT last_try FROM auto_manage_attempts", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        last, "2000-01-01T00:00:00+00:00",
        "same answer, same tree: no write"
    );

    // A different answer is recorded.
    d.reason = Some("scan_rejected".into());
    process_response(&env.ctx(true), response(vec![d]), &items).await;
    let reason: String = conn
        .query_row("SELECT reason FROM auto_manage_attempts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(reason, "scan_rejected");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_failed_install_clears_the_pending_takeover() {
    let mut env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "noinstall");
    // No registry version seeded and nothing to fetch: the install fails.
    let _m = env.managed_response("adam~noinstall", "0.1.0", "manage", 1);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    assert_eq!(s.failed, 1, "{s:?}");
    assert!(env
        .state
        .pending_adopt_takeover_source("noinstall")
        .unwrap()
        .is_none());
    assert!(!dir.join(".scenery-managed.json").exists());
}

// ── Uninstall removes an own skill (own_uninstall) ─────────────────────

#[cfg(unix)]
fn make_exec(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Snapshot of (relative path, bytes, exec bit) for a tree.
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>, bool)> {
    fn go(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>, bool)>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                go(root, &p, out);
            } else {
                #[cfg(unix)]
                let exec = {
                    use std::os::unix::fs::PermissionsExt;
                    fs::metadata(&p).unwrap().permissions().mode() & 0o111 != 0
                };
                #[cfg(not(unix))]
                let exec = false;
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
                out.push((rel, fs::read(&p).unwrap(), exec));
            }
        }
    }
    let mut v = Vec::new();
    go(root, root, &mut v);
    v.sort();
    v
}

async fn convert_pdf(env: &mut Env) -> PathBuf {
    let dir = env.user_skill(&env.agents(), "pdf");
    #[cfg(unix)]
    {
        fs::write(dir.join("references/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        make_exec(&dir.join("references/run.sh"));
    }
    env.seed_registry_version("pdf", "0.1.0");
    let m = env.managed_response("adam~pdf", "0.1.0", "manage", 1);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");
    dir
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn unedited_uninstall_removes_everything_with_no_backup_and_no_restore() {
    let mut env = Env::new().await;
    let dir = convert_pdf(&mut env).await;
    assert!(fs::read_to_string(dir.join("SKILL.md"))
        .unwrap()
        .contains("COMPILED"));

    // `scenery skill uninstall pdf` (registry id or folder name).
    let (removed, own) =
        super::super::own_uninstall::uninstall_projection_detailed(&env.state, "adam~pdf").unwrap();
    assert!(removed);
    let own = own.expect("an auto-managed own skill");
    assert!(!own.local_edits, "tree equals what Scenery wrote");
    assert!(own.skill_id.contains("pdf"), "{own:?}");

    // Gone from the device and the AI clients; the original is NOT put back.
    assert!(!dir.exists(), "removed, not restored");
    assert!(fs::symlink_metadata(env.claude().join("pdf")).is_err());
    let conn = Connection::open(&env.state.db_path).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rows, 0, "no tracked marker rows left");
    // No conversion journal left to replay on a whole-product uninstall.
    assert!(
        scenery_core::restore_journal::RestoreJournal::for_state(&env.state)
            .read_all()
            .unwrap()
            .is_empty()
    );
    // An unedited own skill needs no removed-own backup (the registry has it).
    assert!(removed_own_backups(&env).is_empty());
    // Sticky state is gone: nothing blocks managing a recreated folder.
    let attempts: i64 = conn
        .query_row("SELECT COUNT(*) FROM auto_manage_attempts", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(attempts, 0);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn edited_uninstall_removes_the_files_but_keeps_a_removed_own_backup() {
    let mut env = Env::new().await;
    let dir = convert_pdf(&mut env).await;
    fs::write(dir.join("SKILL.md"), "MY NEW EDITS").unwrap();

    let (_, own) =
        super::super::own_uninstall::uninstall_projection_detailed(&env.state, "pdf").unwrap();
    assert!(own.expect("own").local_edits);

    assert!(!dir.exists());
    assert!(fs::symlink_metadata(env.claude().join("pdf")).is_err());
    let kept = removed_own_backups(&env);
    assert!(
        kept.iter()
            .any(|p| p.ends_with("removed-own/pdf/SKILL.md")
                && fs::read(p).unwrap() == b"MY NEW EDITS"),
        "edits survive in removed-own: {kept:?}"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn uninstall_with_an_unknown_baseline_backs_up_fail_safe() {
    let mut env = Env::new().await;
    let dir = convert_pdf(&mut env).await;
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute("UPDATE managed_path_markers SET tree_hash = NULL", [])
        .unwrap();
    let (_, own) =
        super::super::own_uninstall::uninstall_projection_detailed(&env.state, "pdf").unwrap();
    assert!(own.expect("own").local_edits, "unknown counts as edited");
    assert!(!dir.exists());
    assert!(!removed_own_backups(&env).is_empty());
}

#[tokio::test]
async fn uninstall_never_deletes_a_tracked_or_unmanaged_skill() {
    let env = Env::new().await;
    let dir = env.user_skill(&env.agents(), "devrepo");
    fs::create_dir_all(dir.join(".git")).unwrap();
    let before = snapshot(&dir);
    let acted = super::super::own_uninstall::uninstall_projection(&env.state, "devrepo").unwrap();
    assert!(!acted);
    assert_eq!(snapshot(&dir), before);
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk_files(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Ensure an `installed_skills` row for `pdf` (the updater / CLI uninstall key).
fn ensure_install_row(env: &Env) {
    let root = env.state.root_dir.join("skills/pdf");
    Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO installed_skills \
             (skill_id, active_version, install_root, current_status, deactivated) \
             VALUES ('pdf', '0.1.0', ?1, 'active', 0)",
            [root.as_str()],
        )
        .unwrap();
}

fn removed_own_backups(env: &Env) -> Vec<PathBuf> {
    walk_files(
        &env.state
            .root_dir
            .join("restore-backups")
            .into_std_path_buf(),
    )
    .into_iter()
    .filter(|p| p.to_string_lossy().contains("removed-own"))
    .collect()
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn registry_deleted_teardown_never_restores_and_takes_no_backup_when_unedited() {
    let mut env = Env::new().await;
    crate::managed_paths::register_core_hooks();
    let dir = convert_pdf(&mut env).await;
    ensure_install_row(&env);

    // The updater's "unknown to the registry" path is `uninstall_skill`.
    let r = scenery_core::installer::uninstall_skill(&env.state, "pdf").unwrap();
    assert!(r.is_some());

    assert!(
        !dir.exists(),
        "revoke-style teardown removes, never restores"
    );
    assert!(fs::symlink_metadata(env.claude().join("pdf")).is_err());
    assert!(
        removed_own_backups(&env).is_empty(),
        "an unedited own skill needs no removed-own backup"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn registry_deleted_teardown_of_an_edited_own_skill_backs_up_and_does_not_restore() {
    let mut env = Env::new().await;
    crate::managed_paths::register_core_hooks();
    let dir = convert_pdf(&mut env).await;
    fs::write(dir.join("SKILL.md"), "MY EDITS").unwrap();
    ensure_install_row(&env);

    scenery_core::installer::uninstall_skill(&env.state, "pdf").unwrap();

    assert!(!dir.exists());
    assert!(!removed_own_backups(&env).is_empty());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn user_uninstall_through_the_core_hook_removes_and_reports_the_own_skill() {
    let mut env = Env::new().await;
    crate::managed_paths::register_core_hooks();
    let dir = convert_pdf(&mut env).await;
    ensure_install_row(&env);
    let done = scenery_core::installer::uninstall_skill_by_user(&env.state, "pdf")
        .unwrap()
        .expect("installed");
    assert!(!done.own.expect("own skill reported").local_edits);
    assert!(!dir.exists(), "no restore of the original");
    assert!(fs::symlink_metadata(env.claude().join("pdf")).is_err());
}

#[tokio::test]
async fn user_uninstall_of_a_catalog_skill_reports_no_own_skill() {
    let env = Env::new().await;
    crate::managed_paths::register_core_hooks();
    ensure_install_row(&env);
    let done = scenery_core::installer::uninstall_skill_by_user(&env.state, "pdf")
        .unwrap()
        .expect("installed");
    assert!(done.own.is_none(), "nothing for the backend to archive");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn recreating_the_folder_after_uninstall_is_managed_again() {
    let mut env = Env::new().await;
    crate::managed_paths::register_core_hooks();
    let dir = convert_pdf(&mut env).await;
    ensure_install_row(&env);
    scenery_core::installer::uninstall_skill_by_user(&env.state, "pdf").unwrap();
    assert!(!dir.exists());
    // The user recreates the skill with new content: converted like a new one,
    // and a later uninstall backs up nothing (no stale state from cycle one).
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: pdf\n---\nSECOND original\n",
    )
    .unwrap();
    env.seed_registry_version("pdf", "0.1.0");
    let m = env.managed_response("adam~pdf", "0.1.0", "manage", 1);
    let items = env.scan();
    let s = process_response(
        &env.ctx(true),
        response(vec![directive(&dir, "manage")]),
        &items,
    )
    .await;
    m.assert();
    assert_eq!(s.managed, 1, "{s:?}");
    assert!(dir.join(".scenery-managed.json").exists());

    let (_, own) =
        super::super::own_uninstall::uninstall_projection_detailed(&env.state, "pdf").unwrap();
    assert!(!own.expect("own").local_edits);
    assert!(!dir.exists());
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn release_only_touches_items_present_in_this_scan() {
    let mut env = Env::new().await;
    let (a, c) = differing_pair(&env);
    tick(&mut env, &[&a, &c]).await;
    assert_eq!(held_rows(&env), 2);
    // This scan has only the canonical copy, and no longer holds it: its row
    // is released; the other copy is absent from the scan, so its row stays.
    let mut items: Vec<DiscoveryItem> = env
        .scan()
        .into_iter()
        .filter(|i| Path::new(&i.source_path) == a)
        .collect();
    assert_eq!(items.len(), 1);
    items[0].local.as_mut().unwrap().treatment = Treatment::Convert;
    note_local_holds(&env.state, &items);
    let att = attention_list(&env.state);
    assert!(
        att.iter()
            .any(|r| Path::new(&r.source_path) == c && r.status == "held"),
        "{att:?}"
    );
    assert!(
        att.iter().all(|r| Path::new(&r.source_path) != a),
        "{att:?}"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A member edits a skill installed from the catalog: a plain local edit, not
/// suspicious. No hold, no `skill_held` audit event, nothing needing attention.
#[tokio::test]
async fn editing_an_installed_catalog_skill_is_not_held() {
    use crate::managed_paths::ManagedPathsPusher;
    let mut env = Env::new().await;
    ManagedPathsPusher::new(&env.state)
        .push_skill("caveman", None, b"---\nname: caveman\n---\nv1", &[])
        .unwrap();
    fs::write(
        env.agents().join("caveman/SKILL.md"),
        "---\nname: caveman\n---\nedited by me",
    )
    .unwrap();
    full_tick(&mut env).await;
    assert_eq!(skill_held_events(&env), 0);
    assert!(
        attention_list(&env.state).is_empty(),
        "{:?}",
        attention_list(&env.state)
    );
}
