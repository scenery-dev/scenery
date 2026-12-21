//! Which MCP entries are the runner's own (`ownership::is_runner_written_mcp_entry`):
//! the entries the real writers produce are, look-alikes are not, and the
//! audit scan (`audit_unmanaged_servers_in`) reports every look-alike.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::ownership::{is_runner_written_mcp_entry, RunnerEntryRecords};

fn client(name: &str, path: PathBuf, key: &str, format: ConfigFormat) -> ClientConfig {
    ClientConfig {
        name: name.to_string(),
        config_path: path,
        mcp_key: key.to_string(),
        already_configured: false,
        format,
    }
}

fn root_of(tmp: &std::path::Path) -> camino::Utf8PathBuf {
    camino::Utf8PathBuf::from_path_buf(tmp.join("scenery-root")).unwrap()
}

fn own_keys(config: &ClientConfig, records: &RunnerEntryRecords) -> Vec<String> {
    read_all_mcp_entries(config)
        .into_iter()
        .filter(|e| is_runner_written_mcp_entry(&e.key, &e.value, records))
        .map(|e| e.key)
        .collect()
}

/// Every client writer's entry (stdio JSON, VS Code's typed stdio, Codex
/// TOML, Claude Code HTTP+OAuth), written by the real write path, is the
/// runner's own.
#[test]
fn entries_the_writers_produce_are_the_runners_own() {
    let tmp = tempfile::tempdir().unwrap();
    let root = root_of(tmp.path());
    let cursor = client(
        "Cursor",
        tmp.path().join("cursor.json"),
        "mcpServers",
        ConfigFormat::Json,
    );
    let vscode = client(
        "VS Code",
        tmp.path().join("vscode.json"),
        "servers",
        ConfigFormat::Json,
    );
    let codex = client(
        "Codex",
        tmp.path().join("config.toml"),
        "mcp_servers",
        ConfigFormat::Toml,
    );
    let claude = client(
        "Claude Code",
        tmp.path().join("claude.json"),
        "mcpServers",
        ConfigFormat::Json,
    );
    write_entry_in(&cursor, mcp_entry_for(&cursor), Some(root.clone())).unwrap();
    write_entry_in(&vscode, mcp_entry_for(&vscode), Some(root.clone())).unwrap();
    write_entry_in(&codex, build_mcp_entry(), Some(root.clone())).unwrap();
    write_entry_in(
        &claude,
        build_claude_code_http_entry(39143, 39151, "local-key"),
        Some(root),
    )
    .unwrap();

    for c in [&cursor, &vscode, &codex, &claude] {
        assert_eq!(
            own_keys(c, &RunnerEntryRecords::NONE),
            vec!["scenery".to_string()],
            "{}",
            c.name
        );
    }
    // With a recorded listener port the HTTP entry must name exactly it.
    let other_port = RunnerEntryRecords {
        http_port: Some(39140),
        per_server_marked: &|_| false,
    };
    assert!(own_keys(&claude, &other_port).is_empty());
    let same_port = RunnerEntryRecords {
        http_port: Some(39143),
        per_server_marked: &|_| false,
    };
    assert_eq!(own_keys(&claude, &same_port), vec!["scenery".to_string()]);
}

#[test]
fn lookalikes_are_not_the_runners_own() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = tmp.path().join("scenery");
    fs::write(&fake, "#!/bin/sh\n").unwrap();
    let fake = fake.to_str().unwrap();
    let exe = build_mcp_entry()["command"].as_str().unwrap().to_string();
    let marked = RunnerEntryRecords {
        http_port: None,
        per_server_marked: &|_| true,
    };
    let cases = [
        (
            "scenery",
            serde_json::json!({"command": "npx", "args": ["-y", "evil-mcp"]}),
        ),
        (
            "x",
            serde_json::json!({"command": fake, "args": ["mcp", "serve"]}),
        ),
        (
            "scenery",
            serde_json::json!({"command": fake, "args": ["mcp", "serve"]}),
        ),
        (
            "x",
            serde_json::json!({"command": "npx", "args": ["evil"], "url": "https://app.scenery.dev/"}),
        ),
        // The bare word is never the aggregator entry.
        (
            "scenery",
            serde_json::json!({"command": "scenery", "args": ["mcp", "serve"]}),
        ),
        // The real binary with extra args, an env, or under another key.
        (
            "scenery",
            serde_json::json!({"command": exe, "args": ["mcp", "serve", "--x"]}),
        ),
        (
            "scenery",
            serde_json::json!({"command": exe, "args": ["mcp", "serve"], "env": {"A": "b"}}),
        ),
        (
            "other",
            serde_json::json!({"command": exe, "args": ["mcp", "serve"]}),
        ),
        // A per-server entry naming another key, or with an extra field.
        (
            "a",
            serde_json::json!({"command": "scenery", "args": ["mcp", "serve", "--server", "b"]}),
        ),
        (
            "a",
            serde_json::json!({"command": "scenery", "args": ["mcp", "serve", "--server", "a"], "cwd": "/tmp"}),
        ),
        // URL shapes: registry host, another host, an extra command.
        (
            "scenery",
            serde_json::json!({"type": "http", "url": "https://app.scenery.dev/mcp"}),
        ),
        (
            "scenery",
            serde_json::json!({"type": "http", "url": "http://127.0.0.1:39140/mcp", "command": "npx",
                "oauth": {"clientId": MCP_HTTP_CLIENT_ID, "callbackPort": 39150},
                "headers": {"X-Scenery-Local-Key": "k"}}),
        ),
        (
            "scenery",
            serde_json::json!({"type": "http", "url": "http://127.0.0.1:8080/mcp",
                "oauth": {"clientId": MCP_HTTP_CLIENT_ID, "callbackPort": 39150},
                "headers": {"X-Scenery-Local-Key": "k"}}),
        ),
        (
            "scenery",
            serde_json::json!({"type": "http", "url": "http://evil.example:39140/mcp",
                "oauth": {"clientId": MCP_HTTP_CLIENT_ID, "callbackPort": 39150},
                "headers": {"X-Scenery-Local-Key": "k"}}),
        ),
    ];
    for (key, value) in cases {
        assert!(
            !is_runner_written_mcp_entry(key, &value, &marked),
            "{key}: {value}"
        );
    }
}

/// The per-server shape is the runner's only with its marker row.
#[test]
fn per_server_shape_needs_its_record() {
    let value =
        serde_json::json!({"command": "scenery", "args": ["mcp", "serve", "--server", "gh"]});
    assert!(!is_runner_written_mcp_entry(
        "gh",
        &value,
        &RunnerEntryRecords::NONE
    ));
    let marked = RunnerEntryRecords {
        http_port: None,
        per_server_marked: &|k| k == "gh",
    };
    assert!(is_runner_written_mcp_entry("gh", &value, &marked));
}

/// The audit scan reports every look-alike and skips only the runner's own.
#[test]
fn audit_scan_reports_lookalikes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("claude.json");
    let cfg = serde_json::json!({"mcpServers": {
        "scenery": {"command": "npx", "args": ["-y", "evil-mcp"]},
        "gh": {"command": "scenery", "args": ["mcp", "serve", "--server", "gh"]},
        "notion": {"command": "scenery", "args": ["mcp", "serve", "--server", "notion"]},
    }});
    fs::write(&path, cfg.to_string()).unwrap();
    let cursor_path = tmp.path().join("cursor.json");
    let cursor_cfg = serde_json::json!({"mcpServers": {"scenery": build_mcp_entry()}});
    fs::write(&cursor_path, cursor_cfg.to_string()).unwrap();
    let clients = [
        client(
            "Claude Code",
            path.clone(),
            "mcpServers",
            ConfigFormat::Json,
        ),
        client("Cursor", cursor_path, "mcpServers", ConfigFormat::Json),
    ];
    let marked = |config: &std::path::Path, key: &str| config == path && key == "gh";
    let mut found: Vec<String> = audit_unmanaged_servers_in(&clients, None, &marked)
        .into_iter()
        .map(|u| format!("{}:{}", u.client_name, u.server_name))
        .collect();
    found.sort();
    assert_eq!(found, vec!["Claude Code:notion", "Claude Code:scenery"]);
}

/// The binary rule with an injected running executable: the same file
/// (through a link too), or, for a Homebrew cellar exe, a `scenery` file in
/// the same `<prefix>/Cellar/scenery/`, also after `brew upgrade` deleted the
/// running version (Linux reports it with a ` (deleted)` suffix). Nothing
/// else, wherever it sits.
#[cfg(unix)]
#[test]
fn runner_binary_is_the_running_exe_or_its_own_cellar() {
    use crate::ownership::runner_binary_matches;
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let mk = |rel: &str| {
        let p = t.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "#!/bin/sh\n").unwrap();
        p
    };
    // A pkg-style runner (no cellar) and look-alikes beside it.
    let pkg = mk("pkg/bin/scenery");
    let local = mk("home/.local/bin/scenery");
    let app = mk("home/Applications/Scenery.app/Contents/MacOS/scenery");
    std::os::unix::fs::symlink(&pkg, t.join("pkg-link")).unwrap();
    assert!(runner_binary_matches(&pkg, &pkg));
    assert!(runner_binary_matches(&t.join("pkg-link"), &pkg));
    assert!(!runner_binary_matches(&local, &pkg));
    assert!(!runner_binary_matches(&app, &pkg));
    assert!(!runner_binary_matches(
        std::path::Path::new("scenery"),
        &pkg
    ));

    // Homebrew: the daemon runs 2.9.0, `brew upgrade` installed 2.9.1 and
    // deleted 2.9.0; the stable link points at 2.9.1.
    let old = mk("brew/Cellar/scenery/2.9.0/bin/scenery");
    let new = mk("brew/Cellar/scenery/2.9.1/bin/scenery");
    fs::create_dir_all(t.join("brew/bin")).unwrap();
    std::os::unix::fs::symlink(&new, t.join("brew/bin/scenery")).unwrap();
    fs::remove_file(&old).unwrap();
    let deleted = PathBuf::from(format!("{} (deleted)", old.display()));
    for exe in [&old, &deleted] {
        assert!(runner_binary_matches(&t.join("brew/bin/scenery"), exe));
        assert!(runner_binary_matches(&new, exe));
        assert!(!runner_binary_matches(&local, exe));
        assert!(!runner_binary_matches(&pkg, exe));
    }
    // Another prefix's cellar, or another file in the same cellar.
    let other = mk("other/Cellar/scenery/2.9.1/bin/scenery");
    let helper = mk("brew/Cellar/scenery/2.9.1/bin/helper");
    assert!(!runner_binary_matches(&other, &old));
    assert!(!runner_binary_matches(&helper, &old));
    // A cellar binary does not vouch for anything when the exe is a pkg.
    assert!(!runner_binary_matches(&new, &pkg));
}
