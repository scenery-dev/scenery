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
