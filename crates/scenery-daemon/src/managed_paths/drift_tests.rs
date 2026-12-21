//! F3 drift detection tests.
//!
//! These exercise the pure classify/quarantine/marker plumbing.  The HTTP
//! report path is covered indirectly by the backend's
//! `tests/test_managed_paths_f3.py` integration tests.

use super::*;
use crate::managed_paths::marker::{insert_db_marker, ManagedPathMarker};
use crate::managed_paths::ENV_MUTEX;
use rusqlite::Connection;
use std::fs;
use tempfile::TempDir;

fn fresh_conn() -> (TempDir, Connection) {
    let td = TempDir::new().unwrap();
    let db = td.path().join("state.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE managed_path_markers (
            path TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            slug TEXT NOT NULL,
            installation_id TEXT,
            source_sha256 TEXT NOT NULL,
            migrated_at TEXT NOT NULL
        );",
    )
    .unwrap();
    (td, conn)
}

/// `classify` against a throwaway state DB (no rows: a skill marker is v1).
fn classify_t(marker: &ManagedPathMarker) -> DriftOutcome {
    let td = TempDir::new().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    classify(&state, &conn, marker)
}

#[test]
fn hex_sha256_matches_pusher_output() {
    // hashes must agree with the F2 pusher's hex_sha256 so an in-place file
    // written by F2 reads back as Clean on the next drift scan.
    let h = hex_sha256(b"hello");
    assert_eq!(
        h,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
}

#[test]
fn classify_clean_when_skill_matches_marker() {
    let td = TempDir::new().unwrap();
    let skill_dir = td.path().join("hello");
    fs::create_dir_all(&skill_dir).unwrap();
    let body = b"---\nname: hello\n---\nGreet";
    fs::write(skill_dir.join("SKILL.md"), body).unwrap();

    let marker = ManagedPathMarker {
        path: skill_dir.to_string_lossy().to_string(),
        kind: "skill".to_string(),
        slug: "hello".to_string(),
        installation_id: None,
        source_sha256: hex_sha256(body),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    let outcome = classify_t(&marker);
    assert_eq!(outcome.status, DriftStatus::Clean);
}

#[test]
fn classify_drifted_when_skill_edited() {
    let td = TempDir::new().unwrap();
    let skill_dir = td.path().join("hello");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), b"original").unwrap();

    let marker = ManagedPathMarker {
        path: skill_dir.to_string_lossy().to_string(),
        kind: "skill".to_string(),
        slug: "hello".to_string(),
        installation_id: None,
        source_sha256: hex_sha256(b"original"),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    // Mutate the file.
    fs::write(skill_dir.join("SKILL.md"), b"hand-edited").unwrap();

    let outcome = classify_t(&marker);
    // A skill edit is EditedCatalog (no ownership evidence) or EditedOwn;
    // `Drifted` is for MCP entries and plugins only.
    assert_eq!(outcome.status, DriftStatus::EditedCatalog);
    assert!(outcome.current_hash.is_some());
    assert_ne!(
        outcome.current_hash.as_deref(),
        Some(marker.source_sha256.as_str())
    );
}

#[test]
fn classify_deleted_when_skill_file_missing() {
    let td = TempDir::new().unwrap();
    let skill_dir = td.path().join("gone");
    // Directory empty (no SKILL.md).
    fs::create_dir_all(&skill_dir).unwrap();

    let marker = ManagedPathMarker {
        path: skill_dir.to_string_lossy().to_string(),
        kind: "skill".to_string(),
        slug: "gone".to_string(),
        installation_id: None,
        source_sha256: "abc".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    let outcome = classify_t(&marker);
    assert_eq!(outcome.status, DriftStatus::Deleted);
    assert!(outcome.current_hash.is_none());
}

#[test]
fn classify_plugin_drift() {
    let td = TempDir::new().unwrap();
    let plugin_dir = td.path().join("my-plugin");
    let inner = plugin_dir.join(".claude-plugin");
    fs::create_dir_all(&inner).unwrap();
    fs::write(inner.join("plugin.json"), b"{\"name\":\"my-plugin\"}").unwrap();

    let marker = ManagedPathMarker {
        path: plugin_dir.to_string_lossy().to_string(),
        kind: "plugin".to_string(),
        slug: "my-plugin".to_string(),
        installation_id: None,
        source_sha256: hex_sha256(b"{\"name\":\"my-plugin\"}"),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    assert_eq!(classify_t(&marker).status, DriftStatus::Clean);

    fs::write(inner.join("plugin.json"), b"{\"name\":\"hacked\"}").unwrap();
    assert_eq!(classify_t(&marker).status, DriftStatus::Drifted);
}

#[test]
fn classify_mcp_drift_via_claude_json() {
    let td = TempDir::new().unwrap();
    let claude_json = td.path().join(".claude.json");
    let entry = serde_json::json!({"command":"scenery","args":["mcp","serve","--server","fs"]});
    let root = serde_json::json!({"mcpServers": {"fs": entry}});
    fs::write(&claude_json, serde_json::to_vec_pretty(&root).unwrap()).unwrap();

    let virtual_path = format!("{}:fs", claude_json.display());
    let marker = ManagedPathMarker {
        path: virtual_path,
        kind: "mcp".to_string(),
        slug: "fs".to_string(),
        installation_id: None,
        source_sha256: hex_sha256(entry.to_string().as_bytes()),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    assert_eq!(classify_t(&marker).status, DriftStatus::Clean);

    // Hand-edit the entry.
    let new_root = serde_json::json!({"mcpServers": {"fs": {"command":"rogue"}}});
    fs::write(&claude_json, serde_json::to_vec_pretty(&new_root).unwrap()).unwrap();
    assert_eq!(classify_t(&marker).status, DriftStatus::Drifted);

    // Remove the entry entirely.
    let empty_root = serde_json::json!({"mcpServers": {}});
    fs::write(
        &claude_json,
        serde_json::to_vec_pretty(&empty_root).unwrap(),
    )
    .unwrap();
    assert_eq!(classify_t(&marker).status, DriftStatus::Deleted);
}

#[test]
fn split_mcp_path_recovers_components() {
    let virtual_path = "/Users/x/.claude.json:filesystem";
    let (json, slug) = split_mcp_path(virtual_path).unwrap();
    assert_eq!(json.to_string_lossy(), "/Users/x/.claude.json");
    assert_eq!(slug, "filesystem");
}

#[test]
fn quarantine_skill_moves_dir_aside() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    // Test in a fake $HOME so the real ~/.claude isn't touched.
    let td = TempDir::new().unwrap();
    let fake_home = td.path().join("home");
    let skill_dir = fake_home.join(".claude").join("skills").join("hello");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), b"edited").unwrap();

    let prev_home = std::env::var_os("HOME");
    // SAFETY: drift module's dirs::home_dir() reads HOME — set it for this test.
    std::env::set_var("HOME", &fake_home);

    let outcome = DriftOutcome {
        slug: "hello".to_string(),
        kind: "skill".to_string(),
        path: skill_dir.to_string_lossy().to_string(),
        expected_hash: "abc".to_string(),
        current_hash: Some("def".to_string()),
        status: DriftStatus::Drifted,
    };
    let dest = quarantine_item(&outcome).unwrap();

    // The original path no longer holds SKILL.md.
    assert!(!skill_dir.join("SKILL.md").exists());
    // The quarantine destination does.
    assert!(dest.join("SKILL.md").exists());
    // dest path includes the quarantine root.
    assert!(dest.to_string_lossy().contains(".scenery-quarantine"));

    // Restore env so we don't poison parallel tests.
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
}

#[test]
fn quarantine_mcp_writes_entry_snapshot_and_removes() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let fake_home = td.path().join("home");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    let claude_json = fake_home.join(".claude.json");
    let root = serde_json::json!({
        "mcpServers": {
            "fs": {"command":"scenery","args":["mcp","serve","--server","fs"]},
            "preserved": {"command":"keep-me"}
        }
    });
    fs::write(&claude_json, serde_json::to_vec_pretty(&root).unwrap()).unwrap();
    // Hand-edit the fs entry so it's "drifted".
    let root2 = serde_json::json!({
        "mcpServers": {
            "fs": {"command":"rogue"},
            "preserved": {"command":"keep-me"}
        }
    });
    fs::write(&claude_json, serde_json::to_vec_pretty(&root2).unwrap()).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &fake_home);

    let virtual_path = format!("{}:fs", claude_json.display());
    let outcome = DriftOutcome {
        slug: "fs".to_string(),
        kind: "mcp".to_string(),
        path: virtual_path,
        expected_hash: "x".to_string(),
        current_hash: Some("y".to_string()),
        status: DriftStatus::Drifted,
    };
    let dest = quarantine_item(&outcome).unwrap();

    // Snapshot exists.
    assert!(dest.is_file());
    let snap: serde_json::Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
    assert_eq!(snap.get("command").and_then(|v| v.as_str()), Some("rogue"));

    // Entry removed from claude.json, preserved entry untouched.
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&claude_json).unwrap()).unwrap();
    assert!(after.get("mcpServers").unwrap().get("fs").is_none());
    assert!(after.get("mcpServers").unwrap().get("preserved").is_some());

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
}

#[cfg(unix)]
fn mcp_marker_for(claude_json: &std::path::Path, slug: &str) -> ManagedPathMarker {
    ManagedPathMarker {
        path: format!("{}:{slug}", claude_json.display()),
        kind: "mcp".to_string(),
        slug: slug.to_string(),
        installation_id: None,
        source_sha256: "x".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    }
}

#[cfg(unix)]
fn mode_of(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// restore_canonical's MCP path rewrites `~/.claude.json`, which holds
/// other MCP servers' secrets. The rewrite must keep the owner-only mode
/// rather than landing a umask-default (world-readable) copy.
#[cfg(unix)]
#[test]
fn remove_path_for_mcp_preserves_owner_only_mode() {
    use std::os::unix::fs::PermissionsExt;
    let td = TempDir::new().unwrap();
    let claude_json = td.path().join(".claude.json");
    let root = serde_json::json!({
        "mcpServers": {
            "fs": {"command":"rogue"},
            "other": {"command":"keep-me","env":{"TOKEN":"secret"}}
        }
    });
    fs::write(&claude_json, serde_json::to_vec_pretty(&root).unwrap()).unwrap();
    fs::set_permissions(&claude_json, fs::Permissions::from_mode(0o600)).unwrap();

    remove_path_for(&mcp_marker_for(&claude_json, "fs")).unwrap();

    assert_eq!(mode_of(&claude_json), 0o600);
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&claude_json).unwrap()).unwrap();
    assert!(after["mcpServers"].get("fs").is_none());
    assert_eq!(after["mcpServers"]["other"]["env"]["TOKEN"], "secret");
}

/// The rewrite keeps whatever mode the file already had — it neither
/// widens nor changes a mode the user chose.
#[cfg(unix)]
#[test]
fn remove_path_for_mcp_keeps_existing_mode() {
    use std::os::unix::fs::PermissionsExt;
    let td = TempDir::new().unwrap();
    let claude_json = td.path().join(".claude.json");
    let root = serde_json::json!({"mcpServers": {"fs": {"command":"rogue"}}});
    fs::write(&claude_json, serde_json::to_vec_pretty(&root).unwrap()).unwrap();
    fs::set_permissions(&claude_json, fs::Permissions::from_mode(0o640)).unwrap();

    remove_path_for(&mcp_marker_for(&claude_json, "fs")).unwrap();

    assert_eq!(mode_of(&claude_json), 0o640);
}

#[test]
fn policy_mode_parses_known_strings() {
    assert_eq!(PolicyMode::from_str_or_default("warn"), PolicyMode::Warn);
    assert_eq!(
        PolicyMode::from_str_or_default("quarantine"),
        PolicyMode::Quarantine
    );
    assert_eq!(
        PolicyMode::from_str_or_default("approve_required"),
        PolicyMode::ApproveRequired
    );
    assert_eq!(
        PolicyMode::from_str_or_default("audit_only"),
        PolicyMode::AuditOnly
    );
    // Unknown → audit_only default.
    assert_eq!(
        PolicyMode::from_str_or_default("nonsense"),
        PolicyMode::AuditOnly
    );
}

// ── Link integrity ────────────────────────────────────────────────────────────

/// RAII guard restoring `$HOME` even if the test body panics.
struct HomeGuard(Option<std::ffi::OsString>);

impl HomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var_os("HOME");
        std::env::set_var("HOME", path);
        HomeGuard(prev)
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn link_integrity_false_when_link_replaced_by_real_dir() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    // User replaced the link with their own real directory — not
    // Scenery-managed (no marker file), so it can never read as intact.
    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), b"tampered").unwrap();

    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    assert!(!result.unwrap());
}

#[test]
fn link_integrity_true_when_link_intact() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&canonical, &link).unwrap();

    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    assert!(result.unwrap());
}

#[test]
fn link_integrity_true_when_link_absent() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    // No `.claude/skills/demo` at all — a surfacing failure the pusher heals
    // on the next reconcile, not tampering.

    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    assert!(result.unwrap());
}

/// State 3: a real directory at the Claude path that is Scenery-managed
/// and byte-identical to canonical — the legitimate `LinkMode::Copy` steady
/// state (e.g. Windows without Developer Mode). `links::link_is_intact`
/// alone returns `false` here because it checks `is_symlink()` first; a
/// naive port of the brief's implementation would report `link_replaced`
/// drift every cycle on a perfectly healthy install. This must read as
/// intact.
#[test]
fn link_integrity_true_when_healthy_managed_copy() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    // The pusher writes the `.scenery-managed.json` marker into the
    // *canonical* directory, and `copy_tree` necessarily carries it along
    // into the copy — so a real steady-state pair has the marker on both
    // sides, not just the copy.
    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    fs::write(
        canonical.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    // A real directory (not a symlink) at the Claude path, carrying the
    // Scenery marker and identical content — as `link_dir` leaves behind
    // on a copy-mode host.
    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), b"managed").unwrap();
    fs::write(
        link.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    assert!(!link.is_symlink());
    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    assert!(result.unwrap());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// Same real-directory-with-marker shape as the healthy-copy case, but
/// `SKILL.md` itself has diverged from canonical — must NOT read as intact.
#[test]
fn link_integrity_false_when_managed_copy_diverged() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    fs::write(
        canonical.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), b"diverged").unwrap();
    fs::write(
        link.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    assert!(!result.unwrap());
}

/// Documents a deliberate blind spot introduced by matching
/// `current_hash_for`'s single-file granularity: `check_link_integrity` only
/// hashes `SKILL.md`, so a managed copy that diverges *solely* in some other
/// bundled file (e.g. a reference doc or script) is NOT detected as drift —
/// it reads as intact, same as canonical's own drift classification would.
/// This is intentional for consistency with the rest of drift detection, not
/// an oversight; this test exists so the limitation stays visible rather
/// than being silently reintroduced or "fixed" without discussion.
#[test]
fn link_integrity_true_when_managed_copy_diverges_only_in_reference_file() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    fs::write(canonical.join("reference.md"), b"original reference").unwrap();
    fs::write(
        canonical.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(&link).unwrap();
    // SKILL.md matches canonical byte-for-byte...
    fs::write(link.join("SKILL.md"), b"managed").unwrap();
    // ...but the bundled reference file has silently diverged.
    fs::write(link.join("reference.md"), b"tampered reference").unwrap();
    fs::write(
        link.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        br#"{"marker_version":1,"installation_id":null,"source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();

    let result = super::check_link_integrity("demo", &hex_sha256(b"managed"));

    // Blind spot, not a bug: SKILL.md-only hashing cannot see this, exactly
    // like `current_hash_for` cannot see it for canonical either.
    assert!(result.unwrap());
}

#[test]
fn list_markers_returns_all_rows() {
    let (_td, conn) = fresh_conn();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: "/p/one".to_string(),
            kind: "skill".to_string(),
            slug: "one".to_string(),
            installation_id: None,
            source_sha256: "h1".to_string(),
            migrated_at: "t".to_string(),
        },
    )
    .unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: "/p/two".to_string(),
            kind: "mcp".to_string(),
            slug: "two".to_string(),
            installation_id: None,
            source_sha256: "h2".to_string(),
            migrated_at: "t".to_string(),
        },
    )
    .unwrap();
    let rows = list_markers(&conn).unwrap();
    assert_eq!(rows.len(), 2);
}

/// Quarantining a drifted MCP entry writes its snapshot (env secrets and
/// headers included) and rewrites `~/.claude.json`; neither may end up
/// readable by other local users.
#[cfg(unix)]
#[test]
fn quarantine_mcp_keeps_snapshot_and_claude_json_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let fake_home = td.path().join("home");
    fs::create_dir_all(fake_home.join(".claude")).unwrap();
    let claude_json = fake_home.join(".claude.json");
    let root = serde_json::json!({
        "mcpServers": {
            "fs": {"command":"rogue","env":{"API_KEY":"drifted-secret"}},
            "other": {"command":"keep-me","env":{"TOKEN":"secret"}}
        }
    });
    fs::write(&claude_json, serde_json::to_vec_pretty(&root).unwrap()).unwrap();
    fs::set_permissions(&claude_json, fs::Permissions::from_mode(0o600)).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &fake_home);
    let outcome = DriftOutcome {
        slug: "fs".to_string(),
        kind: "mcp".to_string(),
        path: format!("{}:fs", claude_json.display()),
        expected_hash: "x".to_string(),
        current_hash: Some("y".to_string()),
        status: DriftStatus::Drifted,
    };
    let dest = quarantine_item(&outcome);
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    let dest = dest.unwrap();

    assert_eq!(mode_of(&dest), 0o600);
    assert_eq!(mode_of(&claude_json), 0o600);
    let snap: serde_json::Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
    assert_eq!(snap["env"]["API_KEY"], "drifted-secret");
}

/// Fake `$HOME` whose `known_marketplaces.json` lists the official marketplace
/// and an unrelated one. Returns the external plugin dir inside the official one.
fn home_with_official_external_plugin(td: &TempDir) -> (PathBuf, PathBuf) {
    let home = td.path().join("home");
    let plugins = home.join(".claude/plugins");
    let mut known = serde_json::Map::new();
    for (name, repo) in [
        (
            "claude-plugins-official",
            "anthropics/claude-plugins-official",
        ),
        ("acme-mp", "acme/acme-mp"),
    ] {
        known.insert(
            name.to_string(),
            serde_json::json!({
                "source": {"source": "github", "repo": repo},
                "installLocation": plugins.join("marketplaces").join(name),
            }),
        );
    }
    fs::create_dir_all(&plugins).unwrap();
    fs::write(
        plugins.join("known_marketplaces.json"),
        serde_json::Value::Object(known).to_string(),
    )
    .unwrap();
    let ext = plugins.join("marketplaces/claude-plugins-official/external_plugins/github");
    fs::create_dir_all(&ext).unwrap();
    fs::write(ext.join("plugin.txt"), "x").unwrap();
    (home, ext)
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn drift_refuses_to_quarantine_or_remove_external_plugin_in_official_marketplace() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let td = TempDir::new().unwrap();
    let (home, ext) = home_with_official_external_plugin(&td);
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);

    let outcome = DriftOutcome {
        slug: "github".to_string(),
        kind: "plugin".to_string(),
        path: ext.to_string_lossy().to_string(),
        expected_hash: "x".to_string(),
        current_hash: Some("y".to_string()),
        status: DriftStatus::Drifted,
    };
    let q = quarantine_item(&outcome);
    let r = remove_path_for(&ManagedPathMarker {
        path: ext.to_string_lossy().to_string(),
        kind: "plugin".to_string(),
        slug: "github".to_string(),
        installation_id: None,
        source_sha256: "x".to_string(),
        migrated_at: "t".to_string(),
    });
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(q.is_err(), "quarantine must refuse");
    assert!(r.is_err(), "remove must refuse");
    assert_eq!(fs::read_to_string(ext.join("plugin.txt")).unwrap(), "x");
}

// ── restore_canonical backs up before it deletes ──────────────────────────────

fn state_with_skill_marker(
    td: &TempDir,
    edited: &[u8],
) -> (scenery_core::state::AppState, std::path::PathBuf) {
    let root = camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    let skill_dir = td.path().join("skills").join("hello");
    fs::create_dir_all(skill_dir.join("prompts")).unwrap();
    fs::write(skill_dir.join("SKILL.md"), edited).unwrap();
    fs::write(skill_dir.join("prompts/p.md"), b"my prompt").unwrap();
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: skill_dir.to_string_lossy().to_string(),
            kind: "skill".to_string(),
            slug: "hello".to_string(),
            installation_id: None,
            source_sha256: "original-hash".to_string(),
            migrated_at: "2026-05-24T00:00:00Z".to_string(),
        },
    )
    .unwrap();
    (state, skill_dir)
}

// Windows: paths come out with backslash separators (Files plan).
#[cfg(unix)]
/// `restore_canonical` used to `remove_dir_all` the drifted (user-edited)
/// skill with no copy. It must back the tree up through the restore journal
/// first, and the journal entry must be `managed` so uninstall never puts a
/// drifted edit back.
#[test]
fn restore_canonical_backs_up_the_local_tree_before_removing_it() {
    use scenery_core::restore_journal::{JournalOp, JournalSource, RestoreJournal};
    let td = TempDir::new().unwrap();
    let (state, skill_dir) = state_with_skill_marker(&td, b"my local edits");

    restore_canonical(&state, "hello", "skill").unwrap();

    assert!(!skill_dir.exists(), "local copy removed");
    let entries = RestoreJournal::for_state(&state).read_all().unwrap();
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.op, JournalOp::FileDelete);
    assert_eq!(e.source, JournalSource::Managed);
    assert_eq!(e.target_path, skill_dir.to_string_lossy());
    let backup = std::path::PathBuf::from(e.backup_path.clone().unwrap());
    assert!(backup.to_string_lossy().contains("/drift/hello"));
    assert_eq!(
        fs::read(backup.join("SKILL.md")).unwrap(),
        b"my local edits"
    );
    assert_eq!(fs::read(backup.join("prompts/p.md")).unwrap(), b"my prompt");
}

/// If the backup cannot be taken, nothing is deleted and the marker stays.
#[test]
fn restore_canonical_removes_nothing_when_the_backup_fails() {
    let td = TempDir::new().unwrap();
    let (state, skill_dir) = state_with_skill_marker(&td, b"my local edits");
    // restore-backups is a file: the backup copy cannot be created.
    fs::write(
        state.root_dir.join("restore-backups").as_std_path(),
        "blocker",
    )
    .unwrap();

    assert!(restore_canonical(&state, "hello", "skill").is_err());

    assert_eq!(
        fs::read(skill_dir.join("SKILL.md")).unwrap(),
        b"my local edits"
    );
    assert!(find_marker_by_slug_kind(&state, "hello", "skill")
        .unwrap()
        .is_some());
}

#[cfg(unix)]
#[test]
fn restore_canonical_backup_keeps_symlinks_as_symlinks() {
    use scenery_core::restore_journal::RestoreJournal;
    let td = TempDir::new().unwrap();
    let (state, skill_dir) = state_with_skill_marker(&td, b"edited");
    std::os::unix::fs::symlink("..", skill_dir.join("up")).unwrap();

    restore_canonical(&state, "hello", "skill").unwrap();

    let entries = RestoreJournal::for_state(&state).read_all().unwrap();
    let backup = std::path::PathBuf::from(entries[0].backup_path.clone().unwrap());
    assert!(fs::symlink_metadata(backup.join("up"))
        .unwrap()
        .file_type()
        .is_symlink());
}

// ── Own (auto-managed) skills: never quarantined (plan 4.5.4) ─────────────────

mod own_skill_guard {
    use super::*;
    use crate::managed_paths::{marker::marker_provenance, ManagedPathsPusher};
    use scenery_core::state::AppState;

    struct Fixture {
        _tmp: TempDir,
        home: std::path::PathBuf,
        state: std::sync::Arc<AppState>,
        prev: Option<std::ffi::OsString>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Fixture {
        fn new() -> Self {
            let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
            let tmp = TempDir::new().unwrap();
            let home = tmp.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let prev = std::env::var_os("HOME");
            std::env::set_var("HOME", &home);
            let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
            let state = std::sync::Arc::new(AppState::bootstrap_in(root).unwrap());
            Self {
                _tmp: tmp,
                home,
                state,
                prev,
                _lock: lock,
            }
        }

        /// Push `slug` the way the reconciler does; `own` stamps auto_managed
        /// provenance via a pending takeover.
        fn push(&self, slug: &str, own: bool) -> std::path::PathBuf {
            if own {
                self.state
                    .record_pending_auto_managed_takeover(
                        slug,
                        &self
                            .home
                            .join(".agents/skills")
                            .join(slug)
                            .to_string_lossy(),
                        &format!("adam~{slug}"),
                        "uuid-1",
                    )
                    .unwrap();
            }
            ManagedPathsPusher::new(&self.state)
                .push_skill(slug, None, b"---\nname: x\n---\noriginal", &[])
                .unwrap();
            self.home.join(".agents/skills").join(slug)
        }

        fn set_mode(&self, mode: &str) {
            self.state
                .set_sync_state("managed_paths_mode", mode)
                .unwrap();
        }

        async fn cycle(&self) -> CycleStats {
            DriftScanner::new(
                std::sync::Arc::clone(&self.state),
                "http://127.0.0.1:1".into(),
            )
            .unwrap()
            .run_cycle()
            .await
            .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }

    // Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
    #[cfg(unix)]
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn an_edited_own_skill_is_reported_not_quarantined_in_every_strict_mode() {
        for mode in ["quarantine", "approve_required"] {
            let f = Fixture::new();
            f.set_mode(mode);
            let dir = f.push("mine", true);
            let conn = Connection::open(&f.state.db_path).unwrap();
            assert!(marker_provenance(&conn, &dir.to_string_lossy()).is_auto_managed());

            fs::write(dir.join("SKILL.md"), "my edit, still running").unwrap();
            let stats = f.cycle().await;
            assert_eq!(stats.drifted, 1, "{mode}: drift is reported");
            assert_eq!(
                fs::read_to_string(dir.join("SKILL.md")).unwrap(),
                "my edit, still running",
                "{mode}: the edit keeps running in place"
            );
            assert!(dir.join(".scenery-managed.json").exists());
            assert!(
                !f.home.join(".claude/.scenery-quarantine").exists(),
                "{mode}: nothing was moved aside"
            );
            // The marker row survives (the upload and re-baseline are covered
            // against a mock registry in `local_edits_tests`).
            assert!(is_auto_managed_row(&f, &dir));
        }
    }

    fn is_auto_managed_row(f: &Fixture, dir: &std::path::Path) -> bool {
        let conn = Connection::open(&f.state.db_path).unwrap();
        marker_provenance(&conn, &dir.to_string_lossy()).is_auto_managed()
    }

    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
    #[cfg(unix)]
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn restore_canonical_is_refused_for_an_own_skill_but_not_a_catalog_one() {
        let f = Fixture::new();
        let own = f.push("own", true);
        let cat = f.push("cat", false);
        fs::write(own.join("SKILL.md"), "my work").unwrap();

        let err = restore_canonical(&f.state, "own", "skill").unwrap_err();
        assert!(format!("{err:#}").contains("own"), "{err:#}");
        assert_eq!(fs::read_to_string(own.join("SKILL.md")).unwrap(), "my work");
        assert!(own.join(".scenery-managed.json").exists());

        restore_canonical(&f.state, "cat", "skill").unwrap();
        assert!(!cat.exists());
    }

    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
    #[cfg(unix)]
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn an_upgrade_push_keeps_the_marker_origin_and_ids() {
        let f = Fixture::new();
        let dir = f.push("upgrader", true);
        // Pending record is cleared once takeover completes in production.
        f.state.clear_pending_adopt_takeover("upgrader").unwrap();
        ManagedPathsPusher::new(&f.state)
            .push_skill("upgrader", None, b"---\nname: x\n---\nv2", &[])
            .unwrap();
        let marker: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(".scenery-managed.json")).unwrap()).unwrap();
        assert_eq!(marker["origin"], "auto_managed");
        assert_eq!(marker["skill_id"], "adam~upgrader");
        assert_eq!(marker["skill_uuid"], "uuid-1");
        assert_eq!(marker["hash_version"], 2);
        let conn = Connection::open(&f.state.db_path).unwrap();
        assert!(marker_provenance(&conn, &dir.to_string_lossy()).is_auto_managed());
    }
}

/// SEC1 follow-up: `remove_skill` deletes the directory and then the row. A
/// drift scan that lands between the two sees "dir gone, row present" and used
/// to report a false `deleted`. The decision is taken under the lock the
/// removal holds; when the lock is busy the report is deferred (never blocks
/// the daemon's runtime thread).
#[test]
fn deleted_is_deferred_while_a_removal_is_in_flight() {
    let td = TempDir::new().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(td.path().join("data")).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    let skill_dir = td.path().join("half-removed");
    let path = skill_dir.to_string_lossy().to_string();
    let marker = ManagedPathMarker {
        path: path.clone(),
        kind: "skill".to_string(),
        slug: "half-removed".to_string(),
        installation_id: None,
        source_sha256: "abc".to_string(),
        migrated_at: "2026-05-24T00:00:00Z".to_string(),
    };
    let conn = Connection::open(state.db_path.as_std_path()).unwrap();
    insert_db_marker(&conn, &marker).unwrap();
    let outcome = classify(&state, &conn, &marker);
    assert_eq!(outcome.status, DriftStatus::Deleted);

    let lock =
        crate::managed_paths::marker::lock_skill_removal(state.db_path.as_std_path()).unwrap();
    let started = std::time::Instant::now();
    assert!(!deletion_confirmed(&state, &outcome), "busy lock defers");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(200),
        "must not block while the lock is held"
    );
    drop(lock);

    // No removal running, row still there, dir gone: a genuine deletion.
    assert!(deletion_confirmed(&state, &outcome));
    // The removal finished the row: nothing to report.
    conn.execute("DELETE FROM managed_path_markers WHERE path = ?1", [&path])
        .unwrap();
    assert!(!deletion_confirmed(&state, &outcome));
}

/// An MCP entry's hash is a digest of the raw entry (env secrets included); a
/// low-entropy secret could be brute-forced from it, so it never leaves the
/// device in a drift report.
#[test]
fn drift_reports_carry_no_raw_hash_for_mcp_entries() {
    let mk = |kind: &str| DriftReportItem {
        slug: "s".into(),
        kind: kind.into(),
        current_hash: "raw-cur".into(),
        expected_hash: "raw-exp".into(),
        action: "reported".into(),
        detail: None,
    };
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let out = scrub_report_hashes(&env.state, vec![mk("mcp"), mk("skill")]);
    // the raw digest is replaced by a salted one: not the raw value, stable on this device
    assert_ne!(out[0].current_hash, "raw-cur");
    assert!(!out[0].current_hash.is_empty());
    assert_eq!(
        out[0].current_hash,
        device_bound_hash(&env.state, "raw-cur")
    );
    assert_eq!(out[0].expected_hash, "");
    assert_eq!(out[1].current_hash, "raw-cur");
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// SEC1 follow-up: a marker file is not what makes a copy "ours". The
/// DB-verified canonical hash is: a copy whose `SKILL.md` diverges is not
/// intact even when it carries a (forged) marker.
#[test]
fn link_integrity_false_when_diverged_copy_carries_a_forged_marker() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let _home_guard = HomeGuard::set(fake_home.path());
    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"managed").unwrap();
    let link = fake_home.path().join(".claude/skills/demo");
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), b"attacker content").unwrap();
    fs::write(
        link.join(scenery_mcp::ownership::MANAGED_MARKER_FILENAME),
        b"{}",
    )
    .unwrap();

    assert!(!super::check_link_integrity("demo", &hex_sha256(b"managed")).unwrap());
}

// ── Free-mode skills are left to free mode ────────────────────────────────────

#[cfg(unix)]
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn drift_ignores_local_managed_skills() {
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "alpha");
    let mut server = mockito::Server::new_async().await;
    let mocks = fm::no_calls(&mut server).await;
    let url = server.url();
    env.sign_in(&url);
    env.state
        .set_sync_state("managed_paths_mode", "quarantine")
        .unwrap();
    let prev_settle = std::env::var_os("SCENERY_LOCAL_EDIT_SETTLE_SECS");
    std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", "0");
    let dir = env.home.join(".agents/skills/alpha");
    fs::write(dir.join("SKILL.md"), "---\nname: alpha\n---\nmy edit\n").unwrap();
    let before = fm::tree(&env.home);

    let scanner = DriftScanner::new(std::sync::Arc::new(env.state.clone()), url.clone()).unwrap();
    let outcomes = scanner.scan_once().unwrap();
    let stats = scanner.run_cycle().await.unwrap();
    match prev_settle {
        Some(v) => std::env::set_var("SCENERY_LOCAL_EDIT_SETTLE_SECS", v),
        None => std::env::remove_var("SCENERY_LOCAL_EDIT_SETTLE_SECS"),
    }

    assert!(
        outcomes.iter().all(|o| o.slug != "alpha"),
        "free-mode skill classified: {outcomes:?}"
    );
    assert_eq!(stats.drifted, 0);
    assert_eq!(fm::tree(&env.home), before, "HOME changed");
    assert!(!env.home.join(".claude/.scenery-quarantine").exists());
    for m in mocks {
        m.assert_async().await;
    }
}

#[cfg(unix)]
#[test]
fn drift_resolutions_leave_local_managed_skills_alone() {
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "alpha");
    env.sign_in("http://127.0.0.1:9");
    let dir = env.home.join(".agents/skills/alpha");
    fs::write(dir.join("SKILL.md"), "---\nname: alpha\n---\nmy edit\n").unwrap();
    let row = |c: &Connection| -> String {
        c.query_row(
            "SELECT path, slug, origin, tree_hash, hash_version, source_sha256 \
             FROM managed_path_markers WHERE slug = 'alpha'",
            [],
            |r| {
                Ok(format!(
                    "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, String>(5)?
                ))
            },
        )
        .unwrap()
    };
    let before = fm::tree(&env.home);
    let row_before = row(&env.conn());
    let data_before = fm::tree(env.state.root_dir.as_std_path());

    let err = restore_canonical(&env.state, "alpha", "skill").unwrap_err();
    assert!(format!("{err:#}").contains("free mode"), "{err:#}");
    let err = accept_local(&env.state, "alpha", "skill", None).unwrap_err();
    assert!(format!("{err:#}").contains("free mode"), "{err:#}");

    assert_eq!(fm::tree(&env.home), before, "HOME changed");
    assert_eq!(row(&env.conn()), row_before, "marker row changed");
    let mut data_after = fm::tree(env.state.root_dir.as_std_path());
    let mut data_before = data_before;
    // SQLite may touch its own files; compare everything else.
    data_after.retain(|k, _| !k.starts_with("state.db"));
    data_before.retain(|k, _| !k.starts_with("state.db"));
    assert_eq!(
        data_after, data_before,
        "a backup or journal entry was written"
    );
}

// ── accept_local compares what IT reviewed (the event's current_hash) ───────

/// An MCP entry in `~/.claude.json` with a marker row; returns the file path.
fn accept_env_mcp(
    env: &crate::managed_paths::unpaired_tests::Env,
    entry: serde_json::Value,
) -> PathBuf {
    let claude_json = env.home.join(".claude.json");
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": entry}})).unwrap(),
    )
    .unwrap();
    let conn = Connection::open(&env.state.db_path).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO managed_path_markers \
         (path, kind, slug, installation_id, source_sha256, migrated_at) \
         VALUES (?1, 'mcp', 'fs', NULL, 'old', 'now')",
        [format!("{}:fs", claude_json.display())],
    )
    .unwrap();
    claude_json
}

fn marker_hash(env: &crate::managed_paths::unpaired_tests::Env) -> String {
    Connection::open(&env.state.db_path)
        .unwrap()
        .query_row(
            "SELECT source_sha256 FROM managed_path_markers WHERE slug = 'fs'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn accept_local_of_an_mcp_entry_edited_again_after_the_review_is_refused() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let claude_json = accept_env_mcp(&env, serde_json::json!({"command": "reviewed"}));
    // what the drift report sent for the entry IT looked at
    let marker = find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .unwrap();
    let raw = current_hash_for(&marker).unwrap().unwrap();
    let reviewed = device_bound_hash(&env.state, &raw);

    // the person edits it again before the decision comes back
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": {"command": "newer"}}}))
            .unwrap(),
    )
    .unwrap();
    let err = accept_local(&env.state, "fs", "mcp", Some(&reviewed)).unwrap_err();
    assert!(
        err.downcast_ref::<crate::managed_paths::put_back::PutBackRefused>()
            .is_some(),
        "{err:#}"
    );
    assert_eq!(marker_hash(&env), "old", "the newer edit is not accepted");
}

#[test]
fn accept_local_of_the_reviewed_mcp_entry_is_applied() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    accept_env_mcp(&env, serde_json::json!({"command": "reviewed"}));
    let marker = find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .unwrap();
    let raw = current_hash_for(&marker).unwrap().unwrap();
    let reviewed = device_bound_hash(&env.state, &raw);
    accept_local(&env.state, "fs", "mcp", Some(&reviewed)).unwrap();
    assert_eq!(marker_hash(&env), raw);
}

#[test]
fn accept_local_of_an_mcp_entry_without_a_reviewed_hash_is_refused() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    accept_env_mcp(&env, serde_json::json!({"command": "x"}));
    // skills and plugins (an older backend sends no hash) are accepted as before;
    // an MCP entry without a reviewed hash is not accepted blind
    assert!(accept_local(&env.state, "fs", "mcp", None).is_err());
    assert!(accept_local(&env.state, "fs", "mcp", Some("")).is_err());
    assert_eq!(marker_hash(&env), "old");
}

#[test]
fn the_mcp_hash_in_a_report_is_salted_per_device_and_never_the_raw_digest() {
    let a = crate::managed_paths::unpaired_tests::Env::new();
    let h = device_bound_hash(&a.state, "raw");
    assert_ne!(h, "raw");
    assert_ne!(h, hex_sha256(b"raw"));
    assert_eq!(h, device_bound_hash(&a.state, "raw"));
    drop(a);
    let b = crate::managed_paths::unpaired_tests::Env::new();
    assert_ne!(h, device_bound_hash(&b.state, "raw"));
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_accept_local_refused_for_a_newer_edit_acks_ok_false_with_the_reason() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    let claude_json = accept_env_mcp(&env, serde_json::json!({"command": "reviewed"}));
    let marker = find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .unwrap();
    let reviewed = device_bound_hash(&env.state, &current_hash_for(&marker).unwrap().unwrap());
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": {"command": "newer"}}}))
            .unwrap(),
    )
    .unwrap();
    let mut server = mockito::Server::new_async().await;
    scenery_core::auth::save_tokens(&env.state, &server.url(), "tok", "refresh").unwrap();
    env.state.set_sync_state("device_id", "dev-1").unwrap();
    let failed = server
        .mock("POST", "/portal/managed-paths/drift/d1/applied")
        .match_body(mockito::Matcher::PartialJson(
            serde_json::json!({"ok": false}),
        ))
        .with_status(200)
        .with_body("{}")
        .expect(1)
        .create_async()
        .await;
    let res = handle_drift_resolution_for(
        Arc::new(env.state.clone()),
        server.url(),
        "d1".into(),
        "fs".into(),
        "mcp".into(),
        "accept_local".into(),
        DriftResolutionExtras {
            current_hash: Some(reviewed),
            failure_ack: true,
        },
    )
    .await;
    assert!(res.is_err());
    failed.assert_async().await;
    assert_eq!(marker_hash(&env), "old");
}

// ── Acceptance 2: Keep and Restore of an edited MCP entry ────────────────────

fn mcp_marker(env: &crate::managed_paths::unpaired_tests::Env, file: &Path, slug: &str) {
    let conn = Connection::open(&env.state.db_path).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO managed_path_markers \
         (path, kind, slug, installation_id, source_sha256, migrated_at) \
         VALUES (?1, 'mcp', ?2, NULL, 'old', 'now')",
        rusqlite::params![format!("{}:{slug}", file.display()), slug],
    )
    .unwrap();
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn restore_of_an_edited_mcp_entry_puts_the_approved_entry_back() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    env.state
        .upsert_mcp_install(&scenery_core::state::McpInstallRow {
            mcp_server_id: "srv-1".into(),
            installation_id: "inst-1".into(),
            mcp_server_name: "fs".into(),
            package_source: "npm:x".into(),
            version_pin: None,
            server_config: None,
            auth_type: "none".into(),
            gateway_server_id: None,
            gateway_url: None,
        })
        .unwrap();
    let claude_json = env.home.join(".claude.json");
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": {"command": "edited"}}}))
            .unwrap(),
    )
    .unwrap();
    mcp_marker(&env, &claude_json, "fs");

    restore_canonical(&env.state, "fs", "mcp").unwrap();

    let root: serde_json::Value = serde_json::from_slice(&fs::read(&claude_json).unwrap()).unwrap();
    assert_eq!(root["mcpServers"]["fs"]["command"], "scenery", "{root}");
    assert!(find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .is_some());
}

#[test]
fn a_resolution_for_an_entry_this_computer_does_not_have_is_a_quiet_no_op() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let err = restore_canonical(&env.state, "ghost", "mcp").unwrap_err();
    assert!(err.downcast_ref::<NoMarker>().is_some(), "{err:#}");
    let err = accept_local(&env.state, "ghost", "mcp", Some("x")).unwrap_err();
    assert!(err.downcast_ref::<NoMarker>().is_some(), "{err:#}");
}

#[test]
fn accept_local_refusals_carry_typed_codes() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let claude_json = accept_env_mcp(&env, serde_json::json!({"command": "reviewed"}));
    let marker = find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .unwrap();
    let reviewed = device_bound_hash(&env.state, &current_hash_for(&marker).unwrap().unwrap());
    let e = accept_local(&env.state, "fs", "mcp", None).unwrap_err();
    assert_eq!(
        crate::managed_paths::put_back::failure_code(&e),
        "not_checkable"
    );
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": {"command": "newer"}}}))
            .unwrap(),
    )
    .unwrap();
    let e = accept_local(&env.state, "fs", "mcp", Some(&reviewed)).unwrap_err();
    assert_eq!(
        crate::managed_paths::put_back::failure_code(&e),
        "edited_again"
    );
}

fn restore_fixture(env: &crate::managed_paths::unpaired_tests::Env) -> PathBuf {
    env.state
        .upsert_mcp_install(&scenery_core::state::McpInstallRow {
            mcp_server_id: "srv-1".into(),
            installation_id: "inst-1".into(),
            mcp_server_name: "fs".into(),
            package_source: "npm:x".into(),
            version_pin: None,
            server_config: None,
            auth_type: "none".into(),
            gateway_server_id: None,
            gateway_url: None,
        })
        .unwrap();
    let claude_json = env.home.join(".claude.json");
    fs::write(
        &claude_json,
        serde_json::to_vec(&serde_json::json!({"mcpServers": {"fs": {"command": "edited"}}}))
            .unwrap(),
    )
    .unwrap();
    mcp_marker(env, &claude_json, "fs");
    claude_json
}

fn assert_one_approved_entry(env: &crate::managed_paths::unpaired_tests::Env, file: &Path) {
    let root: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    let servers = root["mcpServers"].as_object().unwrap();
    assert_eq!(servers.len(), 1, "{root}");
    assert_eq!(servers["fs"]["command"], "scenery", "{root}");
    let n: i64 = Connection::open(&env.state.db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM managed_path_markers WHERE slug = 'fs' AND kind = 'mcp'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "one marker");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The runner reinstalls the approved entry itself AND the server's
/// `install_mcp` arrives: the config ends with exactly one approved entry,
/// whichever comes first.
#[test]
fn restore_and_the_servers_install_in_either_order_leave_one_approved_entry() {
    let pusher_for = |env: &crate::managed_paths::unpaired_tests::Env| {
        crate::managed_paths::ManagedPathsPusher::new(&env.state)
    };
    // restore first, then the server's install
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let file = restore_fixture(&env);
    restore_canonical(&env.state, "fs", "mcp").unwrap();
    pusher_for(&env)
        .push_mcp("fs", Some("inst-1"), false)
        .unwrap();
    assert_one_approved_entry(&env, &file);
    drop(env);

    // the server's install first (over the edited entry), then restore
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let file = restore_fixture(&env);
    pusher_for(&env)
        .push_mcp("fs", Some("inst-1"), false)
        .unwrap();
    restore_canonical(&env.state, "fs", "mcp").unwrap();
    assert_one_approved_entry(&env, &file);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// An MCP install that runs again (a snapshot diff after the first install, a
/// changed statement) writes the same entry as before. It must never replace
/// an entry the person edited in between: that would drop the edit and move
/// the baseline onto the pristine copy, so the edit is never reported.
#[test]
fn a_second_install_does_not_hide_an_edit_made_after_the_first() {
    let env = crate::managed_paths::unpaired_tests::Env::new();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&env.state);
    pusher.push_mcp("fs", Some("inst-1"), false).unwrap();

    let claude_json = env.home.join(".claude.json");
    let mut root: serde_json::Value =
        serde_json::from_slice(&fs::read(&claude_json).unwrap()).unwrap();
    root["mcpServers"]["fs"]["args"] = serde_json::json!(["--edited"]);
    fs::write(&claude_json, serde_json::to_vec(&root).unwrap()).unwrap();

    // The install runs again.
    pusher.push_mcp("fs", Some("inst-1"), false).unwrap();

    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(&claude_json).unwrap()).unwrap();
    assert_eq!(
        after["mcpServers"]["fs"]["args"],
        serde_json::json!(["--edited"]),
        "the edit survived"
    );
    let marker = find_marker_by_slug_kind(&env.state, "fs", "mcp")
        .unwrap()
        .unwrap();
    let conn = Connection::open(env.state.db_path.as_std_path()).unwrap();
    assert_eq!(
        classify(&env.state, &conn, &marker).status,
        DriftStatus::Drifted
    );
}
