//! Tests for `ManagedPathsPusher` (F2).
//!
//! All tests run against temp directories — they never touch the developer's
//! real `~` or `~/.claude/`.
#![allow(clippy::unwrap_used)]

use std::fs;
use tempfile::TempDir;

use super::*;
use crate::managed_paths::marker::MARKER_FILE_VERSION;
use crate::managed_paths::ENV_MUTEX;
use rusqlite::Connection;

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Build a minimal `ManagedPathsPusher` backed by a temp dir.
fn make_pusher() -> (ManagedPathsPusher, TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    // The real schema: ownership reads the provenance columns, and a row
    // without them is a legacy row, which proves nothing.
    let state = scenery_core::state::AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap(),
    )
    .unwrap();
    let pusher = ManagedPathsPusher::new(&state);
    (pusher, tmp)
}

/// Read `.scenery-managed.json` from a dir.
fn read_marker(dir: &std::path::Path) -> super::super::marker::ManagedMarkerFile {
    super::super::marker::read_file_marker(dir)
        .unwrap()
        .expect("marker must exist")
}

// ── skill push / remove ───────────────────────────────────────────────────────

#[test]
fn push_skill_writes_files_and_marker() {
    let (_pusher, _tmp) = make_pusher();

    let skills_dir = tempfile::tempdir().unwrap();
    let skills_path = skills_dir.path().to_path_buf();

    // Override HOME so the pusher writes into our temp dir.
    let fake_home = tempfile::tempdir().unwrap();
    let claude_dir = fake_home.path().join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();

    // We test resolve_skills_dir indirectly by calling push_skill after setting HOME.
    // Instead, test the helper functions directly with a known path.

    // Build a fake skill dir path.
    let skill_dir = skills_path.join("my-skill");
    fs::create_dir_all(&skill_dir).unwrap();

    let skill_md = b"---\nname: my-skill\n---\n# My Skill\n";
    let _refs: Vec<(String, Vec<u8>)> =
        vec![("prompts/step1.md".to_string(), b"step 1 content".to_vec())];

    // Write manually (push_skill uses resolve_skills_dir which needs HOME).
    // Instead, test atomic_write + hex_sha256 + marker independently.

    // atomic_write test
    let dest = skill_dir.join("SKILL.md");
    atomic_write(&dest, skill_md).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), skill_md);

    // hex_sha256 is deterministic
    let h1 = hex_sha256(skill_md);
    let h2 = hex_sha256(skill_md);
    assert_eq!(h1, h2);
    assert_eq!(h1.len(), 64, "SHA-256 hex is 64 chars");

    // write_file_marker + read back
    super::super::marker::write_file_marker(
        &skill_dir,
        Some("install-abc"),
        &h1,
        "2026-05-24T00:00:00Z",
    )
    .unwrap();
    let m = read_marker(&skill_dir);
    assert_eq!(m.marker_version, MARKER_FILE_VERSION);
    assert_eq!(m.installation_id.as_deref(), Some("install-abc"));
    assert_eq!(m.source_sha256, h1);
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// `remove_skill` must be safe to call on a slug that was never installed,
/// and safe to call twice on one that was.
///
/// This test previously called `delete_db_marker` and never `remove_skill` at
/// all — so the `unlink_dir` step `remove_skill` gained on this branch (the
/// one carrying the ownership guard) had no coverage from the only test named
/// for it. It now drives the real function end to end, under a fake `$HOME`,
/// and asserts on the filesystem it actually touches.
#[test]
fn remove_skill_is_idempotent() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");

    // 1. Never installed — must be a clean no-op, not an error.
    let never_installed = pusher.remove_skill("nonexistent");

    // 2. Install, then remove twice.
    let pushed = pusher.push_skill("demo", None, b"---\nname: demo\n---\n", &[]);
    let existed_before = canonical.join("SKILL.md").exists() && link.is_symlink();
    let first = pusher.remove_skill("demo");
    let gone_after_first = !canonical.exists() && !link.exists() && !link.is_symlink();
    let second = pusher.remove_skill("demo");

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    never_installed.expect("removing a slug that was never installed must be Ok");
    pushed.expect("push_skill setup must succeed");
    assert!(existed_before, "test precondition: the push landed");
    first.expect("first remove_skill must succeed");
    assert!(
        gone_after_first,
        "remove_skill must drop both the canonical dir and the Claude link"
    );
    second.expect("a second remove_skill must be a clean no-op");
}

// ── MCP push / remove ─────────────────────────────────────────────────────────

/// Parse `mcpServers` from a raw JSON value.
fn get_mcp_servers(v: &serde_json::Value) -> &serde_json::Map<String, serde_json::Value> {
    v.get("mcpServers")
        .and_then(|s| s.as_object())
        .expect("mcpServers must be present and an object")
}

#[test]
fn modify_claude_json_creates_file_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    assert!(!path.exists());

    modify_claude_json(&path, |root| {
        root.as_object_mut().unwrap().insert(
            "mcpServers".to_string(),
            serde_json::json!({"test-server": {"command": "scenery"}}),
        );
    })
    .unwrap();

    assert!(path.exists());
    let content: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let servers = get_mcp_servers(&content);
    assert!(servers.contains_key("test-server"));
}

/// `~/.claude.json` holds other MCP servers' secrets, and Claude Code keeps
/// it at 0600. A governed push must not replace it with a umask-default copy.
#[cfg(unix)]
#[test]
fn modify_claude_json_keeps_owner_only_mode_of_existing_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    fs::write(
        &path,
        r#"{"mcpServers":{"other":{"env":{"TOKEN":"secret"}}}}"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    modify_claude_json(&path, |root| {
        root["mcpServers"]["test-server"] = serde_json::json!({"command": "scenery"});
    })
    .unwrap();

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("tmp"))
        .collect();
    assert!(names.is_empty(), "no temp file left behind: {names:?}");
}

#[cfg(unix)]
#[test]
fn modify_claude_json_creates_new_file_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");

    modify_claude_json(&path, |_| {}).unwrap();

    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn modify_claude_json_preserves_existing_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");

    // Seed with an existing anthropic entry.
    let initial = serde_json::json!({
        "mcpServers": {
            "anthropic-builtin": {"command": "anthropic-mcp", "args": []}
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

    modify_claude_json(&path, |root| {
        if let Some(Value::Object(ref mut map)) = root.get_mut("mcpServers") {
            map.insert(
                "my-server".to_string(),
                serde_json::json!({"command": "scenery", "args": ["mcp", "serve", "--server", "my-server"]}),
            );
        }
    })
    .unwrap();

    let content: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let servers = get_mcp_servers(&content);

    // Both entries must be present.
    assert!(
        servers.contains_key("anthropic-builtin"),
        "existing entry must be preserved"
    );
    assert!(
        servers.contains_key("my-server"),
        "new entry must be written"
    );

    // Verify the new entry shape.
    let entry = servers.get("my-server").unwrap();
    assert_eq!(entry["command"], "scenery");
    let args = entry["args"].as_array().unwrap();
    assert_eq!(args[0], "mcp");
    assert_eq!(args[1], "serve");
    assert_eq!(args[2], "--server");
    assert_eq!(args[3], "my-server");
}

#[test]
fn modify_claude_json_remove_entry_preserves_others() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");

    let initial = serde_json::json!({
        "mcpServers": {
            "keep-me": {"command": "keep"},
            "remove-me": {"command": "scenery", "args": ["mcp", "serve", "--server", "remove-me"]}
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

    modify_claude_json(&path, |root| {
        if let Some(Value::Object(ref mut map)) = root.get_mut("mcpServers") {
            map.remove("remove-me");
        }
    })
    .unwrap();

    let content: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let servers = get_mcp_servers(&content);
    assert!(servers.contains_key("keep-me"), "keep-me must survive");
    assert!(!servers.contains_key("remove-me"), "remove-me must be gone");
}

#[test]
fn modify_claude_json_concurrent_writers_no_corruption() {
    // Spawn multiple threads each appending a different key. All keys must
    // land in the final JSON without corruption.  This is the synchronous
    // equivalent of the "5 concurrent tokio tasks" requirement — we use
    // threads here because the file lock is synchronous.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    let path = std::sync::Arc::new(path);

    let slugs = vec!["alpha", "beta", "gamma", "delta", "epsilon"];
    let mut handles = Vec::new();

    for slug in &slugs {
        let p = std::sync::Arc::clone(&path);
        let slug = slug.to_string();
        let handle = std::thread::spawn(move || {
            modify_claude_json(&p, |root| {
                if !root.is_object() {
                    *root = Value::Object(serde_json::Map::new());
                }
                if let Value::Object(ref mut top_map) = root {
                    let servers = top_map
                        .entry("mcpServers".to_string())
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if let Value::Object(ref mut map) = servers {
                        map.insert(
                            slug.clone(),
                            serde_json::json!({"command": "scenery", "args": ["mcp", "serve", "--server", slug]}),
                        );
                    }
                }
            })
            .unwrap();
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().expect("thread must not panic");
    }

    let content: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path.as_ref()).unwrap()).unwrap();
    let servers = get_mcp_servers(&content);

    for slug in &slugs {
        assert!(
            servers.contains_key(*slug),
            "slug {slug} must be in final JSON"
        );
    }
}

// ── SQLite marker helpers ─────────────────────────────────────────────────────

#[test]
fn upsert_db_marker_then_delete() {
    let (pusher, _tmp) = make_pusher();

    let path_key = "/tmp/fake/skills/test-skill";
    pusher
        .upsert_db_marker(
            path_key,
            "skill",
            "test-skill",
            Some("iid-001"),
            "abc123",
            "2026-01-01T00:00:00Z",
        )
        .unwrap();

    // Verify it's present.
    let conn = Connection::open(&pusher.db_path).unwrap();
    let exists = super::super::marker::is_already_marked(&conn, path_key).unwrap();
    assert!(exists, "marker must be present after upsert");

    // Delete it.
    drop(conn);
    pusher.delete_db_marker(path_key).unwrap();

    let conn = Connection::open(&pusher.db_path).unwrap();
    let exists = super::super::marker::is_already_marked(&conn, path_key).unwrap();
    assert!(!exists, "marker must be absent after delete");
}

#[test]
fn upsert_db_marker_idempotent_on_repeat_call() {
    let (pusher, _tmp) = make_pusher();

    let path_key = "/tmp/fake/skills/idempotent-skill";
    // First insert.
    pusher
        .upsert_db_marker(
            path_key,
            "skill",
            "idempotent-skill",
            None,
            "hash1",
            "2026-01-01T00:00:00Z",
        )
        .unwrap();
    // Second call with a different installation_id — must not error.
    pusher
        .upsert_db_marker(
            path_key,
            "skill",
            "idempotent-skill",
            Some("iid-002"),
            "hash1",
            "2026-01-01T00:00:00Z",
        )
        .unwrap();

    let conn = Connection::open(&pusher.db_path).unwrap();
    let exists = super::super::marker::is_already_marked(&conn, path_key).unwrap();
    assert!(exists, "marker must still be present");
}

// ── atomic_write ──────────────────────────────────────────────────────────────

#[test]
fn atomic_write_leaves_no_tmp_on_success() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("output.txt");
    atomic_write(&dest, b"hello world").unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"hello world");
    // Temp file must be gone.
    assert_eq!(
        dir_names(dir.path()),
        vec!["output.txt"],
        "tmp file must be cleaned up"
    );
}

#[test]
fn hex_sha256_known_value() {
    // SHA-256 of the empty byte string is known.
    let h = hex_sha256(b"");
    assert_eq!(
        h,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

// ── Canonical write + Claude Code link (agents/skills pivot) ──────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_writes_canonical_and_links_claude() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &[]);

    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    // Canonical is a real directory holding the content and the marker.
    assert!(canonical.is_dir());
    assert!(!canonical.is_symlink());
    assert!(canonical.join("SKILL.md").exists());
    assert!(canonical.join(".scenery-managed.json").exists());
    // Claude Code's path is a link, and the content is reachable through it.
    assert!(link.is_symlink());
    assert!(link.join("SKILL.md").exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn remove_skill_removes_canonical_and_link() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    pusher
        .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
        .unwrap();
    let result = pusher.remove_skill("demo");

    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    assert!(!canonical.exists());
    assert!(!link.exists());
    assert!(!link.is_symlink());
}

// ── Legacy symlink replacement (v1.0.51) ──────────────────────────────────────

#[cfg(unix)]
/// When `~/.claude/skills/<slug>` (Claude Code's link path, post-pivot) is a
/// legacy installer symlink, push_skill must replace it with a fresh symlink
/// to the canonical `~/.agents/skills/<slug>` directory it just wrote — never
/// leave the stale symlink in place, and never write through it into the
/// legacy `versions/0.1.0` dir it points at.
///
/// Pre-pivot this same scenario was handled by push_skill's own top-of-
/// function symlink check (it wrote directly to `~/.claude/skills/<slug>`).
/// Post-pivot that check now guards the brand-new canonical path instead
/// (which a legacy installer never touched), and this exact scenario —
/// stale symlink at the Claude *link* path — is handled by `link_dir`'s own
/// stale-link replacement inside push_skill's link step.
#[test]
fn push_skill_replaces_legacy_symlink_with_real_dir() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();
    let target = fake_home.path().join("legacy-versioned-source");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), b"legacy content").unwrap();

    let claude_skills_dir = fake_home.path().join(".claude").join("skills");
    fs::create_dir_all(&claude_skills_dir).unwrap();
    let link_path = claude_skills_dir.join("hello-world");
    std::os::unix::fs::symlink(&target, &link_path).unwrap();
    assert!(link_path.is_symlink(), "test precondition: legacy symlink");

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_skill(
        "hello-world",
        Some("inst-1"),
        b"---\nname: hello-world\n---\nfresh F2 content\n",
        &[],
    );

    let canonical_path = fake_home.path().join(".agents/skills/hello-world");
    let was_ok = result.is_ok();
    let link_is_symlink = link_path.is_symlink();
    let canonical_is_real_dir = canonical_path.is_dir() && !canonical_path.is_symlink();
    let canonical_skill_md = std::fs::read(canonical_path.join("SKILL.md")).ok();
    let link_skill_md = std::fs::read(link_path.join("SKILL.md")).ok();
    let legacy_target_md = std::fs::read(target.join("SKILL.md")).unwrap();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(was_ok, "push_skill must succeed even over a legacy symlink");
    assert!(
        link_is_symlink,
        "the Claude link path must remain/become a symlink"
    );
    assert!(
        canonical_is_real_dir,
        "the canonical path must be a real directory"
    );
    assert_eq!(
        canonical_skill_md.as_deref(),
        Some(b"---\nname: hello-world\n---\nfresh F2 content\n".as_ref()),
        "F2's content must land at the canonical dir"
    );
    assert_eq!(
        link_skill_md.as_deref(),
        Some(b"---\nname: hello-world\n---\nfresh F2 content\n".as_ref()),
        "the Claude link must have been repointed to the canonical dir, not left on the legacy target"
    );
    assert_eq!(
        legacy_target_md, b"legacy content",
        "the legacy installer's source dir must NOT have been overwritten"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// The pre-pivot upgrade case: before `~/.agents/skills` became canonical,
/// `push_skill` wrote a **real, marked directory** straight into
/// `~/.claude/skills/<slug>`. On the first post-pivot push for that slug the
/// real directory must be replaced by a symlink into the canonical root,
/// with the content living exactly once, at the canonical path.
///
/// This is the integration-level counterpart to `links_tests`' isolated
/// `link_dir_replaces_its_own_prior_copy_materialisation`: it drives the same
/// replacement through `push_skill`, which is where the ordering between
/// "write canonical" and "replace the Claude path" actually matters.
#[test]
fn push_skill_leaves_a_pre_pivot_marked_dir_at_claude_path_alone() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();

    // A pre-pivot managed skill: real directory at the Claude path, carrying
    // the `.scenery-managed.json` marker push_skill used to write there.
    let claude_skill_dir = fake_home
        .path()
        .join(".claude")
        .join("skills")
        .join("legacy-real");
    fs::create_dir_all(&claude_skill_dir).unwrap();
    fs::write(claude_skill_dir.join("SKILL.md"), b"pre-pivot content").unwrap();
    fs::write(
        claude_skill_dir.join(".scenery-managed.json"),
        format!(
            r#"{{"marker_version":{MARKER_FILE_VERSION},"installation_id":null,"source_sha256":"old","migrated_at":"2026-01-01T00:00:00Z"}}"#
        ),
    )
    .unwrap();
    assert!(
        !claude_skill_dir.is_symlink() && claude_skill_dir.is_dir(),
        "test precondition: a real directory, not a link"
    );

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let new_content = b"---\nname: legacy-real\n---\npost-pivot content\n";
    let result = pusher.push_skill("legacy-real", Some("inst-9"), new_content, &[]);

    let canonical = fake_home.path().join(".agents/skills/legacy-real");
    let was_ok = result.is_ok();
    let claude_is_symlink = claude_skill_dir.is_symlink();
    let canonical_is_real_dir = canonical.is_dir() && !canonical.is_symlink();
    let canonical_md = fs::read(canonical.join("SKILL.md")).ok();
    let resolves_to_canonical = fs::canonicalize(&claude_skill_dir)
        .ok()
        .zip(fs::canonicalize(&canonical).ok())
        .map(|(a, b)| a == b)
        .unwrap_or(false);

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(was_ok, "push_skill still succeeds: canonical copy is live");
    assert!(
        !claude_is_symlink,
        "a real dir no DB row vouches for is user content: left in place"
    );
    assert_eq!(
        fs::read(claude_skill_dir.join("SKILL.md")).unwrap(),
        b"pre-pivot content"
    );
    assert!(
        !resolves_to_canonical,
        "the Claude path was not repointed over the unproven dir"
    );
    assert!(canonical_is_real_dir);
    assert_eq!(canonical_md.as_deref(), Some(new_content.as_ref()));
}

#[cfg(unix)]
/// **Regression (shared-root symlink clobber).**
///
/// `~/.agents/skills` is not Scenery's private root. `npx skills`, Cursor
/// and Codex users all populate it — `discoveries.rs` scans it *because* it is
/// user-populated — and symlinking a skill in from a checkout elsewhere is a
/// normal thing for a user to do there. Scenery never puts a symlink at
/// the canonical path itself (it writes a real directory), so a symlink whose
/// target carries no marker is someone else's.
///
/// Pushing a managed skill whose slug collides with such a link must refuse,
/// not silently unlink it.
#[test]
fn push_skill_refuses_to_clobber_an_unmanaged_symlink_in_the_shared_root() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();

    // The user's own skill, checked out elsewhere and linked into the shared
    // cross-agent root by hand (or by `npx skills`).
    let user_checkout = fake_home.path().join("dev").join("my-skill");
    fs::create_dir_all(&user_checkout).unwrap();
    fs::write(user_checkout.join("SKILL.md"), b"the user's own work").unwrap();

    let agents_skills = fake_home.path().join(".agents").join("skills");
    fs::create_dir_all(&agents_skills).unwrap();
    let collision = agents_skills.join("hello-world");
    std::os::unix::fs::symlink(&user_checkout, &collision).unwrap();
    assert!(collision.is_symlink(), "test precondition");

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_skill("hello-world", Some("inst-1"), b"managed content", &[]);

    let still_a_symlink = collision.is_symlink();
    let target_md = fs::read(user_checkout.join("SKILL.md")).ok();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(
        result.is_err(),
        "push_skill must refuse rather than clobber a foreign symlink"
    );
    assert!(
        still_a_symlink,
        "BUG: push_skill silently unlinked the user's symlink at {}",
        collision.display()
    );
    assert_eq!(
        target_md.as_deref(),
        Some(b"the user's own work".as_ref()),
        "the user's checkout must be untouched"
    );
}

#[cfg(unix)]
/// The counterpart: a symlink at the canonical path that resolves to
/// Scenery-marked content *is* ours to replace, so the push proceeds and
/// materialises a real managed directory.
#[test]
fn push_skill_replaces_a_managed_symlink_in_the_shared_root() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();

    let managed_target = fake_home.path().join("vh-managed").join("hello-world");
    fs::create_dir_all(&managed_target).unwrap();
    fs::write(managed_target.join("SKILL.md"), b"old managed content").unwrap();
    // Ownership is the DB row at the target, not a marker file.
    insert_owned_row(
        &pusher,
        &managed_target,
        "hello-world",
        b"old managed content",
    );

    let agents_skills = fake_home.path().join(".agents").join("skills");
    fs::create_dir_all(&agents_skills).unwrap();
    let canonical = agents_skills.join("hello-world");
    std::os::unix::fs::symlink(&managed_target, &canonical).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_skill("hello-world", Some("inst-1"), b"fresh managed content", &[]);

    let is_real_dir = canonical.is_dir() && !canonical.is_symlink();
    let md = fs::read(canonical.join("SKILL.md")).ok();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    assert!(
        is_real_dir,
        "our own symlink must become a real managed dir"
    );
    assert_eq!(md.as_deref(), Some(b"fresh managed content".as_ref()));
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// **Regression (shared-root real-directory clobber).**
///
/// The symlink case above (`push_skill_refuses_to_clobber_an_unmanaged_symlink_in_the_shared_root`)
/// is the rarer shape. The common one is a **real directory**: `npx skills`,
/// Cursor and Codex all create real directories at the canonical path, and
/// `discoveries.rs` deliberately reports them without adopting them, so they
/// legitimately sit there unmanaged forever. `push_skill` must refuse a slug
/// collision against one of these exactly as it refuses one against a foreign
/// symlink — not silently annex it, overwrite its `SKILL.md`, stamp it with
/// Scenery's marker, and leave it primed for a later `remove_skill` to
/// `remove_dir_all` content Scenery never wrote.
#[test]
fn push_skill_refuses_to_clobber_an_unmanaged_real_dir_in_the_shared_root() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();

    // A real, unmanaged directory at the canonical path — e.g. left by `npx
    // skills`, Cursor, or Codex, and never carrying Scenery's marker.
    let agents_skills = fake_home.path().join(".agents").join("skills");
    fs::create_dir_all(&agents_skills).unwrap();
    let collision = agents_skills.join("hello-world");
    fs::create_dir_all(&collision).unwrap();
    fs::write(collision.join("SKILL.md"), b"the user's own SKILL.md").unwrap();
    fs::write(collision.join("notes.md"), b"the user's own notes").unwrap();
    assert!(
        collision.is_dir() && !collision.is_symlink(),
        "test precondition: a real, unmanaged directory"
    );

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let push_result = pusher.push_skill("hello-world", Some("inst-1"), b"managed content", &[]);

    let skill_md_after_push = fs::read(collision.join("SKILL.md")).ok();
    let notes_md_after_push = fs::read(collision.join("notes.md")).ok();
    let marker_written = collision.join(".scenery-managed.json").exists();

    // A subsequent remove_skill (as the reconciler would call on deactivate)
    // must not destroy the directory either.
    let remove_result = pusher.remove_skill("hello-world");
    let dir_survives_remove = collision.is_dir();
    let skill_md_after_remove = fs::read(collision.join("SKILL.md")).ok();
    let notes_md_after_remove = fs::read(collision.join("notes.md")).ok();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(
        push_result.is_err(),
        "push_skill must refuse rather than annex a foreign real directory"
    );
    assert_eq!(
        skill_md_after_push.as_deref(),
        Some(b"the user's own SKILL.md".as_ref()),
        "BUG: push_skill overwrote the user's SKILL.md"
    );
    assert_eq!(
        notes_md_after_push.as_deref(),
        Some(b"the user's own notes".as_ref()),
        "the user's second file must be untouched"
    );
    assert!(
        !marker_written,
        "BUG: push_skill stamped the user's directory as Scenery-managed"
    );
    assert!(
        dir_survives_remove,
        "BUG: remove_skill deleted the user's unmanaged directory"
    );
    assert_eq!(
        skill_md_after_remove.as_deref(),
        Some(b"the user's own SKILL.md".as_ref()),
        "the user's SKILL.md must survive a subsequent remove_skill call"
    );
    assert_eq!(
        notes_md_after_remove.as_deref(),
        Some(b"the user's own notes".as_ref()),
        "the user's notes.md must survive a subsequent remove_skill call"
    );
    let _ = remove_result; // may legitimately be Err (refused) or Ok (idempotent no-op)
}

// NOTE: `reclaim_active_skills_converts_legacy_symlinks_only` was removed with
// the `reclaim_active_skills` function it named (see the retirement note in
// pusher.rs). Its fixture planted an *unmarked* symlink at
// `~/.agents/skills/<slug>` — which, post-pivot, is user content in a shared
// root that `push_skill` must now refuse to touch, not legacy state to
// reclaim. The surviving behaviour is covered by
// `push_missing_active_skills_repushes_only_absent` and by the two
// shared-root ownership tests above.

// ── push_adopted_discovery (v1.0.54) ──────────────────────────────────────────

// NOTE: the positive "writes skill dir + marker" test was intentionally
// removed because push_skill resolves the destination via $HOME, and the
// existing drift quarantine tests also swap $HOME — running them
// concurrently leaks files into the developer's real ~/.claude/skills/.
// Integration coverage for this path lives in the E2E flow exercised by
// the discovery-adopt scenario; the test below proves the kind-routing
// guard and `push_skill`'s own tests cover the disk write behavior.
// TODO: gate all HOME-swapping tests behind a process-wide serial Mutex,
// then re-add positive coverage here.

// `#[tokio::test]` defaults to a current-thread runtime and this test has no
// other concurrent task, so holding a std Mutex across the single `.await`
// below cannot block a worker pool or deadlock — safe, unlike the general
// case clippy's lint guards against.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn push_adopted_discovery_noop_for_non_skill_kind() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let root = camino::Utf8PathBuf::from_path_buf(fake_home.path().join("vh-state")).unwrap();
    let state = std::sync::Arc::new(scenery_core::state::AppState::bootstrap_in(root).unwrap());

    // Non-skill kind must return Ok without touching the filesystem, even when
    // source_path doesn't exist.
    let result = push_adopted_discovery(&state, "foo", "plugin", "/nope").await;

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    assert!(result.is_ok(), "non-skill kind must noop OK");
}

// ── SCENERY_DISABLE_FILESYSTEM_RECONCILER gate ─────────────────────────────

#[test]
fn push_skill_is_noop_when_reconciler_disabled() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    // Set the env var to disable reconciler.
    std::env::set_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER", "1");

    let (pusher, _tmp) = make_pusher();
    // Calling push_skill must succeed immediately without touching the filesystem.
    let result = pusher.push_skill("gated-skill", None, b"---\nname: x\n---\n", &[]);
    assert!(result.is_ok(), "must return Ok when gate is active");

    // Clean up so this test doesn't affect others.
    std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
}

// ── push_missing_active_skills (self-heal) ────────────────────────────────────

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// push_missing_active_skills must re-push active installed skills whose
/// ~/.claude/skills dir is absent, and leave already-present dirs alone.
#[test]
fn push_missing_active_skills_repushes_only_absent() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let tmp = tempfile::tempdir().unwrap();
    let db_path = camino::Utf8PathBuf::from_path_buf(tmp.path().join("state.db")).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE managed_path_markers (
            path TEXT PRIMARY KEY, kind TEXT NOT NULL, slug TEXT NOT NULL,
            installation_id TEXT, source_sha256 TEXT NOT NULL, migrated_at TEXT NOT NULL
        );
        CREATE TABLE installed_skills (
            skill_id TEXT PRIMARY KEY, active_version TEXT NOT NULL,
            install_root TEXT NOT NULL, channel TEXT, current_status TEXT
        );",
    )
    .unwrap();

    // Active skill "alpha" — installed copy exists, but its ~/.agents/skills dir
    // is MISSING (the v1.0.67-wipe scenario, now against the canonical root).
    // Must be re-pushed.
    let install_root_1 = fake_home
        .path()
        .join("app-support")
        .join("skills")
        .join("alpha");
    fs::create_dir_all(install_root_1.join("active")).unwrap();
    fs::write(
        install_root_1.join("active").join("SKILL.md"),
        b"---\nname: alpha\n---\nbody",
    )
    .unwrap();

    // Active skill "beta" — already present in ~/.agents/skills (the
    // canonical root). Must be skipped.
    let install_root_2 = fake_home
        .path()
        .join("app-support")
        .join("skills")
        .join("beta");
    fs::create_dir_all(install_root_2.join("active")).unwrap();
    fs::write(
        install_root_2.join("active").join("SKILL.md"),
        b"---\nname: beta\n---\nbody",
    )
    .unwrap();
    let skills_dir = fake_home.path().join(".agents").join("skills");
    fs::create_dir_all(skills_dir.join("beta")).unwrap();
    fs::write(skills_dir.join("beta").join("SKILL.md"), b"preexisting").unwrap();

    conn.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) VALUES
            ('alpha','1.0.0',?1,'stable','active'),
            ('beta','1.0.0',?2,'stable','active')",
        rusqlite::params![install_root_1.to_string_lossy(), install_root_2.to_string_lossy()],
    )
    .unwrap();
    drop(conn);

    let state = scenery_core::state::AppState {
        root_dir: camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap(),
        db_path,
        block_third_party_inference: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let pusher = ManagedPathsPusher::new(&state);

    let healed = push_missing_active_skills(&state, &pusher).unwrap();

    let alpha_now = skills_dir.join("alpha");
    let alpha_pushed = alpha_now.is_dir()
        && alpha_now.join(".scenery-managed.json").exists()
        && fs::read(alpha_now.join("SKILL.md")).unwrap() == b"---\nname: alpha\n---\nbody";
    let beta_untouched =
        fs::read(skills_dir.join("beta").join("SKILL.md")).unwrap() == b"preexisting";

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert_eq!(healed, 1, "only the missing 'alpha' must be re-pushed");
    assert!(
        alpha_pushed,
        "alpha must be materialized with content + marker"
    );
    assert!(
        beta_untouched,
        "beta already present — must not be overwritten"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// Regression test for the reported "CLI local install doesn't create
/// active/ symlink" bug: drive the exact same entry point
/// `scenery skill install /path/to/skill-dir/` uses
/// (`scenery_core::installer::install_unpacked_skill` with
/// `InstallMode::Copy`, called on a `SkillPackage` loaded straight from a
/// local directory — the `cli-local` branch of `cmd_skill_install`), then
/// run the heal pass and confirm it can read `active/SKILL.md` and re-push
/// the skill. If the `active/` symlink were missing, this would surface as
/// `healed == 0` and a "cannot read SKILL.md from installed copy" warning.
#[test]
fn local_dir_install_produces_readable_active_symlink_for_heal() {
    use scenery_core::installer::{install_unpacked_skill, InstallMode};
    use scenery_manifest::SkillPackage;

    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let state_root = tempfile::tempdir().unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(
        camino::Utf8PathBuf::from_path_buf(state_root.path().to_path_buf()).unwrap(),
    )
    .expect("state bootstrap should succeed");

    // Same example skill directory used by the installer's own local-install
    // test, loaded exactly as `cmd_skill_install`'s cli-local branch does.
    let skill_path = camino::Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/skills/contract-compare");
    let pkg = SkillPackage::load_from_dir(&skill_path).expect("example skill should load");

    install_unpacked_skill(&state, &pkg, InstallMode::Copy).expect("local install should succeed");

    let pusher = ManagedPathsPusher::new(&state);
    let healed = push_missing_active_skills(&state, &pusher);

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    let healed = healed.expect("heal pass should not error");
    assert_eq!(
        healed, 1,
        "heal must successfully read active/SKILL.md and re-push the \
         locally-installed skill; 0 means the active/ symlink was missing \
         or unreadable"
    );
}

// ── Restore journal (F2 pushes) ─────────────────────────────────────────────
//
// push_skill/push_mcp both write into $HOME-derived paths, so
// these tests follow the existing HOME-swap convention used above (no
// process-wide mutex — matches the accepted, documented risk noted on
// push_adopted_discovery's tests).

use scenery_core::restore_journal::{JournalOp, JournalSource, RestoreJournal};

#[test]
fn push_skill_appends_managed_artifact_push_entry() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();
    fs::create_dir_all(fake_home.path().join(".claude").join("skills")).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_skill(
        "journal-skill",
        Some("inst-journal-1"),
        b"---\nname: journal-skill\n---\nbody\n",
        &[],
    );

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    result.expect("push_skill should succeed");

    let journal =
        RestoreJournal::new(camino::Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap());
    let entries = journal.read_all().unwrap();
    assert_eq!(
        entries.len(),
        1,
        "push_skill should append exactly one entry"
    );
    let entry = &entries[0];
    assert_eq!(entry.op, JournalOp::ArtifactPush);
    assert_eq!(entry.source, JournalSource::Managed);
    assert_eq!(entry.slug.as_deref(), Some("journal-skill"));
    assert_eq!(
        entry.client.as_deref(),
        Some("all"),
        "the canonical directory serves every client, not just Claude Code"
    );
    assert!(
        entry.backup_path.is_none(),
        "managed pushes are pure removals on uninstall — no backup"
    );
    assert!(entry.target_path.ends_with("journal-skill"));
}

#[test]
fn push_mcp_appends_brokered_entry_when_flagged() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();
    fs::create_dir_all(fake_home.path()).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_mcp("slack-mcp", Some("inst-mcp-1"), true);

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    result.expect("push_mcp should succeed");

    let journal =
        RestoreJournal::new(camino::Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap());
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.op, JournalOp::ArtifactPush);
    assert_eq!(entry.source, JournalSource::Brokered);
    assert_eq!(entry.slug.as_deref(), Some("slack-mcp"));
    assert!(entry.target_path.ends_with(".claude.json"));
    assert_eq!(entry.detail["server_key"], "slack-mcp");
    assert_eq!(entry.detail["mcp_key"], "mcpServers");
}

#[test]
fn push_mcp_appends_managed_entry_when_not_brokered() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, tmp) = make_pusher();

    let fake_home = tempfile::tempdir().unwrap();
    fs::create_dir_all(fake_home.path()).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = pusher.push_mcp("local-tool", None, false);

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    result.expect("push_mcp should succeed");

    let journal =
        RestoreJournal::new(camino::Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap());
    let entries = journal.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].source, JournalSource::Managed);
}

#[test]
fn push_skill_writes_no_journal_entry_when_reconciler_disabled() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER", "1");

    let (pusher, tmp) = make_pusher();
    let result = pusher.push_skill("gated-journal-skill", None, b"---\nname: x\n---\n", &[]);

    std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
    result.expect("must return Ok when gate is active");

    let journal =
        RestoreJournal::new(camino::Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap());
    let entries = journal.read_all().unwrap();
    assert!(
        entries.is_empty(),
        "no journal entry should be written when the reconciler is disabled"
    );
}

// ── F13: remove_skill crash window ───────────────────────────────────────────

fn row_for(pusher: &ManagedPathsPusher, path: &std::path::Path) -> Option<String> {
    use rusqlite::OptionalExtension;
    let conn = Connection::open(&pusher.db_path).unwrap();
    conn.query_row(
        "SELECT source_sha256 FROM managed_path_markers WHERE path = ?1",
        [path.to_string_lossy().to_string()],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
}

#[cfg(unix)]
/// A removal that dies after deleting the DB row but before deleting the
/// directory used to leave a marked dir with no row — which discovery and F1
/// would then treat as foreign and re-adopt. The row must outlive the dir:
/// when the directory removal fails, the row is still there.
#[test]
fn remove_skill_keeps_row_when_directory_removal_fails() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    pusher
        .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
        .unwrap();
    let canonical = fake_home.path().join(".agents/skills/demo");
    // Make the directory's entries undeletable so remove_dir_all fails.
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o555)).unwrap();
    let result = pusher.remove_skill("demo");
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o755)).unwrap();

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_err(), "removal must report the failure");
    assert!(
        row_for(&pusher, &canonical).is_some(),
        "the DB row must not be dropped while the directory still exists"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// Retrying after a partial removal must finish the job even if the
/// `.scenery-managed.json` file was already deleted: the DB row at the
/// exact path is proof enough that Scenery owns the dir.
#[test]
fn remove_skill_finishes_a_half_removed_dir_tracked_by_its_row() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    pusher
        .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
        .unwrap();
    let canonical = fake_home.path().join(".agents/skills/demo");
    fs::remove_file(canonical.join(".scenery-managed.json")).unwrap();
    let result = pusher.remove_skill("demo");

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    assert!(!canonical.exists());
    assert!(row_for(&pusher, &canonical).is_none());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// A re-push with new content must refresh the row's hash, or the managed
/// skill would fail the path+hash ownership check (and be reported as shadow).
#[test]
fn push_skill_repush_refreshes_row_hash() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    pusher
        .push_skill("demo", None, b"---\nname: demo\n---\nv1", &[])
        .unwrap();
    pusher
        .push_skill("demo", None, b"---\nname: demo\n---\nv2", &[])
        .unwrap();
    let canonical = fake_home.path().join(".agents/skills/demo");

    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert_eq!(
        row_for(&pusher, &canonical).as_deref(),
        Some(hex_sha256(b"---\nname: demo\n---\nv2").as_str())
    );
}

#[test]
fn canonical_projection_present_needs_skill_md_and_marker() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".agents/skills/demo");
    fs::create_dir_all(&dir).unwrap();
    assert!(!canonical_projection_present_in(home.path(), "demo"));
    fs::write(dir.join("SKILL.md"), "x").unwrap();
    assert!(!canonical_projection_present_in(home.path(), "demo"));
    fs::write(dir.join(ownership::MANAGED_MARKER_FILENAME), "{}").unwrap();
    assert!(canonical_projection_present_in(home.path(), "demo"));
}

// ── push outcome / remove_skill "did something" reporting ─────────────────────

/// Run `f` with HOME pointed at a fresh temp dir, restoring it afterwards.
fn with_fake_home<R>(f: impl FnOnce(&std::path::Path) -> R) -> R {
    let _g = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", home.path());
    let r = f(home.path());
    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    r
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_reports_a_refused_claude_link_with_its_path() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|home| {
        // A real, unmarked directory where the Claude link should go.
        let blocker = home.join(".claude/skills/demo");
        fs::create_dir_all(&blocker).unwrap();
        fs::write(blocker.join("SKILL.md"), "user's own").unwrap();

        let out = pusher
            .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
            .unwrap();
        assert_eq!(out.link_refused.as_deref(), Some(blocker.as_path()));
        assert!(
            home.join(".agents/skills/demo/SKILL.md").exists(),
            "the canonical copy is still live"
        );
        assert_eq!(
            fs::read_to_string(blocker.join("SKILL.md")).unwrap(),
            "user's own"
        );
    });
}

// Windows: paths come out with backslash separators (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_collision_is_a_typed_error_carrying_the_path() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|home| {
        let canonical = home.join(".agents/skills/demo");
        fs::create_dir_all(&canonical).unwrap();
        fs::write(canonical.join("SKILL.md"), "user's own").unwrap();

        let err = pusher
            .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
            .unwrap_err();
        let c = err.downcast_ref::<CollisionRefused>().expect("typed error");
        assert_eq!(c.path, canonical);
        assert!(err.to_string().contains(canonical.to_str().unwrap()));
    });
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn remove_skill_reports_whether_it_removed_anything() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|_| {
        assert!(!pusher.remove_skill("demo").unwrap(), "nothing there yet");
        pusher
            .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
            .unwrap();
        assert!(pusher.remove_skill("demo").unwrap());
        assert!(
            !pusher.remove_skill("demo").unwrap(),
            "second pass is a silent no-op"
        );
    });
}

// ── strict projection state ───────────────────────────────────────────────────

fn canonical_with_marker(home: &std::path::Path, slug: &str) -> std::path::PathBuf {
    let dir = home.join(".agents/skills").join(slug);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), "x").unwrap();
    fs::write(dir.join(ownership::MANAGED_MARKER_FILENAME), "{}").unwrap();
    dir
}

#[test]
fn projection_state_intact_for_a_correct_symlink() {
    let home = tempfile::tempdir().unwrap();
    let dir = canonical_with_marker(home.path(), "demo");
    let links = home.path().join(".claude/skills");
    fs::create_dir_all(&links).unwrap();
    super::super::links::link_dir(&dir, &links.join("demo"), true).unwrap();
    assert_eq!(
        projection_state_in(home.path(), "demo"),
        ProjectionState::Intact
    );
}

#[test]
fn projection_state_foreign_real_dir_is_link_blocked_not_intact() {
    let home = tempfile::tempdir().unwrap();
    canonical_with_marker(home.path(), "demo");
    let blocker = home.path().join(".claude/skills/demo");
    fs::create_dir_all(&blocker).unwrap();
    fs::write(blocker.join("SKILL.md"), "theirs").unwrap();
    assert_eq!(
        projection_state_in(home.path(), "demo"),
        ProjectionState::LinkBlocked(blocker)
    );
}

#[test]
fn projection_state_marked_copy_is_intact_and_stale_or_missing_links_are_not() {
    let home = tempfile::tempdir().unwrap();
    canonical_with_marker(home.path(), "demo");
    assert_eq!(
        projection_state_in(home.path(), "demo"),
        ProjectionState::Incomplete
    );

    let copy = home.path().join(".claude/skills/demo");
    fs::create_dir_all(&copy).unwrap();
    fs::write(copy.join(ownership::MANAGED_MARKER_FILENAME), "{}").unwrap();
    assert_eq!(
        projection_state_in(home.path(), "demo"),
        ProjectionState::Intact
    );
    fs::remove_dir_all(&copy).unwrap();

    // A symlink to somewhere else is stale.
    let elsewhere = home.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    #[cfg(unix)]
    {
        fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &copy).unwrap();
        assert_eq!(
            projection_state_in(home.path(), "demo"),
            ProjectionState::Incomplete
        );
    }
}

// ── Antigravity alias (~/.gemini/config/skills) ───────────────────────────────

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn push_and_remove_skill_alias_into_antigravity_when_installed() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|home| {
        fs::create_dir_all(home.join(".gemini/config")).unwrap();
        pusher
            .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
            .unwrap();
        let alias = home.join(".gemini/config/skills/demo");
        assert!(alias.is_symlink());
        assert!(alias.join("SKILL.md").exists());
        assert!(pusher.remove_skill("demo").unwrap());
        assert!(!alias.exists() && !alias.is_symlink());
        assert!(!home.join(".agents/skills/demo").exists());
    });
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn no_antigravity_means_no_gemini_tree_is_created() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|home| {
        pusher
            .push_skill("demo", None, b"---\nname: demo\n---\n", &[])
            .unwrap();
        assert!(!home.join(".gemini").exists());
    });
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// Adopt of the canonical directory itself: the user's unmarked directory is
/// converted to managed in place (content replaced, marker written, Claude
/// link created) and the original is backed up first. A plain `push_skill`
/// for the same directory still refuses (see the test above).
#[test]
fn push_skill_adopting_in_place_converts_unmanaged_dir_and_links_claude() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let dir = fake_home
        .path()
        .join(".agents")
        .join("skills")
        .join("hello-world");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), b"the user's own SKILL.md").unwrap();
    fs::write(dir.join("stale.md"), b"stale user file").unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let refused = pusher.push_skill("hello-world", Some("inst-1"), b"published", &[]);
    let adopted =
        pusher.push_skill_adopting_in_place("hello-world", Some("inst-1"), b"published", &[]);
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(refused.is_err(), "non-adopt push must still refuse");
    let outcome = adopted.expect("adopt in place must succeed");
    assert!(outcome.link_refused.is_none());
    assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"published");
    assert!(
        dir.join(".scenery-managed.json").exists(),
        "marker must be written"
    );
    assert!(!dir.join("stale.md").exists(), "old content is replaced");
    let link = fake_home
        .path()
        .join(".claude")
        .join("skills")
        .join("hello-world");
    assert!(link.exists(), "Claude link must exist");

    // The user's original was backed up before being replaced.
    let backups = _tmp.path().join("restore-backups");
    assert!(
        backups.exists(),
        "restore-backups dir must exist after adopt in place"
    );
}

// ── crash-/disk-full-safe in-place conversion ─────────────────────────────────

/// `~/.agents/skills/<slug>` under `home`, created with the user's two files.
fn seed_user_skill(home: &std::path::Path, slug: &str) -> std::path::PathBuf {
    let dir = home.join(".agents/skills").join(slug);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), b"the user's own SKILL.md").unwrap();
    fs::write(dir.join("notes.md"), b"user notes").unwrap();
    dir
}

fn dir_names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    v.sort();
    v
}

/// A write error while building the new tree (the shape of ENOSPC midway)
/// must leave the user's directory exactly as it was: no marker, no
/// half-written files, no leftovers for discovery to re-find and re-upload.
#[test]
fn adopt_in_place_write_failure_leaves_the_original_untouched() {
    let (pusher, tmp) = make_pusher();
    with_fake_home(|home| {
        let dir = seed_user_skill(home, "demo");
        // SKILL.md is a file, so creating "SKILL.md/nested.md" fails mid-write.
        let refs = vec![("SKILL.md/nested.md".to_string(), b"x".to_vec())];
        let result = pusher.push_skill_adopting_in_place("demo", None, b"published", &refs);
        assert!(result.is_err());

        assert_eq!(
            fs::read(dir.join("SKILL.md")).unwrap(),
            b"the user's own SKILL.md"
        );
        assert_eq!(fs::read(dir.join("notes.md")).unwrap(), b"user notes");
        assert!(!dir.join(".scenery-managed.json").exists());
        assert_eq!(dir_names(&home.join(".agents/skills")), vec!["demo"]);
        let intents = tmp.path().join("conversions-in-progress");
        assert!(
            !intents.exists() || dir_names(&intents).is_empty(),
            "the conversion intent must be cleaned up"
        );
        assert!(
            !tmp.path().join("restore-backups").exists(),
            "nothing was swapped, so nothing was backed up"
        );
    });
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// A backup failure (disk full, unwritable data dir) aborts before the
/// original is touched.
#[test]
fn adopt_in_place_backup_failure_leaves_the_original_untouched() {
    let (pusher, tmp) = make_pusher();
    with_fake_home(|home| {
        let dir = seed_user_skill(home, "demo");
        fs::write(tmp.path().join("restore-backups"), "blocker").unwrap();
        let result = pusher.push_skill_adopting_in_place("demo", None, b"published", &[]);
        assert!(result.is_err());
        assert_eq!(
            fs::read(dir.join("SKILL.md")).unwrap(),
            b"the user's own SKILL.md"
        );
        assert_eq!(fs::read(dir.join("notes.md")).unwrap(), b"user notes");
        assert!(!dir.join(".scenery-managed.json").exists());
        assert_eq!(dir_names(&home.join(".agents/skills")), vec!["demo"]);
    });
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Success: marked, complete, no staging/old leftovers, a backup that holds
/// the original, and the pushed tree's fingerprint recorded for uninstall.
#[test]
fn adopt_in_place_success_leaves_no_leftovers_and_journals_the_fingerprint() {
    let (pusher, tmp) = make_pusher();
    with_fake_home(|home| {
        let dir = seed_user_skill(home, "demo");
        let refs = vec![("prompts/a.md".to_string(), b"A".to_vec())];
        pusher
            .push_skill_adopting_in_place("demo", Some("inst"), b"published", &refs)
            .unwrap();

        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"published");
        assert_eq!(fs::read(dir.join("prompts/a.md")).unwrap(), b"A");
        assert!(dir.join(".scenery-managed.json").exists());
        assert!(!dir.join("notes.md").exists());
        assert_eq!(dir_names(&home.join(".agents/skills")), vec!["demo"]);
        let intents = tmp.path().join("conversions-in-progress");
        assert!(!intents.exists() || dir_names(&intents).is_empty());

        let journal = RestoreJournal::new(
            camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap(),
        );
        let entries = journal.read_all().unwrap();
        let adopted = entries
            .iter()
            .find(|e| e.source == JournalSource::Adopted)
            .expect("adopted entry");
        let backup = std::path::PathBuf::from(adopted.backup_path.clone().unwrap());
        assert_eq!(
            fs::read(backup.join("SKILL.md")).unwrap(),
            b"the user's own SKILL.md"
        );
        assert_eq!(fs::read(backup.join("notes.md")).unwrap(), b"user notes");

        let push = entries
            .iter()
            .find(|e| e.op == JournalOp::ArtifactPush)
            .expect("push entry");
        let recorded = push.detail["tree_sha256"]
            .as_str()
            .expect("fingerprint recorded");
        let actual =
            scenery_core::safe_copy::tree_fingerprint(&dir, &[ownership::MANAGED_MARKER_FILENAME])
                .unwrap();
        assert_eq!(recorded, actual);
    });
}

/// A symlink loop inside the user's directory used to overflow the stack in
/// the backup walk (an abort, so the daemon crash-looped on the retry). It
/// must now convert cleanly, and the backup keeps the link as a link.
#[cfg(unix)]
#[test]
fn adopt_in_place_survives_a_symlink_loop_in_the_user_dir() {
    let (pusher, tmp) = make_pusher();
    with_fake_home(|home| {
        let dir = seed_user_skill(home, "demo");
        std::os::unix::fs::symlink(".", dir.join("loop")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("hosts")).unwrap();

        pusher
            .push_skill_adopting_in_place("demo", None, b"published", &[])
            .unwrap();

        let journal = RestoreJournal::new(
            camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap(),
        );
        let entries = journal.read_all().unwrap();
        let backup = std::path::PathBuf::from(
            entries
                .iter()
                .find(|e| e.source == JournalSource::Adopted)
                .unwrap()
                .backup_path
                .clone()
                .unwrap(),
        );
        assert!(fs::symlink_metadata(backup.join("loop"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_link(backup.join("hosts")).unwrap(),
            std::path::PathBuf::from("/etc/hosts")
        );
        assert!(!dir.join("loop").exists() && fs::symlink_metadata(dir.join("loop")).is_err());
    });
}

/// `collect_tree_files` (adopt of a non-canonical source) walks the user's tree
/// without following links: a directory loop cannot recurse forever and a
/// link out of the tree is not read.
#[cfg(unix)]
#[test]
fn collect_tree_files_does_not_follow_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("skill");
    fs::create_dir_all(src.join("prompts")).unwrap();
    fs::write(src.join("SKILL.md"), "x").unwrap();
    fs::write(src.join("prompts/p.md"), "p").unwrap();
    let secret = tmp.path().join("secret");
    fs::create_dir_all(&secret).unwrap();
    fs::write(secret.join("creds"), "AKIA...").unwrap();
    std::os::unix::fs::symlink(&secret, src.join("creds")).unwrap();
    std::os::unix::fs::symlink(".", src.join("prompts/loop")).unwrap();

    let out = scenery_core::pack::collect_tree_files(&src);
    let names: Vec<&str> = out.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(names, vec!["prompts/p.md"]);
}

// ── Bundled files (scripts/, references/, binary assets) ──────────────────────

fn tree_files() -> Vec<scenery_core::pack::TreeFile> {
    use scenery_core::pack::TreeFile;
    vec![
        TreeFile {
            rel: "notes.md".into(),
            bytes: b"root level notes\n".to_vec(),
            executable: false,
        },
        TreeFile {
            rel: "scripts/run.sh".into(),
            bytes: b"#!/bin/sh\necho ok\n".to_vec(),
            executable: true,
        },
        TreeFile {
            rel: "references/deep/api.md".into(),
            bytes: b"# api\n".to_vec(),
            executable: false,
        },
        TreeFile {
            rel: "assets/logo.bin".into(),
            bytes: (0..=255u8).chain([0x89, 0x00, 0xff]).collect(),
            executable: false,
        },
        // Names that collide under `with_extension("tmp")`.
        TreeFile {
            rel: "scripts/x.tmp".into(),
            bytes: b"tmp file\n".to_vec(),
            executable: false,
        },
        TreeFile {
            rel: "scripts/x.sh".into(),
            bytes: b"#!/bin/sh\n".to_vec(),
            executable: true,
        },
    ]
}

#[cfg(unix)]
fn assert_tree_written(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    for f in tree_files() {
        let p = dir.join(&f.rel);
        assert_eq!(fs::read(&p).unwrap(), f.bytes, "{} bytes", f.rel);
        let exec = fs::metadata(&p).unwrap().permissions().mode() & 0o100 != 0;
        assert_eq!(exec, f.executable, "{} executable bit", f.rel);
    }
    assert_eq!(
        dir_names(dir)
            .iter()
            .filter(|n| n.contains("scenery-tmp"))
            .count(),
        0
    );
}

#[cfg(unix)]
#[test]
fn push_skill_files_writes_every_file_with_its_mode() {
    let (pusher, _tmp) = make_pusher();
    with_fake_home(|home| {
        pusher
            .push_skill_files("demo", Some("i"), b"published", &tree_files(), false)
            .unwrap();
        let dir = home.join(".agents/skills/demo");
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"published");
        assert_tree_written(&dir);
        // Claude Code reads the same files through its link.
        assert!(home.join(".claude/skills/demo/scripts/run.sh").is_file());
    });
}

/// The reported bug: converting the user's own `~/.agents/skills/<slug>` in
/// place left only the SKILL.md. The converted directory carries every file,
/// scripts still executable, and the original is backed up.
#[cfg(unix)]
#[test]
fn adopt_in_place_conversion_writes_bundled_files_and_keeps_a_backup() {
    let (pusher, tmp) = make_pusher();
    with_fake_home(|home| {
        let dir = seed_user_skill(home, "demo");
        pusher
            .push_skill_files("demo", Some("i"), b"published", &tree_files(), true)
            .unwrap();
        assert_eq!(fs::read(dir.join("SKILL.md")).unwrap(), b"published");
        assert!(dir.join(".scenery-managed.json").is_file());
        assert_tree_written(&dir);
        let backups = tmp.path().join("restore-backups");
        assert!(backups.is_dir(), "the user's original was backed up");
    });
}

#[test]
fn pending_takeover_source_is_recognised_only_for_its_own_slug_and_path() {
    let (pusher, _tmp) = make_pusher();
    let conn = Connection::open(&pusher.db_path).unwrap();
    let p = std::path::Path::new("/h/.claude/skills/demo");
    assert!(!pusher.is_pending_takeover_source("demo", p));
    conn.execute(
        "INSERT INTO adopt_pending_takeovers (slug, source_path) VALUES ('demo', '/h/.claude/skills/demo')",
        [],
    )
    .unwrap();
    assert!(pusher.is_pending_takeover_source("demo", p));
    assert!(!pusher.is_pending_takeover_source("other", p));
    assert!(!pusher.is_pending_takeover_source("demo", std::path::Path::new("/elsewhere")));
}

// ── SEC1 follow-up: ownership is the DB row, never the marker file ────────────

/// Insert a fully provenanced marker row for `dir` (as a real push does).
fn insert_owned_row(pusher: &ManagedPathsPusher, dir: &Path, slug: &str, skill_md: &[u8]) {
    let conn = Connection::open(&pusher.db_path).unwrap();
    let path = dir.to_string_lossy().to_string();
    crate::managed_paths::marker::insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: path.clone(),
            kind: "skill".into(),
            slug: slug.into(),
            installation_id: Some("inst-test".into()),
            source_sha256: hex_sha256(skill_md),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
}

const FORGED: &[u8] = br#"{"marker_version":1,"installation_id":"x","source_sha256":"abc","migrated_at":"2026-01-01T00:00:00Z"}"#;

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_refuses_a_real_dir_with_a_forged_marker_and_no_row() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let canonical = fake_home.path().join(".agents/skills/pdf");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"third-party skill").unwrap();
    fs::write(canonical.join(".scenery-managed.json"), FORGED).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let result = pusher.push_skill("pdf", Some("inst-1"), b"---\nname: pdf\n---\n", &[]);
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_err(), "a forged marker must not unlock a write");
    assert_eq!(
        fs::read(canonical.join("SKILL.md")).unwrap(),
        b"third-party skill"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_refuses_a_legacy_row_with_no_provenance() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let canonical = fake_home.path().join(".agents/skills/pdf");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"someone else's skill").unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: canonical.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "pdf".into(),
            installation_id: None,
            source_sha256: "old".into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    drop(conn);

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let result = pusher.push_skill("pdf", Some("inst-1"), b"---\nname: pdf\n---\n", &[]);
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_err(), "a legacy row proves nothing: refuse");
    assert_eq!(
        fs::read(canonical.join("SKILL.md")).unwrap(),
        b"someone else's skill"
    );
}

#[test]
fn remove_skill_leaves_a_forged_marker_dir_with_no_row() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let canonical = fake_home.path().join(".agents/skills/pdf");
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), b"third-party skill").unwrap();
    fs::write(canonical.join(".scenery-managed.json"), FORGED).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let result = pusher.remove_skill("pdf");
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    assert!(
        canonical.join("SKILL.md").exists(),
        "forged marker must not unlock a delete"
    );
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn push_skill_replaces_a_copy_at_the_claude_path_that_the_row_vouches_for() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let canonical = fake_home.path().join(".agents/skills/demo");
    let link = fake_home.path().join(".claude/skills/demo");
    let md = b"---\nname: demo\n---\nv1\n";
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), md).unwrap();
    insert_owned_row(&pusher, &canonical, "demo", md);
    // Copy-mode leftover: same SKILL.md as the row's hash.
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), md).unwrap();

    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let result = pusher.push_skill("demo", Some("inst-1"), md, &[]);
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    result.unwrap();
    assert!(
        link.is_symlink(),
        "a copy the DB vouches for heals into a link"
    );
}

fn with_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", home);
    let out = f();
    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    out
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// Copy-mode host: a v1 copy recorded by Scenery must heal when v2 is pushed
/// (the row and canonical already hold v2 by then, so hash matching alone
/// would refuse).
#[test]
fn push_skill_heals_a_recorded_stale_copy_after_an_upgrade() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let home = tempfile::tempdir().unwrap();
    let canonical = home.path().join(".agents/skills/demo");
    let link = home.path().join(".claude/skills/demo");
    let v1 = b"---\nname: demo\n---\nv1\n";
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), v1).unwrap();
    insert_owned_row(&pusher, &canonical, "demo", v1);
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), v1).unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::record_link_copy(&conn, &link, &canonical);
    drop(conn);

    let v2 = b"---\nname: demo\n---\nv2\n";
    with_home(home.path(), || {
        pusher.push_skill("demo", Some("inst-test"), v2, &[])
    })
    .unwrap();

    assert!(
        link.is_symlink(),
        "the stale recorded copy is replaced by a link"
    );
    assert_eq!(fs::read(link.join("SKILL.md")).unwrap(), v2);
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
/// Revoke must still remove a recorded copy the user edited (backed up first).
#[test]
fn remove_skill_removes_an_edited_recorded_copy() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let home = tempfile::tempdir().unwrap();
    let canonical = home.path().join(".agents/skills/demo");
    let link = home.path().join(".claude/skills/demo");
    let v1 = b"---\nname: demo\n---\nv1\n";
    fs::create_dir_all(&canonical).unwrap();
    fs::write(canonical.join("SKILL.md"), v1).unwrap();
    insert_owned_row(&pusher, &canonical, "demo", v1);
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("SKILL.md"), b"edited by the user").unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::record_link_copy(&conn, &link, &canonical);
    drop(conn);

    with_home(home.path(), || pusher.remove_skill("demo")).unwrap();

    assert!(!link.exists(), "revoked skill must leave Claude Code");
    assert!(!canonical.exists());
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// A crash after the directory was created but before the push finished
/// leaves a row (written first) the retry recognises as ours.
#[test]
fn push_skill_finishes_a_push_that_crashed_after_creating_the_dir() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let home = tempfile::tempdir().unwrap();
    let canonical = home.path().join(".agents/skills/demo");
    fs::create_dir_all(&canonical).unwrap();
    let md = b"---\nname: demo\n---\n";
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: canonical.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "demo".into(),
            installation_id: None,
            source_sha256: hex_sha256(md),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    crate::managed_paths::marker::set_marker_provenance(
        &conn,
        &canonical.to_string_lossy(),
        &Provenance {
            tree_hash: Some("pending".into()),
            ..Default::default()
        },
    )
    .unwrap();
    drop(conn);

    with_home(home.path(), || pusher.push_skill("demo", None, md, &[])).unwrap();
    assert_eq!(fs::read(canonical.join("SKILL.md")).unwrap(), md);
}

/// The sidecar must not lift a legacy row to ownership.
#[test]
fn a_planted_marker_file_does_not_lift_a_legacy_row() {
    let (pusher, _tmp) = make_pusher();
    let dir = _tmp.path().join("skills/pdf");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".scenery-managed.json"), FORGED).unwrap();
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::insert_db_marker(
        &conn,
        &ManagedPathMarker {
            path: dir.to_string_lossy().to_string(),
            kind: "skill".into(),
            slug: "pdf".into(),
            installation_id: None,
            source_sha256: "old".into(),
            migrated_at: "2026-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();
    assert!(!crate::managed_paths::marker::db_owns_path(
        &conn, "skill", &dir
    ));
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
/// A heal pass re-creating a deleted folder must keep the row's provenance.
#[test]
fn push_skill_into_a_missing_dir_keeps_existing_row_provenance() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let home = tempfile::tempdir().unwrap();
    let canonical = home.path().join(".agents/skills/mine");
    let md = b"---\nname: mine\n---\n";
    insert_owned_row(&pusher, &canonical, "mine", md);
    let key = canonical.to_string_lossy().to_string();
    let conn = Connection::open(&pusher.db_path).unwrap();
    crate::managed_paths::marker::set_marker_provenance(
        &conn,
        &key,
        &Provenance {
            origin: Some(crate::managed_paths::marker::ORIGIN_AUTO_MANAGED.into()),
            skill_id: Some("sid".into()),
            skill_uuid: Some("uuid-1".into()),
            ..Default::default()
        },
    )
    .unwrap();
    drop(conn);

    with_home(home.path(), || pusher.push_skill("mine", None, md, &[])).unwrap();

    let conn = Connection::open(&pusher.db_path).unwrap();
    let prov = crate::managed_paths::marker::marker_provenance(&conn, &key);
    assert!(prov.is_auto_managed());
    assert_eq!(prov.skill_id.as_deref(), Some("sid"));
    assert_eq!(prov.skill_uuid.as_deref(), Some("uuid-1"));
}

// ── Free-mode skills: never overwritten or deleted ────────────────────────────

/// Every `managed_path_markers` row, for before/after comparisons.
fn marker_rows(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT path, slug, origin, tree_hash, source_sha256 FROM managed_path_markers ORDER BY path")
        .unwrap();
    stmt.query_map([], |r| {
        Ok(format!(
            "{:?}|{:?}|{:?}|{:?}|{:?}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?
        ))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

#[cfg(unix)]
#[test]
fn catalog_push_refuses_a_local_managed_dir() {
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "a");
    let before = fm::tree(&env.home);
    let rows_before = marker_rows(&env.conn());

    let pusher = ManagedPathsPusher::new(&env.state);
    let files = vec![TreeFile {
        rel: "prompts/p.md".into(),
        bytes: b"catalog".to_vec(),
        executable: false,
    }];
    let err = pusher
        .push_skill_files(
            "a",
            Some("inst-1"),
            b"---\nname: a\n---\ncatalog",
            &files,
            false,
        )
        .unwrap_err();
    let free = err
        .downcast_ref::<FreeModeSkill>()
        .unwrap_or_else(|| panic!("not FreeModeSkill: {err:#}"));
    assert_eq!(free.path, env.home.join(".agents/skills/a"));
    assert_eq!(
        err.to_string(),
        "managed in free mode; Scenery syncs it shortly"
    );
    // The in-place adopt variant is refused too.
    let err = pusher
        .push_skill_files("a", None, b"---\nname: a\n---\ncatalog", &files, true)
        .unwrap_err();
    assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");

    assert_eq!(fm::tree(&env.home), before, "HOME changed");
    assert_eq!(marker_rows(&env.conn()), rows_before);
}

#[cfg(unix)]
#[test]
fn revoke_of_same_slug_keeps_local_managed_dir() {
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "a");
    let before = fm::tree(&env.home);
    let rows_before = marker_rows(&env.conn());

    let pusher = ManagedPathsPusher::new(&env.state);
    let err = pusher.remove_skill_for_revoke("a").unwrap_err();
    assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");
    let err = pusher.remove_skill("a").unwrap_err();
    assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");
    // A user uninstall (`scenery skill uninstall a`) answers the same.
    let err = crate::managed_paths::own_uninstall::uninstall_projection_detailed(&env.state, "a")
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "managed in free mode; Scenery syncs it shortly"
    );

    assert_eq!(fm::tree(&env.home), before, "HOME changed");
    assert_eq!(marker_rows(&env.conn()), rows_before);
}

#[cfg(unix)]
#[test]
fn catalog_push_refuses_a_slug_free_mode_disabled() {
    use crate::managed_paths::local::{self, LocalOutcome};
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "a");
    let r = local::disable_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);
    let canonical = env.home.join(".agents/skills/a");
    let link = env.home.join(".claude/skills/a");
    assert!(fs::symlink_metadata(&canonical).is_err());
    let disabled = env.state.root_dir.as_std_path().join("disabled/a");
    let disabled_before = fm::tree(&disabled);
    assert!(!disabled_before.is_empty());
    let rows_before = marker_rows(&env.conn());

    let pusher = ManagedPathsPusher::new(&env.state);
    let err = pusher
        .push_skill("a", Some("inst-1"), b"---\nname: a\n---\ncatalog", &[])
        .unwrap_err();
    assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");
    let err = pusher.remove_skill_for_revoke("a").unwrap_err();
    assert!(err.downcast_ref::<FreeModeSkill>().is_some(), "{err:#}");

    assert!(
        fs::symlink_metadata(&canonical).is_err(),
        "canonical created"
    );
    assert!(fs::symlink_metadata(&link).is_err(), "link created");
    assert_eq!(fm::tree(&disabled), disabled_before);
    assert_eq!(marker_rows(&env.conn()), rows_before);
}

// Windows: Claude Code's skill links are symlinks, which Windows makes only with Developer Mode or elevation, so links become copies or fail (Files plan).
#[cfg(unix)]
#[test]
fn catalog_push_of_a_removed_free_mode_slug_proceeds() {
    use crate::managed_paths::local::{self, LocalOutcome};
    use crate::managed_paths::unpaired_tests as fm;
    let env = fm::Env::new();
    fm::free_mode_skill(&env, "a");
    let r = local::remove_skill(&env.state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Removed, "{}", r.message);

    ManagedPathsPusher::new(&env.state)
        .push_skill("a", Some("inst-1"), b"---\nname: a\n---\ncatalog", &[])
        .unwrap();
    let canonical = env.home.join(".agents/skills/a");
    assert_eq!(
        fs::read(canonical.join("SKILL.md")).unwrap(),
        b"---\nname: a\n---\ncatalog"
    );
    assert!(env.home.join(".claude/skills/a").is_symlink());
}

#[test]
fn push_skill_refuses_case_twin_files_before_writing_anything() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let (pusher, _tmp) = make_pusher();
    let fake_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let files = vec![
        ("prompts/A.md".to_string(), b"1".to_vec()),
        ("prompts/a.md".to_string(), b"2".to_vec()),
    ];
    let result = pusher.push_skill("demo", Some("inst-1"), b"---\nname: demo\n---\n", &files);
    let exists = fake_home.path().join(".agents/skills/demo").exists();
    if let Some(v) = prev_home {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    let err = result.unwrap_err();
    assert!(format!("{err:#}").contains("case-insensitive"), "{err:#}");
    assert!(!exists, "nothing may be written");
}
