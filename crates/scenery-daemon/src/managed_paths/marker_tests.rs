#![allow(clippy::unwrap_used)]

use super::*;
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_db() -> (Connection, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS managed_path_markers (
            path TEXT NOT NULL,
            kind TEXT NOT NULL,
            slug TEXT NOT NULL,
            installation_id TEXT,
            source_sha256 TEXT NOT NULL,
            migrated_at TEXT NOT NULL,
            PRIMARY KEY (path)
        );
        CREATE TABLE IF NOT EXISTS skill_link_copies (
            path TEXT PRIMARY KEY, canonical TEXT NOT NULL,
            recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )",
    )
    .unwrap();
    (conn, dir)
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

#[test]
fn write_and_read_file_marker_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let hash = format!("abc{}", nanos());
    write_file_marker(
        dir.path(),
        Some("install-123"),
        &hash,
        "2026-05-24T00:00:00Z",
    )
    .unwrap();
    let marker = read_file_marker(dir.path()).unwrap().unwrap();
    assert_eq!(marker.marker_version, MARKER_FILE_VERSION);
    assert_eq!(marker.installation_id.as_deref(), Some("install-123"));
    assert_eq!(marker.source_sha256, hash);
    assert_eq!(marker.migrated_at, "2026-05-24T00:00:00Z");
}

#[test]
fn read_file_marker_returns_none_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let result = read_file_marker(dir.path()).unwrap();
    assert!(result.is_none());
}

#[test]
fn read_file_marker_tolerates_malformed_json() {
    let dir = tempfile::tempdir().unwrap();
    let marker_path = dir.path().join(".scenery-managed.json");
    std::fs::write(&marker_path, b"{not valid json{{").unwrap();
    // Should return None without propagating an error.
    let result = read_file_marker(dir.path()).unwrap();
    assert!(result.is_none());
}

#[test]
fn write_and_read_file_marker_version_mismatch_tolerated() {
    let dir = tempfile::tempdir().unwrap();
    // Write a marker with an unexpected version — should still deserialise.
    let content = r#"{"marker_version":99,"installation_id":null,"source_sha256":"aabbcc","migrated_at":"2026-01-01T00:00:00Z"}"#;
    std::fs::write(dir.path().join(".scenery-managed.json"), content).unwrap();
    let marker = read_file_marker(dir.path()).unwrap().unwrap();
    assert_eq!(marker.marker_version, 99);
}

#[test]
fn db_marker_insert_and_is_already_marked() {
    let (conn, _dir) = temp_db();
    let marker = ManagedPathMarker {
        path: "/home/user/.claude/skills/my-skill".to_string(),
        kind: "skill".to_string(),
        slug: "my-skill".to_string(),
        installation_id: Some("inst-abc".to_string()),
        source_sha256: "deadbeef".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    insert_db_marker(&conn, &marker).unwrap();
    assert!(is_already_marked(&conn, "/home/user/.claude/skills/my-skill").unwrap());
    assert!(!is_already_marked(&conn, "/home/user/.claude/skills/other").unwrap());
}

#[test]
fn db_marker_insert_is_idempotent() {
    let (conn, _dir) = temp_db();
    let marker = ManagedPathMarker {
        path: "/home/user/.claude.json:my-mcp".to_string(),
        kind: "mcp".to_string(),
        slug: "my-mcp".to_string(),
        installation_id: None,
        source_sha256: "cafebabe".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    insert_db_marker(&conn, &marker).unwrap();
    // Second call should not fail (INSERT OR IGNORE).
    insert_db_marker(&conn, &marker).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM managed_path_markers", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn db_marker_update_installation_id() {
    let (conn, _dir) = temp_db();
    let marker = ManagedPathMarker {
        path: "/tmp/test-path".to_string(),
        kind: "skill".to_string(),
        slug: "test".to_string(),
        installation_id: None,
        source_sha256: "1234".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    insert_db_marker(&conn, &marker).unwrap();
    update_db_marker_installation_id(&conn, "/tmp/test-path", "new-inst-id").unwrap();
    let stored: Option<String> = conn
        .query_row(
            "SELECT installation_id FROM managed_path_markers WHERE path = ?1",
            [scenery_core::path_key::stored(Path::new("/tmp/test-path"))],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored.as_deref(), Some("new-inst-id"));
}

// ── db_owns_path / db_owns_link_copy (SEC1 follow-up) ─────────────────────────

fn skill_row(conn: &Connection, dir: &std::path::Path, hash: &str, inst: Option<&str>) {
    insert_db_marker(
        conn,
        &ManagedPathMarker {
            path: dir.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "demo".into(),
            installation_id: inst.map(str::to_string),
            source_sha256: hash.into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
}

#[test]
fn db_owns_path_needs_a_non_legacy_row_and_ignores_the_marker_file() {
    let (conn, dir) = temp_db();
    let skill = dir.path().join("demo");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), b"x").unwrap();
    std::fs::write(skill.join(".scenery-managed.json"), b"{}").unwrap();
    // Forged marker file, no row.
    assert!(!db_owns_path(&conn, "skill", &skill));
    // Legacy row (no installation id, no provenance): proves nothing.
    skill_row(&conn, &skill, "old", None);
    assert!(!db_owns_path(&conn, "skill", &skill));
    conn.execute("DELETE FROM managed_path_markers", [])
        .unwrap();
    // A catalog row with an installation id owns the path, even edited.
    skill_row(&conn, &skill, "old", Some("inst-1"));
    assert!(db_owns_path(&conn, "skill", &skill));
}

#[test]
fn db_owns_link_copy_requires_an_owned_canonical_and_a_matching_copy() {
    let (conn, dir) = temp_db();
    let canonical = dir.path().join("agents/demo");
    let link = dir.path().join("claude/demo");
    std::fs::create_dir_all(&canonical).unwrap();
    std::fs::create_dir_all(&link).unwrap();
    std::fs::write(canonical.join("SKILL.md"), b"v1").unwrap();
    std::fs::write(link.join("SKILL.md"), b"v1").unwrap();
    // No row for canonical.
    assert!(!db_owns_link_copy(&conn, &canonical, &link));
    skill_row(
        &conn,
        &canonical,
        &crate::managed_paths::drift::hex_sha256(b"v1"),
        Some("inst-1"),
    );
    assert!(db_owns_link_copy(&conn, &canonical, &link));
    // User content under the same slug is not a copy of ours.
    std::fs::write(link.join("SKILL.md"), b"mine").unwrap();
    assert!(!db_owns_link_copy(&conn, &canonical, &link));
}

/// Unix: a recorded link copy proves ownership only when its canonical text
/// is byte for byte the one asked for, as before stored paths were compared
/// as places (`same_place` is Windows only).
#[cfg(unix)]
#[test]
fn db_owns_link_copy_compares_the_recorded_canonical_exactly_on_unix() {
    let (conn, dir) = temp_db();
    let canonical = dir.path().join("agents/demo");
    let link = dir.path().join("claude/demo");
    std::fs::create_dir_all(&canonical).unwrap();
    std::fs::create_dir_all(&link).unwrap();
    std::fs::write(canonical.join("SKILL.md"), b"v1").unwrap();
    // The copy differs, so only the recorded row can prove ownership.
    std::fs::write(link.join("SKILL.md"), b"edited").unwrap();
    skill_row(&conn, &canonical, "unrelated-hash", Some("inst-1"));
    let spelled = |s: &str| {
        conn.execute("DELETE FROM skill_link_copies", []).unwrap();
        conn.execute(
            "INSERT INTO skill_link_copies (path, canonical) VALUES (?1, ?2)",
            [link.to_string_lossy().to_string(), s.to_string()],
        )
        .unwrap();
        db_owns_link_copy(&conn, &canonical, &link)
    };
    let c = canonical.to_string_lossy().to_string();
    assert!(spelled(&c));
    assert!(!spelled(&format!("{c}/")));
    assert!(!spelled(&c.replace("/agents/", "/agents/./")));
    assert!(!spelled(&c.replace("/agents/demo", "/agents/Demo")));
}

#[cfg(unix)]
#[test]
fn the_marker_index_finds_rows_by_exact_and_by_canonical_path() {
    let (conn, dir) = temp_db();
    let canon = dir.path().join("agents/demo");
    std::fs::create_dir_all(&canon).unwrap();
    let other = dir.path().join("agents/other");
    std::fs::create_dir_all(&other).unwrap();
    skill_row(&conn, &canon, "h1", Some("inst-1"));
    // A link elsewhere resolves to the same row (the Claude Code link case).
    let links = dir.path().join("claude");
    std::fs::create_dir_all(&links).unwrap();
    let link = links.join("demo");
    std::os::unix::fs::symlink(&canon, &link).unwrap();

    let idx = MarkerIndex::load(&conn, "skill").unwrap();
    let scan = MarkerIndex::for_scan(&conn, "skill").unwrap();
    for (probe, want) in [(&canon, true), (&link, true), (&other, false)] {
        let via_index = idx.lookup(probe).map(|r| r.path);
        // Twice: the second answer comes from the memoised parent.
        for _ in 0..2 {
            assert_eq!(
                scan.lookup(probe).map(|r| r.path),
                via_index,
                "{}",
                probe.display()
            );
        }
        let one_shot = tracked_marker_for_path(&conn, "skill", probe)
            .unwrap()
            .map(|r| r.path);
        assert_eq!(via_index, one_shot, "{}", probe.display());
        assert_eq!(via_index.is_some(), want, "{}", probe.display());
    }
    assert!(MarkerIndex::load(&conn, "plugin")
        .unwrap()
        .lookup(&canon)
        .is_none());
    assert!(MarkerIndex::empty().lookup(&canon).is_none());
}

fn ownership_of_edited_skill(origin: &str) -> DbOwnership {
    let conn = scenery_core::state::ephemeral_schema_connection().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("SKILL.md"), b"edited since").unwrap();
    let path = dir.path().to_string_lossy().to_string();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: path.clone(),
            kind: "skill".to_string(),
            slug: "s".to_string(),
            installation_id: None,
            source_sha256: "hash-of-what-scenery-wrote".to_string(),
            migrated_at: "2026-12-01T00:00:00Z".to_string(),
        },
    )
    .unwrap();
    set_marker_provenance(
        &conn,
        &path,
        &Provenance {
            origin: Some(origin.to_string()),
            tree_hash: Some("t".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    db_ownership(&conn, "skill", dir.path())
}

#[test]
fn edited_local_managed_skill_is_edited_own() {
    assert_eq!(
        ownership_of_edited_skill(ORIGIN_LOCAL_MANAGED),
        DbOwnership::EditedOwn
    );
}

#[test]
fn edited_auto_managed_skill_is_still_edited_own() {
    assert_eq!(
        ownership_of_edited_skill(ORIGIN_AUTO_MANAGED),
        DbOwnership::EditedOwn
    );
}

#[test]
fn edited_catalog_skill_is_edited_catalog() {
    assert_eq!(
        ownership_of_edited_skill("catalog"),
        DbOwnership::EditedCatalog
    );
}

#[test]
fn edited_unknown_origin_is_still_a_hash_mismatch() {
    assert_eq!(
        ownership_of_edited_skill("something-else"),
        DbOwnership::HashMismatch
    );
}

#[cfg(windows)]
#[test]
fn a_marker_written_verbatim_is_found_by_the_plain_spelling() {
    let _lock = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let home_path = scenery_core::path_key::canonical(home.path()).unwrap();
    let _home = scenery_core::home::HomeOverride::set(&home_path);
    let dir = home_path.join(".agents").join("skills").join("x");
    let plain = dir.to_string_lossy().to_string();
    let verbatim = format!(r"\\?\{plain}");
    let lower = plain.to_lowercase();
    assert_ne!(
        lower, plain,
        "the test needs a spelling that differs in case"
    );

    let (conn, _db) = temp_db();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: verbatim.clone(),
            kind: "skill".into(),
            slug: "x".into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "h".into(),
            migrated_at: "2026-12-26T00:00:00Z".into(),
        },
    )
    .unwrap();
    let stored: String = conn
        .query_row("SELECT path FROM managed_path_markers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, plain, "the row is kept in the stored form");

    let row = tracked_marker_for_path(&conn, "skill", Path::new(&lower)).unwrap();
    assert_eq!(row.map(|r| r.path), Some(plain.clone()));
    assert!(db_owns_path(&conn, "skill", Path::new(&lower)));
    assert!(db_owns_path(&conn, "skill", Path::new(&verbatim)));
    assert!(is_already_marked(&conn, &lower).unwrap());

    // A second insert under another spelling is the same row, and an update
    // through the lower-case spelling reaches it.
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: lower.clone(),
            kind: "skill".into(),
            slug: "x".into(),
            installation_id: Some("inst-9".into()),
            source_sha256: "h".into(),
            migrated_at: "2026-12-26T00:00:00Z".into(),
        },
    )
    .unwrap();
    update_db_marker_installation_id(&conn, &lower, "inst-2").unwrap();
    let rows: Vec<(String, Option<String>)> = conn
        .prepare("SELECT path, installation_id FROM managed_path_markers")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(rows, vec![(plain.clone(), Some("inst-2".to_string()))]);

    // Link copies are keyed the same way.
    let link = home_path.join(".claude").join("skills").join("x");
    record_link_copy(&conn, Path::new(&format!(r"\\?\{}", link.display())), &dir);
    let link_lower = link.to_string_lossy().to_lowercase();
    assert!(db_owns_link_copy(
        &conn,
        Path::new(&lower),
        Path::new(&link_lower)
    ));
    forget_link_copy(&conn, Path::new(&link_lower));
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM skill_link_copies", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

/// Windows: an MCP marker row is found for its config file spelled in
/// another case, never for its key in another case.
#[cfg(windows)]
#[test]
fn an_mcp_marker_keeps_its_key_exact_on_windows() {
    let (conn, _db) = temp_db();
    let row = r"C:\Users\u\.claude.json:Foo";
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: row.into(),
            kind: "mcp".into(),
            slug: "Foo".into(),
            installation_id: Some("inst-1".into()),
            source_sha256: "h".into(),
            migrated_at: "2026-12-26T00:00:00Z".into(),
        },
    )
    .unwrap();
    assert!(is_already_marked(&conn, r"c:\Users\u\.CLAUDE.json:Foo").unwrap());
    assert!(!is_already_marked(&conn, r"C:\Users\u\.claude.json:foo").unwrap());
    let idx = MarkerIndex::load(&conn, "mcp").unwrap();
    assert!(idx
        .lookup(Path::new(r"c:\Users\u\.CLAUDE.json:Foo"))
        .is_some());
    assert!(idx
        .lookup(Path::new(r"C:\Users\u\.claude.json:foo"))
        .is_none());
}

/// Windows: a sidecar is read only when it is a plain file. A link to a
/// sidecar naming the install is never followed, and a non-link reparse
/// point (what an online-only file is) is never opened: both read as no
/// sidecar.
#[cfg(windows)]
#[test]
fn a_sidecar_that_is_not_a_plain_file_is_not_read_on_windows() {
    use crate::sync::reconciler::revoke_sweep_one_handle_windows_tests::HandMadeReparse;
    let elsewhere = tempfile::tempdir().unwrap();
    write_file_marker_with(
        elsewhere.path(),
        Some("inst-1"),
        "h",
        "2026-12-26T00:00:00Z",
        &Provenance::default(),
    )
    .unwrap();
    let linked = tempfile::tempdir().unwrap();
    match scenery_core::links::create_file_link(
        &elsewhere.path().join(MANAGED_MARKER_FILENAME),
        &linked.path().join(MANAGED_MARKER_FILENAME),
    ) {
        Ok(()) => assert!(read_file_marker(linked.path()).unwrap().is_none()),
        Err(e) => eprintln!("skipped the link case: no file link here ({e})"),
    }

    let held = tempfile::tempdir().unwrap();
    let Some(_point) =
        HandMadeReparse::third_party(&held.path().join(MANAGED_MARKER_FILENAME), false)
    else {
        return;
    };
    assert!(read_file_marker(held.path()).unwrap().is_none());
}

/// Windows: the one-file tree proof never reads a `SKILL.md` through a link,
/// even when the link's target has the recorded hash.
#[cfg(windows)]
#[test]
fn a_linked_skill_md_does_not_prove_the_tree_on_windows() {
    let elsewhere = tempfile::tempdir().unwrap();
    let target = elsewhere.path().join("SKILL.md");
    std::fs::write(&target, b"shipped").unwrap();
    let dir = tempfile::tempdir().unwrap();
    if let Err(e) = scenery_core::links::create_file_link(&target, &dir.path().join("SKILL.md")) {
        eprintln!("skipped: no file link here ({e})");
        return;
    }
    let row = ManagedPathMarker {
        path: dir.path().to_string_lossy().to_string(),
        kind: "skill".into(),
        slug: "x".into(),
        installation_id: Some("inst-1".into()),
        source_sha256: crate::managed_paths::drift::hex_sha256(b"shipped"),
        migrated_at: "2026-12-26T00:00:00Z".into(),
    };
    assert!(!tree_is_exactly_recorded(
        dir.path(),
        &row,
        &Provenance::default()
    ));
}
