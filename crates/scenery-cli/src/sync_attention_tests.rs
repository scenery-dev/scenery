#![allow(clippy::unwrap_used)]

use super::*;
use camino::Utf8PathBuf;
use scenery_core::state::AppState;
use scenery_daemon::managed_paths::local::LocalOutcome;
use std::fs;

struct Fx {
    _t: tempfile::TempDir,
    home: std::path::PathBuf,
    root: Utf8PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("h");
    fs::create_dir_all(&home).unwrap();
    let root = Utf8PathBuf::from_path_buf(home.join("data")).unwrap();
    Fx { _t: t, home, root }
}

/// Points `HOME` at the fixture home (the client of a skill folder and the
/// `~` form of a path both come from it); restored on drop.
struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    home_override: Option<scenery_core::home::HomeOverride>,
    prev_extra: Option<std::ffi::OsString>,
}

fn home_guard(f: &Fx) -> HomeGuard {
    let lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let g = HomeGuard {
        _lock: lock,
        home_override: Some(scenery_core::home::HomeOverride::set(&f.home)),
        prev_extra: std::env::var_os("SCENERY_EXTRA_SKILL_ROOTS"),
    };
    std::env::remove_var("SCENERY_EXTRA_SKILL_ROOTS");
    g
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        drop(self.home_override.take());
        if let Some(v) = &self.prev_extra {
            std::env::set_var("SCENERY_EXTRA_SKILL_ROOTS", v);
        }
    }
}

fn db(f: &Fx) -> Connection {
    let s = AppState::bootstrap_in(f.root.clone()).unwrap();
    Connection::open(s.db_path.as_std_path()).unwrap()
}

fn attempt(c: &Connection, slug: &str, path: &str, status: &str, reason: Option<&str>) {
    c.execute(
        "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
         VALUES (?1, ?2, ?3, ?4, 'now')",
        rusqlite::params![slug, path, status, reason],
    )
    .unwrap();
}

fn server(c: &Connection, kind: &str, slug: &str, path: &str, status: &str, request: Option<&str>) {
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, status, request_status, fetched_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, 1)",
        rusqlite::params![kind, slug, path, status, request],
    )
    .unwrap();
}

fn local(c: &Connection, id: &str, kind: &str, state: &str, prev: Option<&str>) {
    let slug = id.rsplit(':').next().unwrap();
    c.execute(
        "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, '[]', ?5, 'now')",
        rusqlite::params![id, kind, slug, state, prev],
    )
    .unwrap();
}

fn pairs(r: &AttentionReport) -> Vec<(String, &'static str)> {
    let mut v: Vec<_> = r.items.iter().map(|i| (i.id.clone(), i.state)).collect();
    v.sort();
    v
}

#[test]
fn attention_lists_only_what_needs_the_user() {
    let f = fx();
    let _home = home_guard(&f);
    let c = db(&f);
    let sk = f.home.join(".claude/skills");
    let p = |n: &str| sk.join(n).to_string_lossy().into_owned();
    attempt(
        &c,
        "held-one",
        &p("held-one"),
        "held",
        Some("secrets_detected"),
    );
    attempt(
        &c,
        "failed-one",
        &p("failed-one"),
        "failed",
        Some("upload_failed"),
    );
    attempt(&c, "blocked-one", &p("blocked-one"), "blocked", None);
    attempt(&c, "fine", &p("fine"), "managed", None);
    attempt(&c, "seen", &p("seen"), "tracked", Some("foreign"));
    // The server's answers for MCP servers.
    server(
        &c,
        "mcp",
        "Cursor:rej",
        "~/.cursor/mcp.json#rej",
        "submitted",
        Some("rejected"),
    );
    server(
        &c,
        "mcp",
        "Cursor:wait",
        "~/.cursor/mcp.json#wait",
        "submitted",
        Some("pending"),
    );
    server(
        &c,
        "mcp",
        "Cursor:ok",
        "~/.cursor/mcp.json#ok",
        "adopted",
        Some("approved"),
    );
    // Turned off by Scenery (listed) and by the user (not listed).
    local(&c, "skill:shared:off-by-scenery", "skill", "disabled", None);
    local(
        &c,
        "skill:shared:off-by-scenery-2",
        "skill",
        "disabled",
        Some(r#"{"x":1}"#),
    );
    local(
        &c,
        "skill:shared:off-by-user",
        "skill",
        "disabled",
        Some(r#"{"by":"user"}"#),
    );

    let r = collect(&c, &f.home, &f.root).unwrap();
    let ids: Vec<_> = pairs(&r)
        .into_iter()
        .map(|(i, s)| format!("{i}={s}"))
        .collect();
    assert_eq!(
        ids,
        vec![
            "mcp:cursor:rej=rejected",
            "skill:claude-code:blocked-one=blocked",
            "skill:claude-code:failed-one=failed",
            "skill:claude-code:held-one=held",
            "skill:shared:off-by-scenery=turned_off",
            "skill:shared:off-by-scenery-2=turned_off",
        ]
    );
    let held = r.items.iter().find(|i| i.name == "held-one").unwrap();
    assert_eq!(held.kind, "skill");
    assert_eq!(held.reason.as_deref(), Some("secrets_detected"));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "sync_attention");
    assert_eq!(v["sign_in"], "none");
    assert!(v["last_sync"].is_null());
    assert!(v.get("skipped").is_none());
}

/// A cached server row for a path the device no longer has (the copy the user
/// just set aside: no attempt, no marker, no `local_items` row) carries the
/// runner's own hold echoed back. It is not "blocked by IT" and is not listed.
#[test]
fn a_stale_server_hold_for_a_set_aside_path_is_not_listed() {
    let f = fx();
    let _home = home_guard(&f);
    let c = db(&f);
    let path = f.home.join(".claude/skills/t6-pair");
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, status, blocked_reason, fetched_at) \
         VALUES ('skill', 't6-pair', ?1, 'blocked', 'slug_collision', 1)",
        [path.to_string_lossy()],
    )
    .unwrap();
    let r = collect(&c, &f.home, &f.root).unwrap();
    assert!(r.items.is_empty(), "{:?}", pairs(&r));

    // Whatever the server's reason: a path the device no longer has is never
    // listed, a revoke or an ingest refusal included.
    for reason in ["revoked", "scan_rejected", "invalid_skill"] {
        c.execute("UPDATE discovery_status SET blocked_reason = ?1", [reason])
            .unwrap();
        let r = collect(&c, &f.home, &f.root).unwrap();
        assert!(r.items.is_empty(), "{reason}: {:?}", pairs(&r));
    }

    // A revoked skill that IS still on the Mac is listed through its local row.
    c.execute("UPDATE discovery_status SET blocked_reason = 'revoked'", [])
        .unwrap();
    attempt(
        &c,
        "t6-pair",
        &path.to_string_lossy(),
        "revoked",
        Some("revoked"),
    );
    let r = collect(&c, &f.home, &f.root).unwrap();
    assert_eq!(
        pairs(&r),
        vec![("skill:claude-code:t6-pair".to_string(), "blocked")]
    );
}

/// A handed-over own skill IT removed: its `local_items` row is `removed` and
/// the server's stale `revoked` row remains. A removed skill is not present on
/// this device, so it is not listed.
#[test]
fn a_removed_skill_with_a_stale_revoked_row_is_not_listed() {
    let f = fx();
    let _home = home_guard(&f);
    let c = db(&f);
    let path = f.home.join(".agents/skills/gone");
    local(&c, "skill:shared:gone", "skill", "removed", None);
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, status, blocked_reason, fetched_at) \
         VALUES ('skill', 'gone', ?1, 'blocked', 'revoked', 1)",
        [path.to_string_lossy()],
    )
    .unwrap();
    let r = collect(&c, &f.home, &f.root).unwrap();
    assert!(r.items.is_empty(), "{:?}", pairs(&r));
}

#[test]
fn a_plugin_turned_off_is_not_listed() {
    let f = fx();
    let _home = home_guard(&f);
    let c = db(&f);
    local(
        &c,
        "plugin:claude-code:p@m",
        "plugin",
        "off",
        Some(r#"true"#),
    );
    local(
        &c,
        "plugin:shared:q@scn-o-r",
        "market_plugin",
        "disabled",
        None,
    );
    local(&c, "skill:shared:checked", "skill", "disabled", None);
    let r = collect(&c, &f.home, &f.root).unwrap();
    assert_eq!(
        pairs(&r),
        vec![("skill:shared:checked".to_string(), "turned_off")]
    );
}

#[test]
fn attention_reports_sign_in_and_last_sync_like_status() {
    let f = fx();
    let c = db(&f);
    let reg = "https://attention-signin.example";
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
        [reg],
    )
    .unwrap();
    c.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('last_sync_at', '1700000000')",
        [],
    )
    .unwrap();
    crate::doctor::TEST_SIGN_IN_ACCESS
        .lock()
        .unwrap()
        .push((reg.to_string(), scenery_core::auth::KeychainAccess::Locked));
    let v = serde_json::to_value(collect(&c, &f.home, &f.root).unwrap()).unwrap();
    assert_eq!(v["sign_in"], "locked");
    assert_eq!(v["last_sync"], "2023-11-14T22:13:20+00:00");
}

/// The menu bar sees a session the server ended the way `status` does.
#[test]
fn attention_reports_an_ended_session() {
    let f = fx();
    let c = db(&f);
    c.execute(
        "INSERT INTO sync_state (key, value) VALUES ('session_ended_registry', 'https://r.example')",
        [],
    )
    .unwrap();
    let v = serde_json::to_value(collect(&c, &f.home, &f.root).unwrap()).unwrap();
    assert_eq!(v["sign_in"], "ended");
    // A revoked device wins over the ended session, as in `status`.
    c.execute(
        "INSERT INTO sync_state (key, value) VALUES ('device_revoked_at', '2026-12-14T10:00:00Z')",
        [],
    )
    .unwrap();
    let v = serde_json::to_value(collect(&c, &f.home, &f.root).unwrap()).unwrap();
    assert_eq!(v["sign_in"], "revoked");
}

#[test]
fn attention_with_missing_db_exits_1() {
    let f = fx();
    let mut out = Vec::new();
    assert_eq!(run_in(&f.root, &f.home, true, &mut out), 1);
    assert!(out.is_empty());
    assert!(!f.root.as_std_path().exists(), "creates nothing");
}

#[test]
fn attention_with_a_locked_db_exits_1() {
    let f = fx();
    let c = db(&f);
    c.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;")
        .unwrap();
    let mut out = Vec::new();
    assert_eq!(run_in(&f.root, &f.home, true, &mut out), 1);
    assert!(out.is_empty());
    drop(c);
}

/// The ids `sync attention` prints are the ids `inventory --json` prints for
/// the same items, from the same temp home.
#[test]
fn attention_ids_match_inventory_ids() {
    let f = fx();
    let _home = home_guard(&f);

    let mk = |root: &str, slug: &str| {
        let d = f.home.join(root).join(slug);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("SKILL.md"), format!("---\nname: {slug}\n---\nx\n")).unwrap();
        d
    };
    let held = mk(".claude/skills", "held-skill");
    let failed = mk(".agents/skills", "failed-skill");
    let other = mk(".pi/agent/skills", "other-skill");
    fs::create_dir_all(f.home.join(".cursor")).unwrap();
    fs::write(
        f.home.join(".cursor/mcp.json"),
        r#"{"mcpServers":{"rej-srv":{"command":"npx","args":["x"]}}}"#,
    )
    .unwrap();

    let c = db(&f);
    attempt(
        &c,
        "held-skill",
        &held.to_string_lossy(),
        "held",
        Some("suspicious"),
    );
    attempt(
        &c,
        "failed-skill",
        &failed.to_string_lossy(),
        "failed",
        None,
    );
    attempt(&c, "other-skill", &other.to_string_lossy(), "blocked", None);
    server(
        &c,
        "mcp",
        "Cursor:rej-srv",
        "~/.cursor/mcp.json#rej-srv",
        "submitted",
        Some("rejected"),
    );

    // Turned off by the basic check (listed) and an own skill the user turned
    // off (never listed), each with a server row naming the parked folder.
    turned_off_by_the_check(&f, "quick-setup");
    let mine = f.root.join("disabled/mine-off");
    fs::create_dir_all(mine.as_std_path()).unwrap();
    fs::write(
        mine.join("SKILL.md").as_std_path(),
        "---\nname: mine-off\n---\nx\n",
    )
    .unwrap();
    local(
        &c,
        "skill:shared:mine-off",
        "skill",
        "disabled",
        Some(r#"{"by":"user"}"#),
    );
    server(
        &c,
        "skill",
        "mine-off",
        &scenery_core::path_mask::mask_user_paths_in(mine.as_str(), Some(&f.home)),
        "pending",
        None,
    );

    let att = collect(&c, &f.home, &f.root).unwrap();
    let mut got: Vec<String> = att.items.iter().map(|i| i.id.clone()).collect();
    got.sort();
    let unique: std::collections::BTreeSet<&String> = got.iter().collect();
    assert_eq!(unique.len(), got.len(), "each id once: {got:?}");

    let inv = scenery_daemon::managed_paths::inventory::collect_with_sync(
        &f.home,
        Some(f.root.join("state.db").as_std_path()),
        time::OffsetDateTime::UNIX_EPOCH,
        true,
    )
    .unwrap();
    let mut want: Vec<String> = inv
        .items
        .iter()
        .filter(|i| {
            i.sync.as_ref().is_some_and(|s| {
                ["held", "failed", "blocked", "rejected", "turned_off"].contains(&s.state)
            })
        })
        .map(|i| i.id.clone())
        // A skill the user turned off is their own choice: never listed.
        .filter(|id| id != "skill:shared:mine-off")
        .collect();
    want.sort();

    // Every listed id is an item of the inventory for the same home, and the
    // turned-off skill is one item there too.
    let ids: Vec<&String> = inv.items.iter().map(|i| &i.id).collect();
    for id in &got {
        assert!(ids.contains(&id), "{id} is not in the inventory: {ids:?}");
    }
    assert_eq!(
        ids.iter().filter(|i| i.ends_with(":quick-setup")).count(),
        1,
        "{ids:?}"
    );
    assert!(!want.is_empty());
    assert!(
        got.contains(&"skill:shared:quick-setup".to_string()),
        "{got:?}"
    );
    assert_eq!(got, want);
    assert_eq!(att.skipped, None);
}

/// A skill the basic check turned off in free mode: the files are parked in
/// `<data>/disabled/<slug>` and the server's cached row names that parked
/// folder (the daemon reports where it found the skill). It is one skill:
/// listed once, with its `local_items` id, never a second id derived from the
/// runner's own data folder.
fn turned_off_by_the_check(f: &Fx, slug: &str) {
    use scenery_daemon::managed_paths::local::{disable_skill, manage_skill, SkillSource};
    let state = AppState::bootstrap_in(f.root.clone()).unwrap();
    let d = f.home.join(".claude/skills").join(slug);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("SKILL.md"), format!("---\nname: {slug}\n---\nx\n")).unwrap();
    let r = manage_skill(
        &state,
        &f.home,
        slug,
        &[SkillSource {
            id: format!("skill:claude-code:{slug}"),
            path: d,
            expected_hash: None,
        }],
        None,
    );
    assert!(r.iter().all(|r| r.result == LocalOutcome::Managed), "{r:?}");
    let off = disable_skill(&state, &f.home, &format!("skill:shared:{slug}"));
    assert_eq!(off.result, LocalOutcome::Disabled, "{}", off.message);
    let parked = f.root.join("disabled").join(slug);
    assert!(parked.as_std_path().is_dir());
    server(
        &db(f),
        "skill",
        slug,
        &scenery_core::path_mask::mask_user_paths_in(parked.as_str(), Some(&f.home)),
        "pending",
        None,
    );
}

#[test]
fn a_turned_off_skill_is_listed_once_with_its_own_id() {
    let f = fx();
    let _home = home_guard(&f);
    turned_off_by_the_check(&f, "quick-setup");
    let r = collect(&db(&f), &f.home, &f.root).unwrap();
    assert_eq!(
        pairs(&r),
        vec![("skill:shared:quick-setup".to_string(), "turned_off")]
    );
}

#[test]
fn a_row_whose_id_cannot_be_derived_is_skipped_and_counted() {
    let f = fx();
    let c = db(&f);
    // A path with no folder to take a client from.
    attempt(&c, "orphan", "orphan", "held", Some("suspicious"));
    server(&c, "mcp", "no-colon-slug", "x#y", "blocked", None);
    let r = collect(&c, &f.home, &f.root).unwrap();
    assert!(r.items.is_empty());
    assert_eq!(r.skipped, Some(2));
}

/// A found MCP server whose name holds this computer's name: the name is the
/// server's identity, so it goes up as written, comes back the same, and
/// `sync attention` and the inventory give the item one id.
#[test]
fn an_mcp_server_named_after_this_computer_has_one_id_in_attention_and_inventory() {
    let f = fx();
    let _home = home_guard(&f);
    let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
        scenery_core::mask_context::MaskContext {
            homes: vec![scenery_core::path_key::stored(&f.home)],
            user_names: vec![],
            host_names: vec![
                "PC-ALICE".to_string(),
                "pc-alice.corp.example.com".to_string(),
            ],
        },
    );
    fs::create_dir_all(f.home.join(".cursor")).unwrap();
    fs::write(
        f.home.join(".cursor/mcp.json"),
        r#"{"mcpServers":{
            "pc-alice":{"command":"npx","args":["-y","one"]},
            "fs@PC-ALICE":{"command":"npx","args":["-y","two"]},
            "fs@pc-alice.corp.example.com":{"command":"npx","args":["-y","three"]}}}"#,
    )
    .unwrap();
    let c = db(&f);

    // What this device uploads, echoed back by the server as rejected by IT.
    let up = scenery_daemon::managed_paths::scan_collect::collect_for_scan(&f.home, true).unwrap();
    let mcp: Vec<_> = up.items.iter().filter(|i| i.kind == "mcp").collect();
    assert_eq!(mcp.len(), 3, "{mcp:?}");
    for i in &mcp {
        server(
            &c,
            "mcp",
            &i.slug,
            &i.source_path,
            "submitted",
            Some("rejected"),
        );
    }

    let att = collect(&c, &f.home, &f.root).unwrap();
    assert_eq!(att.skipped, None);
    let want = vec![
        ("mcp:cursor:fs@PC-ALICE".to_string(), "rejected"),
        (
            "mcp:cursor:fs@pc-alice.corp.example.com".to_string(),
            "rejected",
        ),
        ("mcp:cursor:pc-alice".to_string(), "rejected"),
    ];
    assert_eq!(pairs(&att), want);
    let names: Vec<&str> = att.items.iter().map(|i| i.name.as_str()).collect();
    assert!(names.contains(&"pc-alice"), "{names:?}");

    let inv = scenery_daemon::managed_paths::inventory::collect_with_sync(
        &f.home,
        Some(f.root.join("state.db").as_std_path()),
        time::OffsetDateTime::UNIX_EPOCH,
        true,
    )
    .unwrap();
    let mut listed: Vec<(String, &'static str)> = inv
        .items
        .iter()
        .filter(|i| i.kind == "mcp")
        .map(|i| (i.id.clone(), i.sync.as_ref().map_or("none", |s| s.state)))
        .collect();
    listed.sort();
    assert_eq!(listed, want, "the inventory names and reads them the same");
}
