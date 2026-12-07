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
