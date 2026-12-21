#![allow(clippy::unwrap_used)]
use super::*;

// Windows: paths come out with backslash separators (Files plan).
#[cfg(unix)]
#[test]
fn uploaded_discoveries_carry_no_local_user_name() {
    let home = dirs::home_dir().unwrap();
    let skill = home
        .join(".agents/skills/pdf")
        .to_string_lossy()
        .to_string();
    let items = vec![
        DiscoveryItem {
            kind: "skill".into(),
            slug: "pdf".into(),
            source_path: skill.clone(),
            canonical_hash: "h".into(),
            detail: Some(serde_json::json!({"note": "/Users/alice/x"})),
            local: None,
        },
        DiscoveryItem {
            kind: "skill".into(),
            slug: "other".into(),
            source_path: "/home/alice/.pi/agent/skills/other".into(),
            canonical_hash: "h".into(),
            detail: None,
            local: None,
        },
    ];
    let wire = serde_json::to_string(&masked_for_upload(&items)).unwrap();
    for needle in [
        home.to_string_lossy().as_ref(),
        "/Users/alice",
        "/home/alice",
    ] {
        assert!(!wire.contains(needle), "{needle} leaked: {wire}");
    }
    assert!(wire.contains("~/.agents/skills/pdf"));
    // The caller's items stay absolute for local use.
    assert_eq!(items[0].source_path, skill);
}

// ── Free-mode skills the hand-over never takes are reported as tracked ───────

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(unix)]
mod tracked_free_mode {
    use super::*;
    use crate::managed_paths::local::{self, LocalOutcome, MarketInstallRequest};
    use crate::managed_paths::unpaired_tests::{free_mode_skill, Env};
    use std::collections::BTreeMap;
    use std::path::Path;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    /// Every entry under `root`: kind, mode and bytes or link target.
    fn tree(root: &Path) -> BTreeMap<String, String> {
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().to_string();
                let m = std::fs::symlink_metadata(&p).unwrap();
                if m.file_type().is_symlink() {
                    out.insert(rel, format!("link {:?}", std::fs::read_link(&p).unwrap()));
                } else if m.is_dir() {
                    out.insert(rel, "dir".into());
                    walk(base, &p, out);
                } else {
                    out.insert(rel, format!("file {:?}", std::fs::read(&p).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn market_skill(env: &Env, slug: &str) {
        let snap = env.state.root_dir.as_std_path().join("snap").join(slug);
        std::fs::create_dir_all(&snap).unwrap();
        std::fs::write(
            snap.join("SKILL.md"),
            format!("---\nname: {slug}\ndescription: \"Use when testing\"\n---\n\nbody\n"),
        )
        .unwrap();
        let hash = scenery_core::skill_tree::survey(&snap).unwrap().tree_hash;
        let item_id = format!("market:o/r:skill:{slug}");
        let r = local::install_market_skill(
            &env.state,
            &env.home,
            &MarketInstallRequest {
                item_id: &item_id,
                repo: "o/r",
                commit: COMMIT,
                install_name: slug,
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
    }

    fn roots(env: &Env) -> Vec<std::path::PathBuf> {
        vec![
            env.home.join(".agents/skills"),
            env.home.join(".claude/skills"),
        ]
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[test]
    fn linked_repo_skill_is_reported_tracked() {
        let env = Env::new();
        market_skill(&env, "mk");
        let conn = env.conn();
        let before = tree(&env.home);

        let items = collect_discoveries_in(&conn, &roots(&env));

        assert_eq!(tree(&env.home), before, "nothing on disk may change");
        let skills: Vec<_> = items.iter().filter(|i| i.kind == "skill").collect();
        assert_eq!(skills.len(), 1, "{skills:?}");
        let item = skills[0];
        assert_eq!(item.slug, "mk");
        let d = item.detail.as_ref().unwrap();
        assert_eq!(d["treatment"], "track");
        assert_eq!(d["tracked_reason"], "linked_repo");
        assert_eq!(d["source_repo"], "o/r");
        assert_eq!(d["source_commit"], COMMIT);
        assert!(item.local.as_ref().unwrap().treatment.is_report_only());
        let wire = serde_json::to_string(&masked_for_upload(&items)).unwrap();
        assert!(
            !wire.contains(env.home.to_string_lossy().as_ref()),
            "{wire}"
        );
        assert!(wire.contains("~/.agents/skills/mk"), "{wire}");
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[test]
    fn turned_off_skill_is_reported_tracked() {
        let env = Env::new();
        free_mode_skill(&env, "alpha");
        let r = local::disable_skill(&env.state, &env.home, "skill:shared:alpha");
        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
        let conn = env.conn();
        let before = tree(&env.home);
        let data = env.state.root_dir.as_std_path().join("disabled");
        let data_before = tree(&data);

        let items = collect_discoveries_in(&conn, &roots(&env));

        assert_eq!(tree(&env.home), before, "nothing on disk may change");
        assert_eq!(tree(&data), data_before, "the set-aside copy is untouched");
        let skills: Vec<_> = items.iter().filter(|i| i.kind == "skill").collect();
        assert_eq!(skills.len(), 1, "{skills:?}");
        let d = skills[0].detail.as_ref().unwrap();
        assert_eq!(d["treatment"], "track");
        assert_eq!(d["tracked_reason"], "turned_off");
        assert!(
            skills[0].source_path.ends_with("disabled/alpha"),
            "{}",
            skills[0].source_path
        );
        let wire = serde_json::to_string(&masked_for_upload(&items)).unwrap();
        assert!(
            !wire.contains(env.home.to_string_lossy().as_ref()),
            "{wire}"
        );
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[test]
    fn turned_off_path_is_masked_to_home_when_the_data_folder_is_under_it() {
        let env = Env::new_data_under_home();
        free_mode_skill(&env, "alpha");
        let r = local::disable_skill(&env.state, &env.home, "skill:shared:alpha");
        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);

        let items = collect_discoveries_in(&env.conn(), &roots(&env));
        let masked = masked_for_upload(&items);
        let skills: Vec<_> = masked.iter().filter(|i| i.kind == "skill").collect();
        assert_eq!(skills.len(), 1);
        assert!(
            skills[0].source_path.starts_with("~/"),
            "{}",
            skills[0].source_path
        );
        let wire = serde_json::to_string(&masked).unwrap();
        assert!(
            !wire.contains(env.home.to_string_lossy().as_ref()),
            "{wire}"
        );
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[test]
    fn turned_off_linked_repo_skill_keeps_its_source() {
        let env = Env::new();
        market_skill(&env, "mk");
        let r = local::disable_skill(&env.state, &env.home, "skill:shared:mk");
        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);

        let items = collect_discoveries_in(&env.conn(), &roots(&env));
        let skills: Vec<_> = items.iter().filter(|i| i.kind == "skill").collect();
        assert_eq!(skills.len(), 1, "{skills:?}");
        let d = skills[0].detail.as_ref().unwrap();
        assert_eq!(d["tracked_reason"], "turned_off");
        assert_eq!(d["source_repo"], "o/r");
        assert_eq!(d["source_commit"], COMMIT);
    }

    #[cfg(unix)]
    /// The stray's row goes on the very next tick even when that tick has
    /// nothing to report (no skill, no POST): the release runs before
    /// collection.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_relinked_collision_is_released_on_a_tick_with_nothing_to_report() {
        let env = Env::new_data_under_home();
        let server = mockito::Server::new_async().await;
        env.sign_in(&server.url());
        let canonical = env.home.join(".agents/skills/notes");
        std::fs::create_dir_all(&canonical).unwrap();
        let link = env.home.join(".claude/skills/notes");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&canonical, &link).unwrap();
        env.conn()
            .execute(
                "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
                 VALUES ('notes', ?1, 'held', 'slug_collision', 'now')",
                [link.to_string_lossy()],
            )
            .unwrap();

        let state =
            std::sync::Arc::new(AppState::bootstrap_in(env.state.root_dir.clone()).unwrap());
        let reported = run_once(state, server.url()).await.unwrap();

        assert_eq!(reported, 0, "nothing to report");
        let held: i64 = env
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM auto_manage_attempts WHERE status = 'held'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 0);
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_hold_answer_for_a_turned_off_skill_records_nothing() {
        let env = Env::new_data_under_home();
        let mut server = mockito::Server::new_async().await;
        env.sign_in(&server.url());
        free_mode_skill(&env, "alpha");
        let r = local::disable_skill(&env.state, &env.home, "skill:shared:alpha");
        assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
        let path = env
            .state
            .root_dir
            .as_std_path()
            .join("disabled/alpha")
            .to_string_lossy()
            .into_owned();
        let masked = scenery_core::path_mask::mask_user_paths(&path);
        let post = server
            .mock("POST", "/portal/managed-paths/discoveries")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "accepted": [], "deduped": [],
                    "directives": [{"discovery_id": "d", "source_path": masked,
                                    "action": "hold", "reason": "suspicious"}],
                    "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
                })
                .to_string(),
            )
            .expect(1)
            .create();

        let state =
            std::sync::Arc::new(AppState::bootstrap_in(env.state.root_dir.clone()).unwrap());
        run_once(state, server.url()).await.unwrap();

        post.assert();
        let conn = env.conn();
        let attempts: i64 = conn
            .query_row("SELECT COUNT(*) FROM auto_manage_attempts", [], |r| {
                r.get(0)
            })
            .unwrap();
        let tracked: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracked_skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!((attempts, tracked), (0, 0));
    }

    #[test]
    fn own_free_mode_skill_is_still_skipped_here() {
        let env = Env::new();
        free_mode_skill(&env, "mine");
        let items = collect_discoveries_in(&env.conn(), &roots(&env));
        assert!(items.iter().all(|i| i.kind != "skill"), "{items:?}");
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn fifty_linked_repo_skills_go_in_one_batch() {
        let env = Env::new();
        let mut server = mockito::Server::new_async().await;
        env.sign_in(&server.url());
        let slugs: Vec<String> = (0..50).map(|i| format!("mk{i:02}")).collect();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
        for s in &slugs {
            market_skill(&env, s);
            // Settled, so only the report-only rule keeps a `track` answer from acting.
            let dir = env.home.join(".agents/skills").join(s);
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                std::fs::File::open(e.path())
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
            std::fs::File::open(&dir)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let before = tree(&env.home);
        let directives: Vec<_> = slugs
            .iter()
            .map(|s| {
                serde_json::json!({
                    "discovery_id": s,
                    "source_path": format!("~/.agents/skills/{s}"),
                    "action": "track",
                    "reason": "tracked",
                })
            })
            .collect();
        let post = server
            .mock("POST", "/portal/managed-paths/discoveries")
            .match_request(|req| {
                let v: serde_json::Value = serde_json::from_slice(&req.body().unwrap()).unwrap();
                let items = v["items"].as_array().unwrap();
                items.len() == 50
                    && items
                        .iter()
                        .all(|i| i["detail"]["tracked_reason"] == "linked_repo")
            })
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "accepted": [], "deduped": [], "directives": directives,
                    "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
                })
                .to_string(),
            )
            .expect(1)
            .create();
        let upload = server
            .mock("POST", "/runner/skills/auto-manage")
            .expect(0)
            .create();

        let state =
            std::sync::Arc::new(AppState::bootstrap_in(env.state.root_dir.clone()).unwrap());
        run_once(state, server.url()).await.unwrap();

        post.assert();
        upload.assert();
        assert_eq!(tree(&env.home), before, "nothing on disk may change");
    }
}

// ── Installed Claude Code plugins are reported each tick ─────────────────────

mod installed_plugins {
    use super::*;
    use std::path::Path;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// A home with the given `installed_plugins.json` keys, each installed
    /// under `plugins/cache/<mkt>/<name>/<ver>/`.
    fn home_with(keys: &[&str]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut plugins = serde_json::Map::new();
        for key in keys {
            let (name, mkt) = key.rsplit_once('@').unwrap();
            let dir = home.join(format!(".claude/plugins/cache/{mkt}/{name}/1.0.0"));
            write(&dir.join(".claude-plugin/plugin.json"), "{}");
            // An older cached version folder that is not the install.
            write(
                &home.join(format!(".claude/plugins/cache/{mkt}/{name}/0.9.0/x")),
                "old",
            );
            plugins.insert(
                (*key).into(),
                serde_json::json!([{"scope": "user", "installPath": dir, "version": "1.0.0"}]),
            );
        }
        write(
            &home.join(".claude/plugins/installed_plugins.json"),
            &serde_json::json!({"version": 2, "plugins": plugins}).to_string(),
        );
        tmp
    }

    #[cfg(unix)]
    fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut es: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
            es.sort_by_key(|e| e.path());
            for e in es {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push((p.to_string_lossy().into(), std::fs::read(&p).unwrap()));
                }
            }
        }
        let mut v = Vec::new();
        walk(root, &mut v);
        v
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[test]
    fn installed_plugins_are_reported_each_tick() {
        let tmp = home_with(&["alpha@acme", "beta@scn-linked"]);
        let before = snapshot(tmp.path());

        let recorded: std::collections::HashSet<String> = ["scn-linked".to_string()].into();
        for _ in 0..2 {
            let items = installed_plugin_items(tmp.path(), Some(&recorded));
            assert_eq!(items.len(), 2, "{items:?}");
            assert!(items.iter().all(|i| i.kind == "plugin"));
            assert!(items.iter().all(|i| i.local.is_none()));
            let mut slugs: Vec<_> = items.iter().map(|i| i.slug.as_str()).collect();
            slugs.sort();
            assert_eq!(slugs, ["alpha@acme", "beta@scn-linked"]);
            let alpha = items.iter().find(|i| i.slug == "alpha@acme").unwrap();
            let d = alpha.detail.as_ref().unwrap();
            assert_eq!(d["source"], "claude-code");
            assert_eq!(d["client_name"], "claude-code");
            assert!(d.get("tracked_reason").is_none());
            let beta = items.iter().find(|i| i.slug == "beta@scn-linked").unwrap();
            assert_eq!(
                beta.detail.as_ref().unwrap()["tracked_reason"],
                "linked_repo"
            );

            let wire = serde_json::to_string(&masked_for_upload(&items)).unwrap();
            assert!(
                !wire.contains(tmp.path().to_string_lossy().as_ref()),
                "home leaked: {wire}"
            );
            assert!(wire.contains("~/.claude/plugins"), "{wire}");
        }
        assert_eq!(snapshot(tmp.path()), before, "nothing on disk may change");
    }

    /// A `scn-*` marketplace is a linked repo only when `state.db` records
    /// it: with no record (or no readable `state.db`) it is an ordinary
    /// marketplace and the item makes no linked-repo claim.
    #[test]
    fn scn_marketplace_is_a_linked_repo_only_with_its_record() {
        let tmp = home_with(&["beta@scn-linked"]);
        let reason = |recorded: Option<&std::collections::HashSet<String>>| {
            let items = installed_plugin_items(tmp.path(), recorded);
            assert_eq!(items.len(), 1, "the plugin is always reported");
            items[0]
                .detail
                .as_ref()
                .unwrap()
                .get("tracked_reason")
                .cloned()
        };
        let recorded: std::collections::HashSet<String> = ["scn-linked".to_string()].into();
        assert_eq!(reason(Some(&recorded)), Some("linked_repo".into()));
        assert_eq!(reason(Some(&Default::default())), None);
        assert_eq!(reason(None), None);
    }

    #[test]
    fn anthropic_official_plugins_are_not_reported() {
        let tmp = home_with(&["x@claude-plugins-official", "y@claude-plugins-official"]);
        assert!(installed_plugin_items(tmp.path(), None).is_empty());
    }

    #[test]
    fn missing_or_malformed_plugin_list_reports_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(installed_plugin_items(tmp.path(), None).is_empty());
        write(
            &tmp.path().join(".claude/plugins/installed_plugins.json"),
            "{nope",
        );
        assert!(installed_plugin_items(tmp.path(), None).is_empty());
    }
}
