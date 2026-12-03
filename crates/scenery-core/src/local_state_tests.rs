#![allow(clippy::unwrap_used)]

use super::*;
use crate::state::{ephemeral_schema_connection, AppState};
use camino::Utf8PathBuf;

fn item(id: &str, state: &str) -> LocalItem {
    LocalItem {
        id: id.to_string(),
        kind: "skill".to_string(),
        slug: id.rsplit(':').next().unwrap().to_string(),
        state: state.to_string(),
        canonical_path: Some(format!("/h/.agents/skills/{id}")),
        original_paths: vec!["/h/.claude/skills/a".to_string(), "/h/x y/b".to_string()],
        prev_value: None,
        changed_at: "2026-12-01T00:00:00Z".to_string(),
    }
}

#[test]
fn upsert_get_round_trips_every_field() {
    let conn = ephemeral_schema_connection().unwrap();
    let mut it = item("skill:shared:notes", "managed");
    it.kind = "plugin".to_string();
    it.prev_value = Some("absent".to_string());
    upsert(&conn, &it).unwrap();
    assert_eq!(get(&conn, "skill:shared:notes").unwrap(), Some(it));
    assert_eq!(get(&conn, "skill:shared:nope").unwrap(), None);
}

#[test]
fn upsert_twice_updates_the_row() {
    let conn = ephemeral_schema_connection().unwrap();
    upsert(&conn, &item("skill:shared:notes", "managed")).unwrap();
    let mut second = item("skill:shared:notes", "disabled");
    second.original_paths = vec![];
    second.canonical_path = None;
    upsert(&conn, &second).unwrap();
    assert_eq!(list(&conn).unwrap(), vec![second]);
}

#[test]
fn list_is_ordered_by_id() {
    let conn = ephemeral_schema_connection().unwrap();
    for id in ["skill:b", "skill:c", "skill:a"] {
        upsert(&conn, &item(id, "managed")).unwrap();
    }
    let ids: Vec<_> = list(&conn).unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["skill:a", "skill:b", "skill:c"]);
}

#[test]
fn delete_removes_only_that_row() {
    let conn = ephemeral_schema_connection().unwrap();
    upsert(&conn, &item("skill:a", "managed")).unwrap();
    upsert(&conn, &item("skill:b", "managed")).unwrap();
    delete(&conn, "skill:a").unwrap();
    delete(&conn, "skill:missing").unwrap();
    let ids: Vec<_> = list(&conn).unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, ["skill:b"]);
}

#[test]
fn invalid_original_paths_is_an_error_naming_the_id() {
    let conn = ephemeral_schema_connection().unwrap();
    conn.execute(
        "INSERT INTO local_items (id, kind, slug, state, original_paths, changed_at) \
         VALUES ('skill:bad', 'skill', 'bad', 'managed', 'not json', 't')",
        [],
    )
    .unwrap();
    let err = get(&conn, "skill:bad").unwrap_err();
    assert!(format!("{err:#}").contains("skill:bad"), "{err:#}");
    let err = list(&conn).unwrap_err();
    assert!(format!("{err:#}").contains("skill:bad"), "{err:#}");
}

#[test]
fn schema_applies_to_an_existing_db() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // Make it look like a DB from before this table existed, with data.
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    conn.execute_batch("DROP TABLE local_items").unwrap();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) \
         VALUES ('/p', 'skill', 's', 'h', 't')",
        [],
    )
    .unwrap();
    drop(conn);

    let state = AppState::bootstrap_in(root).unwrap();
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    assert!(list(&conn).unwrap().is_empty());
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn synced_state_round_trips() {
    let conn = ephemeral_schema_connection().unwrap();
    let it = item("skill:shared:notes", STATE_SYNCED);
    upsert(&conn, &it).unwrap();
    assert_eq!(
        get(&conn, "skill:shared:notes").unwrap().unwrap().state,
        "synced"
    );
}
