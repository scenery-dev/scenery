#![allow(clippy::unwrap_used)]
use super::*;
use serde_json::json;

fn front(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

/// Parse `bytes` as TOML and check each dotted `key` against its expected
/// string value (a leading `[n]` is not supported; use plain table keys).
/// Used by the per-client translation tests.
pub(crate) fn assert_toml_round_trip(bytes: &[u8], expect: &[(&str, &str)]) {
    let text = std::str::from_utf8(bytes).unwrap();
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    for (key, want) in expect {
        let mut item = doc.as_item();
        for part in key.split('.') {
            item = item
                .get(part)
                .unwrap_or_else(|| panic!("no key {key} in:\n{text}"));
        }
        assert_eq!(item.as_str(), Some(*want), "{key} in:\n{text}");
    }
}

/// Parse the frontmatter of `bytes` and check each key against its expected
/// string value. Used by the per-client translation tests.
pub(crate) fn assert_yaml_front(bytes: &[u8], expect: &[(&str, &str)]) {
    let text = std::str::from_utf8(bytes).unwrap();
    let parsed = parse(text);
    assert!(!parsed.front.is_empty(), "no frontmatter in:\n{text}");
    for (key, want) in expect {
        assert_eq!(
            parsed.front.get(*key).and_then(Value::as_str),
            Some(*want),
            "{key} in:\n{text}"
        );
    }
}

#[test]
fn parse_splits_frontmatter_and_body() {
    let p = parse("---\ndescription: Do it\ncolor: red\n---\nBody line\n");
    assert_eq!(p.front.get("description"), Some(&json!("Do it")));
    assert_eq!(p.front.get("color"), Some(&json!("red")));
    assert_eq!(p.body, "Body line\n");
    assert!(!p.front_lenient && !p.front_unreadable);
    // No frontmatter: everything is body.
    let p = parse("Just text\n");
    assert!(p.front.is_empty());
    assert_eq!(p.body, "Just text\n");
    assert!(!p.front_lenient && !p.front_unreadable);
    // A block with nothing readable: stripped, flagged.
    let p = parse("---\n: : [\n---\nBody\n");
    assert!(p.front.is_empty());
    assert_eq!(p.body, "Body\n");
    assert!(p.front_unreadable && !p.front_lenient);
}

#[test]
fn invalid_yaml_is_read_line_by_line() {
    let p = parse(
        "---\ndescription: Use this agent when: the user asks\ntools: \"Read, Grep\"\nlist:\n  - a\n  - 'b'\nlong: first\n  second\nflow: [x, y]\n---\nBody\n",
    );
    assert!(p.front_lenient && !p.front_unreadable);
    assert_eq!(
        p.front.get("description"),
        Some(&json!("Use this agent when: the user asks"))
    );
    assert_eq!(tools_of(&p.front), Some(vec!["Read".into(), "Grep".into()]));
    assert_eq!(p.front.get("list"), Some(&json!(["a", "b"])));
    assert_eq!(p.front.get("long"), Some(&json!("first second")));
    assert_eq!(p.front.get("flow"), Some(&json!(["x", "y"])));
    assert_eq!(p.body, "Body\n");
    // A non-mapping block (a bare list) has no key either.
    assert!(parse("---\n- a\n- b\n---\nx\n").front_unreadable);
}

#[test]
fn name_scans_follow_a_link_to_a_regular_file_only() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("agents");
    fs::create_dir_all(&dir).unwrap();
    let real = d.path().join("real.md");
    fs::write(&real, "---\nname: linked\n---\nx\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real, dir.join("a.md")).unwrap();
        assert!(dir_has_agent(&dir, "linked"));
        assert!(!dir_has_agent(&dir, "other"));
        // A link to a folder or a missing target is not read.
        std::os::unix::fs::symlink(d.path(), dir.join("b.md")).unwrap();
        std::os::unix::fs::symlink(d.path().join("nope"), dir.join("c.md")).unwrap();
        assert!(!dir_has_agent(&dir, "b"));
    }
}

#[test]
fn plugin_root_is_rewritten_and_other_claude_vars_are_losses() {
    let root = "/H/Library/Application Support/Scenery/market/plugins/scn-o-r/w";
    let mut losses = Vec::new();
    let out = rewrite_vars(
        "${CLAUDE_PLUGIN_ROOT}/x.sh ${CLAUDE_PLUGIN_DATA}",
        root,
        &mut losses,
    );
    assert_eq!(
        out,
        "/H/Library/Application Support/Scenery/market/plugins/scn-o-r/w/x.sh ${CLAUDE_PLUGIN_DATA}"
    );
    assert_eq!(
        losses,
        vec![Loss {
            code: "claude_variables".into(),
            detail: Some("CLAUDE_PLUGIN_DATA".into())
        }]
    );
}

#[test]
fn plugin_root_inside_shell_line_is_plugin_root_space() {
    let mut losses = Vec::new();
    let out = rewrite_vars("run !`${CLAUDE_PLUGIN_ROOT}/x.sh` now", "/R", &mut losses);
    assert_eq!(out, "run !`/R/x.sh` now");
    assert_eq!(
        losses,
        vec![Loss {
            code: "plugin_root_space".into(),
            detail: None
        }]
    );
    // Outside a span: no loss.
    let mut losses = Vec::new();
    rewrite_vars("see ${CLAUDE_PLUGIN_ROOT}/a.md", "/R", &mut losses);
    assert!(losses.is_empty());
}

#[test]
fn tools_accepts_string_and_list() {
    let want = Some(vec!["Read".to_string(), "Grep".to_string()]);
    assert_eq!(tools_of(&front(json!({"tools": "Read, Grep"}))), want);
    assert_eq!(tools_of(&front(json!({"tools": ["Read", "Grep"]}))), want);
    assert_eq!(
        tools_of(&front(json!({"allowed-tools": "Read, Grep"}))),
        want
    );
    assert_eq!(
        tools_of(&front(json!({"tools": "Bash(git add:*, x), Read"}))),
        Some(vec!["Bash(git add:*, x)".to_string(), "Read".to_string()])
    );
    assert_eq!(tools_of(&front(json!({"description": "d"}))), None);
}

#[test]
fn every_unhandled_key_is_a_loss() {
    let f = front(json!({"description": "d", "color": "red", "permissionMode": "plan"}));
    assert_eq!(
        other_settings(&f, &["description"]),
        Some(Loss {
            code: "other_settings".into(),
            detail: Some("color, permissionMode".into())
        })
    );
    assert_eq!(
        other_settings(&f, &["description", "color", "permissionMode"]),
        None
    );
}

#[test]
fn unreadable_sources_are_skipped() {
    let d = tempfile::tempdir().unwrap();
    let t = d.path();
    fs::create_dir_all(t.join("commands")).unwrap();
    let part = |n: &str| FilePart {
        name: n.into(),
        dest: format!("commands/{n}.md"),
    };
    fs::write(t.join("commands/ok.md"), "fine\n").unwrap();
    assert_eq!(read_source(t, &part("ok")).unwrap(), "fine\n");
    assert_eq!(
        read_source(t, &part("missing")),
        Err(SkipReason::Unreadable)
    );
    fs::write(t.join("real.md"), "x").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.join("real.md"), t.join("commands/link.md")).unwrap();
        assert_eq!(read_source(t, &part("link")), Err(SkipReason::Unreadable));
        // A link on the way down.
        fs::create_dir_all(t.join("elsewhere")).unwrap();
        fs::write(t.join("elsewhere/a.md"), "x").unwrap();
        std::os::unix::fs::symlink(t.join("elsewhere"), t.join("linked")).unwrap();
        let via = FilePart {
            name: "a".into(),
            dest: "linked/a.md".into(),
        };
        assert_eq!(read_source(t, &via), Err(SkipReason::Unreadable));
    }
    fs::write(t.join("commands/big.md"), vec![b'a'; 1024 * 1024]).unwrap();
    assert!(read_source(t, &part("big")).is_ok());
    fs::write(t.join("commands/huge.md"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    assert_eq!(read_source(t, &part("huge")), Err(SkipReason::Unreadable));
    fs::write(t.join("commands/bin.md"), [0xff, 0xfe, 0x41]).unwrap();
    assert_eq!(read_source(t, &part("bin")), Err(SkipReason::Unreadable));
    fs::write(t.join("commands/nul.md"), b"a\0b").unwrap();
    assert_eq!(read_source(t, &part("nul")), Err(SkipReason::Unreadable));
    let up = FilePart {
        name: "x".into(),
        dest: "../real.md".into(),
    };
    assert_eq!(read_source(t, &up), Err(SkipReason::Unreadable));
}

#[test]
fn translated_files_round_trip() {
    // The helpers are for the per-client tests; check them here.
    assert_toml_round_trip(
        b"description = \"d\"\n[a]\nb = \"c\"\n",
        &[("description", "d"), ("a.b", "c")],
    );
    assert_yaml_front(b"---\nname: n\n---\nbody\n", &[("name", "n")]);
}

#[test]
fn parse_handles_bom_and_crlf() {
    let p = parse("\u{feff}---\r\nmodel: opus\r\n---\r\nline1\r\nline2\r\n");
    assert_eq!(p.front.get("model"), Some(&json!("opus")));
    assert_eq!(p.body, "line1\nline2\n");
    let p = parse("no front\r\n");
    assert_eq!(p.body, "no front\n");
}

// -- lenient reader: a tool limit that is present is never absent ------------------

/// A line that is not valid YAML, so the block is read by `lenient_front`.
const LOOSE: &str = "description: Use when: the user asks\n";

fn loose(extra: &str) -> Parsed {
    parse(&format!("---\n{LOOSE}{extra}---\nBody\n"))
}

#[test]
fn lenient_accepts_spaced_and_quoted_tool_keys() {
    for (line, key, want) in [
        ("tools : Read\n", "tools", "Read"),
        ("\"tools\": Read\n", "tools", "Read"),
        ("'disallowedTools': Bash\n", "disallowedTools", "Bash"),
        ("\"allowed-tools\" : Bash\n", "allowed-tools", "Bash"),
    ] {
        let p = loose(line);
        assert!(p.front_lenient && !p.front_unreadable, "{line}");
        assert_eq!(p.front.get(key), Some(&json!(want)), "{line}");
    }
}

#[test]
fn lenient_duplicate_tool_key_is_unreadable() {
    for extra in [
        "tools: Read\ntools: Bash\n",
        "allowed-tools: Read\nallowed-tools: Bash\n",
        "disallowedTools: Bash\n\"disallowedTools\": Edit\n",
    ] {
        let p = loose(extra);
        assert!(p.front_unreadable, "{extra}");
        // The settings that were read are still there for the losses.
        assert!(!p.front.is_empty());
    }
    // Different keys once each are fine.
    assert!(!loose("tools: Read\ndisallowedTools: Bash\n").front_unreadable);
}

#[test]
fn lenient_inline_value_and_items_is_unreadable() {
    assert!(loose("tools: Read\n  - Grep\n").front_unreadable);
    assert!(loose("disallowedTools: [Bash]\n- Edit\n").front_unreadable);
    // Items alone are fine, also at column zero.
    let p = loose("tools:\n- Read\n- Grep\n");
    assert!(!p.front_unreadable);
    assert_eq!(p.front.get("tools"), Some(&json!(["Read", "Grep"])));
}

#[test]
fn lenient_strips_a_trailing_comment_from_tool_values() {
    let p = loose("disallowedTools: Bash # no shell\n");
    assert_eq!(p.front.get("disallowedTools"), Some(&json!("Bash")));
    let p = loose("tools: \"Read, Grep\" # x\n");
    assert_eq!(p.front.get("tools"), Some(&json!("Read, Grep")));
    let p = loose("tools:\n  - Read # x\n  - Grep\n");
    assert_eq!(p.front.get("tools"), Some(&json!(["Read", "Grep"])));
}

#[test]
fn lenient_odd_tool_key_forms_are_unreadable() {
    for extra in [
        "Tools: Read\n",
        "tools:Read\n",
        "disallowedtools: Bash\n",
        "allowed-tools\n",
        "\"tools\":Read\n",
    ] {
        let p = loose(extra);
        assert!(p.front_unreadable, "{extra}");
    }
    // The limit still counts as present, so a command reports it.
    assert!(loose("allowed-tools:Bash\n")
        .front
        .contains_key("allowed-tools"));
    // Words that merely start like a key are not tool keys.
    assert!(!loose("tools-extra: x\n").front_unreadable);
}

#[test]
fn an_unclosed_fence_is_unreadable_and_the_text_stays_the_body() {
    let text = "---\ntools: Read\nBody with no closing fence\n";
    let p = parse(text);
    assert!(p.front_unreadable && !p.front_lenient);
    // The limit counts as present (a command reports it); nothing else is read.
    assert!(p.front.contains_key("tools") && p.front.contains_key("allowed-tools"));
    assert_eq!(p.body, text);
    let p = parse("---\nname: a\nBody with no closing fence\n");
    assert!(p.front_unreadable && p.front.is_empty());
    // An empty block and plain text are not unclosed.
    assert!(!parse("---\n---\nBody\n").front_unreadable);
    assert!(!parse("Just text\n").front_unreadable);
    // The shipped closing-fence forms still read.
    assert!(!parse("---\ndescription: x\n---").front_unreadable);
}

// -- the invariant: a tool limit in the block is read cleanly or unreadable --------

enum Want {
    /// The part is unreadable.
    Unreadable,
    /// Read cleanly: this key holds exactly these tools.
    Clean(&'static str, &'static [&'static str]),
    /// Only text inside a block scalar: not unreadable, no tool key read.
    Text,
}

fn listed(front: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    Some(match front.get(key)? {
        Value::String(s) => s
            .split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        _ => return None,
    })
}

#[test]
fn a_tool_limit_in_a_hostile_block_is_read_cleanly_or_unreadable() {
    use Want::{Clean, Text, Unreadable};
    let cases: Vec<(&str, Want)> = vec![
        ("disallowedTools:\n  Bash # no shell\n", Unreadable),
        ("disallowedTools:\n  \"Bash\"\n", Unreadable),
        ("tools:\n  Read, Grep # ro\n", Unreadable),
        (
            "disallowedTools: [Edit,\n  Bash] # x\n",
            Clean("disallowedTools", &["Edit", "Bash"]),
        ),
        ("tools:\n- Read\nmy notes: see below\n- Bash\n", Unreadable),
        ("tools:\n  - Read\nnotes\n  - Bash\n", Unreadable),
        ("tools: Read\nmy notes: x\n  - Bash\n", Unreadable),
        (" tools: Read\n", Unreadable),
        ("\ttools: Read\n", Unreadable),
        ("  \"Tools\": Read\n", Unreadable),
        ("  'disallowedtools' : Bash\n", Unreadable),
        ("tools: Read\n  disallowedTools: Bash\n", Unreadable),
        ("disallowedTools: \"Bash\" x\n", Unreadable),
        ("tools: Read'x\n", Unreadable),
        ("tools: {a: b}\n", Unreadable),
        ("tools: [Read, [Bash]]\n", Unreadable),
        ("tools: Read\ntools: Bash\n", Unreadable),
        ("allowed-tools: Read\n\"allowed-tools\": Bash\n", Unreadable),
        ("Tools: Read\n", Unreadable),
        ("tools:Read\n", Unreadable),
        ("TOOLS : Read\n", Unreadable),
        ("allowed-tools\n", Unreadable),
        ("tools: Read\n  - Grep\n", Unreadable),
        ("tools:\n  - Read\n  Grep\n", Unreadable),
        ("tools: [Read,\n  Grep\n", Unreadable),
        ("tools: [Read,\n  tools: Bash]\n", Unreadable),
        ("tools: |\n  Read\n", Unreadable),
        ("disallowedTools: >-\n  Bash\n", Unreadable),
        (
            "tools: [Read, # c\n Bash]\n",
            Clean("tools", &["Read", "Bash"]),
        ),
        (
            "tools: [Read,
  # c
  Bash # d
  ]
",
            Clean("tools", &["Read", "Bash"]),
        ),
        ("tools: Read\n\n  more\n", Unreadable),
        ("tools:\n  -\n", Unreadable),
        ("disallowedTools: Bash\n\t\"tools\": Read\n", Unreadable),
        (
            "'disallowedTools' : Bash # x\n",
            Clean("disallowedTools", &["Bash"]),
        ),
        ("tools : Read, Grep\n", Clean("tools", &["Read", "Grep"])),
        (
            "\"allowed-tools\": \"Bash\"\n",
            Clean("allowed-tools", &["Bash"]),
        ),
        (
            "tools:\n- Read\n-\tGrep\n",
            Clean("tools", &["Read", "Grep"]),
        ),
        (
            "tools:\n  - Read # c\n  - 'Grep'\n",
            Clean("tools", &["Read", "Grep"]),
        ),
        ("tools:\n  # note\n  - Read\n", Clean("tools", &["Read"])),
        (
            "disallowedTools: [Bash, Edit]\n",
            Clean("disallowedTools", &["Bash", "Edit"]),
        ),
        (
            "disallowedTools: [Edit,\n  Bash,\n  ]\n",
            Clean("disallowedTools", &["Edit", "Bash"]),
        ),
        (
            "tools: Read, Grep # ro\n",
            Clean("tools", &["Read", "Grep"]),
        ),
        (
            "tools: Bash(git log:*), Read\n",
            Clean("tools", &["Bash(git log:*)", "Read"]),
        ),
        ("notes: |\n  tools: Read\n  more text\n", Text),
        ("notes: >\n  disallowedTools: Bash\n", Text),
        ("notes: |-\n  \"tools\": Read\n", Text),
        ("notes: |2+\n\ttools : Read\n", Text),
    ];
    assert!(cases.len() >= 40);
    for (block, want) in &cases {
        for crlf in [false, true] {
            let text = format!("---\n{LOOSE}{block}---\nBody\n");
            let text = if crlf {
                text.replace('\n', "\r\n")
            } else {
                text
            };
            let p = parse(&text);
            let ctx = format!("{block:?} crlf={crlf}");
            let tool_line = block.lines().any(|l| {
                let t = l.trim();
                tool_spelling(t, true).is_some() && !block.starts_with("notes:")
            });
            match want {
                Unreadable => assert!(p.front_unreadable, "{ctx}"),
                Clean(key, tools) => {
                    assert!(!p.front_unreadable, "{ctx}");
                    let got = listed(&p.front, key);
                    assert_eq!(
                        got,
                        Some(tools.iter().map(|s| s.to_string()).collect()),
                        "{ctx}"
                    );
                }
                Text => {
                    assert!(!p.front_unreadable, "{ctx}");
                    for k in TOOL_KEYS {
                        assert!(!p.front.contains_key(k), "{k} read from text: {ctx}");
                    }
                }
            }
            // The invariant itself: a tool line in the block means unreadable
            // or a clean expected list, never a silently dropped limit.
            if tool_line {
                assert!(p.front_unreadable || matches!(want, Clean(..)), "{ctx}");
            }
        }
    }
}

#[test]
fn strict_yaml_with_a_merge_key_or_a_tool_key_in_another_case_is_unreadable() {
    let p = parse("---\nbase: &b\n  tools: Read\nname: a\n<<: *b\n---\nx\n");
    assert!(p.front_unreadable, "{:?}", p.front);
    assert!(!p.front_lenient);
    assert!(parse("---\nTools: Read\n---\nx\n").front_unreadable);
    assert!(parse("---\nDisallowedTools: Bash\n---\nx\n").front_unreadable);
    assert!(!parse("---\ntools: Read\n---\nx\n").front_unreadable);
}
