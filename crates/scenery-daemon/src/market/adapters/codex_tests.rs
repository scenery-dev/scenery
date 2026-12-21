#![allow(clippy::unwrap_used)]
use super::*;
use crate::market::adapters::translate::translate_tests::{
    assert_toml_round_trip, assert_yaml_front,
};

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

/// The loss codes, without `shared_skill_visible` (every command has it; see
/// `every_command_says_its_skill_is_visible_to_other_clients`).
fn codes(losses: &[Loss]) -> Vec<&str> {
    let mut v: Vec<&str> = losses
        .iter()
        .map(|l| l.code.as_str())
        .filter(|c| *c != "shared_skill_visible")
        .collect();
    v.sort_unstable();
    v
}

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn codex_contract_command_skill_bytes() {
    let h = home();
    let text = "---\ndescription: Edit the text.\nallowed-tools: Read, Edit\n---\nRewrite it from ${CLAUDE_PLUGIN_ROOT}/style.md.\n";
    let (out, losses) = write(codex_command_skill(&src("writing", "edit", text), h.path()));
    let Output::Dir { path, files } = out else {
        panic!("a command is a folder");
    };
    assert_eq!(path, h.path().join(".agents/skills/writing-edit"));
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].0, "SKILL.md");
    assert_eq!(
        String::from_utf8(files[0].1.clone()).unwrap(),
        format!(
            "---\nname: writing-edit\ndescription: Edit the text. (The /edit command of the writing plugin.)\n---\nRewrite it from {ROOT}/style.md.\n"
        )
    );
    assert_yaml_front(
        &files[0].1,
        &[
            ("name", "writing-edit"),
            (
                "description",
                "Edit the text. (The /edit command of the writing plugin.)",
            ),
        ],
    );
    assert_eq!(files[1].0, "agents/openai.yaml");
    assert_eq!(
        String::from_utf8(files[1].1.clone()).unwrap(),
        "policy:\n  allow_implicit_invocation: false\n"
    );
    assert_eq!(codes(&losses), vec!["slash_name", "tool_limits"]);
    let slash = losses.iter().find(|l| l.code == "slash_name").unwrap();
    assert_eq!(slash.detail.as_deref(), Some("$writing-edit"));
}

#[test]
fn codex_contract_agent_toml() {
    let h = home();
    let text = "---\nname: reviewer\ndescription: Reviews a diff for bugs.\ntools: Read, Grep\n---\nLook for bugs.\n";
    let (out, losses) = write(codex_agent_toml(
        &src("writing", "reviewer", text),
        h.path(),
    ));
    let Output::File { path, bytes } = out else {
        panic!("an agent is a file");
    };
    assert_eq!(path, h.path().join(".codex/agents/reviewer.toml"));
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        "name = \"reviewer\"\ndescription = \"Reviews a diff for bugs.\"\ndeveloper_instructions = \"\"\"\nLook for bugs.\n\"\"\"\n\n[features]\nshell_tool = false\n"
    );
    assert_toml_round_trip(
        &bytes,
        &[
            ("name", "reviewer"),
            ("description", "Reviews a diff for bugs."),
            ("developer_instructions", "Look for bugs.\n"),
        ],
    );
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(losses[0].detail.as_deref(), Some("shell turned off"));
}

#[test]
fn command_losses_are_fixed() {
    let h = home();
    let t = |text: &str| {
        let (_, l) = write(codex_command_skill(&src("p", "c", text), h.path()));
        codes(&l).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(t("Do it.\n"), vec!["slash_name"]);
    assert_eq!(
        t("---\nallowed-tools: Read\n---\nx\n"),
        vec!["slash_name", "tool_limits"]
    );
    assert_eq!(t("---\nmodel: opus\n---\nx\n"), vec!["model", "slash_name"]);
    assert_eq!(
        t("---\nargument-hint: <file>\n---\nx\n"),
        vec!["arguments", "slash_name"]
    );
    assert_eq!(t("Fix $ARGUMENTS\n"), vec!["arguments", "slash_name"]);
    assert_eq!(t("Use $1 and $9\n"), vec!["arguments", "slash_name"]);
    assert_eq!(t("Today: !`date`\n"), vec!["shell_lines", "slash_name"]);
    assert_eq!(t("See @src/main.rs now\n"), vec!["file_refs", "slash_name"]);
    assert_eq!(t("@notes.md first\n"), vec!["file_refs", "slash_name"]);
    // An e-mail address or a lone @ is not a file reference.
    assert_eq!(t("mail a@b.com or @ alone\n"), vec!["slash_name"]);
    assert_eq!(
        t("---\ncolor: red\nhooks: x\n---\nx\n"),
        vec!["other_settings", "slash_name"]
    );
    let (_, l) = write(codex_command_skill(
        &src("p", "c", "---\ncolor: red\nhooks: x\n---\nx\n"),
        h.path(),
    ));
    let o = l.iter().find(|l| l.code == "other_settings").unwrap();
    assert_eq!(o.detail.as_deref(), Some("color, hooks"));
}

#[test]
fn command_description_falls_back_to_first_line_and_is_cut() {
    let h = home();
    let (out, _) = write(codex_command_skill(
        &src("p", "c", "\n\n  First line here.\nSecond.\n"),
        h.path(),
    ));
    let Output::Dir { files, .. } = out else {
        panic!()
    };
    assert_yaml_front(
        &files[0].1,
        &[(
            "description",
            "First line here. (The /c command of the p plugin.)",
        )],
    );
    let long = format!("---\ndescription: {}\n---\nx\n", "d".repeat(2000));
    let (out, _) = write(codex_command_skill(&src("p", "c", &long), h.path()));
    let Output::Dir { files, .. } = out else {
        panic!()
    };
    let p = translate::parse(std::str::from_utf8(&files[0].1).unwrap());
    assert_eq!(
        p.front["description"].as_str().unwrap().chars().count(),
        1024
    );
}

#[test]
fn losses_do_not_depend_on_plugin_root() {
    let h = home();
    let text = "Run !`${CLAUDE_PLUGIN_ROOT}/x.sh` and ${CLAUDE_PLUGIN_DATA}\n";
    let a = write(codex_command_skill(&src("p", "c", text), h.path())).1;
    let mut s = src("p", "c", text);
    s.plugin_root = "/a/very different/real/path";
    let b = write(codex_command_skill(&s, h.path())).1;
    assert_eq!(a, b);
}

#[test]
fn agent_without_bash_turns_shell_off_with_bash_does_not() {
    let h = home();
    let agent = |tools: &str| {
        let text = format!("---\nname: a\ntools: {tools}\n---\nx\n");
        let (out, l) = write(codex_agent_toml(&src("p", "a", &text), h.path()));
        let Output::File { bytes, .. } = out else {
            panic!()
        };
        (String::from_utf8(bytes).unwrap(), l)
    };
    let (t, l) = agent("Read, Grep");
    assert!(t.contains("[features]\nshell_tool = false"), "{t}");
    assert_eq!(l[0].detail.as_deref(), Some("shell turned off"));
    for tools in ["Read, Bash", "Bash(git add:*), Read"] {
        let (t, l) = agent(tools);
        assert!(!t.contains("features"), "{t}");
        assert_eq!(l[0].code, "tool_list");
        assert_eq!(l[0].detail.as_deref(), Some("can use every tool"));
    }
    // No `tools` key: nothing is limited, nothing is lost.
    let (out, l) = write(codex_agent_toml(&src("p", "a", "x\n"), h.path()));
    let Output::File { bytes, .. } = out else {
        panic!()
    };
    assert!(!String::from_utf8(bytes).unwrap().contains("features"));
    assert!(l.is_empty());
}

#[test]
fn agent_defaults_and_losses() {
    let h = home();
    let (out, l) = write(codex_agent_toml(
        &src(
            "writing",
            "helper",
            "---\nmodel: opus\ncolor: red\n---\nHelp.\n",
        ),
        h.path(),
    ));
    let Output::File { path, bytes } = out else {
        panic!()
    };
    assert_eq!(path, h.path().join(".codex/agents/helper.toml"));
    assert_toml_round_trip(
        &bytes,
        &[
            ("name", "helper"),
            ("description", "The helper agent of the writing plugin."),
        ],
    );
    assert_eq!(codes(&l), vec!["model", "other_settings"]);
}

#[test]
fn agent_body_with_triple_quotes_round_trips() {
    let h = home();
    let body = "Say \"\"\"hi\"\"\" and '''yo''' with a \\ backslash.\nSecond line\twith tab.\n";
    let text = format!("---\nname: q\n---\n{body}");
    let (out, _) = write(codex_agent_toml(&src("p", "q", &text), h.path()));
    let Output::File { bytes, .. } = out else {
        panic!()
    };
    assert_toml_round_trip(&bytes, &[("developer_instructions", body)]);
}

#[test]
fn invalid_names_are_skipped() {
    let h = home();
    assert_eq!(
        skip(codex_command_skill(&src("p", "../x", "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(codex_command_skill(&src(".p", "x", "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(codex_agent_toml(
            &src("p", "a", "---\nname: bad name\n---\nx\n"),
            h.path()
        )),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(codex_agent_toml(&src("p", "-lead", "x"), h.path())),
        SkipReason::InvalidName
    );
    let long = "a".repeat(65);
    assert_eq!(
        skip(codex_agent_toml(&src("p", &long, "x"), h.path())),
        SkipReason::InvalidName
    );
    assert!(matches!(
        codex_agent_toml(&src("p", &"a".repeat(64), "x"), h.path()),
        Translation::Write { .. }
    ));
}

#[test]
fn agent_name_taken_by_another_file_name_field() {
    let h = home();
    let dir = h.path().join(".codex/agents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("mine.toml"),
        "name = \"reviewer\"\ndescription = \"d\"\ndeveloper_instructions = \"x\"\n",
    )
    .unwrap();
    fs::write(dir.join("broken.toml"), "name = [").unwrap();
    let (out, _) = write(codex_agent_toml(
        &src("p", "reviewer", "---\nname: reviewer\n---\nx\n"),
        h.path(),
    ));
    assert!(CODEX.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    let (other, _) = write(codex_agent_toml(&src("p", "other", "x"), h.path()));
    assert!(!CODEX.name_taken(h.path(), &other, PartKind::Agent, "other"));
    // The target file itself counts, whatever it holds.
    fs::write(dir.join("other.toml"), "garbage [").unwrap();
    assert!(CODEX.name_taken(h.path(), &other, PartKind::Agent, "other"));
}

#[test]
fn command_skill_name_taken_by_existing_skill_folder() {
    let h = home();
    let (out, _) = write(codex_command_skill(&src("writing", "edit", "x"), h.path()));
    assert!(!CODEX.name_taken(h.path(), &out, PartKind::Command, "edit"));
    fs::create_dir_all(h.path().join(".agents/skills/writing-edit")).unwrap();
    assert!(CODEX.name_taken(h.path(), &out, PartKind::Command, "edit"));
}

#[test]
fn target_dirs_are_the_four_folders() {
    let h = Path::new("/H");
    assert_eq!(
        CODEX.target_dirs(h, "p"),
        vec![
            h.join(".codex"),
            h.join(".codex/agents"),
            h.join(".agents"),
            h.join(".agents/skills")
        ]
    );
    assert_eq!(CODEX_DOCS_CHECKED, "2026-12-07");
}

#[test]
fn disallowed_bash_turns_shell_off_patterns_do_not() {
    let h = home();
    let agent = |extra: &str| {
        let text = format!("---\nname: a\n{extra}\n---\nx\n");
        let (out, l) = write(codex_agent_toml(&src("p", "a", &text), h.path()));
        let Output::File { bytes, .. } = out else {
            panic!()
        };
        (String::from_utf8(bytes).unwrap(), l)
    };
    let (t, l) = agent("disallowedTools: Write, Bash");
    assert!(t.contains("[features]\nshell_tool = false"), "{t}");
    assert_eq!(codes(&l), vec!["tool_list"]);
    assert_eq!(l[0].detail.as_deref(), Some("shell turned off"));
    let (t, l) = agent("disallowedTools:\n  - Bash\n  - Edit");
    assert!(t.contains("shell_tool = false"), "{t}");
    assert_eq!(l[0].detail.as_deref(), Some("shell turned off"));
    // A pattern is not a full ban: nothing is expressed.
    let (t, l) = agent("disallowedTools: Bash(rm:*), Edit");
    assert!(!t.contains("features"), "{t}");
    assert_eq!(codes(&l), vec!["tool_list"]);
    assert_eq!(l[0].detail.as_deref(), Some("can use every tool"));
    // Both keys: one loss only.
    let (t, l) = agent("tools: Read, Bash\ndisallowedTools: Bash");
    assert!(t.contains("shell_tool = false"), "{t}");
    assert_eq!(codes(&l), vec!["tool_list"]);
    assert_eq!(l[0].detail.as_deref(), Some("shell turned off"));
    let (t, l) = agent("tools: Read, Bash\ndisallowedTools: Edit");
    assert!(!t.contains("features"), "{t}");
    assert_eq!(codes(&l), vec!["tool_list"]);
    assert_eq!(l[0].detail.as_deref(), Some("can use every tool"));
}

#[test]
fn model_inherit_is_not_a_loss() {
    let h = home();
    let (_, l) = write(codex_command_skill(
        &src("p", "c", "---\nmodel: inherit\n---\nx\n"),
        h.path(),
    ));
    assert_eq!(codes(&l), vec!["slash_name"]);
    let (_, l) = write(codex_agent_toml(
        &src("p", "a", "---\nmodel: inherit\n---\nx\n"),
        h.path(),
    ));
    assert!(l.is_empty());
    let (_, l) = write(codex_agent_toml(
        &src("p", "a", "---\nmodel: haiku\n---\nx\n"),
        h.path(),
    ));
    assert_eq!(codes(&l), vec!["model"]);
}

#[test]
fn long_command_slug_is_invalid_name() {
    let h = home();
    let name = "c".repeat(60);
    assert_eq!(
        skip(codex_command_skill(&src("plugin", &name, "x"), h.path())),
        SkipReason::InvalidName
    );
    // Exactly 64 is fine.
    let name = "c".repeat(64 - "plugin-".len());
    assert!(matches!(
        codex_command_skill(&src("plugin", &name, "x"), h.path()),
        Translation::Write { .. }
    ));
}

#[test]
fn crlf_and_bom_input_gets_the_full_loss_list() {
    let h = home();
    let text = "\u{feff}---\r\nmodel: opus\r\nallowed-tools: Bash\r\n---\r\nx\r\n";
    let (out, losses) = write(codex_command_skill(&src("p", "c", text), h.path()));
    assert_eq!(codes(&losses), vec!["model", "slash_name", "tool_limits"]);
    let Output::Dir { files, .. } = out else {
        panic!("a folder")
    };
    assert!(String::from_utf8(files[0].1.clone())
        .unwrap()
        .ends_with("---\nx\n"));
}

#[test]
fn unreadable_tools_list_keeps_the_shell_off() {
    let h = home();
    let text = "---\nname: a\ntools: [Read, {Bash: x}]\n---\nx\n";
    let (out, losses) = write(codex_agent_toml(&src("p", "a", text), h.path()));
    let Output::File { bytes, .. } = out else {
        panic!("a file")
    };
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("shell_tool = false"));
    assert_eq!(losses[0].detail.as_deref(), Some("shell turned off"));
}

#[test]
fn oversized_agent_file_is_not_read() {
    let h = home();
    let dir = h.path().join(".codex/agents");
    fs::create_dir_all(&dir).unwrap();
    let mut big = String::from("name = \"reviewer\"\n# ");
    big.push_str(&"x".repeat(translate::MAX_SOURCE_BYTES as usize));
    fs::write(dir.join("big.toml"), big).unwrap();
    let (out, _) = write(codex_agent_toml(
        &src("p", "reviewer", "---\nname: reviewer\n---\nx\n"),
        h.path(),
    ));
    assert!(!CODEX.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
}

#[test]
fn command_slug_is_cut_by_bytes() {
    let h = home();
    let name = "\u{1d11e}".repeat(15); // 15 chars, 60 bytes; slug 62+ bytes with plugin
    assert_eq!(
        skip(codex_command_skill(&src("plugin", &name, "x"), h.path())),
        SkipReason::InvalidName
    );
}

mod through_the_engine {
    use super::*;
    use crate::market::adapters::parts::{apply_parts, PartsCtx, PartsHooks, PartsPlanner};
    use crate::market::adapters::{ClientPlanner, CreatedLedger, PartDelivery, PlanCtx};
    use crate::market::plugin::{FilePart, PluginDescription};
    use std::collections::BTreeSet;

    fn desc() -> PluginDescription {
        PluginDescription {
            item_id: "market:Owner/Repo:plugin:w".into(),
            name: "w".into(),
            description: None,
            version: "1.0.0".into(),
            repo: "Owner/Repo".into(),
            commit: "c".into(),
            folder: "plugins/w".into(),
            skills: Vec::new(),
            commands: Vec::new(),
            agents: vec!["code-review".into()],
            command_files: Vec::new(),
            agent_files: vec![FilePart {
                name: "code-review".into(),
                dest: "agents/code-review.md".into(),
            }],
            command_dupes: Vec::new(),
            agent_dupes: Vec::new(),
            hooks: Vec::new(),
            mcp_servers: Vec::new(),
            lsp_servers: Vec::new(),
            also_runs: Vec::new(),
            manifests: vec!["claude".into()],
            entry: Default::default(),
            mcp_defs: Vec::new(),
            hook_sources: Vec::new(),
            unreadable: Vec::new(),
            files: Vec::new(),
        }
    }

    struct Env {
        home: tempfile::TempDir,
        data: tempfile::TempDir,
        tree: tempfile::TempDir,
    }

    fn env() -> Env {
        let e = Env {
            home: home(),
            data: tempfile::tempdir().unwrap(),
            tree: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(e.home.path().join(".codex/agents")).unwrap();
        fs::create_dir_all(e.tree.path().join("agents")).unwrap();
        // The file stem is `code-review`; the agent calls itself `reviewer`.
        fs::write(
            e.tree.path().join("agents/code-review.md"),
            "---\nname: reviewer\n---\nReview.\n",
        )
        .unwrap();
        e
    }

    fn plan(e: &Env, d: &PluginDescription) -> crate::market::adapters::ClientPlan {
        PartsPlanner(&CODEX).plan(
            d,
            &PlanCtx {
                home: e.home.path(),
                shared_taken: &BTreeSet::new(),
                owned_marketplaces: &BTreeSet::new(),
                installed: None,
                source: Some(e.tree.path()),
                store_root: None,
                other_config: &[],
            },
        )
    }

    fn apply(
        e: &Env,
        d: &PluginDescription,
        p: &crate::market::adapters::ClientPlan,
    ) -> crate::market::adapters::ClientRecord {
        let ledger = CreatedLedger::default();
        let ctx = PartsCtx {
            home: e.home.path(),
            data_root: e.data.path(),
            tree: e.tree.path(),
            ledger: &ledger,
            hooks: &PartsHooks::real(),
        };
        apply_parts(&ctx, &CODEX, d, p, &mut |_, _| Ok(()))
            .unwrap()
            .0
    }

    fn agent_part(p: &crate::market::adapters::ClientPlan) -> &crate::market::adapters::PartPlan {
        p.parts.iter().find(|x| x.kind == PartKind::Agent).unwrap()
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn a_user_agent_with_the_frontmatter_name_is_a_clash_at_plan_and_write() {
        let e = env();
        let d = desc();
        let p = plan(&e, &d);
        assert_eq!(agent_part(&p).delivery, PartDelivery::Translated);
        assert_eq!(
            agent_part(&p).path.as_deref(),
            Some("~/.codex/agents/reviewer.toml")
        );
        // Appears after the plan: the write still sees it.
        fs::write(
            e.home.path().join(".codex/agents/mine.toml"),
            "name = \"reviewer\"\ndescription = \"d\"\ndeveloper_instructions = \"x\"\n",
        )
        .unwrap();
        let rec = apply(&e, &d, &p);
        assert!(!e.home.path().join(".codex/agents/reviewer.toml").exists());
        assert!(rec
            .skipped
            .iter()
            .any(|s| s.name == "code-review" && s.reason == Some(SkipReason::NameTaken)));
        // And a fresh plan says the same.
        assert_eq!(
            agent_part(&plan(&e, &d)).reason,
            Some(SkipReason::NameTaken)
        );
    }

    #[test]
    fn a_user_agent_named_like_the_file_stem_is_not_a_clash() {
        let e = env();
        let d = desc();
        fs::write(
            e.home.path().join(".codex/agents/other.toml"),
            "name = \"code-review\"\ndescription = \"d\"\ndeveloper_instructions = \"x\"\n",
        )
        .unwrap();
        let p = plan(&e, &d);
        assert_eq!(agent_part(&p).delivery, PartDelivery::Translated);
        let rec = apply(&e, &d, &p);
        assert!(e.home.path().join(".codex/agents/reviewer.toml").exists());
        assert!(rec.skipped.is_empty(), "{:?}", rec.skipped);
    }
    #[test]
    fn two_agents_that_resolve_to_one_file_are_not_both_planned() {
        let e = env();
        fs::write(
            e.tree.path().join("agents/a.md"),
            "---\nname: b\n---\nA says it is b.\n",
        )
        .unwrap();
        fs::write(e.tree.path().join("agents/b.md"), "B.\n").unwrap();
        let mut d = desc();
        d.agents = vec!["a".into(), "b".into()];
        d.agent_files = ["a", "b"]
            .iter()
            .map(|n| FilePart {
                name: n.to_string(),
                dest: format!("agents/{n}.md"),
            })
            .collect();
        let p = plan(&e, &d);
        let part = |n: &str| p.parts.iter().find(|x| x.name == n).unwrap();
        assert_eq!(part("a").delivery, PartDelivery::Translated);
        assert_eq!(part("b").delivery, PartDelivery::Skipped);
        assert_eq!(
            part("b").reason,
            Some(crate::market::adapters::SkipReason::NameTaken)
        );
        assert_eq!(part("b").note.as_deref(), Some("same file as agent:a"));
        // Install and update give one record entry for the path.
        let hooks = PartsHooks::real();
        let ledger = CreatedLedger::default();
        let ctx = PartsCtx {
            home: e.home.path(),
            data_root: e.data.path(),
            tree: e.tree.path(),
            ledger: &ledger,
            hooks: &hooks,
        };
        let (rec, _) = apply_parts(&ctx, &CODEX, &d, &p, &mut |_, _| Ok(())).unwrap();
        assert_eq!(rec.files.len(), 1);
        assert!(e.home.path().join(".codex/agents/b.toml").exists());
    }

    #[test]
    fn a_command_slug_equal_to_the_plugins_own_skill_is_name_taken() {
        use crate::market::plugin::SkillPart;
        let e = env();
        fs::create_dir_all(e.tree.path().join("commands")).unwrap();
        fs::write(e.tree.path().join("commands/edit.md"), "Edit.\n").unwrap();
        let mut d = desc();
        d.agents.clear();
        d.agent_files.clear();
        d.commands = vec!["edit".into()];
        d.command_files = vec![FilePart {
            name: "edit".into(),
            dest: "commands/edit.md".into(),
        }];
        d.skills = vec![SkillPart {
            name: "w-edit".into(),
            path: "plugins/w/skills/w-edit".into(),
            dest: "skills/w-edit".into(),
        }];
        let p = plan(&e, &d);
        let cmd = p.parts.iter().find(|x| x.name == "edit").unwrap();
        assert_eq!(cmd.delivery, PartDelivery::Skipped);
        assert_eq!(cmd.note.as_deref(), Some("same file as skill:w-edit"));
        // Case differences count too.
        d.skills[0].name = "W-Edit".into();
        let p = plan(&e, &d);
        assert_eq!(
            p.parts.iter().find(|x| x.name == "edit").unwrap().delivery,
            PartDelivery::Skipped
        );
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn a_linked_user_toml_agent_is_seen_as_a_clash() {
        let e = env();
        let real = e.home.path().join("dotfiles.toml");
        fs::write(
            &real,
            "name = \"reviewer\"\ndescription = \"d\"\ndeveloper_instructions = \"x\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, e.home.path().join(".codex/agents/mine.toml")).unwrap();
        let p = plan(&e, &desc());
        let part = p.parts.iter().find(|x| x.name == "code-review").unwrap();
        assert_eq!(part.delivery, PartDelivery::Skipped);
    }
}

#[test]
fn every_command_says_its_skill_is_visible_to_other_clients() {
    let h = home();
    for text in ["Do it.\n", "---\ndescription: d\n---\nx\n"] {
        let (_, losses) = write(codex_command_skill(&src("p", "c", text), h.path()));
        let l = losses
            .iter()
            .find(|l| l.code == "shared_skill_visible")
            .unwrap();
        assert_eq!(l.detail, None);
    }
    // Agents are Codex-only files: no such loss.
    let (_, l) = write(codex_agent_toml(&src("p", "a", "x\n"), h.path()));
    assert!(!l.iter().any(|l| l.code == "shared_skill_visible"));
}

#[test]
fn loosely_written_frontmatter_still_applies_the_tool_limit() {
    let h = home();
    // A plain scalar holding ": " is not valid YAML, but Claude Code reads it.
    let text =
        "---\ndescription: Use this agent when: the user asks\ntools: Read, Grep\n---\nBody\n";
    let (out, losses) = write(codex_agent_toml(&src("p", "a", text), h.path()));
    let Output::File { bytes, .. } = out else {
        panic!("a file")
    };
    let doc: toml_edit::DocumentMut = String::from_utf8(bytes).unwrap().parse().unwrap();
    assert_eq!(doc["features"]["shell_tool"].as_bool(), Some(false));
    assert_eq!(
        doc["description"].as_str(),
        Some("Use this agent when: the user asks")
    );
    assert_eq!(doc["developer_instructions"].as_str(), Some("Body\n"));
    assert!(losses.iter().any(|l| l.code == "settings_loose"));
    // A block that yields no setting at all: agents are skipped, commands are
    // written with the block stripped and a loss.
    let bad = "---\n: : [\n---\nBody\n";
    match codex_agent_toml(&src("p", "a", bad), h.path()) {
        Translation::Skip { reason, note } => {
            assert_eq!(reason, SkipReason::Unreadable);
            assert_eq!(note.as_deref(), Some("its settings could not be read"));
        }
        _ => panic!("skipped"),
    }
    let (out, losses) = write(codex_command_skill(&src("p", "c", bad), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
    let Output::Dir { files, .. } = out else {
        panic!("a folder")
    };
    let md = String::from_utf8(files[0].1.clone()).unwrap();
    assert!(md.ends_with("---\nBody\n"), "{md}");
    assert!(!md.contains(": : ["));
}

#[test]
fn lenient_tool_key_spellings_still_limit_a_codex_agent() {
    let h = home();
    for line in [
        "disallowedTools : Bash",
        "\"disallowedTools\": Bash",
        "'disallowedTools': Bash # no shell",
    ] {
        let text = format!("---\nname: a\ndescription: Use when: x\n{line}\n---\nx\n");
        let (out, losses) = write(codex_agent_toml(&src("p", "a", &text), h.path()));
        let Output::File { bytes, .. } = out else {
            panic!("a file")
        };
        assert!(
            String::from_utf8(bytes)
                .unwrap()
                .contains("shell_tool = false"),
            "{line}"
        );
        assert!(losses.iter().any(|l| l.code == "settings_loose"));
    }
}

#[test]
fn lenient_duplicate_tool_key_skips_a_codex_agent_and_flags_a_command() {
    let h = home();
    let text =
        "---\ndescription: Use when: x\ndisallowedTools: Bash\ndisallowedTools: Edit\n---\nx\n";
    match codex_agent_toml(&src("p", "a", text), h.path()) {
        Translation::Skip { reason, note } => {
            assert_eq!(reason, SkipReason::Unreadable);
            assert_eq!(note.as_deref(), Some("its settings could not be read"));
        }
        _ => panic!("skipped"),
    }
    let text = "---\ndescription: Use when: x\nallowed-tools: Read\nallowed-tools: Bash\n---\nx\n";
    let (_, losses) = write(codex_command_skill(&src("p", "c", text), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
    assert!(losses.iter().any(|l| l.code == "tool_limits"));
    // An unclosed fence: agent skipped, command written with the loss.
    let text = "---\ndisallowedTools: Bash\nBody\n";
    assert!(matches!(
        codex_agent_toml(&src("p", "a", text), h.path()),
        Translation::Skip {
            reason: SkipReason::Unreadable,
            ..
        }
    ));
    let (_, losses) = write(codex_command_skill(&src("p", "c", text), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
}

#[test]
fn continuation_and_intervening_lines_skip_a_codex_agent() {
    let h = home();
    for block in [
        "disallowedTools:\n  Bash # no shell\n",
        "tools:\n- Read\nmy notes: see below\n- Bash\n",
        "name: a\n tools: Read\n",
    ] {
        let text = format!("---\ndescription: Use when: x\n{block}---\nx\n");
        match codex_agent_toml(&src("p", "a", &text), h.path()) {
            Translation::Skip { reason, note } => {
                assert_eq!(reason, SkipReason::Unreadable, "{block}");
                assert_eq!(note.as_deref(), Some("its settings could not be read"));
            }
            _ => panic!("{block} was written"),
        }
    }
    // An unclosed fence on a command reports the tool limit too.
    let text = "---\ntools: Read\nBody\n";
    let (_, losses) = write(codex_command_skill(&src("p", "c", text), h.path()));
    assert!(losses.iter().any(|l| l.code == "settings_unreadable"));
    assert!(losses.iter().any(|l| l.code == "tool_limits"));
}

/// MCP servers and hooks, as translations and through the config engine.
mod config_parts_codex {
    use super::*;
    use crate::market::adapters::config_parts::{
        apply_config, plan_config, translate_config, ConfigHooks, ConfigTranslation,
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
        codex_mcp(h.path(), "w", &def(name, config), STORE)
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

    fn desc(servers: Vec<McpDef>, sources: Vec<HookSource>) -> PluginDescription {
        let events: Vec<String> = sources
            .iter()
            .filter_map(|s| s.value.as_object())
            .flat_map(|m| m.keys().cloned())
            .collect();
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

    fn claude(value: Value) -> Vec<HookSource> {
        vec![src(HookOrigin::Claude, value)]
    }

    fn plan(h: &tempfile::TempDir, d: &PluginDescription) -> ClientPlan {
        // Codex is on this Mac when `~/.codex` exists.
        fs::create_dir_all(h.path().join(".codex")).unwrap();
        PartsPlanner(&CODEX).plan(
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

    /// Plan and write the config parts; returns the plan.
    fn install(h: &tempfile::TempDir, d: &PluginDescription) -> ClientPlan {
        let p = plan(h, d);
        let outs = translate_config(&CODEX, h.path(), d, &p, STORE);
        let mut rec = ClientRecord {
            client: ClientId::Codex,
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
        };
        let mut ledger = CreatedLedger::default();
        apply_config(
            &crate::market::adapters::config_parts::ConfigCtx {
                home: h.path(),
                key: KEY,
                hooks: &ConfigHooks::real(),
            },
            &CODEX,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        p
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

    #[test]
    fn codex_contract_mcp_block() {
        let h = home();
        let d = desc(
            vec![def(
                "supermemory",
                json!({
                    "command": "node",
                    "args": ["${CLAUDE_PLUGIN_ROOT}/hooks/mcp-proxy.js", "--quiet"],
                    "env": {"SUPERMEMORY_API_KEY": "${SUPERMEMORY_API_KEY}", "MODE": "plugin"}
                }),
            )],
            Vec::new(),
        );
        let p = install(&h, &d);
        let m = part(&p, PartKind::McpServer, "supermemory");
        assert_eq!(
            m.delivery,
            PartDelivery::Config,
            "{:?} {:?}",
            m.reason,
            m.note
        );
        let text = read(&h, ".codex/config.toml");
        assert_eq!(
            text,
            "# >>> scenery plugin w@scn-o-r >>>\n# Added by Scenery with this plugin; Scenery removes it with the plugin.\n[mcp_servers.w-supermemory]\ncommand = \"node\"\nargs = [\"/D/market/plugins/scn-o-r/w/hooks/mcp-proxy.js\", \"--quiet\"]\nenv = { MODE = \"plugin\" }\nenv_vars = [\"SUPERMEMORY_API_KEY\"]\n# <<< scenery plugin w@scn-o-r <<<\n"
        );
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        let t = &doc["mcp_servers"]["w-supermemory"];
        assert_eq!(t["command"].as_str(), Some("node"));
        assert_eq!(
            t["args"][0].as_str().unwrap(),
            format!("{STORE}/hooks/mcp-proxy.js")
        );
    }

    #[test]
    fn env_reference_becomes_env_vars_and_others_skip() {
        let h = home();
        let (outs, key, losses) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "env": {"A": "${A}", "B": "plain"}}),
        ));
        assert_eq!(key.as_deref(), Some("w-s"));
        assert!(losses.is_empty());
        let ConfigOut::Table { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(value["env_vars"][0].as_str(), Some("A"));
        assert!(value["env"].to_string().contains("B"));
        assert!(!value["env"].to_string().contains("A"));
        // Any other use of a variable is a skip.
        for cfg in [
            json!({"command": "x", "env": {"A": "pre-${A}"}}),
            json!({"command": "x", "env": {"A": "${B}"}}),
            json!({"command": "x", "args": ["${HOME}/y"]}),
            json!({"command": "x", "args": ["${HOME:-/tmp}"]}),
            json!({"url": "https://x", "headers": {"Authorization": "Bearer ${TOKEN}"}}),
        ] {
            let (r, note) = skipped(mcp(&h, "s", cfg));
            assert_eq!(r, SkipReason::Variables);
            assert!(note.contains("${"), "{note}");
        }
    }

    #[test]
    fn plugin_data_variable_skips_the_server() {
        let h = home();
        for cfg in [
            json!({"command": "x", "args": ["${CLAUDE_PLUGIN_DATA}/db"]}),
            json!({"command": "x", "env": {"D": "${CLAUDE_PLUGIN_DATA}"}}),
            json!({"command": "x", "args": ["${user_config.KEY}"]}),
        ] {
            let (r, note) = skipped(mcp(&h, "s", cfg));
            assert_eq!(r, SkipReason::Variables);
            assert!(note.contains("CLAUDE_PLUGIN_DATA") || note.contains("user_config"));
        }
    }

    #[test]
    fn sse_server_is_not_supported() {
        let h = home();
        for ty in ["sse", "ws"] {
            let (r, note) = skipped(mcp(&h, "s", json!({"type": ty, "url": "https://x/sse"})));
            assert_eq!(r, SkipReason::NoClientSupport);
            assert!(note.contains("streamable HTTP only"));
        }
        // Streamable HTTP is written, headers become http_headers, other keys are a loss.
        let (outs, _, losses) = written(mcp(
            &h,
            "s",
            json!({"type": "http", "url": "https://x/mcp", "headers": {"X-A": "1"},
                   "headersHelper": "h.sh", "oauth": {"clientId": "c"}}),
        ));
        let ConfigOut::Table { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(value["url"].as_str(), Some("https://x/mcp"));
        assert!(value["http_headers"].to_string().contains("X-A"));
        assert_eq!(
            losses,
            vec![Loss {
                code: "other_settings".into(),
                detail: Some("headersHelper, oauth".into())
            }]
        );
    }

    #[test]
    fn codex_mcp_name_taken_by_header_or_dotted_key() {
        let d = desc(vec![def("s", json!({"command": "x"}))], Vec::new());
        for existing in [
            "[mcp_servers.w-s]\ncommand = \"mine\"\n",
            "[mcp_servers]\nw-s.command = \"mine\"\n",
            "mcp_servers.w-s.command = \"mine\"\n",
        ] {
            let h = home();
            fs::create_dir_all(h.path().join(".codex")).unwrap();
            fs::write(h.path().join(".codex/config.toml"), existing).unwrap();
            let p = plan(&h, &d);
            let m = part(&p, PartKind::McpServer, "s");
            assert_eq!(m.reason, Some(SkipReason::NameTaken), "{existing}");
            assert_eq!(m.key.as_deref(), Some("w-s"));
            assert_eq!(read(&h, ".codex/config.toml"), existing);
        }
        // `plan_config` is what the planner runs; it must agree.
        let h = home();
        let parts = plan_config(&CODEX, h.path(), &d, STORE, None, &[]).parts;
        assert_eq!(parts[0].delivery, PartDelivery::Config);
    }

    #[test]
    fn codex_contract_hooks_json() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(json!({
                "SessionStart": [{"hooks": [{"type": "command", "command": "echo hi", "timeout": 5}]}],
                "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command",
                    "command": "node ${CLAUDE_PLUGIN_ROOT}/guard.js"}]}]
            })),
        );
        install(&h, &d);
        let text = read(&h, ".codex/hooks.json");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            json!({"hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": "echo hi", "timeout": 5}]}],
                "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command",
                    "command": "node \"/D/market/plugins/scn-o-r/w\"/guard.js"}]}]
            }})
        );
        // The engine writes a created file whole; serde_json orders object keys
        // alphabetically, which the JSON reader does not care about.
        assert_eq!(
            text,
            "{\n  \"hooks\": {\"SessionStart\":[{\"hooks\":[{\"command\":\"echo hi\",\"timeout\":5,\"type\":\"command\"}]}],\"PreToolUse\":[{\"hooks\":[{\"command\":\"node \\\"/D/market/plugins/scn-o-r/w\\\"/guard.js\",\"type\":\"command\"}],\"matcher\":\"Bash\"}]}\n}\n"
        );
    }

    #[test]
    fn hook_command_root_is_quoted() {
        let h = home();
        let src =
            |c: &str| claude(json!({"Stop": [{"hooks": [{"type": "command", "command": c}]}]}));
        let cmd = |c: &str| -> String {
            let d = desc(Vec::new(), src(c));
            let (_, t, _) = codex_hooks(h.path(), &d, STORE).remove(0);
            let (outs, _, _) = written(t);
            let ConfigOut::Element { value, .. } = &outs[0] else {
                panic!()
            };
            value["hooks"][0]["command"].as_str().unwrap().to_string()
        };
        assert_eq!(
            cmd("node \"${CLAUDE_PLUGIN_ROOT}/a.js\""),
            format!("node \"{STORE}/a.js\"")
        );
        assert_eq!(
            cmd("node ${CLAUDE_PLUGIN_ROOT}/a.js"),
            format!("node \"{STORE}\"/a.js")
        );
        assert_eq!(cmd("echo plain"), "echo plain");
    }

    #[test]
    fn unknown_event_prompt_type_and_exec_form_are_skipped() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(json!({
                "Notification": [{"hooks": [{"type": "command", "command": "x"}]}],
                "Stop": [{"hooks": [{"type": "prompt", "prompt": "is it done?"}]}],
                "SessionEnd": [{"hooks": [{"type": "command", "args": ["a", "b"]}]}],
                "PreCompact": [{"hooks": [{"type": "command", "command": "echo ${CLAUDE_PLUGIN_DATA}/x"}]}],
                "PostCompact": [{"hooks": [{"type": "command", "command": "echo $(date) ${CLAUDE_PLUGIN_ROOT}"}]}]
            })),
        );
        let r = codex_hooks(h.path(), &d, STORE);
        let by = |e: &str| skipped(r.iter().find(|(n, _, _)| n == e).unwrap().1.clone());
        assert_eq!(by("Notification").0, SkipReason::NoClientSupport);
        assert_eq!(by("Stop").0, SkipReason::NoClientSupport);
        assert_eq!(by("SessionEnd").0, SkipReason::NoClientSupport);
        let (reason, note) = by("PreCompact");
        assert_eq!(reason, SkipReason::Variables);
        assert!(note.contains("CLAUDE_PLUGIN_DATA"));
        assert_eq!(by("PostCompact").0, SkipReason::Variables);
    }

    fn first_element(t: ConfigTranslation) -> (Value, Vec<Loss>) {
        let (outs, _, losses) = written(t);
        let ConfigOut::Element { value, .. } = &outs[0] else {
            panic!()
        };
        (value.clone(), losses)
    }

    #[test]
    fn async_is_carried_status_message_and_other_keys_are_a_loss() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(
                json!({"Stop": [{"hooks": [{"type": "command", "command": "x",
                "async": true, "statusMessage": "s", "if": "Bash(git *)", "shell": "bash",
                "timeout": "30"}]}]}),
            ),
        );
        let (_, t, _) = codex_hooks(h.path(), &d, STORE).remove(0);
        let (value, losses) = first_element(t);
        assert_eq!(value["hooks"][0]["async"], json!(true));
        assert!(value["hooks"][0].get("statusMessage").is_none());
        assert!(value["hooks"][0].get("timeout").is_none());
        assert_eq!(losses.len(), 1);
        let d = losses[0].detail.clone().unwrap();
        assert!(d.contains("if (without it the hook runs more often"), "{d}");
        assert!(
            d.contains("shell") && d.contains("timeout (not a number)"),
            "{d}"
        );
        assert!(d.contains("statusMessage") && !d.contains("async"), "{d}");
    }

    #[test]
    fn partly_skipped_group_writes_the_rest_and_no_empty_group() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(json!({
                "Stop": [
                    {"matcher": "Read", "hooks": [{"type": "prompt", "prompt": "${CLAUDE_PLUGIN_DATA}"}]},
                    {"hooks": [{"type": "prompt", "prompt": "p"}, {"type": "command", "command": "ok"},
                               {"type": "command", "args": ["a"]}]}
                ]
            })),
        );
        let (_, t, _) = codex_hooks(h.path(), &d, STORE).remove(0);
        let (outs, _, losses) = written(t);
        assert_eq!(outs.len(), 1, "no group for the all-skipped one");
        let ConfigOut::Element { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(value["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(value["hooks"][0]["command"], json!("ok"));
        // The skipped group's matcher is not reported.
        assert_eq!(losses.len(), 1);
        assert_eq!(losses[0].code, "other_settings");
        assert!(losses[0].detail.as_ref().unwrap().contains("prompt hooks"));
    }

    #[test]
    fn a_skipped_handler_variable_does_not_skip_the_kept_handlers() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(json!({"Stop": [{"hooks": [
                {"type": "prompt", "prompt": "${CLAUDE_PLUGIN_DATA}"},
                {"type": "command", "command": "ok"}]}]})),
        );
        let (_, t, _) = codex_hooks(h.path(), &d, STORE).remove(0);
        let (value, _) = first_element(t);
        assert_eq!(value["hooks"][0]["command"], json!("ok"));
    }

    #[test]
    fn matcher_tokens_are_whole_names() {
        let h = home();
        let loss = |m: &str| -> Vec<Loss> {
            let d = desc(
                Vec::new(),
                claude(
                    json!({"PreToolUse": [{"matcher": m, "hooks": [{"type": "command", "command": "x"}]}]}),
                ),
            );
            written(codex_hooks(h.path(), &d, STORE).remove(0).1).2
        };
        assert!(loss("ReadFoo").is_empty());
        assert!(loss(".*").is_empty());
        assert!(loss("mcp__x__Read").is_empty());
        assert_eq!(loss("Bash|Read")[0].detail.as_deref(), Some("Read"));
    }

    #[test]
    fn matcher_naming_missing_tools_is_a_loss() {
        let h = home();
        let d = desc(
            Vec::new(),
            claude(json!({
                "PreToolUse": [{"matcher": "Read|Grep", "hooks": [{"type": "command", "command": "x"}]}],
                "PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "x"}]}]
            })),
        );
        let r = codex_hooks(h.path(), &d, STORE);
        let losses = |e: &str| written(r.iter().find(|(n, _, _)| n == e).unwrap().1.clone()).2;
        assert_eq!(
            losses("PreToolUse"),
            vec![Loss {
                code: "hook_matcher".into(),
                detail: Some("Read, Grep".into())
            }]
        );
        assert!(losses("PostToolUse").is_empty());
    }

    #[test]
    fn codex_manifest_hooks_win_and_empty_means_none() {
        let h = home();
        let claude_v = json!({"Stop": [{"hooks": [{"type": "command", "command": "claude-one"}]}]});
        let codex_v = json!({"SessionStart": [{"matcher": "Read", "hooks": [{"type": "command", "command": "codex-one"}]}]});
        let d = desc(
            Vec::new(),
            vec![
                src(HookOrigin::Claude, claude_v.clone()),
                src(HookOrigin::Codex, codex_v),
            ],
        );
        let r = codex_hooks(h.path(), &d, STORE);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, "SessionStart");
        assert_eq!(r[0].2, vec!["codex-one".to_string()]);
        // Codex's own matchers are native: no hook_matcher loss.
        assert!(written(r[0].1.clone()).2.is_empty());
        // An empty Codex source means no hooks for Codex.
        let d = desc(
            Vec::new(),
            vec![
                src(HookOrigin::Claude, claude_v),
                src(HookOrigin::Codex, json!({})),
            ],
        );
        let r = codex_hooks(h.path(), &d, STORE);
        assert_eq!(r.len(), 1);
        assert_eq!(skipped(r[0].1.clone()).0, SkipReason::NotForThisClient);
        // An unreadable source is a skip, never a guess.
        let d = desc(
            Vec::new(),
            vec![HookSource {
                origin: HookOrigin::Codex,
                value: Value::Null,
                file: Some("h.json".into()),
            }],
        );
        let r = codex_hooks(h.path(), &d, STORE);
        assert_eq!(skipped(r[0].1.clone()).0, SkipReason::Unreadable);
    }

    #[test]
    fn hooks_off_in_config_or_inline_hooks_skip_client_settings() {
        let d = desc(
            Vec::new(),
            claude(json!({"Stop": [{"hooks": [{"type": "command", "command": "x"}]}]})),
        );
        for (cfg, names) in [
            ("[features]\nhooks = false\n", "features"),
            (
                "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"y\"\n",
                "[hooks]",
            ),
        ] {
            let h = home();
            fs::create_dir_all(h.path().join(".codex")).unwrap();
            fs::write(h.path().join(".codex/config.toml"), cfg).unwrap();
            let r = codex_hooks(h.path(), &d, STORE);
            let (reason, note) = skipped(r[0].1.clone());
            assert_eq!(reason, SkipReason::ClientSettings);
            assert!(note.contains(names), "{note}");
        }
        // `hooks = true` and an absent file are fine.
        let h = home();
        fs::create_dir_all(h.path().join(".codex")).unwrap();
        fs::write(
            h.path().join(".codex/config.toml"),
            "[features]\nhooks = true\n",
        )
        .unwrap();
        written(codex_hooks(h.path(), &d, STORE)[0].1.clone());
        let bare = home();
        written(codex_hooks(bare.path(), &d, STORE)[0].1.clone());
    }

    #[test]
    fn config_files_are_config_toml_and_hooks_json() {
        let h = home();
        assert_eq!(
            CODEX.config_files(h.path()),
            vec![
                h.path().join(".codex/config.toml"),
                h.path().join(".codex/hooks.json")
            ]
        );
    }

    #[test]
    fn root_in_env_is_literal_not_forwarded() {
        let h = home();
        let (outs, _, _) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "env": {"CLAUDE_PLUGIN_ROOT": "${CLAUDE_PLUGIN_ROOT}"}}),
        ));
        let ConfigOut::Table { value, .. } = &outs[0] else {
            panic!()
        };
        assert!(value.get("env_vars").is_none());
        assert!(value["env"].to_string().contains(STORE));
    }

    #[test]
    fn unknown_or_odd_type_says_so_and_command_with_url_is_refused() {
        let h = home();
        for cfg in [
            json!({"type": "grpc", "url": "https://x"}),
            json!({"type": 5, "url": "https://x"}),
        ] {
            let (r, note) = skipped(mcp(&h, "s", cfg));
            assert_eq!(r, SkipReason::NoClientSupport);
            assert!(note.contains("not one Codex supports"), "{note}");
        }
        // Which of the two would run is a guess: never written.
        let (r, note) = skipped(mcp(&h, "s", json!({"command": "x", "url": "https://x"})));
        assert_eq!(r, SkipReason::Unreadable);
        assert!(note.contains("both"), "{note}");
    }

    #[test]
    fn non_text_env_or_args_are_unreadable() {
        let h = home();
        for cfg in [
            json!({"command": "x", "env": {"A": 1}}),
            json!({"command": "x", "args": ["a", 2]}),
        ] {
            assert_eq!(skipped(mcp(&h, "s", cfg)).0, SkipReason::Unreadable);
        }
    }

    #[test]
    fn secret_values_never_reach_notes_losses_or_disclosure() {
        let h = home();
        let secret = "s3cr3t-VALUE";
        let cases = [
            json!({"command": "x", "env": {"K": secret, "B": "${B}-x"}}),
            json!({"command": "x", "env": {"K": secret}, "oauth": {"clientSecret": secret}}),
            json!({"url": "https://x", "headers": {"Authorization": secret},
                   "headersHelper": secret, "oauth": {"secret": secret}}),
            json!({"url": "https://x", "headers": {"Authorization": format!("Bearer ${{T}} {secret}")}}),
            json!({"type": "sse", "url": "https://x", "headers": {"A": secret}}),
        ];
        for cfg in cases {
            let t = mcp(&h, "s", cfg);
            let text = match t {
                ConfigTranslation::Skip { note, .. } => format!("{note:?}"),
                ConfigTranslation::Write { losses, key, .. } => format!("{losses:?}{key:?}"),
            };
            assert!(!text.contains(secret), "{text}");
        }
    }
}
