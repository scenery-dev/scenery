#![allow(clippy::unwrap_used)]
use super::*;
use crate::market::plugin::{marketplace_name, AlsoRuns, PluginDescription, SkillPart};
use scenery_core::basic_check::not_checked;
use std::fs;

fn desc() -> PluginDescription {
    PluginDescription {
        item_id: "market:Owner/Repo:plugin:w".into(),
        name: "w".into(),
        description: None,
        version: "1.0.0".into(),
        repo: "Owner/Repo".into(),
        commit: "c".into(),
        folder: "plugins/w".into(),
        skills: vec![SkillPart {
            name: "proofread".into(),
            path: "plugins/w/skills/proofread".into(),
            dest: "skills/proofread".into(),
        }],
        commands: vec!["edit".into()],
        agents: vec!["rev".into()],
        command_files: Vec::new(),
        agent_files: Vec::new(),
        command_dupes: Vec::new(),
        agent_dupes: Vec::new(),
        hooks: vec![HookPart {
            event: "SessionStart".into(),
            commands: vec!["~/bin/x.sh".into()],
        }],
        mcp_servers: vec![McpPart {
            name: "srv".into(),
            command: "npx -y pkg".into(),
            env_vars: Vec::new(),
        }],
        lsp_servers: vec![McpPart {
            name: "ls".into(),
            command: "gopls serve".into(),
            env_vars: Vec::new(),
        }],
        also_runs: vec![AlsoRuns {
            kind: "bin".into(),
            detail: "bin/tool".into(),
            check: None,
        }],
        manifests: vec!["claude".into()],
        entry: Default::default(),
        mcp_defs: Vec::new(),
        hook_sources: Vec::new(),
        unreadable: Vec::new(),
        files: Vec::new(),
    }
}

fn plan_with(home: &Path, d: &PluginDescription, taken: &[&str]) -> PluginPlan {
    let taken: BTreeSet<String> = taken.iter().map(|s| s.to_string()).collect();
    plan_plugin(
        d,
        "hash",
        not_checked(),
        &PlanCtx {
            home,
            shared_taken: &taken,
            owned_marketplaces: &BTreeSet::new(),
            installed: None,
            source: None,
            store_root: None,
            other_config: &[],
        },
    )
}

fn mk(home: &Path, dirs: &[&str]) {
    for d in dirs {
        fs::create_dir_all(home.join(d)).unwrap();
    }
}

fn client(p: &PluginPlan, c: ClientId) -> &ClientPlan {
    p.clients.iter().find(|x| x.client == c).unwrap()
}

fn write_json(path: &Path, v: serde_json::Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, v.to_string()).unwrap();
}

#[test]
fn claude_present_gets_everything_with_disclosure() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".claude"]);
    let p = plan_with(h.path(), &desc(), &[]);
    assert_eq!(p.clients.len(), 8);
    let c = client(&p, ClientId::ClaudeCode);
    assert!(c.present);
    assert_eq!(c.delivery, Delivery::Native);
    assert_eq!(c.summary, Summary::Everything);
    assert_eq!(c.starts_mcp[0].command, "npx -y pkg");
    assert_eq!(c.starts_lsp[0].name, "ls");
    assert_eq!(c.starts_lsp[0].command, "gopls serve");
    assert_eq!(c.also_runs[0].kind, "bin");
    assert_eq!(c.runs_hooks.len(), 1);
    assert!(c.parts.iter().all(|x| x.delivery == PartDelivery::Native));
}

#[test]
fn absent_clients_are_not_on_this_mac() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".claude"]);
    let p = plan_with(h.path(), &desc(), &[]);
    for c in [
        ClientId::Codex,
        ClientId::Cursor,
        ClientId::GeminiCli,
        ClientId::Antigravity,
        ClientId::VsCode,
        ClientId::Windsurf,
        ClientId::Pi,
    ] {
        let c = client(&p, c);
        assert!(!c.present, "{:?}", c.client);
        assert_eq!(c.summary, Summary::NotOnThisMac);
        assert!(c
            .parts
            .iter()
            .all(|x| x.reason == Some(SkipReason::ClientAbsent)));
    }
}

#[test]
fn other_clients_get_skills_only_and_not_yet_parts() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".codeium/windsurf"]);
    let p = plan_with(h.path(), &desc(), &[]);
    let c = client(&p, ClientId::Windsurf);
    assert_eq!(c.summary, Summary::SkillsOnly);
    assert_eq!(c.delivery, Delivery::SkillsOnly);
    for x in &c.parts {
        match x.kind {
            PartKind::Skill => assert_eq!(x.delivery, PartDelivery::SharedFolder),
            PartKind::LspServer => assert_eq!(x.reason, Some(SkipReason::NoClientSupport)),
            PartKind::Command | PartKind::Agent => {
                assert_eq!(x.delivery, PartDelivery::Skipped);
                assert!(matches!(
                    x.reason,
                    Some(SkipReason::NotYet | SkipReason::NoClientSupport)
                ));
            }
            _ => {
                assert_eq!(x.delivery, PartDelivery::Skipped);
                assert!(
                    matches!(
                        x.reason,
                        Some(SkipReason::NotYet | SkipReason::NoClientSupport)
                    ),
                    "{:?}",
                    x.kind
                );
            }
        }
    }
    assert!(c.runs_hooks.is_empty() && c.starts_mcp.is_empty());
}

#[test]
fn extra_clients_are_skills_only_with_no_client_support() {
    let h = tempfile::tempdir().unwrap();
    mk(
        h.path(),
        &[
            ".gemini/config",
            ".codeium/windsurf",
            ".pi/agent",
            if cfg!(target_os = "macos") {
                "Library/Application Support/Code/User"
            } else {
                ".config/Code/User"
            },
        ],
    );
    let p = plan_with(h.path(), &desc(), &[]);
    for id in [
        ClientId::Antigravity,
        ClientId::VsCode,
        ClientId::Windsurf,
        ClientId::Pi,
    ] {
        let c = client(&p, id);
        assert!(c.present, "{id:?}");
        assert_eq!(c.summary, Summary::SkillsOnly, "{id:?}");
        for x in &c.parts {
            match x.kind {
                PartKind::Skill => {
                    assert_eq!(x.delivery, PartDelivery::SharedFolder);
                    assert_eq!(x.note.as_deref(), Some("unconfirmed"));
                }
                _ => {
                    assert_eq!(x.delivery, PartDelivery::Skipped);
                    assert_eq!(x.reason, Some(SkipReason::NoClientSupport), "{id:?}");
                }
            }
        }
    }
    assert_eq!(
        serde_json::to_value(ClientId::VsCode).unwrap(),
        serde_json::json!("vs-code")
    );
}

#[test]
fn cursor_shared_skills_are_no_longer_unconfirmed() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".cursor", ".codex", ".pi/agent"]);
    let p = plan_with(h.path(), &desc(), &[]);
    let skill = |c| {
        client(&p, c)
            .parts
            .iter()
            .find(|x| x.kind == PartKind::Skill)
            .unwrap()
            .note
            .clone()
    };
    assert_eq!(skill(ClientId::Cursor), None);
    assert_eq!(skill(ClientId::Codex), None);
    assert_eq!(skill(ClientId::Pi).as_deref(), Some("unconfirmed"));
}

#[test]
fn plugin_without_skills_is_nothing_yet_for_other_clients() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".codex"]);
    let mut d = desc();
    d.skills.clear();
    let p = plan_with(h.path(), &d, &[]);
    let c = client(&p, ClientId::Codex);
    assert_eq!(c.summary, Summary::NothingYet);
    assert_eq!(c.delivery, Delivery::None);
}

#[test]
fn skill_installed_alone_is_reported_not_replaced() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".claude", ".codex"]);
    let p = plan_with(h.path(), &desc(), &["proofread"]);
    let c = client(&p, ClientId::Codex);
    let s = c.parts.iter().find(|x| x.kind == PartKind::Skill).unwrap();
    assert_eq!(s.delivery, PartDelivery::Skipped);
    assert_eq!(s.reason, Some(SkipReason::InstalledAlone));
    assert_eq!(client(&p, ClientId::ClaudeCode).delivery, Delivery::Native);
}

#[test]
fn already_in_claude_code_blocks_only_claude() {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".codex"]);
    let plugins = h.path().join(".claude/plugins");
    write_json(
        &plugins.join("installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {"w@their-mkt": [{"scope": "user"}]}}),
    );
    write_json(
        &plugins.join("known_marketplaces.json"),
        serde_json::json!({"their-mkt": {"source": {"source": "github", "repo": "owner/repo"}}}),
    );
    let p = plan_with(h.path(), &desc(), &[]);
    let c = client(&p, ClientId::ClaudeCode);
    assert_eq!(c.summary, Summary::Blocked);
    assert_eq!(
        c.blocked.as_ref().unwrap().reason,
        "installed_by_claude_code"
    );
    assert_eq!(client(&p, ClientId::Codex).delivery, Delivery::Parts);
    assert!(c.runs_hooks.is_empty() && c.starts_mcp.is_empty());
    assert!(c.starts_lsp.is_empty() && c.also_runs.is_empty());
    assert!(c
        .parts
        .iter()
        .all(|x| x.reason == Some(SkipReason::Blocked)));
}

fn claude_with_installed(keys: &[&str], known: Option<serde_json::Value>) -> ClientPlan {
    let h = tempfile::tempdir().unwrap();
    mk(h.path(), &[".claude"]);
    let plugins = h.path().join(".claude/plugins");
    let map: serde_json::Map<String, serde_json::Value> = keys
        .iter()
        .map(|k| (k.to_string(), serde_json::json!([{"scope": "user"}])))
        .collect();
    write_json(
        &plugins.join("installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": map}),
    );
    if let Some(k) = known {
        write_json(&plugins.join("known_marketplaces.json"), k);
    }
    let p = plan_with(h.path(), &desc(), &[]);
    client(&p, ClientId::ClaudeCode).clone()
}

#[test]
fn same_name_from_another_repos_marketplace_blocks_claude_and_names_it() {
    // The other marketplace is a different repo, or not even in the known list.
    for known in [
        Some(
            serde_json::json!({"claude-plugins-official": {"source": {"source": "github", "repo": "anthropics/claude-plugins-official"}}}),
        ),
        None,
    ] {
        let c = claude_with_installed(&["w@claude-plugins-official"], known);
        assert_eq!(c.summary, Summary::Blocked);
        let b = c.blocked.unwrap();
        assert_eq!(b.reason, "installed_by_claude_code");
        assert!(
            b.message.contains("claude-plugins-official"),
            "{}",
            b.message
        );
        assert!(c.runs_hooks.is_empty() && c.starts_mcp.is_empty());
    }
}

#[test]
fn own_marketplace_or_other_plugin_name_does_not_block() {
    let ours = marketplace_name("Owner/Repo");
    let c = claude_with_installed(&[&format!("w@{ours}")], None);
    assert!(c.blocked.is_none(), "{:?}", c.blocked);
    assert_eq!(c.summary, Summary::Everything);
    let c = claude_with_installed(&["other@claude-plugins-official", "ww@x"], None);
    assert!(c.blocked.is_none(), "{:?}", c.blocked);
    assert_eq!(c.summary, Summary::Everything);
}

#[test]
fn foreign_marketplace_entry_blocks_with_name_in_use() {
    let h = tempfile::tempdir().unwrap();
    let ours = marketplace_name("Owner/Repo");
    write_json(
        &h.path().join(".claude/settings.json"),
        serde_json::json!({"extraKnownMarketplaces": {ours: {"source": {"source": "github", "repo": "x/y"}}}}),
    );
    let p = plan_with(h.path(), &desc(), &[]);
    let c = client(&p, ClientId::ClaudeCode);
    assert_eq!(c.blocked.as_ref().unwrap().reason, "name_in_use");
    assert_eq!(c.summary, Summary::Blocked);
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn symlinked_or_broken_settings_is_settings_unusable() {
    for kind in ["broken", "symlink", "shape"] {
        let h = tempfile::tempdir().unwrap();
        mk(h.path(), &[".claude"]);
        let s = h.path().join(".claude/settings.json");
        match kind {
            "broken" => fs::write(&s, "{not json").unwrap(),
            "symlink" => {
                fs::write(h.path().join("real.json"), "{}").unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(h.path().join("real.json"), &s).unwrap();
            }
            _ => fs::write(&s, r#"{"enabledPlugins": []}"#).unwrap(),
        }
        let p = plan_with(h.path(), &desc(), &[]);
        let c = client(&p, ClientId::ClaudeCode);
        assert_eq!(
            c.blocked.as_ref().unwrap().reason,
            "settings_unusable",
            "{kind}"
        );
    }
}

fn tree(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
        let mut es: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .to_string();
            if e.path().is_dir() {
                out.push((rel, None));
                walk(base, &e.path(), out);
            } else {
                out.push((rel, Some(fs::read(e.path()).unwrap())));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

#[test]
fn planning_writes_nothing() {
    let h = tempfile::tempdir().unwrap();
    mk(
        h.path(),
        &[
            ".claude/plugins",
            ".codex",
            ".cursor",
            ".gemini/config",
            ".pi/agent",
        ],
    );
    write_json(
        &h.path().join(".claude/settings.json"),
        serde_json::json!({}),
    );
    let before = tree(h.path());
    let _ = plan_with(h.path(), &desc(), &["proofread"]);
    assert_eq!(tree(h.path()), before);
}

#[test]
fn owned_marketplace_does_not_block_second_plugin() {
    let h = tempfile::tempdir().unwrap();
    let ours = marketplace_name("Owner/Repo");
    write_json(
        &h.path().join(".claude/settings.json"),
        serde_json::json!({"extraKnownMarketplaces": {ours.clone(): {"source": {"source": "github", "repo": "owner/repo"}}}}),
    );
    let owned: BTreeSet<String> = [ours].into_iter().collect();
    let taken = BTreeSet::new();
    let p = plan_plugin(
        &desc(),
        "hash",
        not_checked(),
        &PlanCtx {
            home: h.path(),
            shared_taken: &taken,
            owned_marketplaces: &owned,
            installed: None,
            source: None,
            store_root: None,
            other_config: &[],
        },
    );
    let c = client(&p, ClientId::ClaudeCode);
    assert!(c.blocked.is_none());
    assert_eq!(c.delivery, Delivery::Native);
}
