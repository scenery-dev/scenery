#![allow(clippy::unwrap_used)]
use super::*;
use serde_json::json;

const ROOT: &str = "/H/Library/Application Support/S/x";
const VAR: &str = "${CLAUDE_PLUGIN_ROOT}";

/// A small POSIX word splitter: quotes, backslashes, nothing else.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut live = false;
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut q = ' ';
    while i < cs.len() {
        let c = cs[i];
        match q {
            '\'' => {
                if c == '\'' {
                    q = ' ';
                } else {
                    cur.push(c);
                }
            }
            '"' => {
                if c == '"' {
                    q = ' ';
                } else if c == '\\' && matches!(cs.get(i + 1), Some('"' | '$' | '`' | '\\')) {
                    i += 1;
                    cur.push(cs[i]);
                } else {
                    cur.push(c);
                }
            }
            _ => match c {
                '\'' | '"' => {
                    q = c;
                    live = true;
                }
                '\\' => {
                    i += 1;
                    cur.push(cs[i]);
                    live = true;
                }
                c if c.is_whitespace() => {
                    if live || !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                        live = false;
                    }
                }
                c => cur.push(c),
            },
        }
        i += 1;
    }
    assert_eq!(q, ' ', "unterminated quote in {s}");
    if live || !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[test]
fn event_lists_have_their_documented_size() {
    assert_eq!(CODEX_HOOK_EVENTS.len(), 14);
    assert_eq!(CURSOR_HOOK_EVENTS.len(), 21);
}

#[test]
fn config_key_rules() {
    assert_eq!(
        config_key("supermemory", "supermemory").as_deref(),
        Some("supermemory")
    );
    assert_eq!(config_key("w", "lint_mcp").as_deref(), Some("w-lint-mcp"));
    assert_eq!(config_key("w", "a..b").as_deref(), Some("w-a-b"));
    let long = "x".repeat(70);
    let k = config_key("w", &long).unwrap();
    assert_eq!(k.len(), 64);
    assert!(k.starts_with("w-xxx"));
    assert_eq!(config_key("w", "__").as_deref(), Some("w"));
    assert_eq!(config_key("__", "__"), None);
    // A cut that lands on a dash does not leave one at the end.
    let k = config_key("w", &format!("{}-y", "x".repeat(61))).unwrap();
    assert_eq!(k.len(), 63);
    assert!(!k.ends_with('-'));
}

#[test]
fn two_servers_one_key() {
    // The planner (Task 3, via Claims) turns the second into name_taken
    // "same name as mcp_server:lint-mcp"; the pure half is that both names
    // give one key.
    assert_eq!(config_key("w", "lint-mcp"), config_key("w", "lint_mcp"));
}

#[test]
fn shell_root_quotes_outside_quotes() {
    let r = shell_root("${CLAUDE_PLUGIN_ROOT}/x.sh a", VAR, ROOT).unwrap();
    assert_eq!(r, "\"/H/Library/Application Support/S/x\"/x.sh a");
}

#[test]
fn shell_root_inside_double_and_single_quotes() {
    let r = shell_root("node \"${CLAUDE_PLUGIN_ROOT}/a.js\"", VAR, ROOT).unwrap();
    assert_eq!(r, "node \"/H/Library/Application Support/S/x/a.js\"");
    let r = shell_root("node '${CLAUDE_PLUGIN_ROOT}/a.js'", VAR, ROOT).unwrap();
    assert_eq!(r, "node '/H/Library/Application Support/S/x/a.js'");
    // No variable: unchanged.
    assert_eq!(
        shell_root("echo 'a b' \"c\"", VAR, ROOT).unwrap(),
        "echo 'a b' \"c\""
    );
}

#[test]
fn shell_root_refuses_heredocs_and_comments_it_cannot_place() {
    for c in [
        "echo hi;# it's\nsh ${CLAUDE_PLUGIN_ROOT}/x",
        "cat <<EOF\nit's ${CLAUDE_PLUGIN_ROOT}\nEOF",
        "(# x'\n${CLAUDE_PLUGIN_ROOT}/a)",
    ] {
        assert!(shell_root(c, VAR, ROOT).is_err(), "{c}");
    }
    for c in [
        "echo $# ${CLAUDE_PLUGIN_ROOT}/a",
        "echo a#b ${CLAUDE_PLUGIN_ROOT}/a",
        "echo \"x # y\" ${CLAUDE_PLUGIN_ROOT}/a",
        "echo ${#X} ${CLAUDE_PLUGIN_ROOT}/a",
    ] {
        assert!(shell_root(c, VAR, ROOT).is_ok(), "{c}");
    }
    assert_eq!(
        shell_root("cat <<EOF # it's", VAR, ROOT).unwrap(),
        "cat <<EOF # it's"
    );
}

#[test]
fn shell_root_escapes_and_refuses() {
    let r = shell_root("\"${CLAUDE_PLUGIN_ROOT}/a\"", VAR, "/Users/o\"x$y`z\\w").unwrap();
    assert_eq!(r, "\"/Users/o\\\"x\\$y\\`z\\\\w/a\"");
    let r = shell_root("${CLAUDE_PLUGIN_ROOT}/a", VAR, "/Users/o'brien").unwrap();
    assert_eq!(r, "\"/Users/o'brien\"/a");
    assert!(shell_root("'${CLAUDE_PLUGIN_ROOT}/a'", VAR, "/Users/o'brien").is_err());
    assert!(shell_root("${CLAUDE_PLUGIN_ROOT}", VAR, "/a\nb").is_err());
    assert!(shell_root("${CLAUDE_PLUGIN_ROOT}", VAR, "/a\0b").is_err());
    // A variable the shell sees escaped is not ours.
    let cmd = "echo \\${CLAUDE_PLUGIN_ROOT}";
    assert_eq!(shell_root(cmd, VAR, ROOT).unwrap(), cmd);
}

#[test]
fn shell_root_refuses_unmodelled_shell_features() {
    for cmd in [
        "echo \"$(cat ${CLAUDE_PLUGIN_ROOT}/f)\"",
        "echo \"`dirname ${CLAUDE_PLUGIN_ROOT}`\"",
        "\"$(echo 'a\"b')\" ${CLAUDE_PLUGIN_ROOT}",
        "$'it\\'s' ${CLAUDE_PLUGIN_ROOT}",
        "echo hi # it's ${CLAUDE_PLUGIN_ROOT}",
        "${CLAUDE_PLUGIN_ROOT}/x # note",
        "echo $\"x\" ${CLAUDE_PLUGIN_ROOT}",
    ] {
        assert_eq!(
            shell_root(cmd, VAR, ROOT).unwrap_err(),
            "this command uses shell features Scenery cannot rewrite safely",
            "{cmd}"
        );
    }
    // Without the variable nothing is looked at.
    assert_eq!(
        shell_root("echo \"$(date)\" # c", VAR, ROOT).unwrap(),
        "echo \"$(date)\" # c"
    );
    // A `#` inside a word or quotes is not a comment.
    assert!(shell_root("echo a#b '#' \"#\" ${CLAUDE_PLUGIN_ROOT}", VAR, ROOT).is_ok());
}

#[test]
fn shell_root_result_tokenises_to_one_word() {
    let roots = [
        ROOT,
        "/Users/o'brien/Library/Application Support/S/x",
        "/Users/o\"x/a b",
        "/Users/$HOME/`id`/a\\b",
        "/U s/\"q\"/$x/`y`/\\z",
    ];
    for root in roots {
        for cmd in [
            "${CLAUDE_PLUGIN_ROOT}/x.sh a",
            "sh ${CLAUDE_PLUGIN_ROOT}/x.sh",
            "node \"${CLAUDE_PLUGIN_ROOT}/a.js\" --b",
            "FOO=1 ${CLAUDE_PLUGIN_ROOT}",
            "${CLAUDE_PLUGIN_ROOT}foo bar",
            "${CLAUDE_PLUGIN_ROOT}/a ${CLAUDE_PLUGIN_ROOT}/b",
            "sh \"${CLAUDE_PLUGIN_ROOT}/a\" '${CLAUDE_PLUGIN_ROOT}x'",
        ] {
            // Single quotes cannot hold a quote character.
            if cmd.contains("'${") && root.contains('\'') {
                continue;
            }
            let out = shell_root(cmd, VAR, root).unwrap();
            let got = words(&out);
            let template = words(&cmd.replace(VAR, "R"));
            assert_eq!(got.len(), template.len(), "{out} -> {got:?}");
            for (g, t) in got.iter().zip(&template) {
                assert_eq!(*g, t.replace('R', root), "{out}");
            }
        }
    }
    // Single quotes keep the path as one word when it holds no quote.
    let out = shell_root("cat '${CLAUDE_PLUGIN_ROOT}/a b'", VAR, ROOT).unwrap();
    assert_eq!(
        words(&out),
        vec!["cat", "/H/Library/Application Support/S/x/a b"]
    );
}

#[test]
fn argv_root_is_a_plain_replace() {
    assert_eq!(
        argv_root(
            "${CLAUDE_PLUGIN_ROOT}/s.js:${CLAUDE_PLUGIN_ROOT}",
            VAR,
            "/a b"
        ),
        "/a b/s.js:/a b"
    );
    assert_eq!(
        argv_root("${CURSOR_PLUGIN_ROOT}/x", "${CURSOR_PLUGIN_ROOT}", "/r"),
        "/r/x"
    );
}

#[test]
fn vars_in_sorts_every_kind() {
    let v = json!({
        "command": "${CLAUDE_PLUGIN_ROOT}/run",
        "args": ["${CLAUDE_PLUGIN_DATA}/x", "${user_config.KEY}", "${Z}", "${A}", "${A}"],
        "env": {"P": "${CLAUDE_PROJECT_DIR}", "Q": "${HOME:-/tmp}", "R": "${B:-1}", "N": 3},
        "url": "no variables $here"
    });
    let got = vars_in(&v);
    assert!(got.plugin_root);
    assert_eq!(
        got.blocked,
        vec![
            "CLAUDE_PLUGIN_DATA",
            "CLAUDE_PROJECT_DIR",
            "user_config.KEY"
        ]
    );
    assert_eq!(got.env, vec!["A", "Z"]);
    assert_eq!(got.defaults, vec!["B", "HOME"]);
    assert_eq!(vars_in(&json!({"a": "x"})), Vars::default());
}

#[test]
fn new_types_serialise_as_the_contract_says_and_old_json_is_unchanged() {
    use crate::market::adapters::{ConfigEdit, EditOp, PartDelivery, PartKind, PartPlan};
    assert_eq!(
        serde_json::to_value(PartDelivery::Config).unwrap(),
        "config"
    );
    for (r, s) in [
        (SkipReason::ConfigUnusable, "config_unusable"),
        (SkipReason::ClientSettings, "client_settings"),
        (SkipReason::Variables, "variables"),
        (SkipReason::NoHookFile, "no_hook_file"),
        (SkipReason::NotForThisClient, "not_for_this_client"),
        (SkipReason::RelativePath, "relative_path"),
    ] {
        assert_eq!(serde_json::to_value(r).unwrap(), s);
    }
    // A part with no key and an edit with no new fields serialise as before.
    let part = PartPlan {
        kind: PartKind::Command,
        name: "c".into(),
        delivery: PartDelivery::Skipped,
        reason: None,
        note: None,
        losses: Vec::new(),
        path: None,
        key: None,
    };
    assert!(serde_json::to_value(&part).unwrap().get("key").is_none());
    let old = json!({"file":"/f","created_file":false,
        "op":{"op":"insert_member","path":["a"],"value":1,"created_parents":0}});
    let edit: ConfigEdit = serde_json::from_value(old.clone()).unwrap();
    assert!(edit.written && !edit.off && edit.part.is_none() && edit.next.is_none());
    assert_eq!(serde_json::to_value(&edit).unwrap(), old);
    let new = ConfigEdit {
        part: Some("mcp:k".into()),
        written: false,
        off: true,
        next: Some(EditOp::AppendElement {
            path: vec!["hooks".into()],
            value: json!(1),
        }),
        ..edit
    };
    let back: ConfigEdit = serde_json::from_value(serde_json::to_value(&new).unwrap()).unwrap();
    assert_eq!(back, new);
}
