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
    let r = collect(&c).unwrap();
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
    let r = collect(&db()).unwrap();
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
    let e = collect_in(root, std::time::Duration::from_millis(50)).unwrap_err();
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
    let e = collect_in(root, std::time::Duration::from_millis(100)).unwrap_err();
    assert!(e.to_string().contains("locked"), "{e}");
}
