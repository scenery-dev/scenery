//! `for_item`: one test per row of the sync-state table (first match wins).
#![allow(clippy::unwrap_used)]

use super::*;
use rusqlite::params;

const SKILL: &str = "/Users/u/.agents/skills/notes";

fn db() -> Connection {
    scenery_core::state::ephemeral_schema_connection().unwrap()
}

fn attempt(c: &Connection, slug: &str, path: &str, status: &str, reason: Option<&str>) {
    c.execute(
        "INSERT INTO auto_manage_attempts (slug, source_path, last_hash, status, reason, fail_count, last_try, next_try_at) \
         VALUES (?1, ?2, 'h', ?3, ?4, 0, 't', 0)",
        params![slug, path, status, reason],
    )
    .unwrap();
}

fn local(c: &Connection, kind: &str, slug: &str, state: &str) {
    c.execute(
        "INSERT INTO local_items (id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, '[]', NULL, 't')",
        params![format!("{kind}:shared:{slug}"), kind, slug, state],
    )
    .unwrap();
}

fn marker(c: &Connection, path: &str, slug: &str, origin: Option<&str>, skill_id: Option<&str>) {
    c.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin, skill_id) \
         VALUES (?1, 'skill', ?2, 'x', 'now', ?3, ?4)",
        params![path, slug, origin, skill_id],
    )
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn server(
    c: &Connection,
    kind: &str,
    slug: &str,
    path: &str,
    status: Option<&str>,
    tracked: Option<&str>,
    request: Option<(&str, &str)>,
) {
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, discovery_id, status, tracked_reason, blocked_reason, skill_id, request_id, request_status) \
         VALUES (?1, ?2, ?3, 'disc-1', ?4, ?5, 'policy', 'sk-1', ?6, ?7)",
        params![kind, slug, path, status, tracked, request.map(|r| r.0), request.map(|r| r.1)],
    )
    .unwrap();
}

fn skill(c: &Connection) -> SyncView {
    for_item(c, "skill", "notes", Path::new(SKILL)).unwrap()
}

#[test]
fn state_turned_off() {
    for s in ["disabled", "off"] {
        let c = db();
        local(&c, "skill", "notes", s);
        assert_eq!(skill(&c).state, "turned_off", "{s}");
    }
}

#[test]
fn state_held_carries_reason() {
    let c = db();
    attempt(&c, "notes", SKILL, "held", Some("slug_collision"));
    let v = skill(&c);
    assert_eq!(v.state, "held");
    assert_eq!(v.reason.as_deref(), Some("slug_collision"));
}

#[test]
fn state_blocked_from_attempt() {
    let c = db();
    attempt(&c, "notes", SKILL, "blocked", Some("policy"));
    assert_eq!(skill(&c).state, "blocked");
}

fn server_blocked(c: &Connection, kind: &str, slug: &str, path: &str, reason: &str) {
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, discovery_id, status, blocked_reason) \
         VALUES (?1, ?2, ?3, 'disc-1', 'blocked', ?4)",
        params![kind, slug, path, reason],
    )
    .unwrap();
}

/// Only IT's revoke is "Blocked by IT".
#[test]
fn state_blocked_from_a_server_revoke() {
    let c = db();
    server_blocked(&c, "skill", "notes", "~/.agents/skills/notes", "revoked");
    let v = for_item(&c, "skill", "notes", Path::new("~/.agents/skills/notes")).unwrap();
    assert_eq!(v.state, "blocked");
    assert_eq!(v.reason.as_deref(), Some("revoked"));
    assert_eq!(v.discovery_id.as_deref(), Some("disc-1"));
}

/// A row the security scan or the ingest refused is "Couldn't sync" with the
/// reason, never "Blocked by IT".
#[test]
fn an_ingest_block_on_the_server_reads_failed() {
    for r in [
        "scan_rejected",
        "secrets_detected",
        "invalid_skill",
        "invalid_archive",
        "identity_conflict",
    ] {
        let c = db();
        server_blocked(&c, "skill", "notes", SKILL, r);
        let v = skill(&c);
        assert_eq!(v.state, "failed", "{r}");
        assert_eq!(v.reason.as_deref(), Some(r));
    }
}

/// A runner hold echoed back on the server row is ignored: the local attempt
/// row is the authority. With no local hold the item falls through (to
/// `tracked`, it has a server row).
#[test]
fn a_runner_hold_on_the_server_row_is_ignored() {
    for r in [
        "slug_collision",
        "duplicate_slug",
        "unreadable",
        "suspicious",
        "suspicious_managed_hash_mismatch",
    ] {
        let c = db();
        server_blocked(&c, "skill", "notes", SKILL, r);
        let v = skill(&c);
        assert_eq!(v.state, "tracked", "{r}");
        assert!(v.reason.is_none(), "{r}");
        // with an attempt row, that row decides
        attempt(&c, "notes", SKILL, "managed", None);
        assert_eq!(skill(&c).state, "synced", "{r}");
    }
}

/// A local attempt `blocked` keeps mapping to `blocked`.
#[test]
fn a_local_blocked_attempt_stays_blocked() {
    let c = db();
    attempt(&c, "notes", SKILL, "blocked", Some("scan_rejected"));
    let v = skill(&c);
    assert_eq!(v.state, "blocked");
    assert_eq!(v.reason.as_deref(), Some("scan_rejected"));
}

#[test]
fn state_failed() {
    let c = db();
    attempt(&c, "notes", SKILL, "failed", Some("network"));
    assert_eq!(skill(&c).state, "failed");
}

#[test]
fn state_rejected() {
    let c = db();
    server(
        &c,
        "mcp",
        "github",
        "~/.claude.json#github",
        Some("submitted"),
        None,
        Some(("rq-1", "rejected")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("~/.claude.json#github")).unwrap();
    assert_eq!(v.state, "rejected");
    assert_eq!(v.request_id.as_deref(), Some("rq-1"));
}

#[test]
fn mcp_in_review_from_request_status() {
    let c = db();
    server(
        &c,
        "mcp",
        "github",
        "~/.claude.json#github",
        None,
        None,
        Some(("rq-1", "pending")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("~/.claude.json#github")).unwrap();
    assert_eq!(v.state, "in_review");
    assert_eq!(v.request_id.as_deref(), Some("rq-1"));
    assert!(!v.own);
}

#[test]
fn state_in_review_from_discovery_status() {
    let c = db();
    server(
        &c,
        "skill",
        "notes",
        "~/.agents/skills/notes",
        Some("submitted"),
        None,
        None,
    );
    let v = for_item(&c, "skill", "notes", Path::new("~/.agents/skills/notes")).unwrap();
    assert_eq!(v.state, "in_review");
}

#[test]
fn state_approved() {
    let c = db();
    server(
        &c,
        "mcp",
        "github",
        "~/.claude.json#github",
        None,
        None,
        Some(("rq-1", "approved")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("~/.claude.json#github")).unwrap();
    assert_eq!(v.state, "approved");
}

#[test]
fn state_synced_from_attempt() {
    let c = db();
    attempt(&c, "notes", SKILL, "managed", None);
    assert_eq!(skill(&c).state, "synced");
}

#[test]
fn state_synced_from_an_auto_managed_marker() {
    let c = db();
    marker(&c, SKILL, "notes", Some("auto_managed"), Some("sk-9"));
    let v = skill(&c);
    assert_eq!(v.state, "synced");
    assert_eq!(v.skill_id.as_deref(), Some("sk-9"));
    assert!(v.own);
}

/// A free-mode managed skill (origin `local_managed`, e.g. installed from a
/// linked repository) is not handed over: never "Synced".
#[test]
fn a_local_managed_marker_is_not_synced() {
    let c = db();
    marker(&c, SKILL, "notes", Some("local_managed"), Some("sk-9"));
    let v = skill(&c);
    assert_eq!(v.state, "not_sent");
    assert!(!v.own);

    // reported to the server as tracked: "Seen on this Mac" with its reason
    server(
        &c,
        "skill",
        "notes",
        "~/.agents/skills/notes",
        Some("pending"),
        Some("linked_repo"),
        None,
    );
    let v = skill(&c);
    assert_eq!(v.state, "tracked");
    assert_eq!(v.reason.as_deref(), Some("linked_repo"));
    assert!(!v.own);

    // or the daemon says it is tracked
    let c = db();
    marker(&c, SKILL, "notes", Some("local_managed"), None);
    attempt(&c, "notes", SKILL, "tracked", Some("linked_repo"));
    assert_eq!(skill(&c).state, "tracked");
}

/// Other skill marker origins (built-in, a legacy row with no origin) are not
/// "Synced" on their own either.
#[test]
fn other_skill_marker_origins_are_not_synced_alone() {
    for origin in [Some("builtin"), None, Some("")] {
        let c = db();
        marker(&c, SKILL, "notes", origin, None);
        assert_eq!(skill(&c).state, "not_sent", "{origin:?}");
    }
}

#[cfg(unix)]
/// A catalog install (an active `installed_skills` row for the folder name)
/// reads "Synced"; a deactivated one does not.
#[test]
fn state_synced_from_a_catalog_install() {
    let c = db();
    c.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('notes', '1.0.0', '/r', 'stable', 'active')",
        [],
    )
    .unwrap();
    let v = skill(&c);
    assert_eq!(v.state, "synced");
    assert!(!v.own);
    // An unmanaged copy of the same name in another client's folder is not the
    // catalog install: only the canonical folder (or a link to it) is.
    let other = for_item(
        &c,
        "skill",
        "notes",
        Path::new("/Users/u/.claude/skills/notes"),
    )
    .unwrap();
    assert_eq!(other.state, "not_sent");
    let t = tempfile::tempdir().unwrap();
    let real = scenery_core::path_key::canonical(t.path()).unwrap();
    let canonical = real.join(".agents/skills/notes");
    std::fs::create_dir_all(&canonical).unwrap();
    std::fs::create_dir_all(real.join(".claude/skills")).unwrap();
    let link = real.join(".claude/skills/notes");
    std::os::unix::fs::symlink(&canonical, &link).unwrap();
    assert_eq!(
        for_item(&c, "skill", "notes", &link).unwrap().state,
        "synced"
    );
    c.execute("UPDATE installed_skills SET current_status = 'removed'", [])
        .unwrap();
    assert_eq!(skill(&c).state, "not_sent");
}

/// Any item the server has a row for, with no better state, was reported:
/// "Seen on this Mac", not "Not sent yet".
#[test]
fn a_server_row_with_no_better_state_reads_tracked() {
    let c = db();
    let p = "~/.claude/plugins/installed_plugins.json#acme@mkt";
    server(&c, "plugin", "acme@mkt", p, Some("pending"), None, None);
    let v = for_item(&c, "plugin", "acme@mkt", Path::new(p)).unwrap();
    assert_eq!(v.state, "tracked");
    assert!(v.reason.is_none());
    assert_eq!(v.discovery_id.as_deref(), Some("disc-1"));

    let c = db();
    server(&c, "skill", "notes", SKILL, Some("pending"), None, None);
    assert_eq!(skill(&c).state, "tracked");
}

#[test]
fn state_synced_from_local_item() {
    let c = db();
    local(&c, "skill", "notes", "synced");
    let v = skill(&c);
    assert_eq!(v.state, "synced");
    assert!(v.own);
}

#[test]
fn state_tracked_from_attempt() {
    let c = db();
    attempt(&c, "notes", SKILL, "tracked", Some("linked_repo"));
    assert_eq!(skill(&c).state, "tracked");
}

#[test]
fn state_tracked_from_server_reason() {
    let c = db();
    server(
        &c,
        "skill",
        "notes",
        "~/.agents/skills/notes",
        Some("tracked"),
        Some("linked_repo"),
        None,
    );
    let v = for_item(&c, "skill", "notes", Path::new("~/.agents/skills/notes")).unwrap();
    assert_eq!(v.state, "tracked");
    assert_eq!(v.reason.as_deref(), Some("linked_repo"));
}

#[test]
fn state_not_sent() {
    let c = db();
    let v = skill(&c);
    assert_eq!(v.state, "not_sent");
    assert!(v.reason.is_none() && !v.own);
}

#[test]
fn revoked_and_skipped_attempts_fall_through() {
    for s in ["revoked", "skipped"] {
        let c = db();
        attempt(&c, "notes", SKILL, s, None);
        assert_eq!(skill(&c).state, "not_sent", "{s}");
    }
}

#[test]
fn turned_off_wins_over_held() {
    let c = db();
    attempt(&c, "notes", SKILL, "held", Some("slug_collision"));
    local(&c, "skill", "notes", "off");
    assert_eq!(skill(&c).state, "turned_off");
}

#[test]
fn held_wins_over_blocked_and_failed_and_synced() {
    let c = db();
    attempt(&c, "notes", SKILL, "held", Some("secrets_detected"));
    marker(&c, SKILL, "notes", Some("auto_managed"), None);
    assert_eq!(skill(&c).state, "held");
}

#[test]
fn attempts_are_per_path() {
    let c = db();
    attempt(
        &c,
        "notes",
        "/Users/u/.claude/skills/notes",
        "held",
        Some("slug_collision"),
    );
    assert_eq!(skill(&c).state, "not_sent");
}

#[test]
fn own_is_true_only_for_handed_over_skills() {
    let c = db();
    marker(&c, SKILL, "notes", Some("auto_managed"), None);
    assert!(skill(&c).own);
    // A plugin or MCP never is, even with the same slug and a synced row.
    local(&c, "plugin", "notes", "synced");
    assert!(
        !for_item(&c, "plugin", "notes", Path::new("/p"))
            .unwrap()
            .own
    );
    let c = db();
    marker(&c, SKILL, "notes", Some("builtin"), None);
    assert!(!skill(&c).own);
}

#[test]
fn plugin_key_matches_local_row_by_name() {
    let c = db();
    local(&c, "plugin", "acme", "off");
    let v = for_item(
        &c,
        "plugin",
        "acme@mkt",
        Path::new("~/.claude/plugins/installed_plugins.json#acme@mkt"),
    )
    .unwrap();
    assert_eq!(v.state, "turned_off");
}

#[test]
fn an_approved_request_wins_over_a_submitted_discovery() {
    let c = db();
    server(
        &c,
        "mcp",
        "github",
        "~/.claude.json#github",
        Some("submitted"),
        None,
        Some(("rq-1", "approved")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("~/.claude.json#github")).unwrap();
    assert_eq!(v.state, "approved");
}

#[test]
fn rejected_wins_over_in_review() {
    let c = db();
    server(
        &c,
        "mcp",
        "github",
        "~/.claude.json#github",
        Some("submitted"),
        None,
        Some(("rq-1", "rejected")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("~/.claude.json#github")).unwrap();
    assert_eq!(v.state, "rejected");
}

#[test]
fn blocked_wins_over_failed() {
    let c = db();
    attempt(&c, "notes", SKILL, "blocked", None);
    server(&c, "skill", "notes", SKILL, None, None, None);
    c.execute("INSERT INTO auto_manage_attempts (slug, source_path, status, last_try) VALUES ('notes', '/other', 'failed', 't')", []).unwrap();
    assert_eq!(skill(&c).state, "blocked");
    let c = db();
    server_blocked(&c, "skill", "notes", SKILL, "revoked");
    attempt(&c, "notes", SKILL, "failed", Some("network"));
    assert_eq!(skill(&c).state, "blocked");
}

#[test]
fn failed_wins_over_rejected() {
    let c = db();
    attempt(
        &c,
        "github",
        "/h/.claude.json#github",
        "failed",
        Some("network"),
    );
    server(
        &c,
        "mcp",
        "github",
        "/h/.claude.json#github",
        None,
        None,
        Some(("rq-1", "rejected")),
    );
    let v = for_item(&c, "mcp", "github", Path::new("/h/.claude.json#github")).unwrap();
    assert_eq!(v.state, "failed");
}

#[test]
fn tracked_reason_falls_back_to_the_server_row() {
    let c = db();
    attempt(&c, "notes", SKILL, "tracked", None);
    server(
        &c,
        "skill",
        "notes",
        SKILL,
        Some("tracked"),
        Some("linked_repo"),
        None,
    );
    let v = skill(&c);
    assert_eq!(v.state, "tracked");
    assert_eq!(v.reason.as_deref(), Some("linked_repo"));
}

#[test]
fn an_mcp_marker_is_found_by_its_config_colon_key_path() {
    // The pusher writes MCP markers at `<config>:<key>` with slug = the key
    // (pusher.rs `path_key`); the inventory path is `<config>#<key>`.
    let c = db();
    c.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
         VALUES ('/h/.claude.json:github', 'mcp', 'github', 'x', 'now')",
        [],
    )
    .unwrap();
    let v = for_item(&c, "mcp", "github", Path::new("/h/.claude.json#github")).unwrap();
    assert_eq!(v.state, "synced");
}

#[cfg(unix)]
#[test]
fn an_attempt_under_the_canonical_path_is_found_from_the_link() {
    let t = tempfile::tempdir().unwrap();
    let real = scenery_core::path_key::canonical(t.path()).unwrap();
    let shared = real.join("shared/notes");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(real.join("claude")).unwrap();
    let link = real.join("claude/notes");
    std::os::unix::fs::symlink(&shared, &link).unwrap();
    let c = db();
    attempt(
        &c,
        "notes",
        &shared.to_string_lossy(),
        "held",
        Some("slug_collision"),
    );
    let v = for_item(&c, "skill", "notes", &link).unwrap();
    assert_eq!(v.state, "held");
}

#[test]
fn a_locked_database_is_an_error_not_a_state() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("state.db");
    scenery_core::state::ephemeral_schema_connection()
        .unwrap()
        .execute("VACUUM INTO ?1", [path.to_string_lossy()])
        .unwrap();
    let holder = Connection::open(&path).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let ro =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    ro.busy_timeout(std::time::Duration::from_millis(50))
        .unwrap();
    assert!(for_item(&ro, "skill", "notes", Path::new(SKILL)).is_err());
}
