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

fn file(out: Output) -> (PathBuf, Vec<u8>) {
    match out {
        Output::File { path, bytes } => (path, bytes),
        Output::Dir { .. } => panic!("expected a file"),
    }
}

fn codes(losses: &[Loss]) -> Vec<&str> {
    let mut v: Vec<&str> = losses.iter().map(|l| l.code.as_str()).collect();
    v.sort_unstable();
    v
}

fn detail<'a>(losses: &'a [Loss], code: &str) -> Option<&'a str> {
    losses
        .iter()
        .find(|l| l.code == code)
        .and_then(|l| l.detail.as_deref())
}

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn command(h: &Path, text: &str) -> (Output, Vec<Loss>) {
    write(gemini_command_toml(&src("writing", "edit", text), h))
}

fn agent(h: &Path, text: &str) -> (Output, Vec<Loss>) {
    write(gemini_agent_md(&src("writing", "reviewer", text), h))
}

fn prompt_of(bytes: &[u8]) -> String {
    let doc: toml_edit::DocumentMut = std::str::from_utf8(bytes).unwrap().parse().unwrap();
    doc["prompt"].as_str().unwrap().to_string()
}

#[test]
fn gemini_contract_command_toml() {
    let h = home();
    let text = "---\ndescription: Edit the text.\n---\nEdit the text: $ARGUMENTS";
    let (out, losses) = command(h.path(), text);
    let (path, bytes) = file(out);
    assert_eq!(path, h.path().join(".gemini/commands/writing/edit.toml"));
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        "description = \"Edit the text.\"\nprompt = \"Edit the text: {{args}}\"\n"
    );
    assert_toml_round_trip(
        &bytes,
        &[
            ("description", "Edit the text."),
            ("prompt", "Edit the text: {{args}}"),
        ],
    );
    assert!(losses.is_empty(), "{losses:?}");
    // A multi-line body is a multi-line string.
    let (out, _) = command(h.path(), "Line one.\nLine two: $ARGUMENTS\n");
    let (_, bytes) = file(out);
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "prompt = \"\"\"\nLine one.\nLine two: {{args}}\n\"\"\"\n"
    );
    // No description in the source: none in the file.
    let (out, _) = command(h.path(), "Do it.\n");
    let (_, bytes) = file(out);
    let doc: toml_edit::DocumentMut = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    assert!(doc.get("description").is_none());
    assert_eq!(prompt_of(&bytes), "Do it.\n");
}

#[test]
fn arguments_and_shell_lines_are_translated() {
    let h = home();
    let text = "Fix $ARGUMENTS\nBranch: !`git branch --show-current`\nRoot: !`ls ${CLAUDE_PLUGIN_ROOT}/x`\n";
    let (out, losses) = command(h.path(), text);
    let (_, bytes) = file(out);
    assert_eq!(
        prompt_of(&bytes),
        format!(
            "Fix {{{{args}}}}\nBranch: !{{git branch --show-current}}\nRoot: !{{ls {ROOT}/x}}\n"
        )
    );
    // The root is a path that can hold a space: said, as in Claude's own plan.
    assert_eq!(codes(&losses), vec!["plugin_root_space", "shell_runs"]);
    // Without the root in a span there is no such loss; the shell still runs.
    let (_, losses) = command(h.path(), "Root ${CLAUDE_PLUGIN_ROOT}/x !`date`\n");
    assert_eq!(codes(&losses), vec!["shell_runs"]);
    // No shell line, no `shell_runs`.
    let (_, losses) = command(h.path(), "Root ${CLAUDE_PLUGIN_ROOT}/x\n");
    assert!(losses.is_empty(), "{losses:?}");
}

#[test]
fn untranslatable_shell_lines_stay_text() {
    let h = home();
    for cmd in ["echo ${HOME}", "awk '{print}'", "echo {"] {
        let text = format!("A !`{cmd}` B !`date`\n");
        let (out, losses) = command(h.path(), &text);
        let (_, bytes) = file(out);
        assert_eq!(
            prompt_of(&bytes),
            format!("A !`{cmd}` B !{{date}}\n"),
            "{cmd}"
        );
        assert_eq!(codes(&losses), vec!["shell_lines", "shell_runs"], "{cmd}");
    }
}

#[test]
fn positional_args_are_a_loss() {
    let h = home();
    let (_, losses) = command(h.path(), "Use $1 and $9\n");
    assert_eq!(codes(&losses), vec!["arguments"]);
    assert_eq!(detail(&losses, "arguments"), Some("positional"));
    // `argument-hint` alone is no loss: Gemini appends what was typed.
    let (_, losses) = command(h.path(), "---\nargument-hint: <file>\n---\nx\n");
    assert!(losses.is_empty());
}

#[test]
fn command_losses_are_fixed() {
    let h = home();
    let t = |text: &str| {
        let (_, l) = command(h.path(), text);
        codes(&l).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(t("Do it.\n"), Vec::<String>::new());
    assert_eq!(t("---\nallowed-tools: Read\n---\nx\n"), vec!["tool_limits"]);
    assert_eq!(t("---\nmodel: opus\n---\nx\n"), vec!["model"]);
    assert_eq!(t("---\nmodel: ' Inherit '\n---\nx\n"), Vec::<String>::new());
    assert_eq!(t("See @src/main.rs now\n"), vec!["file_refs"]);
    assert_eq!(
        t("---\ncolor: red\nhooks: x\n---\nx\n"),
        vec!["other_settings"]
    );
    let (_, l) = command(h.path(), "---\ncolor: red\nhooks: x\n---\nx\n");
    assert_eq!(detail(&l, "other_settings"), Some("color, hooks"));
}

#[test]
fn literal_args_placeholder_is_kept_with_a_loss() {
    let h = home();
    let (out, losses) = command(h.path(), "Literal {{args}} and $ARGUMENTS\n");
    assert_eq!(codes(&losses), vec!["gemini_syntax"]);
    assert_eq!(detail(&losses, "gemini_syntax"), Some("{{args}}"));
    let (_, bytes) = file(out);
    assert_eq!(prompt_of(&bytes), "Literal {{args}} and {{args}}\n");
}

#[test]
fn live_gemini_blocks_in_the_source_skip_the_command() {
    let h = home();
    for (text, note) in [
        ("run !{echo hi}\n", "!{"),
        ("embed @{README.md}\n", "@{"),
        ("both !{x} and @{y}\n", "!{ and @{"),
        ("!{{args}}\n", "!{"),
    ] {
        match gemini_command_toml(&src("p", "c", text), h.path()) {
            Translation::Skip { reason, note: n } => {
                assert_eq!(reason, SkipReason::GeminiSyntax, "{text}");
                assert!(n.unwrap().contains(note), "{text}");
            }
            Translation::Write { .. } => panic!("written: {text}"),
        }
    }
    assert_eq!(
        serde_json::to_value(SkipReason::GeminiSyntax).unwrap(),
        "gemini_syntax"
    );
}

#[test]
fn arguments_after_bang_or_at_stay_text() {
    let h = home();
    let (out, losses) = command(h.path(), "a !$ARGUMENTS b @$ARGUMENTS c $ARGUMENTS\n");
    let (_, bytes) = file(out);
    assert_eq!(
        prompt_of(&bytes),
        "a !$ARGUMENTS b @$ARGUMENTS c {{args}}\n"
    );
    assert_eq!(codes(&losses), vec!["gemini_syntax"]);
    assert_eq!(
        detail(&losses, "gemini_syntax"),
        Some("$ARGUMENTS after ! or @")
    );
}

/// The output holds `!{` / `@{` only where this code made them: one `!{` per
/// shell span it translated, no `@{`.
#[test]
fn no_new_live_syntax_appears() {
    let h = home();
    let cases: &[(&str, usize)] = &[
        ("!$ARGUMENTS\n", 0),
        ("@$ARGUMENTS\n", 0),
        ("!`echo !$ARGUMENTS`\n", 1),
        ("!`echo $ARGUMENTS` !`date`\n", 2),
        ("!`echo ${HOME}` x\n", 0),
        ("@${CLAUDE_PLUGIN_ROOT}/f !${CLAUDE_PLUGIN_ROOT}\n", 0),
        ("!!`date` @!`date`\n", 2),
        ("$ARGUMENTS!$ARGUMENTS@@$ARGUMENTS\n", 0),
        ("!`\n", 0),
    ];
    for (text, spans) in cases {
        let (out, _) = command(h.path(), text);
        let (_, bytes) = file(out);
        let p = prompt_of(&bytes);
        assert_eq!(p.matches("!{").count(), *spans, "{text:?} -> {p:?}");
        assert_eq!(p.matches("@{").count(), 0, "{text:?} -> {p:?}");
    }
}

#[test]
fn losses_do_not_depend_on_plugin_root() {
    let h = home();
    let text =
        "---\nmodel: opus\n---\nRun !`${CLAUDE_PLUGIN_ROOT}/x` !`echo ${HOME}` ${CLAUDE_FOO}\n";
    let a = write(gemini_command_toml(&src("p", "c", text), h.path())).1;
    let b = write(gemini_command_toml(
        &Source {
            plugin_root: "/other path/with}brace",
            ..src("p", "c", text)
        },
        h.path(),
    ))
    .1;
    assert_eq!(a, b);
}

#[test]
fn gemini_contract_agent_md() {
    let h = home();
    let text = "---\nname: reviewer\ndescription: Reviews a diff for bugs.\ntools: Read, Grep\n---\nLook at ${CLAUDE_PLUGIN_ROOT}/x.\n";
    let (out, losses) = agent(h.path(), text);
    let (path, bytes) = file(out);
    assert_eq!(path, h.path().join(".gemini/agents/reviewer.md"));
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        format!("---\nname: reviewer\ndescription: Reviews a diff for bugs.\ntools:\n- read_file\n- grep_search\n---\nLook at {ROOT}/x.\n")
    );
    assert_yaml_front(
        &bytes,
        &[
            ("name", "reviewer"),
            ("description", "Reviews a diff for bugs."),
        ],
    );
    assert!(losses.is_empty(), "{losses:?}");
    // No tools key: omitted (inherits everything, as in Claude Code).
    let (out, losses) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    let (_, bytes) = file(out);
    assert!(!String::from_utf8(bytes).unwrap().contains("tools"));
    assert!(losses.is_empty());
}

#[test]
fn tools_are_mapped_and_unmapped_dropped_with_names() {
    let h = home();
    let text =
        "---\ntools: Read, Edit, MultiEdit, Read, Task, mcp__x__y, Bash(git add:*)\n---\nx\n";
    let (out, losses) = agent(h.path(), text);
    let (_, bytes) = file(out);
    let t = String::from_utf8(bytes).unwrap();
    assert!(
        t.contains("tools:\n- read_file\n- replace\n- run_shell_command\n---\n"),
        "{t}"
    );
    assert_eq!(codes(&losses), vec!["tool_patterns", "tools_dropped"]);
    assert_eq!(detail(&losses, "tools_dropped"), Some("Task, mcp__x__y"));
    assert_eq!(detail(&losses, "tool_patterns"), Some("Bash"));
}

#[test]
fn every_map_entry_is_used() {
    let h = home();
    for (c, g) in GEMINI_TOOL_MAP {
        let (out, _) = agent(h.path(), &format!("---\ntools: {c}\n---\nx\n"));
        let (_, bytes) = file(out);
        assert!(
            String::from_utf8(bytes)
                .unwrap()
                .contains(&format!("- {g}\n")),
            "{c}"
        );
    }
}

#[test]
fn disallowed_tools() {
    let h = home();
    // With a list, plain names are removed from it.
    let (out, losses) = agent(
        h.path(),
        "---\ntools: Read, Bash, Grep\ndisallowedTools: Bash\n---\nx\n",
    );
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("tools:\n- read_file\n- grep_search\n---\n"));
    assert!(losses.is_empty(), "{losses:?}");
    // Everything banned: nothing left.
    assert_eq!(
        skip(gemini_agent_md(
            &src(
                "p",
                "a",
                "---\ntools: Bash\ndisallowedTools: [Bash]\n---\nx\n"
            ),
            h.path()
        )),
        SkipReason::NoMappedTools
    );
    // Without a list a ban would be ignored (no `tools` means every tool), so
    // every built-in tool but the banned one is listed.
    let (out, losses) = agent(h.path(), "---\ndisallowedTools: Bash\n---\nx\n");
    let (_, bytes) = file(out);
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("run_shell_command"), "{text}");
    for (_, g) in GEMINI_TOOL_MAP.iter().filter(|(c, _)| *c != "Bash") {
        assert!(text.contains(&format!("- {g}\n")), "{g} in {text}");
    }
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(
        detail(&losses, "tool_list"),
        Some("only its built-in tools")
    );
    // A ban on an unmapped tool changes nothing.
    let (out, losses) = agent(h.path(), "---\ndisallowedTools: Mystery\n---\nx\n");
    let (_, bytes) = file(out);
    assert!(!String::from_utf8(bytes).unwrap().contains("tools"));
    assert_eq!(detail(&losses, "tool_list"), Some("can use every tool"));
}

#[test]
fn unreadable_entries_are_named() {
    let h = home();
    let (out, losses) = agent(h.path(), "---\ntools: [Read, {Bash: x}, 3]\n---\nx\n");
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("tools:\n- read_file\n---\n"));
    assert_eq!(detail(&losses, "tools_dropped"), Some("(unreadable entry)"));
    let (_, losses) = agent(h.path(), "---\ndisallowedTools: [Bash, {x: 1}]\n---\nx\n");
    assert_eq!(codes(&losses), vec!["tool_list"]);
    assert_eq!(
        detail(&losses, "tool_list"),
        Some("only its built-in tools; a ban could not be read")
    );
    let (_, losses) = agent(
        h.path(),
        "---\ntools: Read\ndisallowedTools: [{x: 1}]\n---\nx\n",
    );
    assert_eq!(
        detail(&losses, "tool_list"),
        Some("a ban could not be read")
    );
    // Only unreadable: nothing maps.
    assert_eq!(
        skip(gemini_agent_md(
            &src("p", "a", "---\ntools: {Read: 1}\n---\nx\n"),
            h.path()
        )),
        SkipReason::NoMappedTools
    );
}

#[test]
fn agent_with_no_mappable_tool_is_skipped() {
    let h = home();
    for t in ["Task", "[]", "mcp__x__y, Task", "''"] {
        assert_eq!(
            skip(gemini_agent_md(
                &src("p", "a", &format!("---\ntools: {t}\n---\nx\n")),
                h.path()
            )),
            SkipReason::NoMappedTools,
            "{t}"
        );
    }
}

#[test]
fn uppercase_agent_name_is_invalid() {
    let h = home();
    for n in ["Reviewer", "bad name", "a.b", ""] {
        let text = format!("---\nname: '{n}'\n---\nx\n");
        let s = src("p", if n.is_empty() { "Upper" } else { "a" }, &text);
        assert_eq!(
            skip(gemini_agent_md(&s, h.path())),
            SkipReason::InvalidName,
            "{n}"
        );
    }
    assert_eq!(
        skip(gemini_agent_md(&src("p", &"a".repeat(65), "x"), h.path())),
        SkipReason::InvalidName
    );
    assert!(matches!(
        gemini_agent_md(&src("p", &"a".repeat(64), "x"), h.path()),
        Translation::Write { .. }
    ));
    // Bytes, not characters.
    let four_byte = "\u{1d11e}".repeat(17);
    assert_eq!(
        skip(gemini_command_toml(&src("p", &four_byte, "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(gemini_command_toml(&src("p", "../x", "x"), h.path())),
        SkipReason::InvalidName
    );
    assert_eq!(
        skip(gemini_command_toml(&src("../p", "x", "x"), h.path())),
        SkipReason::InvalidName
    );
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
fn prompt_with_triple_quotes_round_trips() {
    let h = home();
    let bodies = [
        "say \"\"\"hi\"\"\" and '''yo'''\n",
        "back\\slash \\n \\\" end",
        "cr\r\nlf\rmid\n",
        "  leading and trailing  ",
        "\n\nblank lines\n\n",
        "quote at end\"",
        "tab\there \u{7f} bell\u{7}",
    ];
    for body in bodies {
        let text = format!("---\ndescription: \"d \\\"q\\\" ''' \\\\ \"\n---\n{body}");
        let (out, _) = command(h.path(), &text);
        let (_, bytes) = file(out);
        let want = translate::parse(&text).body;
        assert_eq!(prompt_of(&bytes), want, "{body:?}");
        let doc: toml_edit::DocumentMut = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
        assert_eq!(doc["description"].as_str(), Some("d \"q\" ''' \\"));
    }
}

#[test]
fn hostile_agent_text_round_trips() {
    let h = home();
    let desc = "  it's \"quoted\": a\nb # c  ";
    let text = format!(
        "---\nname: reviewer\ndescription: {}\n---\n---\nbody\n",
        serde_json::to_string(desc).unwrap()
    );
    let (out, _) = agent(h.path(), &text);
    let (_, bytes) = file(out);
    let p = translate::parse(std::str::from_utf8(&bytes).unwrap());
    assert_eq!(
        p.front.get("description").and_then(Value::as_str),
        Some(desc.trim())
    );
    assert_eq!(p.body, "---\nbody\n");
}

#[test]
fn name_taken_by_files_and_frontmatter_names() {
    let h = home();
    let (out, _) = command(h.path(), "x\n");
    assert!(!GEMINI.name_taken(h.path(), &out, PartKind::Command, "edit"));
    let p = out.path().to_path_buf();
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, "mine").unwrap();
    assert!(GEMINI.name_taken(h.path(), &out, PartKind::Command, "edit"));

    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(!GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    let dir = h.path().join(".gemini/agents");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("other-file.md"),
        "---\nname: reviewer\n---\nmine\n",
    )
    .unwrap();
    assert!(GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    // A file with no `name` counts by its stem.
    let (o2, _) = agent(h.path(), "---\nname: planner\n---\nx\n");
    assert!(!GEMINI.name_taken(h.path(), &o2, PartKind::Agent, "planner"));
    fs::write(dir.join("planner.md"), "no frontmatter").unwrap();
    assert!(GEMINI.name_taken(h.path(), &o2, PartKind::Agent, "planner"));
}

#[test]
fn oversized_and_linked_agent_files_are_not_read() {
    let h = home();
    let dir = h.path().join(".gemini/agents");
    fs::create_dir_all(&dir).unwrap();
    let mut big = String::from("---\nname: reviewer\n---\n");
    big.push_str(&"x".repeat(translate::MAX_SOURCE_BYTES as usize));
    fs::write(dir.join("big.md"), big).unwrap();
    let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
    assert!(!GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    // A FIFO is never opened (a read would hang): not a clash.
    #[cfg(unix)]
    {
        let fifo = dir.join("fifo.md");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(!GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
        std::os::unix::fs::symlink(&fifo, dir.join("fifo-link.md")).unwrap();
        assert!(!GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    }
}

#[test]
fn a_linked_user_agent_is_seen_as_a_clash() {
    let h = home();
    let dir = h.path().join(".gemini/agents");
    fs::create_dir_all(&dir).unwrap();
    #[cfg(unix)]
    {
        let real = h.path().join("dotfiles-reviewer.md");
        fs::write(&real, "---\nname: reviewer\n---\nx\n").unwrap();
        std::os::unix::fs::symlink(&real, dir.join("link.md")).unwrap();
        let (out, _) = agent(h.path(), "---\nname: reviewer\n---\nx\n");
        assert!(GEMINI.name_taken(h.path(), &out, PartKind::Agent, "reviewer"));
    }
}

#[test]
fn loosely_written_agent_frontmatter_still_limits_tools() {
    let h = home();
    let text = "---\ndescription: a: b\ntools: Read\n---\nBody\n";
    let (out, losses) = agent(h.path(), text);
    let (_, bytes) = file(out);
    let front = translate::parse(&String::from_utf8(bytes).unwrap()).front;
    assert_eq!(front.get("tools"), Some(&serde_json::json!(["read_file"])));
    assert_eq!(front.get("description"), Some(&serde_json::json!("a: b")));
    assert!(codes(&losses).contains(&"settings_loose"));
    // Nothing readable: an agent is skipped, a command carries a loss.
    let bad = "---\n: : [\n---\nBody\n";
    assert_eq!(
        skip(gemini_agent_md(&src("p", "a", bad), h.path())),
        SkipReason::Unreadable
    );
    let (_, losses) = command(h.path(), bad);
    assert!(codes(&losses).contains(&"settings_unreadable"));
}

#[test]
fn crlf_and_bom_input_gets_the_full_loss_list() {
    let h = home();
    let text = "\u{feff}---\r\nmodel: opus\r\nallowed-tools: Bash\r\n---\r\nx\r\n";
    let (out, losses) = command(h.path(), text);
    assert_eq!(codes(&losses), vec!["model", "tool_limits"]);
    let (_, bytes) = file(out);
    assert_eq!(prompt_of(&bytes), "x\n");
}

#[test]
fn target_dirs_are_the_four_folders() {
    let h = home();
    let g = h.path().join(".gemini");
    assert_eq!(
        GEMINI.target_dirs(h.path(), "writing"),
        vec![
            g.clone(),
            g.join("commands"),
            g.join("commands/writing"),
            g.join("agents")
        ]
    );
    assert_eq!(GEMINI.client(), ClientId::GeminiCli);
}

#[test]
fn disallowed_patterns_are_reported_as_not_enforced() {
    let h = home();
    let (out, losses) = agent(
        h.path(),
        "---\ntools: Bash, Read(x)\ndisallowedTools: Bash(rm:*)\n---\nx\n",
    );
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("- run_shell_command\n- read_file\n"));
    assert_eq!(codes(&losses), vec!["tool_patterns"]);
    assert_eq!(
        detail(&losses, "tool_patterns"),
        Some("Read; not enforced: Bash(rm:*)")
    );
    let (_, losses) = agent(
        h.path(),
        "---\ntools: Bash\ndisallowedTools: Bash(rm:*)\n---\nx\n",
    );
    assert_eq!(
        detail(&losses, "tool_patterns"),
        Some("not enforced: Bash(rm:*)")
    );
}

#[test]
fn banning_edit_also_removes_multiedit_and_says_so() {
    let h = home();
    let (out, losses) = agent(
        h.path(),
        "---\ntools: Read, Edit, MultiEdit\ndisallowedTools: Edit\n---\nx\n",
    );
    let (_, bytes) = file(out);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("tools:\n- read_file\n---\n"));
    assert_eq!(
        detail(&losses, "tools_dropped"),
        Some("MultiEdit (same tool as a banned one)")
    );
}

#[test]
fn names_outside_the_safe_set_are_invalid() {
    let h = home();
    for n in ["a:b", "a b", "a/b", "é", "a\u{1d11e}"] {
        assert_eq!(
            skip(gemini_command_toml(&src("p", n, "x"), h.path())),
            SkipReason::InvalidName,
            "{n}"
        );
        assert_eq!(
            skip(gemini_command_toml(&src(n, "c", "x"), h.path())),
            SkipReason::InvalidName,
            "{n}"
        );
    }
    assert!(matches!(
        gemini_command_toml(&src("my.plugin_1-x", "A.b_c-d", "x"), h.path()),
        Translation::Write { .. }
    ));
}

#[test]
fn yaml_ambiguous_agent_names_read_back_as_the_same_string() {
    let h = home();
    for n in [
        "null", "true", "false", "123", "1e5", "0x1", "1_000", "-", "no", "on", "yes", "off", "~",
        "0o7", "1-2",
    ] {
        let text = format!("---\nname: '{n}'\n---\nx\n");
        match gemini_agent_md(&src("p", "a", &text), h.path()) {
            Translation::Write { out, .. } => {
                let (_, bytes) = file(out);
                let p = translate::parse(std::str::from_utf8(&bytes).unwrap());
                assert_eq!(
                    p.front.get("name").and_then(Value::as_str),
                    Some(n),
                    "{n}: {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
            // Never hand-escaped: a name serde_yaml cannot protect is refused.
            Translation::Skip { reason, .. } => {
                assert_eq!(reason, SkipReason::InvalidName, "{n}")
            }
        }
    }
}

#[test]
fn non_string_description_is_named_not_dropped() {
    let h = home();
    for d in ["[a, b]", "{a: 1}", "5"] {
        let (_, l) = command(h.path(), &format!("---\ndescription: {d}\n---\nx\n"));
        assert_eq!(detail(&l, "other_settings"), Some("description"), "{d}");
        let (out, l) = agent(h.path(), &format!("---\ndescription: {d}\n---\nx\n"));
        assert_eq!(detail(&l, "other_settings"), Some("description"), "{d}");
        let (_, bytes) = file(out);
        assert!(String::from_utf8(bytes)
            .unwrap()
            .contains("description: The reviewer agent"));
    }
}

#[test]
fn lenient_tool_key_spellings_still_map_for_a_gemini_agent() {
    let h = home();
    let (out, _) = agent(
        h.path(),
        "---\ndescription: Use when: x\n'tools' : Read # ro\n---\nx\n",
    );
    let (_, bytes) = file(out);
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("- read_file\n"), "{text}");
    assert!(!text.contains("run_shell_command"), "{text}");
}

#[test]
fn lenient_duplicate_tool_key_skips_a_gemini_agent_and_flags_a_command() {
    let h = home();
    let text = "---\ndescription: Use when: x\ntools: Read\ntools: Read, Bash\n---\nx\n";
    assert_eq!(
        skip(gemini_agent_md(&src("p", "a", text), h.path())),
        SkipReason::Unreadable
    );
    let text = "---\ndescription: Use when: x\nallowed-tools: Read\nallowed-tools: Bash\n---\nx\n";
    let (_, losses) = command(h.path(), text);
    assert!(codes(&losses).contains(&"settings_unreadable"));
}

#[test]
fn continuation_and_intervening_lines_skip_a_gemini_agent() {
    let h = home();
    for block in [
        "disallowedTools:\n  Bash # no shell\n",
        "tools:\n- Read\nmy notes: see below\n- Bash\n",
        "name: a\n tools: Read\n",
    ] {
        let text = format!("---\ndescription: Use when: x\n{block}---\nx\n");
        assert_eq!(
            skip(gemini_agent_md(&src("p", "a", &text), h.path())),
            SkipReason::Unreadable,
            "{block}"
        );
    }
}

/// MCP servers and hooks, as translations and through the config engine.
mod config_parts_gemini {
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
        gemini_mcp(h.path(), "w", &def(name, config), STORE)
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
        fs::create_dir_all(h.path().join(".gemini")).unwrap();
        PartsPlanner(&GEMINI).plan(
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
            client: ClientId::GeminiCli,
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
        let outs = translate_config(&GEMINI, h.path(), d, &p, STORE);
        let mut rec = record();
        let mut ledger = CreatedLedger::default();
        apply_config(
            &ConfigCtx {
                home: h.path(),
                key: KEY,
                hooks: &ConfigHooks::real(),
            },
            &GEMINI,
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
        remove_config(h.path(), &GEMINI, "w", rec, ledger, &mut aside).unwrap();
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

    #[test]
    fn gemini_contract_mcp_member() {
        let h = home();
        fs::create_dir_all(h.path().join(".gemini")).unwrap();
        let user = "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"a\": {\"command\": \"x\"}\n  }\n}\n";
        fs::write(h.path().join(".gemini/settings.json"), user).unwrap();
        let d = desc(
            vec![def(
                "supermemory",
                json!({
                    "command": "node",
                    "args": ["${CLAUDE_PLUGIN_ROOT}/hooks/mcp-proxy.js", "--home=${HOME}"],
                    "env": {"API_KEY": "${API_KEY}", "MODE": "${MODE:-plugin}"},
                    "cwd": "${CLAUDE_PLUGIN_ROOT}",
                    "disabled": false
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
            .any(|l| l.code == "other_settings" && l.detail.as_deref() == Some("disabled")));
        let text = read(&h, ".gemini/settings.json");
        // serde_json writes object keys alphabetically; the editor puts a new member first.
        assert_eq!(
            text,
            "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"w-supermemory\": {\"args\":[\"/D/market/plugins/scn-o-r/w/hooks/mcp-proxy.js\",\"--home=${HOME}\"],\"command\":\"node\",\"cwd\":\"/D/market/plugins/scn-o-r/w\",\"env\":{\"API_KEY\":\"${API_KEY}\",\"MODE\":\"${MODE:-plugin}\"}},\n    \"a\": {\"command\": \"x\"}\n  }\n}\n"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert!(v["mcpServers"]["w-supermemory"].get("trust").is_none());
        remove(&h, &mut rec, &mut ledger);
        assert_eq!(read(&h, ".gemini/settings.json"), user);
    }

    #[test]
    fn http_and_sse_map_to_httpurl_and_url() {
        let h = home();
        let get = |cfg: Value| {
            let (outs, _, _) = written(mcp(&h, "s", cfg));
            let ConfigOut::Member { value, .. } = &outs[0] else {
                panic!()
            };
            value.clone()
        };
        assert_eq!(
            get(json!({"type": "http", "url": "https://x/mcp", "headers": {"A": "b"}})),
            json!({"httpUrl": "https://x/mcp", "headers": {"A": "b"}})
        );
        assert_eq!(
            get(json!({"type": "sse", "url": "https://x/sse"})),
            json!({"url": "https://x/sse"})
        );
        assert_eq!(
            get(json!({"url": "https://x/mcp"})),
            json!({"httpUrl": "https://x/mcp"})
        );
    }

    #[test]
    fn trust_is_never_written() {
        let h = home();
        for cfg in [
            json!({"command": "x", "trust": true}),
            json!({"type": "http", "url": "https://x", "trust": true}),
        ] {
            let (outs, _, losses) = written(mcp(&h, "s", cfg));
            let ConfigOut::Member { value, .. } = &outs[0] else {
                panic!()
            };
            assert!(value.get("trust").is_none());
            assert!(losses
                .iter()
                .any(|l| l.code == "other_settings" && l.detail.as_deref() == Some("trust")));
        }
    }

    #[test]
    fn dollar_name_in_arg_is_a_gemini_syntax_loss() {
        let h = home();
        let (outs, _, losses) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["$HOME/y", "${OK}"]}),
        ));
        let ConfigOut::Member { value, .. } = &outs[0] else {
            panic!()
        };
        assert_eq!(value["args"], json!(["$HOME/y", "${OK}"]));
        assert_eq!(
            losses,
            vec![Loss {
                code: "gemini_syntax".into(),
                detail: Some("a $ is read as a variable".into())
            }]
        );
        // `${NAME}`, a price, `$$` and a trailing `$` are no loss.
        let (_, _, losses) = written(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${A}", "${B:-d}", "cost $5", "a$$", "end$"]}),
        ));
        assert!(losses.is_empty(), "{losses:?}");
        let (r, _) = skipped(mcp(
            &h,
            "s",
            json!({"command": "x", "args": ["${CLAUDE_PLUGIN_DATA}"]}),
        ));
        assert_eq!(r, SkipReason::Variables);
    }

    #[test]
    fn allowed_list_without_key_skips_client_settings() {
        let d = desc(vec![def("s", json!({"command": "x"}))], Vec::new(), &[]);
        let run = |settings: &str| {
            let h = home();
            fs::create_dir_all(h.path().join(".gemini")).unwrap();
            fs::write(h.path().join(".gemini/settings.json"), settings).unwrap();
            let p = plan(&h, &d);
            let m = part(&p, PartKind::McpServer, "s");
            (m.delivery, m.reason, m.note.clone())
        };
        let (dl, r, note) = run("{\"mcp\": {\"allowed\": [\"other\"]}}");
        assert_eq!(dl, PartDelivery::Skipped);
        assert_eq!(r, Some(SkipReason::ClientSettings));
        assert!(note.unwrap().contains("mcp.allowed"));
        let (_, r, note) = run("{\"mcp\": {\"excluded\": [\"w-s\"]}}");
        assert_eq!(r, Some(SkipReason::ClientSettings));
        assert!(note.unwrap().contains("mcp.excluded"));
        // The page does not say what an empty list means: treated as no filter.
        assert_eq!(run("{\"mcp\": {\"allowed\": []}}").0, PartDelivery::Config);
        // Listed in allowed, or lists that do not name it, are fine.
        assert_eq!(
            run("{\"mcp\": {\"allowed\": [\"w-s\"]}}").0,
            PartDelivery::Config
        );
        assert_eq!(
            run("{\"mcp\": {\"excluded\": [\"other\"]}}").0,
            PartDelivery::Config
        );
    }

    #[test]
    fn gemini_mcp_name_taken_by_user_server() {
        let h = home();
        fs::create_dir_all(h.path().join(".gemini")).unwrap();
        let user = "{\"mcpServers\": {\"w-s\": {}}}";
        fs::write(h.path().join(".gemini/settings.json"), user).unwrap();
        let d = desc(vec![def("s", json!({"command": "x"}))], Vec::new(), &[]);
        let p = plan(&h, &d);
        assert_eq!(
            part(&p, PartKind::McpServer, "s").reason,
            Some(SkipReason::NameTaken)
        );
        assert_eq!(read(&h, ".gemini/settings.json"), user);
    }

    #[test]
    fn gemini_hooks_are_not_supported_yet() {
        let h = home();
        let d = desc(
            Vec::new(),
            vec![src(
                HookOrigin::Claude,
                json!({"Stop": [{"hooks": [{"type": "command", "command": "echo"}]}]}),
            )],
            &[],
        );
        let hs = gemini_hooks_of(&h, &d);
        assert_eq!(hs.len(), 1);
        let (r, note) = skipped(hs[0].1.clone());
        assert_eq!(r, SkipReason::NotYet);
        assert_eq!(
            note,
            "Gemini's hook file for extensions is not documented yet"
        );
        let p = plan(&h, &d);
        assert_eq!(
            part(&p, PartKind::Hook, "Stop").reason,
            Some(SkipReason::NotYet)
        );
    }

    fn gemini_hooks_of(
        h: &tempfile::TempDir,
        d: &PluginDescription,
    ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
        GEMINI.hooks(h.path(), d, STORE)
    }

    #[test]
    fn commented_settings_skip_config_unusable() {
        let h = home();
        fs::create_dir_all(h.path().join(".gemini")).unwrap();
        let user = "{\n  // my settings\n  \"theme\": \"dark\"\n}\n";
        fs::write(h.path().join(".gemini/settings.json"), user).unwrap();
        let d = desc(vec![def("s", json!({"command": "x"}))], Vec::new(), &[]);
        let p = plan(&h, &d);
        let m = part(&p, PartKind::McpServer, "s");
        assert_eq!(m.reason, Some(SkipReason::ConfigUnusable));
        assert!(m.note.as_deref().unwrap().contains("settings.json"));
        assert_eq!(read(&h, ".gemini/settings.json"), user);
    }

    #[test]
    fn config_files_are_settings_json() {
        let h = home();
        assert_eq!(
            GEMINI.config_files(h.path()),
            vec![h.path().join(".gemini/settings.json")]
        );
    }
}
