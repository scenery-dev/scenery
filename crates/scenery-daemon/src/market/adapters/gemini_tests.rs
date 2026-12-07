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
