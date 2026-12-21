#![allow(clippy::unwrap_used)]

use super::*;

fn db() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE sync_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE installed_skills (
            skill_id TEXT PRIMARY KEY, active_version TEXT NOT NULL,
            install_root TEXT NOT NULL, channel TEXT,
            current_status TEXT NOT NULL DEFAULT 'active',
            installed_at TEXT NOT NULL DEFAULT '',
            source TEXT, installation_id TEXT, deactivated INTEGER);",
    )
    .unwrap();
    c
}

#[test]
fn json_and_text_share_rows() {
    let c = db();
    c.execute_batch(
        "INSERT INTO sync_state VALUES ('registry_url', 'https://x');
         INSERT INTO installed_skills (skill_id, active_version, install_root, installed_at, deactivated)
         VALUES ('pdf-tools', '1.0.0', '/r', '2026-12-01', 1);
         INSERT INTO installed_skills (skill_id, active_version, install_root, current_status, source, installation_id)
         VALUES ('notes', '2.0.0', '/r', 'error', 'registry', 'abc');",
    )
    .unwrap();
    let r = collect(&c, None).unwrap();
    assert_eq!(r.schema, 1);
    assert_eq!(r.command, "sync_status");
    assert_eq!(r.sync_state["registry_url"], "https://x");
    let notes = &r.installations[0];
    assert_eq!(
        (notes.skill_id.as_str(), notes.status.as_str()),
        ("notes", "error")
    );
    assert_eq!(notes.installation_id.as_deref(), Some("abc"));
    let pdf = &r.installations[1];
    assert_eq!(pdf.status, "deactivated");
    assert_eq!(pdf.source, "local");
    assert_eq!(pdf.installation_id, None);
    let text = render_text(&r);
    assert!(text.contains("deactivated"));
    assert!(text.contains("=== Installation Records ==="));
    assert!(text.contains("=== Sync State ==="));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(
        v["installations"][1]["installation_id"],
        serde_json::Value::Null
    );
}

#[test]
fn empty_db_says_no_installations() {
    let r = collect(&db(), None).unwrap();
    assert!(render_text(&r).contains("(no installations)"));
    assert!(serde_json::to_value(&r).unwrap()["installations"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn missing_state_db_is_a_plain_error_and_creates_nothing() {
    let t = tempfile::tempdir().unwrap();
    let root = camino::Utf8Path::from_path(t.path()).unwrap();
    let e = collect_in(root, None, std::time::Duration::from_millis(50)).unwrap_err();
    assert!(e.to_string().contains("state.db is missing"), "{e}");
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn locked_database_is_an_error_not_an_empty_report() {
    let t = tempfile::tempdir().unwrap();
    let root = camino::Utf8Path::from_path(t.path()).unwrap();
    let path = t.path().join("state.db");
    let w = Connection::open(&path).unwrap();
    w.execute_batch(
        "CREATE TABLE sync_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE installed_skills (skill_id TEXT, active_version TEXT, source TEXT,
           installation_id TEXT, deactivated INTEGER, current_status TEXT, installed_at TEXT);
         BEGIN EXCLUSIVE;",
    )
    .unwrap();
    let e = collect_in(root, None, std::time::Duration::from_millis(100)).unwrap_err();
    assert!(e.to_string().contains("locked"), "{e}");
}

#[test]
fn secret_keys_are_dropped_and_the_home_path_is_masked() {
    let c = db();
    c.execute_batch(
        "INSERT INTO sync_state VALUES ('mcp_local_key', 'SECRETVALUE1');
         INSERT INTO sync_state VALUES ('refresh_token_memo', 'SECRETVALUE2');
         INSERT INTO sync_state VALUES ('api_secret', 'SECRETVALUE3');
         INSERT INTO sync_state VALUES ('edit_upload_now:/Users/ada/notes/a.md', '1');
         INSERT INTO installed_skills (skill_id, active_version, install_root, source, installed_at)
         VALUES ('s', '1', '/r', '/Users/ada/src', '2026-12-01');",
    )
    .unwrap();
    let home = std::path::Path::new("/Users/ada");
    let r = collect(&c, Some(home)).unwrap();
    let json = serde_json::to_string(&r).unwrap();
    let text = render_text(&r);
    for out in [&json, &text] {
        assert!(!out.contains("SECRETVALUE"), "{out}");
        assert!(!out.contains("mcp_local_key"), "{out}");
        assert!(!out.contains("/Users/ada"), "{out}");
        assert!(out.contains("~/notes/a.md"), "{out}");
        assert!(out.contains("~/src"), "{out}");
    }
}

/// Only allow-listed keys are shown: the drift salt and any key this build
/// does not know are hidden, in text and JSON alike.
#[test]
fn only_allow_listed_keys_are_shown() {
    let c = db();
    c.execute_batch(
        "INSERT INTO sync_state VALUES ('drift_mcp_hash_salt', 'SALTVALUE');
         INSERT INTO sync_state VALUES ('some_future_key', 'FUTUREVALUE');
         INSERT INTO sync_state VALUES ('unmanaged_mcp_reported', '[]');
         INSERT INTO sync_state VALUES ('discoveries_upload_memo', 'MEMOVALUE');
         INSERT INTO sync_state VALUES ('device_id', 'dev-1');
         INSERT INTO sync_state VALUES ('registry_url', 'https://dev.scenery.dev');
         INSERT INTO sync_state VALUES ('account_identity', '{}');
         INSERT INTO sync_state VALUES ('legacy_secrets_moved', '1');
         INSERT INTO sync_state VALUES ('update_blocked:notes', '1');
         INSERT INTO sync_state VALUES ('local_handover_version:notes', 'v');",
    )
    .unwrap();
    let r = collect(&c, None).unwrap();
    let keys: Vec<&str> = r.sync_state.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "account_identity",
            "device_id",
            "legacy_secrets_moved",
            "local_handover_version:notes",
            "registry_url",
            "update_blocked:notes",
        ]
    );
    let json = serde_json::to_string(&r).unwrap();
    let text = render_text(&r);
    for out in [&json, &text] {
        for hidden in [
            "SALTVALUE",
            "drift_mcp_hash_salt",
            "some_future_key",
            "FUTUREVALUE",
            "MEMOVALUE",
        ] {
            assert!(!out.contains(hidden), "{hidden} in {out}");
        }
    }
}
