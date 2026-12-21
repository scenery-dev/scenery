#![allow(clippy::unwrap_used)]
use super::*;
use crate::market::adapters::translate::translate_tests::assert_yaml_front;

const ROOT: &str = "/plugin-store/scn-o-r/writing";

fn src<'a>(plugin: &'a str, name: &'a str, text: &'a str) -> Source<'a> {
    Source {
        plugin,
        name,
        text,
        plugin_root: ROOT,
    }
}

fn write(t: Translation) -> (Output, Vec<Loss>) {
    match t {
        Translation::Write { out, losses } => (out, losses),
        Translation::Skip { reason, .. } => panic!("skipped: {reason:?}"),
    }
}

fn skip(t: Translation) -> SkipReason {
    match t {
        Translation::Skip { reason, .. } => reason,
        Translation::Write { .. } => panic!("expected a skip"),
    }
}

fn codes(losses: &[Loss]) -> Vec<&str> {
    let mut v: Vec<&str> = losses.iter().map(|l| l.code.as_str()).collect();
    v.sort_unstable();
    v
}

fn file(out: Output) -> (PathBuf, Vec<u8>) {
    match out {
        Output::File { path, bytes } => (path, bytes),
        Output::Dir { .. } => panic!("expected a file"),
    }
}

fn agent(h: &Path, text: &str) -> (Output, Vec<Loss>) {
    write(cursor_agent_md(&src("writing", "reviewer", text), h))
}

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn cursor_contract_command_bytes() {
    let h = home();
    let text = "---\ndescription: Edit.\nallowed-tools: Read\n---\nRewrite from ${CLAUDE_PLUGIN_ROOT}/s.md.\n";
    let (out, losses) = write(cursor_command_md(&src("writing", "edit", text), h.path()));
    let (path, bytes) = file(out);
    assert_eq!(path, h.path().join(".cursor/commands/edit.md"));
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        format!("Rewrite from {ROOT}/s.md.\n")
    );
    assert_eq!(
        codes(&losses),
        vec!["other_settings", "slash_name", "tool_limits"]
    );
    let slash = losses.iter().find(|l| l.code == "slash_name").unwrap();
    assert_eq!(slash.detail.as_deref(), Some("/edit"));
    let other = losses.iter().find(|l| l.code == "other_settings").unwrap();
    assert_eq!(other.detail.as_deref(), Some("description"));
}

#[test]
fn cursor_contract_agent_bytes() {
    let h = home();
    let text = "---\nname: reviewer\ndescription: Reviews a diff for bugs.\ntools: Read, Grep\n---\nLook for bugs.\n";
    let (out, losses) = agent(h.path(), text);
    let (path, bytes) = file(out);
    assert_eq!(path, h.path().join(".cursor/agents/reviewer.md"));
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        "---\nname: reviewer\ndescription: Reviews a diff for bugs.\nreadonly: true\n---\nLook for bugs.\n"
    );
    assert_yaml_front(
        &bytes,
        &[
            ("name", "reviewer"),
            ("description", "Reviews a diff for bugs."),
        ],
    );
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(losses[0].detail.as_deref(), Some("read-only"));
}

#[test]
fn read_only_tool_list_becomes_readonly() {
    let h = home();
    for t in [
        "Read",
        "Read, Grep, Glob, LS",
        "WebFetch, WebSearch, TodoWrite",
    ] {
        let (out, _) = agent(h.path(), &format!("---\ntools: {t}\n---\nx\n"));
        let (_, bytes) = file(out);
        assert!(String::from_utf8(bytes).unwrap().contains("readonly: true"));
    }
}

#[test]
fn bash_in_tools_is_not_readonly() {
    let h = home();
    for t in ["Read, Bash", "Bash(git log:*), Read", "Edit", ""] {
        let (out, losses) = agent(h.path(), &format!("---\ntools: \"{t}\"\n---\nx\n"));
        let (_, bytes) = file(out);
        assert!(!String::from_utf8(bytes).unwrap().contains("readonly"));
        assert_eq!(losses[0].detail.as_deref(), Some("can use every tool"));
    }
    // disallowedTools alone never makes an agent read-only; one loss only.
    let (out, losses) = agent(h.path(), "---\ndisallowedTools: Bash\n---\nx\n");
    let (_, bytes) = file(out);
    assert!(!String::from_utf8(bytes).unwrap().contains("readonly"));
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(losses[0].detail.as_deref(), Some("can use every tool"));
    // Both set: still one loss.
    let (_, losses) = agent(
        h.path(),
        "---\ntools: Read\ndisallowedTools: Bash\n---\nx\n",
    );
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(losses[0].detail.as_deref(), Some("read-only"));
}

#[test]
fn claude_agents_file_is_a_clash() {
    let h = home();
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(!CURSOR.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    let dir = h.path().join(".claude/agents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("reviewer.md"), "mine").unwrap();
    assert!(CURSOR.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
}

#[test]
fn frontmatter_name_clash_in_other_file() {
    let h = home();
    let dir = h.path().join(".cursor/agents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("mine.md"), "---\nname: reviewer\n---\nx\n").unwrap();
    fs::write(dir.join("broken.md"), "---\n: : [\n---\n").unwrap();
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(CURSOR.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    let (other, _) = write(cursor_agent_md(&src("p", "other", "x"), h.path()));
    assert!(!CURSOR.name_taken(h.path(), &other, PartKind::Agent, "other"));
    fs::write(dir.join("other.md"), "anything").unwrap();
    assert!(CURSOR.name_taken(h.path(), &other, PartKind::Agent, "other"));
}

#[test]
fn command_name_taken_by_existing_file() {
    let h = home();
    let (out, _) = write(cursor_command_md(&src("p", "edit", "x"), h.path()));
    assert!(!CURSOR.name_taken(h.path(), &out, PartKind::Command, "edit"));
    let dir = h.path().join(".cursor/commands");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("edit.md"), "mine").unwrap();
    assert!(CURSOR.name_taken(h.path(), &out, PartKind::Command, "edit"));
}

#[test]
fn command_losses_are_fixed() {
    let h = home();
    let t = |text: &str| {
        let (_, l) = write(cursor_command_md(&src("p", "c", text), h.path()));
        codes(&l).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(t("Do it.\n"), vec!["slash_name"]);
    assert_eq!(t("---\nmodel: opus\n---\nx\n"), vec!["model", "slash_name"]);
    assert_eq!(t("---\nmodel: Inherit\n---\nx\n"), vec!["slash_name"]);
    assert_eq!(
        t("---\ncolor: red\n---\nx\n"),
        vec!["other_settings", "slash_name"]
    );
    assert_eq!(t("Use $ARGUMENTS\n"), vec!["arguments", "slash_name"]);
    assert_eq!(t("Run !`ls`\n"), vec!["shell_lines", "slash_name"]);
    assert_eq!(t("See @src/a.rs\n"), vec!["file_refs", "slash_name"]);
    let (_, l) = write(cursor_command_md(&src("p", "c", "$1"), h.path()));
    let a = l.iter().find(|l| l.code == "arguments").unwrap();
    assert_eq!(
        a.detail.as_deref(),
        Some("not documented for Cursor; left as text")
    );
}

#[test]
fn losses_do_not_depend_on_plugin_root() {
    let h = home();
    let text = "---\nmodel: opus\n---\nRun !`${CLAUDE_PLUGIN_ROOT}/x` ${CLAUDE_FOO}\n";
    let a = write(cursor_command_md(&src("p", "c", text), h.path())).1;
    let b = write(cursor_command_md(
        &Source {
            plugin_root: "/other",
            ..src("p", "c", text)
        },
        h.path(),
    ))
    .1;
    assert_eq!(a, b);
}

#[test]
fn agent_model_and_other_keys() {
    let h = home();
    let (out, losses) = agent(h.path(), "---\nmodel: inherit\ncolor: red\n---\nx\n");
    assert_eq!(codes(&losses), vec!["other_settings"]);
    let (_, bytes) = file(out);
    let t = String::from_utf8(bytes).unwrap();
    assert!(!t.contains("model"));
    assert!(t.contains("description: The reviewer agent of the writing plugin."));
    let (_, losses) = agent(h.path(), "---\nmodel: opus\n---\nx\n");
    assert_eq!(codes(&losses), vec!["model"]);
}

#[test]
fn invalid_names_are_skipped() {
    let h = home();
    assert_eq!(
        skip(cursor_command_md(&src("p", "../x", "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(cursor_command_md(&src("p", ".x", "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(cursor_command_md(&src("p", &"a".repeat(65), "x"), h.path())),
        SkipReason::InvalidName
    );
    assert!(matches!(
        cursor_command_md(&src("p", &"a".repeat(64), "x"), h.path()),
        Translation::Write { .. }
    ));
    assert_eq!(
        skip(cursor_agent_md(
            &src("p", "a", "---\nname: bad name\n---\nx\n"),
            h.path()
        )),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(cursor_agent_md(&src("p", &"a".repeat(65), "x"), h.path())),
        SkipReason::InvalidName
    );
}

#[test]
fn hostile_description_round_trips() {
    let h = home();
    let desc = "  it's \"quoted\": a\nb # c  ";
    let text = format!(
        "---\nname: reviewer\ndescription: {}\n---\nx\n",
        serde_json::to_string(desc).unwrap()
    );
    let (out, _) = agent(h.path(), &text);
    let (_, bytes) = file(out);
    // The description is trimmed on the way in.
    assert_yaml_front(&bytes, &[("description", desc.trim())]);
}

#[test]
fn body_starting_with_dashes_is_not_frontmatter() {
    let h = home();
    let (out, _) = write(cursor_command_md(
        &src("p", "c", "---\ndescription: d\n---\n---\nnot front\n"),
        h.path(),
    ));
    let (_, bytes) = file(out);
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.starts_with("---"));
    assert!(translate::parse(&text).front.is_empty());
    assert!(text.contains("\n---\nnot front"), "{text:?}");
    // An agent whose body starts with dashes keeps its real frontmatter.
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\n---\nbody\n");
    let (_, bytes) = file(out);
    assert_yaml_front(&bytes, &[("name", "reviewer")]);
}

#[test]
fn target_dirs_are_the_three_folders() {
    let h = home();
    assert_eq!(
        CURSOR.target_dirs(h.path(), "p"),
        vec![
            h.path().join(".cursor"),
            h.path().join(".cursor/commands"),
            h.path().join(".cursor/agents"),
        ]
    );
}

#[test]
fn claude_agents_file_with_our_name_in_another_file_is_a_clash() {
    let h = home();
    let dir = h.path().join(".claude/agents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("code-reviewer.md"),
        "---\nname: reviewer\n---\nx\n",
    )
    .unwrap();
    // No `name`: the stem is the name.
    fs::write(dir.join("planner.md"), "just text\n").unwrap();
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(CURSOR.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    let (p, _) = write(cursor_agent_md(&src("p", "planner", "x"), h.path()));
    assert!(CURSOR.name_taken(h.path(), &p, PartKind::Agent, "planner"));
    let (o, _) = write(cursor_agent_md(&src("p", "other", "x"), h.path()));
    assert!(!CURSOR.name_taken(h.path(), &o, PartKind::Agent, "other"));
}

#[test]
fn oversized_agent_files_are_not_read() {
    let h = home();
    let dir = h.path().join(".cursor/agents");
    fs::create_dir_all(&dir).unwrap();
    let mut big = String::from("---\nname: reviewer\n---\n");
    big.push_str(&"x".repeat(translate::MAX_SOURCE_BYTES as usize));
    fs::write(dir.join("big.md"), big).unwrap();
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(!CURSOR.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
}

#[test]
fn crlf_and_bom_input_gets_the_full_loss_list() {
    let h = home();
    let text = "\u{feff}---\r\nmodel: opus\r\nallowed-tools: Bash\r\n---\r\nx\r\n";
    let (out, losses) = write(cursor_command_md(&src("p", "c", text), h.path()));
    assert_eq!(codes(&losses), vec!["model", "slash_name", "tool_limits"]);
    let (_, bytes) = file(out);
    assert_eq!(String::from_utf8(bytes).unwrap(), "x\n");
}

#[test]
fn unreadable_tool_lists_are_never_readonly() {
    let h = home();
    for t in [
        "[Read, {Bash: x}]",
        "[read]",
        "[mcp__x__y]",
        "[Task]",
        "[\"Read(./src)\"]",
        "{Read: 1}",
    ] {
        let (out, losses) = agent(h.path(), &format!("---\ntools: {t}\n---\nx\n"));
        let (_, bytes) = file(out);
        assert!(
            !String::from_utf8(bytes).unwrap().contains("readonly"),
            "{t}"
        );
        assert_eq!(
            losses[0].detail.as_deref(),
            Some("can use every tool"),
            "{t}"
        );
    }
    // A plain YAML list of read-only tools is read-only.
    let (out, _) = agent(h.path(), "---\ntools:\n  - Read\n  - Grep\n---\nx\n");
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes).unwrap().contains("readonly: true"));
}

#[test]
fn name_is_cut_by_bytes() {
    let h = home();
    let four_byte = "\u{1d11e}".repeat(17); // 17 chars, 68 bytes
    assert_eq!(
        skip(cursor_command_md(&src("p", &four_byte, "x"), h.path())),
        SkipReason::InvalidName
    );
}

#[test]
fn loosely_written_agent_frontmatter_still_sets_readonly() {
    let h = home();
    let text = "---\ndescription: a: b\ntools: Read\n---\nBody\n";
    let (out, losses) = agent(h.path(), text);
    let (_, bytes) = file(out);
    let front = translate::parse(&String::from_utf8(bytes).unwrap()).front;
    assert_eq!(front.get("readonly"), Some(&serde_json::json!(true)));
    assert_eq!(front.get("description"), Some(&serde_json::json!("a: b")));
    assert!(losses.iter().any(|l| l.code == "settings_loose"));
    let bad = "---\n: : [\n---\nBody\n";
    match cursor_agent_md(&src("p", "a", bad), h.path()) {
        Translation::Skip { reason, .. } => assert_eq!(reason, SkipReason::Unreadable),
        _ => panic!("skipped"),
    }
    let (_, losses) = write(cursor_command_md(&src("p", "c", bad), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
}

#[test]
fn lenient_tool_key_spellings_still_limit_a_cursor_agent() {
    let h = home();
    let (out, _) = agent(
        h.path(),
        "---\ndescription: Use when: x\n\"tools\" : Read, Grep # ro\n---\nx\n",
    );
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes).unwrap().contains("readonly: true"));
}

#[test]
fn lenient_duplicate_tool_key_skips_a_cursor_agent_and_flags_a_command() {
    let h = home();
    let text = "---\ndescription: Use when: x\ntools: Read\ntools: Read, Bash\n---\nx\n";
    match cursor_agent_md(&src("p", "a", text), h.path()) {
        Translation::Skip { reason, note } => {
            assert_eq!(reason, SkipReason::Unreadable);
            assert_eq!(note.as_deref(), Some("its settings could not be read"));
        }
        _ => panic!("skipped"),
    }
    let text = "---\ndescription: Use when: x\nallowed-tools: Read\nallowed-tools: Bash\n---\nx\n";
    let (_, losses) = write(cursor_command_md(&src("p", "c", text), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
}

#[test]
fn continuation_and_intervening_lines_skip_a_cursor_agent() {
    let h = home();
    for block in [
        "disallowedTools:\n  Bash # no shell\n",
        "tools:\n- Read\nmy notes: see below\n- Bash\n",
        "name: a\n tools: Read\n",
    ] {
        let text = format!("---\ndescription: Use when: x\n{block}---\nx\n");
        match cursor_agent_md(&src("p", "a", &text), h.path()) {
            Translation::Skip { reason, note } => {
                assert_eq!(reason, SkipReason::Unreadable, "{block}");
                assert_eq!(note.as_deref(), Some("its settings could not be read"));
            }
            _ => panic!("{block} was written"),
        }
    }
}

/// MCP servers and hooks, as translations and through the config engine.
mod config_parts_cursor {
    use super::*;
    use crate::market::adapters::config_parts::{
        apply_config, remove_config, translate_config, ConfigCtx, ConfigHooks, ConfigTranslation,
    };
    use crate::market::adapters::parts::PartsPlanner;
    use crate::market::adapters::{
        ClientId, ClientPlan, ClientPlanner, ClientRecord, CreatedLedger, PartDelivery, PlanCtx,
    };
    use crate::market::plugin::{HookOrigin, HookPart, HookSource, McpDef, McpPart};
    use serde_json::{json, Value};
    use std::collections::BTreeSet;

    const STORE: &str = "/D/market/plugins/scn-o-r/w";
    const KEY: &str = "w@scn-o-r";

    fn def(name: &str, config: Value) -> McpDef {
        McpDef {
            name: name.into(),
            config: config.as_object().unwrap().clone(),
        }
    }

    fn mcp(h: &tempfile::TempDir, name: &str, config: Value) -> ConfigTranslation {
        cursor_mcp(h.path(), "w", &def(name, config), STORE)
    }

    fn written(t: ConfigTranslation) -> (Vec<ConfigOut>, Option<String>, Vec<Loss>) {
        match t {
            ConfigTranslation::Write { outs, key, losses } => (outs, key, losses),
            ConfigTranslation::Skip { reason, note } => panic!("skipped: {reason:?} {note:?}"),
        }
    }

    fn skipped(t: ConfigTranslation) -> (SkipReason, String) {
        match t {
            ConfigTranslation::Skip { reason, note } => (reason, note.unwrap_or_default()),
            ConfigTranslation::Write { .. } => panic!("expected a skip"),
        }
    }

    fn desc(
        servers: Vec<McpDef>,
        sources: Vec<HookSource>,
        claude_events: &[&str],
    ) -> PluginDescription {
        let mut events: Vec<String> = sources
            .iter()
            .filter_map(|s| s.value.as_object())
            .flat_map(|m| m.keys().cloned())
            .collect();
        events.extend(claude_events.iter().map(|e| e.to_string()));
        PluginDescription {
            item_id: "market:o/r:plugin:w".into(),
            name: "w".into(),
            description: None,
            version: "1.0.0".into(),
            repo: "o/r".into(),
            commit: "c".into(),
            folder: "".into(),
            skills: Vec::new(),
            commands: Vec::new(),
            agents: Vec::new(),
            command_files: Vec::new(),
            agent_files: Vec::new(),
            command_dupes: Vec::new(),
            agent_dupes: Vec::new(),
            hooks: events
                .into_iter()
                .map(|event| HookPart {
                    event,
                    commands: Vec::new(),
                })
                .collect(),
            mcp_servers: servers
                .iter()
                .map(|d| McpPart {
                    name: d.name.clone(),
                    command: "cmd".into(),
                    env_vars: Vec::new(),
                })
                .collect(),
            lsp_servers: Vec::new(),
            also_runs: Vec::new(),
            manifests: vec!["claude".into()],
            entry: Default::default(),
            mcp_defs: servers,
            hook_sources: sources,
            unreadable: Vec::new(),
            files: Vec::new(),
        }
    }

    fn src(origin: HookOrigin, value: Value) -> HookSource {
        HookSource {
            origin,
            value,
            file: None,
        }
    }

    fn plan(h: &tempfile::TempDir, d: &PluginDescription) -> ClientPlan {
        fs::create_dir_all(h.path().join(".cursor")).unwrap();
        PartsPlanner(&CURSOR).plan(
            d,
            &PlanCtx {
                home: h.path(),
                shared_taken: &BTreeSet::new(),
                owned_marketplaces: &BTreeSet::new(),
                installed: None,
                source: None,
                store_root: Some(Path::new(STORE)),
                other_config: &[],
            },
        )
    }

    fn record() -> ClientRecord {
        ClientRecord {
            client: ClientId::Cursor,
            delivery: crate::market::adapters::Delivery::Parts,
            status: "installed".into(),
            enabled: true,
            files: Vec::new(),
            edits: Vec::new(),
            skipped: Vec::new(),
            delivered: Vec::new(),
            plugin: Some("w".into()),
            parked: Vec::new(),
            native: None,
        }
    }

    /// Plan and write the config parts; returns the plan, the record and the ledger.
    fn install(
        h: &tempfile::TempDir,
        d: &PluginDescription,
    ) -> (ClientPlan, ClientRecord, CreatedLedger) {
        let p = plan(h, d);
        let outs = translate_config(&CURSOR, h.path(), d, &p, STORE);
        let mut rec = record();
        let mut ledger = CreatedLedger::default();
        apply_config(
            &ConfigCtx {
                home: h.path(),
                key: KEY,
                hooks: &ConfigHooks::real(),
            },
            &CURSOR,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        (p, rec, ledger)
    }

    fn remove(h: &tempfile::TempDir, rec: &mut ClientRecord, ledger: &mut CreatedLedger) {
        let mut aside = Vec::new();
        remove_config(h.path(), &CURSOR, "w", rec, ledger, &mut aside).unwrap();
        assert!(aside.is_empty(), "{aside:?}");
    }

    fn read(h: &tempfile::TempDir, rel: &str) -> String {
        fs::read_to_string(h.path().join(rel)).unwrap()
    }

    fn part<'a>(
        p: &'a ClientPlan,
        kind: PartKind,
        name: &str,
    ) -> &'a crate::market::adapters::PartPlan {
        p.parts
            .iter()
            .find(|x| x.kind == kind && x.name == name)
            .unwrap()
    }

    fn cursor_src(value: Value) -> Vec<HookSource> {
        vec![src(HookOrigin::Cursor, value)]
    }

    #[test]
    fn cursor_contract_mcp_member() {
        let h = home();
        fs::create_dir_all(h.path().join(".cursor")).unwrap();
        let user = "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"x\"},\n    \"b\": {\"url\": \"https://b\"}\n  }\n}\n";
        fs::write(h.path().join(".cursor/mcp.json"), user).unwrap();
        let d = desc(
            vec![def(
                "supermemory",
                json!({
                    "command": "node",
                    "args": ["${CLAUDE_PLUGIN_ROOT}/hooks/mcp-proxy.js", "--quiet"],
                    "env": {"API_KEY": "${API_KEY}", "MODE": "plugin"},
                    "cwd": "/somewhere"
                }),
            )],
            Vec::new(),
            &[],
        );
        let (p, mut rec, mut ledger) = install(&h, &d);
        let m = part(&p, PartKind::McpServer, "supermemory");
        assert_eq!(
            m.delivery,
            PartDelivery::Config,
            "{:?} {:?}",
            m.reason,
            m.note
        );
        assert_eq!(m.key.as_deref(), Some("w-supermemory"));
        assert!(m
            .losses
            .iter()
            .any(|l| l.code == "other_settings" && l.detail.as_deref() == Some("cwd")));
        let text = read(&h, ".cursor/mcp.json");
        // serde_json writes object keys alphabetically; the editor puts a new member first.
        assert_eq!(
            text,
            "{\n  \"mcpServers\": {\n    \"w-supermemory\": {\"args\":[\"/D/market/plugins/scn-o-r/w/hooks/mcp-proxy.js\",\"--quiet\"],\"command\":\"node\",\"env\":{\"API_KEY\":\"${env:API_KEY}\",\"MODE\":\"plugin\"},\"type\":\"stdio\"},\n    \"a\": {\"command\": \"x\"},\n    \"b\": {\"url\": \"https://b\"}\n  }\n}\n"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mcpServers"]["w-supermemory"]["type"], "stdio");
        remove(&h, &mut rec, &mut ledger);
        assert_eq!(read(&h, ".cursor/mcp.json"), user);
    }

    #[test]
    fn created_mcp_file_is_two_space_with_final_newline_and_owner_only() {
        let h = home();
        let d = desc(
            vec![def(
                "s",
                json!({"type": "http", "url": "https://x/mcp", "headers": {"X-A": "${TOKEN}"}}),
            )],
            Vec::new(),
            &[],
        );
        let (_, mut rec, mut ledger) = install(&h, &d);
        let text = read(&h, ".cursor/mcp.json");
        assert!(text.starts_with("{\n  \"mcpServers\": "), "{text}");
        assert!(text.ends_with("}\n"));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["mcpServers"]["w-s"],
            json!({"url": "https://x/mcp", "headers": {"X-A": "${env:TOKEN}"}})
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(h.path().join(".cursor/mcp.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        remove(&h, &mut rec, &mut ledger);
        assert!(!h.path().join(".cursor/mcp.json").exists());
    }

    #[test]
    fn env_variables_become_env_form() {
        let h = home();
        let (outs, key, losses) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${A}", "${CLAUDE_PLUGIN_ROOT}/y"], "env": {"K": "pre-${B}-post"}}),
        ));
        assert_eq!(key.as_deref(), Some("w-s"));
        assert!(losses.is_empty());
        let ConfigOut::Member { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(
            *value,
            json!({"type": "stdio", "command": "x",
                   "args": ["${env:A}", format!("{STORE}/y")],
                   "env": {"K": "pre-${env:B}-post"}})
        );
        for cfg in [
            json!({"command": "x", "args": ["${A:-d}"]}),
            json!({"command": "x", "args": ["${CLAUDE_PLUGIN_DATA}"]}),
            json!({"url": "https://x", "headers": {"A": "${user_config.K}"}}),
        ] {
            let (r, note) = skipped(mcp(&h, "s", cfg));
            assert_eq!(r, SkipReason::Variables);
            assert!(note.contains("${"), "{note}");
        }
    }

    #[test]
    fn cursor_own_env_form_is_kept() {
        let h = home();
        let (outs, _, losses) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${env:A}"], "env": {"K": "${env:B}"}}),
        ));
        assert!(losses.is_empty());
        let ConfigOut::Member { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(value["args"], json!(["${env:A}"]));
        assert_eq!(value["env"], json!({"K": "${env:B}"}));
        let (outs, _, _) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${env:A}/${OTHER}/${CLAUDE_PLUGIN_ROOT}/z"]}),
        ));
        let ConfigOut::Member { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(
            value["args"],
            json!([format!("${{env:A}}/${{env:OTHER}}/{STORE}/z")])
        );
        // A default on it is still not Cursor syntax.
        let (r, _) = skipped(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${env:A:-d}"]}),
        ));
        assert_eq!(r, SkipReason::Variables);
    }

    #[test]
    fn cursor_mcp_name_taken_by_user_server() {
        let h = home();
        fs::create_dir_all(h.path().join(".cursor")).unwrap();
        let user = "{\"mcpServers\": {\"w-s\": null}}";
        fs::write(h.path().join(".cursor/mcp.json"), user).unwrap();
        let d = desc(vec![def("s", json!({"command": "x"}))], Vec::new(), &[]);
        let p = plan(&h, &d);
        let m = part(&p, PartKind::McpServer, "s");
        assert_eq!(m.reason, Some(SkipReason::NameTaken));
        assert_eq!(m.key.as_deref(), Some("w-s"));
        assert_eq!(read(&h, ".cursor/mcp.json"), user);
    }

    #[test]
    fn cursor_contract_hooks_from_cursor_manifest() {
        let h = home();
        let d = desc(
            Vec::new(),
            cursor_src(json!({
                "sessionStart": [{"command": "./hooks/run-hook.cmd session-start", "timeout": 10}],
                "preToolUse": [{"command": "node ${CURSOR_PLUGIN_ROOT}/guard.js", "matcher": "Shell",
                                "type": "command", "failClosed": true, "loop_limit": null, "color": "red"}]
            })),
            &[],
        );
        let (p, mut rec, mut ledger) = install(&h, &d);
        let s = part(&p, PartKind::Hook, "sessionStart");
        assert_eq!(
            s.delivery,
            PartDelivery::Config,
            "{:?} {:?}",
            s.reason,
            s.note
        );
        let text = read(&h, ".cursor/hooks.json");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            json!({"version": 1, "hooks": {
                "sessionStart": [{"command": "\"/D/market/plugins/scn-o-r/w/hooks/run-hook.cmd\" session-start", "timeout": 10}],
                "preToolUse": [{"command": "node \"/D/market/plugins/scn-o-r/w\"/guard.js", "matcher": "Shell",
                                "type": "command", "failClosed": true, "loop_limit": null}]
            }})
        );
        let pre = part(&p, PartKind::Hook, "preToolUse");
        assert!(pre
            .losses
            .iter()
            .any(|l| l.code == "other_settings" && l.detail.as_deref() == Some("color")));
        // serde_json writes object keys alphabetically; the engine writes a created file whole.
        assert_eq!(
            text,
            "{\n  \"version\": 1,\n  \"hooks\": {\"sessionStart\":[{\"command\":\"\\\"/D/market/plugins/scn-o-r/w/hooks/run-hook.cmd\\\" session-start\",\"timeout\":10}],\"preToolUse\":[{\"command\":\"node \\\"/D/market/plugins/scn-o-r/w\\\"/guard.js\",\"failClosed\":true,\"loop_limit\":null,\"matcher\":\"Shell\",\"type\":\"command\"}]}\n}\n"
        );
        remove(&h, &mut rec, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        assert!(ledger.seeded_version.is_empty());
    }

    #[test]
    fn claude_only_hook_file_gives_no_hook_file() {
        let h = home();
        let d = desc(
            Vec::new(),
            vec![src(
                HookOrigin::Claude,
                json!({"SessionStart": [{"hooks": [{"type": "command", "command": "echo"}]}]}),
            )],
            &[],
        );
        let d = PluginDescription {
            hooks: vec![HookPart {
                event: "SessionStart".into(),
                commands: vec!["echo".into()],
            }],
            ..d
        };
        let hooks = cursor_hooks(h.path(), &d, STORE);
        assert_eq!(hooks.len(), 1);
        let (r, _) = skipped(hooks[0].1.clone());
        assert_eq!(r, SkipReason::NoHookFile);
        assert_eq!(hooks[0].2, vec!["echo".to_string()]);
        let p = plan(&h, &d);
        assert_eq!(
            part(&p, PartKind::Hook, "SessionStart").reason,
            Some(SkipReason::NoHookFile)
        );
    }

    fn hook_cmd(h: &tempfile::TempDir, cmd: &str) -> ConfigTranslation {
        let d = desc(
            Vec::new(),
            cursor_src(json!({"stop": [{"command": cmd}]})),
            &[],
        );
        cursor_hooks(h.path(), &d, STORE).remove(0).1
    }

    fn command_of(t: ConfigTranslation) -> String {
        let (outs, _, _) = written(t);
        let ConfigOut::Element { value, .. } = &outs[0] else {
            panic!()
        };
        value["command"].as_str().unwrap().to_string()
    }

    #[test]
    fn relative_path_in_hook_is_skipped() {
        let h = home();
        for cmd in [
            "bash ./x.sh",
            "hooks/run.sh",
            "../x",
            "node ../a.js",
            "node scripts/a.js",
            "bash hooks/x.sh",
            "'hooks/run.sh'",
            "\"hooks/run.sh\" a",
            ".hidden/x",
            "./run.sh ./arg",
            "echo a/b",
            "node 'unclosed",
            "echo \\\"x",
        ] {
            let (r, note) = skipped(hook_cmd(&h, cmd));
            assert_eq!(r, SkipReason::RelativePath, "{cmd}: {note}");
        }
        // Absolute, bare, option, scope, URL and variable-led words are fine.
        for cmd in [
            "/usr/bin/true",
            "node",
            "echo hi",
            "~/x.sh",
            "$HOME/x.sh",
            "npx -y @scope/pkg",
            "curl https://x.y/z",
            "/usr/bin/env node ~/x.js",
            "node --flag=a",
        ] {
            written(hook_cmd(&h, cmd));
        }
    }

    #[test]
    fn leading_dot_slash_word_becomes_one_quoted_absolute_word() {
        let h = home();
        assert_eq!(command_of(hook_cmd(&h, " ./a")), format!("\"{STORE}/a\""));
        assert_eq!(
            command_of(hook_cmd(&h, "./hooks/run-hook.cmd session-start")),
            format!("\"{STORE}/hooks/run-hook.cmd\" session-start")
        );
        // A quoted word holding a space stays one word.
        assert_eq!(
            command_of(hook_cmd(&h, "\"./a b\" x")),
            format!("\"{STORE}/a b\" x")
        );
        assert_eq!(
            command_of(hook_cmd(&h, "'./a b' x")),
            format!("\"{STORE}/a b\" x")
        );
        // A root variable is handled first and is then absolute.
        assert_eq!(
            command_of(hook_cmd(&h, "${CLAUDE_PLUGIN_ROOT}/x.sh a")),
            format!("\"{STORE}\"/x.sh a")
        );
        // A path that cannot be quoted safely is skipped.
        let (r, _) = skipped(hook_cmd(&h, "./a;b"));
        assert_eq!(r, SkipReason::RelativePath);
    }

    #[test]
    fn wrong_typed_hook_settings_are_not_dropped_silently() {
        let h = home();
        let one = |def: Value| {
            let d = desc(Vec::new(), cursor_src(json!({"stop": [def]})), &[]);
            cursor_hooks(h.path(), &d, STORE).remove(0).1
        };
        let (r, _) = skipped(one(json!({"command": "echo", "matcher": 5})));
        assert_eq!(r, SkipReason::Unreadable);
        let (outs, _, losses) = written(one(json!({
            "command": "echo", "timeout": "5", "failClosed": "yes", "loop_limit": "x"
        })));
        let ConfigOut::Element { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(*value, json!({"command": "echo"}));
        assert_eq!(
            losses,
            vec![Loss {
                code: "other_settings".into(),
                detail: Some("failClosed, loop_limit, timeout".into())
            }]
        );
    }

    #[test]
    fn prompt_hooks_unknown_events_and_unsafe_commands_are_skipped() {
        let h = home();
        let d = desc(
            Vec::new(),
            cursor_src(json!({
                "stop": [{"type": "prompt", "command": "Is it done?"}],
                "nope": [{"command": "echo"}],
                "sessionEnd": [{"command": "echo $(date) ${CURSOR_PLUGIN_ROOT}"}],
                "workspaceOpen": [{"command": "echo ${CLAUDE_PLUGIN_DATA}"}]
            })),
            &[],
        );
        let hs = cursor_hooks(h.path(), &d, STORE);
        let get = |e: &str| skipped(hs.iter().find(|(n, _, _)| n == e).unwrap().1.clone());
        assert_eq!(get("stop").0, SkipReason::NoClientSupport);
        assert_eq!(get("nope").0, SkipReason::NoClientSupport);
        assert_eq!(get("sessionEnd").0, SkipReason::Variables);
        assert_eq!(get("workspaceOpen").0, SkipReason::Variables);
    }

    #[test]
    fn unreadable_cursor_hook_file_is_skipped() {
        let h = home();
        let d = desc(
            Vec::new(),
            vec![HookSource {
                origin: HookOrigin::Cursor,
                value: Value::Null,
                file: Some("hooks/hooks.json".into()),
            }],
            &[],
        );
        let hs = cursor_hooks(h.path(), &d, STORE);
        assert_eq!(skipped(hs[0].1.clone()).0, SkipReason::Unreadable);
    }

    #[test]
    fn created_hooks_file_has_version_and_goes_with_the_plugin() {
        let h = home();
        let d = desc(
            Vec::new(),
            cursor_src(
                json!({"stop": [{"command": "echo a"}], "sessionEnd": [{"command": "echo b"}]}),
            ),
            &[],
        );
        let (_, mut rec, mut ledger) = install(&h, &d);
        let v: Value = serde_json::from_str(&read(&h, ".cursor/hooks.json")).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(ledger.seeded_version.len(), 1);
        remove(&h, &mut rec, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        assert!(ledger.seeded_version.is_empty());
    }

    #[test]
    fn turn_off_and_on_recreate_the_created_hooks_file_with_its_version() {
        let h = home();
        let d = desc(
            Vec::new(),
            cursor_src(json!({"stop": [{"command": "echo a"}]})),
            &[],
        );
        let (_, mut rec, mut ledger) = install(&h, &d);
        let installed = read(&h, ".cursor/hooks.json");
        assert!(installed.contains("\"version\""));
        let toggle = |on: bool, rec: &mut ClientRecord, ledger: &mut CreatedLedger| {
            crate::market::adapters::config_parts::set_config_enabled(
                h.path(),
                &CURSOR,
                KEY,
                &[],
                rec,
                ledger,
                &mut |_, _| Ok(()),
                &mut Vec::new(),
                on,
            )
            .unwrap();
        };
        toggle(false, &mut rec, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        toggle(true, &mut rec, &mut ledger);
        assert_eq!(read(&h, ".cursor/hooks.json"), installed);
        remove(&h, &mut rec, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        assert!(ledger.seeded_version.is_empty());
    }

    /// Install one more plugin into the same ledger (one ledger per client).
    fn install_more(
        h: &tempfile::TempDir,
        d: &PluginDescription,
        ledger: &mut CreatedLedger,
    ) -> ClientRecord {
        let p = plan(h, d);
        let outs = translate_config(&CURSOR, h.path(), d, &p, STORE);
        let mut rec = record();
        apply_config(
            &ConfigCtx {
                home: h.path(),
                key: KEY,
                hooks: &ConfigHooks::real(),
            },
            &CURSOR,
            &p,
            &outs,
            &mut rec,
            ledger,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        rec
    }

    fn toggle(h: &tempfile::TempDir, rec: &mut ClientRecord, ledger: &mut CreatedLedger, on: bool) {
        crate::market::adapters::config_parts::set_config_enabled(
            h.path(),
            &CURSOR,
            KEY,
            &[],
            rec,
            ledger,
            &mut |_, _| Ok(()),
            &mut Vec::new(),
            on,
        )
        .unwrap();
    }

    fn two_plugins() -> (PluginDescription, PluginDescription) {
        let mk = |c: &str| {
            desc(
                Vec::new(),
                cursor_src(json!({"stop": [{"command": c}]})),
                &[],
            )
        };
        (mk("echo a"), mk("echo b"))
    }

    #[test]
    fn creator_leaves_while_the_other_plugin_is_off_and_turn_on_still_seeds_the_version() {
        let h = home();
        let (da, db) = two_plugins();
        let (_, mut a, mut ledger) = install(&h, &da);
        let mut b = install_more(&h, &db, &mut ledger);
        toggle(&h, &mut b, &mut ledger, false);
        remove(&h, &mut a, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        toggle(&h, &mut b, &mut ledger, true);
        let v: Value = serde_json::from_str(&read(&h, ".cursor/hooks.json")).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["hooks"]["stop"][0]["command"], "echo b");
        remove(&h, &mut b, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        assert_eq!(ledger, CreatedLedger::default());
    }

    #[test]
    fn creator_leaves_while_the_other_plugin_is_on_and_the_last_one_removes_file_and_seed() {
        let h = home();
        let (da, db) = two_plugins();
        let (_, mut a, mut ledger) = install(&h, &da);
        let mut b = install_more(&h, &db, &mut ledger);
        remove(&h, &mut a, &mut ledger);
        let v: Value = serde_json::from_str(&read(&h, ".cursor/hooks.json")).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["hooks"]["stop"], json!([{"command": "echo b"}]));
        // The ledger belongs to the client, not to the creating plugin, so the
        // last plugin out still finds the file and the seed recorded.
        remove(&h, &mut b, &mut ledger);
        assert!(!h.path().join(".cursor/hooks.json").exists());
        assert_eq!(ledger, CreatedLedger::default());
    }

    #[test]
    fn a_users_hooks_file_never_gets_a_version_and_is_never_deleted() {
        let h = home();
        fs::create_dir_all(h.path().join(".cursor")).unwrap();
        let user = "{\n  \"hooks\": {}\n}\n";
        fs::write(h.path().join(".cursor/hooks.json"), user).unwrap();
        let (da, _) = two_plugins();
        let (_, mut a, mut ledger) = install(&h, &da);
        toggle(&h, &mut a, &mut ledger, false);
        toggle(&h, &mut a, &mut ledger, true);
        assert!(!read(&h, ".cursor/hooks.json").contains("version"));
        remove(&h, &mut a, &mut ledger);
        assert_eq!(read(&h, ".cursor/hooks.json"), user);
        assert_eq!(ledger, CreatedLedger::default());
    }

    #[test]
    fn existing_hooks_file_without_version_gets_none_and_is_restored() {
        let h = home();
        fs::create_dir_all(h.path().join(".cursor")).unwrap();
        let user = "{\n  \"hooks\": {}\n}\n";
        fs::write(h.path().join(".cursor/hooks.json"), user).unwrap();
        let d = desc(
            Vec::new(),
            cursor_src(json!({"stop": [{"command": "echo a"}]})),
            &[],
        );
        let (_, mut rec, mut ledger) = install(&h, &d);
        let v: Value = serde_json::from_str(&read(&h, ".cursor/hooks.json")).unwrap();
        assert!(v.get("version").is_none());
        assert_eq!(v["hooks"]["stop"][0]["command"], "echo a");
        remove(&h, &mut rec, &mut ledger);
        assert_eq!(read(&h, ".cursor/hooks.json"), user);
    }

    #[test]
    fn config_files_are_mcp_json_and_hooks_json() {
        let h = home();
        assert_eq!(
            CURSOR.config_files(h.path()),
            vec![
                h.path().join(".cursor/mcp.json"),
                h.path().join(".cursor/hooks.json")
            ]
        );
    }
}
