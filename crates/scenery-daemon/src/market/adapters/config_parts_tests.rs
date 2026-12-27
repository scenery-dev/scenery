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

// -- the config engine, with a fake client ----------------------------------------------

fn hook_edit(cmd: &str) -> ConfigEdit {
    ConfigEdit {
        file: "/h/.codex/hooks.json".into(),
        created_file: false,
        op: EditOp::AppendElement {
            path: vec!["hooks".into(), "Stop".into()],
            value: json!({"hooks": [{"type": "command", "command": cmd}]}),
        },
        part: Some("hook:Stop".into()),
        written: true,
        off: false,
        next: None,
    }
}

#[test]
fn f5_edited_element_is_bounded_by_the_store_path_and_skips_siblings() {
    let a = hook_edit("sh \"/D/market/plugins/m/a/x.sh\"");
    let a2 = hook_edit("sh \"/D/market/plugins/m/a/y.sh\"");
    let EditOp::AppendElement { value: va, .. } = &a.op else {
        unreachable!()
    };
    // Plugin `ab`'s element is not plugin `a`'s, edited or not.
    let ab =
        json!({"hooks": [{"type": "command", "command": "sh \"/D/market/plugins/m/ab/x.sh\""}]});
    assert_eq!(
        edited_element(std::slice::from_ref(&ab), &a, std::slice::from_ref(&a)),
        None
    );
    // An edited element of `a` is found.
    let edited = json!({"hooks": [{"type": "command", "command": "sh \"/D/market/plugins/m/a/x.sh\" --mine"}]});
    assert_eq!(
        edited_element(&[ab.clone(), edited.clone()], &a, std::slice::from_ref(&a)),
        Some(edited.clone())
    );
    // The sibling's own element is not this edit's even when this one's is gone.
    let EditOp::AppendElement { value: vb, .. } = &a2.op else {
        unreachable!()
    };
    assert_eq!(
        edited_element(std::slice::from_ref(vb), &a, &[a.clone(), a2.clone()]),
        None
    );
    assert_eq!(
        edited_element(std::slice::from_ref(va), &a, &[a.clone(), a2.clone()]),
        Some(va.clone())
    );
}

mod engine {
    use super::*;
    use crate::market::adapters::parts::PartsPlanner;
    use crate::market::adapters::translate::{Output, Source, Translation};
    use crate::market::adapters::{ClientPlanner, MarketPluginRecord, PlanCtx};
    use crate::market::plugin::{FilePart, HookPart, McpDef, McpPart};
    use std::cell::RefCell;

    const STORE: &str = "/D/market/plugins/scn-o-r/w";
    const KEY: &str = "w@scn-o-r";

    /// Writes MCP members to `~/.fake/mcp.json`, hook elements to
    /// `~/.fake/hooks.json` and a server named `toml*` as a table in
    /// `~/.fake/config.toml`.
    struct FakeClient;

    impl PartsClient for FakeClient {
        fn client(&self) -> ClientId {
            ClientId::Codex
        }
        fn target_dirs(&self, home: &Path, _plugin: &str) -> Vec<PathBuf> {
            vec![home.join(".fake/cmds")]
        }
        fn command(&self, home: &Path, src: &Source) -> Translation {
            Translation::Write {
                out: Output::File {
                    path: home.join(".fake/cmds").join(format!("{}.md", src.name)),
                    bytes: src.text.as_bytes().to_vec(),
                },
                losses: Vec::new(),
            }
        }
        fn agent(&self, _home: &Path, _src: &Source) -> Translation {
            Translation::Skip {
                reason: SkipReason::NotYet,
                note: None,
            }
        }
        fn name_taken(&self, _h: &Path, out: &Output, _k: PartKind, _n: &str) -> bool {
            out.path().exists()
        }
        fn config_files(&self, home: &Path) -> Vec<PathBuf> {
            ["mcp.json", "hooks.json", "config.toml"]
                .iter()
                .map(|f| home.join(".fake").join(f))
                .collect()
        }
        fn mcp(&self, home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
            let Some(key) = config_key(plugin, &def.name) else {
                return ConfigTranslation::Skip {
                    reason: SkipReason::InvalidName,
                    note: None,
                };
            };
            let cmd = def.config.get("command").cloned().unwrap_or(json!("x"));
            let args = def.config.get("args").cloned().unwrap_or(json!([]));
            let out = if def.name.starts_with("toml") {
                let mut t = toml_edit::Table::new();
                t["command"] = toml_edit::value(cmd.as_str().unwrap_or("x"));
                let mut a = toml_edit::Array::new();
                for x in args.as_array().unwrap() {
                    a.push(x.as_str().unwrap());
                }
                t["args"] = toml_edit::value(a);
                t["root"] = toml_edit::value(root);
                ConfigOut::Table {
                    file: home.join(".fake/config.toml"),
                    table: vec!["mcp_servers".into(), key.clone()],
                    value: t,
                }
            } else {
                ConfigOut::Member {
                    file: home.join(".fake/mcp.json"),
                    path: vec!["mcpServers".into(), key.clone()],
                    value: json!({"command": cmd, "args": args}),
                }
            };
            ConfigTranslation::Write {
                outs: vec![out],
                key: Some(key),
                losses: Vec::new(),
            }
        }
        fn hooks(
            &self,
            home: &Path,
            desc: &PluginDescription,
            root: &str,
        ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
            desc.hooks
                .iter()
                .map(|h| {
                    let t = if h.event == "Bad" {
                        ConfigTranslation::Skip {
                            reason: SkipReason::NoClientSupport,
                            note: None,
                        }
                    } else {
                        ConfigTranslation::Write {
                            outs: vec![ConfigOut::Element {
                                file: home.join(".fake/hooks.json"),
                                path: vec!["hooks".into(), h.event.clone()],
                                value: json!({"matcher": "*", "hooks": [{
                                    "type": "command",
                                    "command": format!("sh \"{root}/{}.sh\"", h.event)
                                }]}),
                            }],
                            key: None,
                            losses: Vec::new(),
                        }
                    };
                    (h.event.clone(), t, h.commands.clone())
                })
                .collect()
        }
    }

    static FAKE: FakeClient = FakeClient;

    struct Env {
        home: tempfile::TempDir,
        tree: tempfile::TempDir,
    }

    fn env() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            tree: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(e.home.path().join(".codex")).unwrap();
        fs::create_dir_all(e.home.path().join(".fake")).unwrap();
        fs::create_dir_all(e.tree.path().join("commands")).unwrap();
        fs::write(e.tree.path().join("commands/edit.md"), "Edit\n").unwrap();
        e
    }

    fn fake(e: &Env, f: &str) -> PathBuf {
        e.home.path().join(".fake").join(f)
    }

    fn put(e: &Env, f: &str, text: &str) {
        fs::write(fake(e, f), text).unwrap();
    }

    fn read(e: &Env, f: &str) -> Option<String> {
        fs::read_to_string(fake(e, f)).ok()
    }

    fn jread(e: &Env, f: &str) -> Value {
        serde_json::from_str(&read(e, f).unwrap()).unwrap()
    }

    /// Servers `(name, arg)` and hook events.
    fn desc_with(servers: &[(&str, &str)], events: &[&str]) -> PluginDescription {
        PluginDescription {
            item_id: "market:o/r:plugin:w".into(),
            name: "w".into(),
            description: None,
            version: "1.0.0".into(),
            repo: "o/r".into(),
            commit: "c".into(),
            folder: "".into(),
            skills: Vec::new(),
            commands: vec!["edit".into()],
            agents: Vec::new(),
            command_files: vec![FilePart {
                name: "edit".into(),
                dest: "commands/edit.md".into(),
            }],
            agent_files: Vec::new(),
            command_dupes: Vec::new(),
            agent_dupes: Vec::new(),
            hooks: events
                .iter()
                .map(|e| HookPart {
                    event: (*e).into(),
                    commands: vec!["echo checking".into()],
                })
                .collect(),
            mcp_servers: servers
                .iter()
                .map(|(n, _)| McpPart {
                    name: (*n).into(),
                    command: "npx -y lint-mcp".into(),
                    env_vars: Vec::new(),
                })
                .collect(),
            lsp_servers: Vec::new(),
            also_runs: Vec::new(),
            manifests: vec!["claude".into()],
            entry: Default::default(),
            mcp_defs: servers
                .iter()
                .map(|(n, a)| McpDef {
                    name: (*n).into(),
                    config: serde_json::from_value(json!({"command": "npx", "args": ["-y", a]}))
                        .unwrap(),
                })
                .collect(),
            hook_sources: Vec::new(),
            unreadable: Vec::new(),
            files: Vec::new(),
        }
    }

    fn plan_for(
        e: &Env,
        d: &PluginDescription,
        installed: Option<&MarketPluginRecord>,
    ) -> ClientPlan {
        PartsPlanner(&FAKE).plan(
            d,
            &PlanCtx {
                home: e.home.path(),
                shared_taken: &BTreeSet::new(),
                owned_marketplaces: &BTreeSet::new(),
                installed,
                source: Some(e.tree.path()),
                store_root: Some(Path::new(STORE)),
                other_config: &[],
            },
        )
    }

    fn rec0() -> ClientRecord {
        ClientRecord {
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
        }
    }

    type Saved = RefCell<Vec<(ClientRecord, CreatedLedger)>>;

    fn real() -> ConfigHooks {
        ConfigHooks::real()
    }

    fn apply(
        e: &Env,
        d: &PluginDescription,
        hooks: &ConfigHooks,
        rec: &mut ClientRecord,
        ledger: &mut CreatedLedger,
        saved: &Saved,
    ) -> Result<(), ApplyError> {
        let p = plan_for(e, d, None);
        let outs = translate_config(&FAKE, e.home.path(), d, &p, STORE);
        apply_config(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks,
            },
            &FAKE,
            &p,
            &outs,
            rec,
            ledger,
            &mut |r, l| {
                saved.borrow_mut().push((r.clone(), l.clone()));
                Ok(())
            },
        )
    }

    fn installed(e: &Env, d: &PluginDescription) -> (ClientRecord, CreatedLedger, Saved) {
        let (mut rec, mut ledger, saved) = (rec0(), CreatedLedger::default(), Saved::default());
        apply(e, d, &real(), &mut rec, &mut ledger, &saved).unwrap();
        (rec, ledger, saved)
    }

    fn snapshot(e: &Env) -> Vec<(String, Option<Vec<u8>>)> {
        ["mcp.json", "hooks.json", "config.toml"]
            .iter()
            .map(|f| (f.to_string(), fs::read(fake(e, f)).ok()))
            .collect()
    }

    const ALL: &str = r#"{"mcpServers":{"mine":{"command":"x"}},"hooks":{}}"#;

    #[test]
    fn plan_lists_config_parts_with_key_path_and_disclosure() {
        let e = env();
        let d = desc_with(&[("lint", "lint-mcp")], &["PreToolUse"]);
        let p = plan_for(&e, &d, None);
        assert_eq!(
            p.starts_mcp,
            vec![McpPart {
                name: "w-lint".into(),
                command: "npx -y lint-mcp".into(),
                env_vars: Vec::new(),
            }]
        );
        assert_eq!(
            p.runs_hooks,
            vec![HookPart {
                event: "PreToolUse".into(),
                commands: vec!["echo checking".into()]
            }]
        );
        let m = p
            .parts
            .iter()
            .find(|x| x.kind == PartKind::McpServer)
            .unwrap();
        assert_eq!(m.delivery, PartDelivery::Config);
        assert_eq!(m.key.as_deref(), Some("w-lint"));
        assert_eq!(m.path.as_deref(), Some("~/.fake/mcp.json"));
        let h = p.parts.iter().find(|x| x.kind == PartKind::Hook).unwrap();
        assert_eq!(h.delivery, PartDelivery::Config);
        assert_eq!(h.path.as_deref(), Some("~/.fake/hooks.json"));
        // Config parts count as delivered.
        assert_eq!(p.summary, crate::market::adapters::Summary::Everything);
    }

    #[test]
    fn two_servers_one_key_is_name_taken() {
        let e = env();
        let d = desc_with(&[("lint-mcp", "a"), ("lint_mcp", "b")], &[]);
        let p = plan_for(&e, &d, None);
        let servers: Vec<_> = p
            .parts
            .iter()
            .filter(|x| x.kind == PartKind::McpServer)
            .collect();
        assert_eq!(servers[0].delivery, PartDelivery::Config);
        assert_eq!(servers[1].delivery, PartDelivery::Skipped);
        assert_eq!(servers[1].reason, Some(SkipReason::NameTaken));
        assert_eq!(
            servers[1].note.as_deref(),
            Some("same name as mcp_server:lint-mcp")
        );
        assert_eq!(p.starts_mcp.len(), 1);
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn unusable_config_skips_only_config_parts() {
        let e = env();
        put(&e, "mcp.json", "// mine\n{}\n");
        let d = desc_with(&[("lint", "x")], &["PreToolUse"]);
        let p = plan_for(&e, &d, None);
        for k in [PartKind::McpServer, PartKind::Hook] {
            let x = p.parts.iter().find(|x| x.kind == k).unwrap();
            assert_eq!(x.reason, Some(SkipReason::ConfigUnusable), "{k:?}");
            assert!(x.note.as_deref().unwrap().contains("~/.fake/mcp.json"));
        }
        let c = p
            .parts
            .iter()
            .find(|x| x.kind == PartKind::Command)
            .unwrap();
        assert_eq!(c.delivery, PartDelivery::Translated);
        assert!(p.starts_mcp.is_empty() && p.runs_hooks.is_empty());
    }

    #[test]
    fn existing_key_is_name_taken_and_bytes_untouched() {
        let e = env();
        let mine = r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#;
        put(&e, "mcp.json", mine);
        put(
            &e,
            "config.toml",
            "[mcp_servers.w-toml]\ncommand = \"mine\"\n",
        );
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &[]);
        let p = plan_for(&e, &d, None);
        for x in p.parts.iter().filter(|x| x.kind == PartKind::McpServer) {
            assert_eq!(x.reason, Some(SkipReason::NameTaken), "{x:?}");
            assert!(x.key.is_some() && x.path.is_some());
        }
        let before = snapshot(&e);
        let (rec, ..) = installed(&e, &d);
        assert!(rec.edits.is_empty());
        assert_eq!(before, snapshot(&e));
    }

    #[test]
    fn apply_records_every_edit_before_writing() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &["PreToolUse"]);
        let (mut rec, mut ledger) = (rec0(), CreatedLedger::default());
        let p = plan_for(&e, &d, None);
        let outs = translate_config(&FAKE, e.home.path(), &d, &p, STORE);
        let seen: RefCell<Vec<(bool, bool)>> = RefCell::new(Vec::new());
        let mcp = fake(&e, "mcp.json");
        apply_config(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks: &real(),
            },
            &FAKE,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |r, _| {
                if let Some(ed) = r
                    .edits
                    .iter()
                    .find(|x| x.part.as_deref() == Some("mcp:w-lint"))
                {
                    let has = fs::read_to_string(&mcp)
                        .map(|t| t.contains("w-lint"))
                        .unwrap_or(false);
                    seen.borrow_mut().push((ed.written, has));
                }
                Ok(())
            },
        )
        .unwrap();
        let seen = seen.into_inner();
        assert!(seen.contains(&(false, false)), "{seen:?}");
        assert!(seen.contains(&(true, true)), "{seen:?}");
        assert!(!seen.contains(&(false, true)), "{seen:?}");
        assert!(rec.edits.iter().all(|x| x.written));
        assert!(rec.delivered.iter().any(|x| x.kind == PartKind::McpServer));
    }

    fn crash_desc() -> PluginDescription {
        desc_with(&[("lint", "x"), ("toml-srv", "y")], &["PreToolUse", "Stop"])
    }

    #[test]
    fn crash_after_each_edit_is_undone() {
        for i in 0..4usize {
            let e = env();
            put(&e, "hooks.json", "{\n  \"hooks\": {\"Other\": []}\n}\n");
            let before = snapshot(&e);
            let d = crash_desc();
            let hooks = ConfigHooks {
                after_edit: Box::new(move |n| {
                    if n == i {
                        StepHook::Crash
                    } else {
                        StepHook::Go
                    }
                }),
            };
            let (mut rec, mut ledger, saved) = (rec0(), CreatedLedger::default(), Saved::default());
            let r = apply(&e, &d, &hooks, &mut rec, &mut ledger, &saved);
            assert!(matches!(r, Err(ApplyError::Crash)), "{i}");
            // Recovery works from the last saved record and ledger.
            let (mut srec, mut sledger) = saved.borrow().last().cloned().unwrap();
            remove_config(
                e.home.path(),
                &FAKE,
                "w",
                &mut srec,
                &mut sledger,
                &mut Vec::new(),
            )
            .unwrap();
            assert_eq!(before, snapshot(&e), "crash after edit {i}");
            assert!(srec.edits.is_empty());
        }
    }

    #[test]
    fn crash_between_record_and_write_is_undone_too() {
        // Every saved record, not only the last one, can be undone.
        let e = env();
        put(&e, "mcp.json", ALL);
        let before = snapshot(&e);
        let d = crash_desc();
        let (_rec, _ledger, saved) = installed(&e, &d);
        let states = saved.borrow().clone();
        assert!(states.len() > 6);
        for (n, (r, l)) in states.iter().enumerate() {
            // Re-run the install up to that save: put the files back first.
            let e2 = env();
            put(&e2, "mcp.json", ALL);
            let (mut rec, mut ledger, sv) = (rec0(), CreatedLedger::default(), Saved::default());
            let count = RefCell::new(0usize);
            let stop = n;
            let p = plan_for(&e2, &d, None);
            let outs = translate_config(&FAKE, e2.home.path(), &d, &p, STORE);
            let _ = apply_config(
                &ConfigCtx {
                    home: e2.home.path(),
                    key: KEY,
                    hooks: &real(),
                },
                &FAKE,
                &p,
                &outs,
                &mut rec,
                &mut ledger,
                &mut |r, l| {
                    sv.borrow_mut().push((r.clone(), l.clone()));
                    *count.borrow_mut() += 1;
                    if *count.borrow() > stop {
                        anyhow::bail!("stop");
                    }
                    Ok(())
                },
            );
            let (mut srec, mut sl) = sv
                .borrow()
                .last()
                .cloned()
                .unwrap_or((r.clone(), l.clone()));
            let _ = remove_config(
                e2.home.path(),
                &FAKE,
                "w",
                &mut srec,
                &mut sl,
                &mut Vec::new(),
            );
            assert_eq!(before, snapshot(&e2), "save {n}");
        }
    }

    #[test]
    fn key_added_by_user_between_plan_and_write_becomes_name_taken() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &["PreToolUse"]);
        let p = plan_for(&e, &d, None);
        let outs = translate_config(&FAKE, e.home.path(), &d, &p, STORE);
        let mine = r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#;
        put(&e, "mcp.json", mine);
        let (mut rec, mut ledger) = (rec0(), CreatedLedger::default());
        apply_config(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks: &real(),
            },
            &FAKE,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(read(&e, "mcp.json").unwrap(), mine);
        assert!(rec
            .edits
            .iter()
            .all(|x| !x.part.as_deref().unwrap().starts_with("mcp:")));
        let s = rec
            .skipped
            .iter()
            .find(|x| x.kind == PartKind::McpServer)
            .unwrap();
        assert_eq!(s.reason, Some(SkipReason::NameTaken));
        assert!(!rec.delivered.iter().any(|x| x.kind == PartKind::McpServer));
        assert_eq!(rec.status, "partial");
        // The hook still went in.
        assert!(read(&e, "hooks.json").unwrap().contains("PreToolUse"));
    }

    #[test]
    fn failure_undoes_this_clients_edits_and_files() {
        let e = env();
        put(&e, "hooks.json", "{\"hooks\":{}}");
        let before = snapshot(&e);
        let d = crash_desc();
        let hooks = ConfigHooks {
            after_edit: Box::new(|n| if n == 2 { StepHook::Fail } else { StepHook::Go }),
        };
        let (mut rec, mut ledger, saved) = (rec0(), CreatedLedger::default(), Saved::default());
        let r = apply(&e, &d, &hooks, &mut rec, &mut ledger, &saved);
        assert!(matches!(r, Err(ApplyError::Failed { .. })));
        assert_eq!(before, snapshot(&e));
        assert!(rec.edits.is_empty());
        assert!(ledger.files.is_empty() && ledger.members.is_empty());
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn remove_sets_aside_edited_entry() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        put(
            &e,
            "mcp.json",
            r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#,
        );
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        let kept = e
            .home
            .path()
            .join("Scenery-restored/w-codex-mcp-w-lint/w-lint.json");
        assert_eq!(aside, vec![kept.to_string_lossy().to_string()]);
        let v: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
        assert_eq!(v, json!({"w-lint": {"command": "mine"}}));
        // The entry is out, and the file Scenery made is gone.
        assert!(read(&e, "mcp.json").is_none());
        assert!(rec.edits.is_empty());
    }

    #[test]
    fn remove_sets_aside_edited_toml_table() {
        let e = env();
        let d = desc_with(&[("toml", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let t = read(&e, "config.toml").unwrap();
        put(
            &e,
            "config.toml",
            &t.replace("command = \"npx\"", "command = \"mine\""),
        );
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(aside.len(), 1);
        assert!(fs::read_to_string(&aside[0]).unwrap().contains("mine"));
        assert!(read(&e, "config.toml").is_none());
    }

    #[test]
    fn unconfirmed_edit_with_other_value_is_left_alone() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        rec.edits[0].written = false;
        let mine = r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#;
        put(&e, "mcp.json", mine);
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(read(&e, "mcp.json").unwrap(), mine);
        assert!(aside.is_empty() && rec.edits.is_empty());
    }

    #[test]
    fn deleted_entry_counts_as_removed() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &["Stop"]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        put(&e, "mcp.json", "{}");
        put(&e, "hooks.json", "{}");
        put(&e, "config.toml", "[other]\na = 1\n");
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(rec.edits.is_empty());
        assert_eq!(read(&e, "config.toml").unwrap(), "[other]\na = 1\n");
    }

    #[test]
    fn turn_off_takes_out_and_turn_on_puts_back() {
        let e = env();
        put(&e, "mcp.json", ALL);
        put(&e, "hooks.json", "{\"hooks\":{\"Other\":[1]}}\n");
        put(&e, "config.toml", "[a]\nb = 1\n");
        let before = snapshot(&e);
        let d = crash_desc();
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let after = snapshot(&e);
        assert_ne!(before, after);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        let mut aside = Vec::new();
        let left = set_config_enabled(
            e.home.path(),
            &FAKE,
            KEY,
            &[],
            &mut rec,
            &mut ledger,
            &mut save,
            &mut aside,
            false,
        )
        .unwrap();
        assert!(left.is_empty());
        assert_eq!(before, snapshot(&e));
        assert!(rec.edits.iter().all(|x| x.off));
        let left = set_config_enabled(
            e.home.path(),
            &FAKE,
            KEY,
            &[],
            &mut rec,
            &mut ledger,
            &mut save,
            &mut aside,
            true,
        )
        .unwrap();
        assert!(left.is_empty());
        assert!(rec.edits.iter().all(|x| !x.off && x.written));
        assert_eq!(after, snapshot(&e));
        // And everything still comes out exactly.
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(before, snapshot(&e));
    }

    #[test]
    fn turn_off_and_on_with_created_files() {
        let e = env();
        let before = snapshot(&e);
        let d = crash_desc();
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let after = snapshot(&e);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        let mut aside = Vec::new();
        for on in [false, true] {
            set_config_enabled(
                e.home.path(),
                &FAKE,
                KEY,
                &[],
                &mut rec,
                &mut ledger,
                &mut save,
                &mut aside,
                on,
            )
            .unwrap();
            assert_eq!(if on { &after } else { &before }, &snapshot(&e));
        }
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(before, snapshot(&e));
    }

    #[test]
    fn turn_on_with_key_taken_keeps_it_off_and_names_it() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &["Stop"]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        let mut aside = Vec::new();
        set_config_enabled(
            e.home.path(),
            &FAKE,
            KEY,
            &[],
            &mut rec,
            &mut ledger,
            &mut save,
            &mut aside,
            false,
        )
        .unwrap();
        let mine = r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#;
        put(&e, "mcp.json", mine);
        let left = set_config_enabled(
            e.home.path(),
            &FAKE,
            KEY,
            &[],
            &mut rec,
            &mut ledger,
            &mut save,
            &mut aside,
            true,
        )
        .unwrap();
        assert_eq!(left, vec!["w-lint".to_string()]);
        assert_eq!(read(&e, "mcp.json").unwrap(), mine);
        assert!(read(&e, "hooks.json").unwrap().contains("Stop"));
        assert!(read(&e, "config.toml").unwrap().contains("w-toml"));
        assert!(config_stuck_off(&rec));
        assert_eq!(rec.edits.iter().filter(|x| x.off).count(), 1);
        // Removing the plugin never touches the user's entry.
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(read(&e, "mcp.json").unwrap(), mine);
        assert!(rec.edits.is_empty());
        assert!(read(&e, "hooks.json").is_none() && read(&e, "config.toml").is_none());
    }

    #[test]
    fn turn_on_with_one_toml_table_taken_writes_the_rest() {
        let e = env();
        let d = desc_with(&[("toml-a", "x"), ("toml-b", "y")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        let mut aside = Vec::new();
        let off =
            |on, rec: &mut ClientRecord, ledger: &mut CreatedLedger, aside: &mut Vec<String>| {
                let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
                set_config_enabled(
                    e.home.path(),
                    &FAKE,
                    KEY,
                    &[],
                    rec,
                    ledger,
                    &mut save,
                    aside,
                    on,
                )
                .unwrap()
            };
        let _ = &mut save;
        off(false, &mut rec, &mut ledger, &mut aside);
        put(
            &e,
            "config.toml",
            "[mcp_servers.w-toml-a]\ncommand = \"mine\"\n",
        );
        let left = off(true, &mut rec, &mut ledger, &mut aside);
        assert_eq!(left, vec!["w-toml-a".to_string()]);
        let t = read(&e, "config.toml").unwrap();
        assert!(t.contains("w-toml-b") && t.contains("\"mine\""));
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(
            read(&e, "config.toml").unwrap(),
            "[mcp_servers.w-toml-a]\ncommand = \"mine\"\n"
        );
    }

    fn mp_of(rec: &ClientRecord) -> MarketPluginRecord {
        MarketPluginRecord {
            provenance: crate::managed_paths::local::MarketProvenance {
                origin: "local_market".into(),
                item_id: "market:o/r:plugin:w".into(),
                repo: "o/r".into(),
                commit: "c".into(),
                content_hash: "h".into(),
                accepted_findings: false,
                installed_at: "now".into(),
                update_backups: Vec::new(),
                edited_backups: Vec::new(),
                updating_to: None,
                part_of: None,
            },
            name: "w".into(),
            version: "1".into(),
            marketplace: "m".into(),
            shared_skills: Vec::new(),
            clients: vec![rec.clone()],
            adding: None,
            parts: None,
            installed_fingerprint: None,
            store: None,
        }
    }

    fn update_to(
        e: &Env,
        d: &PluginDescription,
        rec: &mut ClientRecord,
        ledger: &mut CreatedLedger,
        hooks: &ConfigHooks,
    ) -> Result<ConfigUndo, String> {
        let mp = mp_of(rec);
        let p = plan_for(e, d, Some(&mp));
        let outs = translate_config(&FAKE, e.home.path(), d, &p, STORE);
        update_config_deferred(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks,
            },
            &FAKE,
            &outs,
            rec,
            ledger,
            &mut |_, _| Ok(()),
        )
    }

    #[test]
    fn update_replaces_changed_adds_new_removes_dropped() {
        let e = env();
        put(&e, "mcp.json", ALL);
        let d1 = desc_with(
            &[
                ("keep", "k"),
                ("change", "1"),
                ("gone", "g"),
                ("toml", "t1"),
            ],
            &["Stop"],
        );
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let d2 = desc_with(
            &[("keep", "k"), ("change", "2"), ("new", "n"), ("toml", "t2")],
            &["PreToolUse"],
        );
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        let m = jread(&e, "mcp.json");
        let s = &m["mcpServers"];
        assert_eq!(s["w-change"]["args"], json!(["-y", "2"]));
        assert_eq!(s["w-keep"]["args"], json!(["-y", "k"]));
        assert!(s["w-new"].is_object() && s["w-gone"].is_null() && s["mine"].is_object());
        let h = jread(&e, "hooks.json");
        assert!(h["hooks"]["PreToolUse"].is_array());
        assert!(h["hooks"]
            .get("Stop")
            .is_none_or(|v| v.as_array().unwrap().is_empty()));
        let t = read(&e, "config.toml").unwrap();
        assert!(t.contains("t2") && !t.contains("t1"));
        // In flight: the record carries `next`.
        assert!(rec.edits.iter().any(|x| x.next.is_some()));
        undo.commit(&mut rec, &mut Vec::new());
        assert!(rec.edits.iter().all(|x| x.next.is_none() && x.written));
        let names: Vec<_> = rec.edits.iter().map(|x| x.part.clone().unwrap()).collect();
        assert!(names.iter().any(|n| n == "mcp:w-new"));
        assert!(!names.iter().any(|n| n == "mcp:w-gone"));
        // Removal after the update takes out exactly the new entries.
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            jread(&e, "mcp.json"),
            json!({"mcpServers":{"mine":{"command":"x"}},"hooks":{}})
        );
        assert!(read(&e, "config.toml").is_none());
    }

    #[test]
    fn update_failure_restores_old_entries_in_every_file() {
        let e = env();
        put(&e, "mcp.json", ALL);
        let d1 = desc_with(&[("change", "1"), ("toml", "t1")], &["Stop"]);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let installed_state = snapshot(&e);
        let rec_before = rec.clone();
        // A failure inside the update puts everything back by itself.
        let d2 = desc_with(
            &[("change", "2"), ("toml", "t2"), ("new", "n")],
            &["Stop", "PreToolUse"],
        );
        for stop in 0..3usize {
            let hooks = ConfigHooks {
                after_edit: Box::new(move |n| {
                    if n == stop {
                        StepHook::Fail
                    } else {
                        StepHook::Go
                    }
                }),
            };
            let r = update_to(&e, &d2, &mut rec, &mut ledger, &hooks);
            assert!(r.is_err(), "{stop}");
            assert_eq!(installed_state, snapshot(&e), "failure after step {stop}");
            assert_eq!(rec.edits, rec_before.edits);
        }
        // A later failure elsewhere rolls back a finished update.
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        assert_ne!(installed_state, snapshot(&e));
        let stuck = undo.rollback(&mut rec, &mut ledger, &mut |_| Ok(()));
        assert!(stuck.is_empty());
        assert_eq!(installed_state, snapshot(&e));
        assert_eq!(rec.edits, rec_before.edits);
    }

    #[test]
    fn update_sets_aside_an_edited_member() {
        let e = env();
        let d1 = desc_with(&[("change", "1")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        put(
            &e,
            "mcp.json",
            r#"{"mcpServers":{"w-change":{"command":"mine"}}}"#,
        );
        let d2 = desc_with(&[("change", "2")], &[]);
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        let mut aside = Vec::new();
        undo.commit(&mut rec, &mut aside);
        assert_eq!(aside.len(), 1);
        assert!(fs::read_to_string(&aside[0]).unwrap().contains("mine"));
        assert_eq!(
            jread(&e, "mcp.json")["mcpServers"]["w-change"]["args"],
            json!(["-y", "2"])
        );
    }

    #[test]
    fn update_is_refused_while_an_entry_is_off() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        rec.edits[0].off = true;
        let r = update_to(&e, &d, &mut rec, &mut ledger, &real());
        assert!(r.err().unwrap().contains("Turn it on first"));
    }

    #[test]
    fn undo_refuses_a_file_the_client_does_not_list() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let other = e.home.path().join(".other.json");
        fs::write(&other, r#"{"mcpServers":{"w-lint":{"command":"npx"}}}"#).unwrap();
        rec.edits[0].file = other.to_string_lossy().into_owned();
        let err = remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.contains("does not edit"));
        assert!(fs::read_to_string(&other).unwrap().contains("w-lint"));
        assert_eq!(rec.edits.len(), 1);
    }

    #[test]
    fn own_earlier_edits_are_not_a_clash() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &[]);
        let (rec, ..) = installed(&e, &d);
        let mp = mp_of(&rec);
        let p = plan_for(&e, &d, Some(&mp));
        assert!(p
            .parts
            .iter()
            .filter(|x| x.kind == PartKind::McpServer)
            .all(|x| x.delivery == PartDelivery::Config));
    }

    // -- fix round 1 ----------------------------------------------------------------------

    fn has(e: &Env, f: &str, needle: &str) -> bool {
        read(e, f).is_some_and(|t| t.contains(needle))
    }

    fn off_on(
        e: &Env,
        rec: &mut ClientRecord,
        ledger: &mut CreatedLedger,
        other: &[(PathBuf, String)],
        save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>,
        on: bool,
    ) -> Result<Vec<String>, String> {
        set_config_enabled(
            e.home.path(),
            &FAKE,
            KEY,
            other,
            rec,
            ledger,
            save,
            &mut Vec::new(),
            on,
        )
    }

    #[test]
    fn turn_off_rollback_never_saves_off_while_the_entry_is_in_the_file() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        // The mcp.json edit cannot be taken out any more.
        put(&e, "mcp.json", "// not json\n{}");
        let saves: RefCell<Vec<ClientRecord>> = RefCell::new(Vec::new());
        let violations: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let mut save = |r: &ClientRecord, _: &CreatedLedger| {
            for ed in &r.edits {
                if ed.part.as_deref() == Some("mcp:w-toml") && ed.written {
                    let present = has(&e, "config.toml", "w-toml");
                    if ed.off == present {
                        violations
                            .borrow_mut()
                            .push(format!("off={} present={present}", ed.off));
                    }
                }
            }
            saves.borrow_mut().push(r.clone());
            Ok(())
        };
        let r = off_on(&e, &mut rec, &mut ledger, &[], &mut save, false);
        assert!(r.is_err());
        assert!(violations.borrow().is_empty(), "{:?}", violations.borrow());
        let last = saves.borrow().last().cloned().unwrap();
        let b = last
            .edits
            .iter()
            .find(|x| x.part.as_deref() == Some("mcp:w-toml"))
            .unwrap();
        assert!(!b.off && b.written);
        assert!(has(&e, "config.toml", "w-toml"));
        // Recovery from the saved record removes it.
        let (mut srec, mut sl) = (last, ledger.clone());
        let _ = remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut srec,
            &mut sl,
            &mut Vec::new(),
        );
        assert!(read(&e, "config.toml").is_none());
    }

    #[test]
    fn turn_off_saves_after_each_edit_and_the_record_matches_the_files() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &["Stop"]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let n = RefCell::new(0usize);
        let bad: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let mut save = |r: &ClientRecord, _: &CreatedLedger| {
            *n.borrow_mut() += 1;
            for ed in &r.edits {
                let probe = match ed.part.as_deref().unwrap_or("") {
                    "mcp:w-lint" => ("mcp.json", "w-lint"),
                    "mcp:w-toml" => ("config.toml", "w-toml"),
                    _ => continue,
                };
                if has(&e, probe.0, probe.1) == ed.off {
                    bad.borrow_mut().push(format!("{} off={}", probe.1, ed.off));
                }
            }
            Ok(())
        };
        off_on(&e, &mut rec, &mut ledger, &[], &mut save, false).unwrap();
        assert!(*n.borrow() >= 3);
        assert!(bad.borrow().is_empty(), "{:?}", bad.borrow());
    }

    #[test]
    fn an_off_edit_whose_entry_is_back_in_the_file_is_still_removed() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        rec.edits[0].off = true; // the record says out, the file still has it
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(read(&e, "mcp.json").is_none() && rec.edits.is_empty());
        // A differing entry under an off edit is the user's.
        let (mut rec, mut ledger, _) = installed(&e, &d);
        put(
            &e,
            "mcp.json",
            r#"{"mcpServers":{"w-lint":{"command":"mine"}}}"#,
        );
        rec.edits[0].off = true;
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert!(has(&e, "mcp.json", "mine") && aside.is_empty());
    }

    #[test]
    fn an_edit_left_off_can_be_turned_on_when_its_name_is_free_again() {
        let e = env();
        let d = desc_with(&[("toml-a", "x"), ("toml-b", "y")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        off_on(&e, &mut rec, &mut ledger, &[], &mut save, false).unwrap();
        put(
            &e,
            "config.toml",
            "[mcp_servers.w-toml-b]\ncommand = \"mine\"\n",
        );
        let left = off_on(&e, &mut rec, &mut ledger, &[], &mut save, true).unwrap();
        assert_eq!(left, vec!["w-toml-b".to_string()]);
        // The user deletes theirs; the entry that stayed off now goes in.
        put(
            &e,
            "config.toml",
            "[mcp_servers.w-toml-a]\ncommand = \"npx\"\n",
        );
        let t = read(&e, "config.toml").unwrap();
        assert!(!t.contains("w-toml-b"));
        let left = off_on(&e, &mut rec, &mut ledger, &[], &mut save, true).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert!(has(&e, "config.toml", "w-toml-b"));
        assert!(!config_stuck_off(&rec));
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
    }

    #[test]
    fn a_users_hook_with_the_same_command_is_not_taken_for_scenerys() {
        let e = env();
        let d = desc_with(&[], &["Stop"]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        // The recorded element names no store path.
        let mine = json!({"matcher": "Bash", "hooks": [{"command": "sh x"}]});
        if let EditOp::AppendElement { value, .. } = &mut rec.edits[0].op {
            *value = json!({"matcher": "*", "hooks": [{"type": "command", "command": "sh x"}]});
        }
        // The user deleted Scenery's element and has their own.
        put(
            &e,
            "hooks.json",
            &serde_json::to_string(&json!({"hooks": {"Stop": [mine]}})).unwrap(),
        );
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert_eq!(jread(&e, "hooks.json")["hooks"]["Stop"], json!([mine]));
        assert!(aside.is_empty());
    }

    #[test]
    fn crlf_files_are_edited_and_restored_byte_exact() {
        let e = env();
        put(
            &e,
            "config.toml",
            "model = \"x\"\r\n\r\n[profiles.a]\r\nk = 1\r\n",
        );
        put(
            &e,
            "mcp.json",
            "{\r\n  \"mcpServers\": {\r\n    \"mine\": {\"command\": \"x\"}\r\n  }\r\n}\r\n",
        );
        let before = snapshot(&e);
        let d = desc_with(&[("tomlsrv", "t"), ("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let toml = read(&e, "config.toml").unwrap();
        assert!(toml.contains("[mcp_servers.w-tomlsrv]"), "{toml}");
        assert_eq!(
            toml.matches('\n').count(),
            toml.matches("\r\n").count(),
            "{toml:?}"
        );
        let js = read(&e, "mcp.json").unwrap();
        assert!(js.contains("w-lint"));
        assert_eq!(
            js.matches('\n').count(),
            js.matches("\r\n").count(),
            "{js:?}"
        );
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(snapshot(&e), before);
    }

    #[test]
    fn removal_works_after_the_client_reorders_the_members() {
        let e = env();
        put(&e, "mcp.json", ALL);
        let d = desc_with(&[("lint", "x")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        // The client rewrites the file with the members in another order.
        let mut v = jread(&e, "mcp.json");
        let ours = v["mcpServers"]["w-lint"].clone();
        let mine = v["mcpServers"]["mine"].clone();
        v["mcpServers"] = json!({"w-lint": ours, "mine": mine, "zzz": {"command": "z"}});
        put(&e, "mcp.json", &serde_json::to_string_pretty(&v).unwrap());
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert!(aside.is_empty() && rec.edits.is_empty());
        let after = jread(&e, "mcp.json");
        assert_eq!(
            after["mcpServers"],
            json!({"mine": {"command": "x"}, "zzz": {"command": "z"}})
        );
        let keys: Vec<_> = after["mcpServers"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["mine", "zzz"]);
    }

    /// Two hook groups of one plugin on ONE event, the user edited the later.
    fn two_groups_later_edited(e: &Env) -> (ClientRecord, CreatedLedger) {
        let d = desc_with(&[], &["PreToolUse", "PostToolUse"]);
        let (mut rec, ledger, _) = installed(e, &d);
        let a = json!({"matcher": "Bash", "hooks": [{"type": "command",
            "command": format!("sh \"{STORE}/a.sh\"")}]});
        let b = json!({"matcher": "Edit", "hooks": [{"type": "command",
            "command": format!("sh \"{STORE}/b.sh\"")}]});
        for (ed, v) in rec.edits.iter_mut().zip([&a, &b]) {
            ed.op = EditOp::AppendElement {
                path: vec!["hooks".into(), "PreToolUse".into()],
                value: v.clone(),
            };
        }
        let mut b2 = b.clone();
        b2["hooks"][0]["command"] = json!(format!("sh \"{STORE}/b.sh\" --mine"));
        put(
            e,
            "hooks.json",
            &serde_json::to_string(&json!({"hooks": {"PreToolUse": [a, b2]}})).unwrap(),
        );
        (rec, ledger)
    }

    #[test]
    fn f1_edited_later_hook_group_is_removed_not_ambiguous() {
        let e = env();
        let (mut rec, mut ledger) = two_groups_later_edited(&e);
        let mut aside = Vec::new();
        remove_config(e.home.path(), &FAKE, "w", &mut rec, &mut ledger, &mut aside).unwrap();
        assert!(rec.edits.is_empty());
        // The edited group was set aside, the unedited one is just gone.
        assert_eq!(aside.len(), 1);
        let left = read(&e, "hooks.json").unwrap_or_default();
        assert!(!left.contains("b.sh") && !left.contains("a.sh"));
    }

    #[test]
    fn f1_edited_later_hook_group_turns_off() {
        let e = env();
        let (mut rec, mut ledger) = two_groups_later_edited(&e);
        off_on(&e, &mut rec, &mut ledger, &[], &mut |_, _| Ok(()), false).unwrap();
        assert!(rec.edits.iter().all(|x| x.off));
        let left = read(&e, "hooks.json").unwrap_or_default();
        assert!(!left.contains("b.sh") && !left.contains("a.sh"));
    }

    fn drop_desc() -> (PluginDescription, PluginDescription) {
        (
            desc_with(
                &[("a", "1"), ("b", "2"), ("c", "3"), ("toml", "t")],
                &["Stop", "Keep"],
            ),
            desc_with(&[("a", "1"), ("c", "3")], &["Keep"]),
        )
    }

    #[test]
    fn update_rollback_puts_the_users_edited_entries_back() {
        let e = env();
        let (d1, d2) = drop_desc();
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        // The user edits a dropped member, a dropped hook element and a dropped table.
        let mut m = jread(&e, "mcp.json");
        m["mcpServers"]["w-b"] = json!({"command": "mine"});
        put(&e, "mcp.json", &serde_json::to_string_pretty(&m).unwrap());
        let mut h = jread(&e, "hooks.json");
        h["hooks"]["Stop"][0]["matcher"] = json!("Bash");
        put(&e, "hooks.json", &serde_json::to_string_pretty(&h).unwrap());
        let t = read(&e, "config.toml").unwrap();
        put(
            &e,
            "config.toml",
            &t.replace("command = \"npx\"", "command = \"mine\""),
        );
        let users = (
            jread(&e, "mcp.json"),
            jread(&e, "hooks.json"),
            read(&e, "config.toml").unwrap(),
        );
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        assert!(!has(&e, "mcp.json", "w-b") && !has(&e, "config.toml", "w-toml"));
        assert!(jread(&e, "hooks.json")["hooks"]
            .get("Stop")
            .is_none_or(|v| v.as_array().unwrap().is_empty()));
        let restored = e.home.path().join("Scenery-restored");
        assert!(restored.exists());
        let stuck = undo.rollback(&mut rec, &mut ledger, &mut |_| Ok(()));
        assert!(stuck.is_empty(), "{stuck:?}");
        assert_eq!(jread(&e, "mcp.json"), users.0);
        assert_eq!(jread(&e, "hooks.json"), users.1);
        assert!(has(&e, "config.toml", "\"mine\""));
        let _ = users.2;
        // The kept copies were deleted again: their content is back in place.
        assert!(
            fs::read_dir(&restored)
                .map(|mut r| r.next().is_none())
                .unwrap_or(true),
            "{:?}",
            fs::read_dir(&restored).unwrap().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_committed_update_reports_what_stays_set_aside() {
        let e = env();
        let (d1, d2) = drop_desc();
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let mut m = jread(&e, "mcp.json");
        m["mcpServers"]["w-b"] = json!({"command": "mine"});
        put(&e, "mcp.json", &serde_json::to_string_pretty(&m).unwrap());
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        let mut aside = Vec::new();
        undo.commit(&mut rec, &mut aside);
        assert_eq!(aside.len(), 1);
        assert!(fs::read_to_string(&aside[0]).unwrap().contains("mine"));
    }

    #[test]
    fn update_rollback_of_a_member_the_user_deleted_settles_parents_and_files() {
        let e = env();
        let d1 = desc_with(&[("change", "1")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let before = snapshot(&e);
        let after_install = before.clone();
        put(&e, "mcp.json", "{}");
        let d2 = desc_with(&[("change", "2")], &[]);
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        assert!(has(&e, "mcp.json", "w-change"));
        let stuck = undo.rollback(&mut rec, &mut ledger, &mut |_| Ok(()));
        assert!(stuck.is_empty());
        // The file is one Scenery created and it is `{}` again: it is settled.
        assert!(read(&e, "mcp.json").is_none());
        let _ = after_install;
        // The file Scenery created is still tracked, so removing the plugin
        // after the rollback leaves no file behind.
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(read(&e, "mcp.json").is_none());
    }

    #[test]
    fn turn_on_rollback_names_an_entry_that_cannot_be_taken_out() {
        let e = env();
        let d = desc_with(&[("lint", "x"), ("toml", "y")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let mut quiet = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        off_on(&e, &mut rec, &mut ledger, &[], &mut quiet, false).unwrap();
        // While the toml entry is being put back, both files go bad.
        let last: RefCell<Option<ClientRecord>> = RefCell::new(None);
        let mut save = |r: &ClientRecord, _: &CreatedLedger| {
            if r.edits
                .iter()
                .any(|x| x.part.as_deref() == Some("mcp:w-toml") && !x.off && !x.written)
            {
                put(&e, "config.toml", "= bad");
                put(&e, "mcp.json", "// bad\n{}");
            }
            *last.borrow_mut() = Some(r.clone());
            Ok(())
        };
        let err = off_on(&e, &mut rec, &mut ledger, &[], &mut save, true).unwrap_err();
        assert!(err.contains("w-lint"), "{err}");
        let saved = last.borrow().clone().unwrap();
        let a = saved
            .edits
            .iter()
            .find(|x| x.part.as_deref() == Some("mcp:w-lint"))
            .unwrap();
        assert!(!a.off && a.written, "recorded as in the file: {a:?}");
    }

    #[test]
    fn another_plugins_name_is_name_taken_at_plan_and_turn_on() {
        let e = env();
        let d = desc_with(&[("lint", "x")], &[]);
        let other = vec![(fake(&e, "mcp.json"), "w-lint".to_string())];
        let p = PartsPlanner(&FAKE).plan(
            &d,
            &PlanCtx {
                home: e.home.path(),
                shared_taken: &BTreeSet::new(),
                owned_marketplaces: &BTreeSet::new(),
                installed: None,
                source: Some(e.tree.path()),
                store_root: Some(Path::new(STORE)),
                other_config: &other,
            },
        );
        let m = p
            .parts
            .iter()
            .find(|x| x.kind == PartKind::McpServer)
            .unwrap();
        assert_eq!(m.reason, Some(SkipReason::NameTaken));
        assert_eq!(
            m.note.as_deref(),
            Some("another plugin installed by Scenery uses this name")
        );
        // Turn on: X's off entry stays off while Y's record owns the name.
        let (mut rec, mut ledger, _) = installed(&e, &d);
        let mut save = |_: &ClientRecord, _: &CreatedLedger| anyhow::Ok(());
        off_on(&e, &mut rec, &mut ledger, &[], &mut save, false).unwrap();
        let left = off_on(&e, &mut rec, &mut ledger, &other, &mut save, true).unwrap();
        assert_eq!(left, vec!["w-lint".to_string()]);
        assert!(read(&e, "mcp.json").is_none() && config_stuck_off(&rec));
        let left = off_on(&e, &mut rec, &mut ledger, &[], &mut save, true).unwrap();
        assert!(left.is_empty() && has(&e, "mcp.json", "w-lint"));
    }

    #[test]
    fn crash_in_the_middle_of_an_update_is_undone_from_the_saved_record() {
        let (d1, _) = drop_desc();
        let d2 = desc_with(
            &[("a", "1"), ("c", "33"), ("new", "n"), ("toml", "t2")],
            &["Keep", "Fresh"],
        );
        let mut crashed_at = 0;
        for i in 0..20usize {
            let e = env();
            put(&e, "mcp.json", ALL);
            put(&e, "hooks.json", "{\"hooks\": {\"Other\": []}}\n");
            put(&e, "config.toml", "[a]\nb = 1\n");
            let before = snapshot(&e);
            let (mut rec, mut ledger, _) = installed(&e, &d1);
            let saved: Saved = Saved::default();
            let hooks = ConfigHooks {
                after_edit: Box::new(move |n| {
                    if n == i {
                        StepHook::Crash
                    } else {
                        StepHook::Go
                    }
                }),
            };
            let mp = mp_of(&rec);
            let p = plan_for(&e, &d2, Some(&mp));
            let outs = translate_config(&FAKE, e.home.path(), &d2, &p, STORE);
            let r = update_config_deferred(
                &ConfigCtx {
                    home: e.home.path(),
                    key: KEY,
                    hooks: &hooks,
                },
                &FAKE,
                &outs,
                &mut rec,
                &mut ledger,
                &mut |r, l| {
                    saved.borrow_mut().push((r.clone(), l.clone()));
                    Ok(())
                },
            );
            match r {
                Err(m) => {
                    assert_eq!(m, INJECTED_CRASH, "{i}");
                    crashed_at += 1;
                    let (mut srec, mut sl) = saved.borrow().last().cloned().unwrap();
                    remove_config(
                        e.home.path(),
                        &FAKE,
                        "w",
                        &mut srec,
                        &mut sl,
                        &mut Vec::new(),
                    )
                    .unwrap();
                    assert_eq!(before, snapshot(&e), "crash after step {i}");
                }
                Ok(_) => break,
            }
        }
        assert!(crashed_at >= 7, "{crashed_at}");
    }

    #[test]
    fn rolling_back_an_update_that_dropped_a_middle_member_keeps_the_content() {
        let e = env();
        let (d1, d2) = drop_desc();
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let content = jread(&e, "mcp.json");
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        assert!(undo
            .rollback(&mut rec, &mut ledger, &mut |_| Ok(()))
            .is_empty());
        // Parsed content equals the original; the position of a member that
        // was dropped and put back may differ.
        assert_eq!(jread(&e, "mcp.json"), content);
    }

    fn apply_key(e: &Env, d: &PluginDescription, key: &str) -> (ClientRecord, CreatedLedger) {
        let (mut rec, mut ledger) = (rec0(), CreatedLedger::default());
        let p = plan_for(e, d, None);
        let outs = translate_config(&FAKE, e.home.path(), d, &p, STORE);
        apply_config(
            &ConfigCtx {
                home: e.home.path(),
                key,
                hooks: &real(),
            },
            &FAKE,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        (rec, ledger)
    }

    #[test]
    fn two_plugins_of_one_name_never_share_marker_lines() {
        let e = env();
        let (mut r1, mut l1) = apply_key(&e, &desc_with(&[("toml-a", "x")], &[]), "w@scn-o-r");
        let (r2, _) = apply_key(&e, &desc_with(&[("toml-b", "y")], &[]), "w@scn-p-q");
        let t = read(&e, "config.toml").unwrap();
        assert!(t.contains("scenery plugin w@scn-o-r") && t.contains("scenery plugin w@scn-p-q"));
        let second = match &r2.edits[0].op {
            EditOp::TomlBlock { text, .. } => text.clone(),
            _ => unreachable!(),
        };
        remove_config(e.home.path(), &FAKE, "w", &mut r1, &mut l1, &mut Vec::new()).unwrap();
        let after = read(&e, "config.toml").unwrap();
        assert!(!after.contains("w@scn-o-r") && !after.contains("w-toml-a"));
        assert!(after.contains(second.trim_start_matches('\n')));
    }

    // -- fix round 2 ----------------------------------------------------------------------

    #[test]
    fn update_rollback_keeps_a_kept_copy_whose_table_was_not_put_back() {
        let e = env();
        let d1 = desc_with(&[("toml", "t")], &[]);
        let d2 = desc_with(&[("other", "o")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let t = read(&e, "config.toml").unwrap();
        put(
            &e,
            "config.toml",
            &t.replace("command = \"npx\"", "command = \"mine\""),
        );
        let mut undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        // A table that cannot be written again (a recorded value TOML cannot hold).
        for st in undo.steps.iter_mut() {
            if let Step::Removed(i, copies, _) = st {
                if let EditOp::TomlBlock { tables, .. } = &mut undo.before[*i].op {
                    tables[0].1 = json!({"x": null});
                }
                for c in copies.iter_mut() {
                    if let CopyOf::Table(_, body) = &mut c.what {
                        *body = "= not toml".into();
                    }
                }
            }
        }
        let kept: Vec<String> = fs::read_dir(e.home.path().join("Scenery-restored"))
            .unwrap()
            .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
            .map(|f| f.unwrap().path().to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept.len(), 1);
        let stuck = undo.rollback(&mut rec, &mut ledger, &mut |_| Ok(()));
        assert!(stuck.iter().any(|m| m.contains(&kept[0])), "{stuck:?}");
        assert!(Path::new(&kept[0]).exists());
        assert!(!has(&e, "config.toml", "w-toml"));
    }

    #[test]
    fn update_rollback_does_not_bring_back_what_the_user_had_deleted() {
        let e = env();
        let d1 = desc_with(&[("a", "1"), ("b", "2"), ("toml", "t")], &[]);
        let d2 = desc_with(&[("a", "1")], &[]);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        // The user deletes a member and the table before the update.
        let mut m = jread(&e, "mcp.json");
        m["mcpServers"].as_object_mut().unwrap().remove("w-b");
        put(&e, "mcp.json", &serde_json::to_string_pretty(&m).unwrap());
        put(&e, "config.toml", "[x]\ny = 1\n");
        let undo = update_to(&e, &d2, &mut rec, &mut ledger, &real()).unwrap();
        let stuck = undo.rollback(&mut rec, &mut ledger, &mut |_| Ok(()));
        assert!(stuck.is_empty(), "{stuck:?}");
        assert!(!has(&e, "mcp.json", "w-b"));
        assert!(!has(&e, "config.toml", "w-toml"));
        assert!(has(&e, "mcp.json", "w-a"));
    }

    #[cfg(unix)]
    /// An update whose own rollback cannot take out an entry it added: the
    /// failure is typed, and the record still names the entry (with the `next`
    /// of the replaced one), so a removal leaves nothing behind.
    #[test]
    fn update_failure_with_a_stuck_rollback_keeps_the_added_entry_in_the_record() {
        let e = env();
        let d1 = desc_with(&[("change", "1")], &[]);
        let d2 = desc_with(&[("change", "2"), ("toml", "t")], &[]);
        let before_install = snapshot(&e);
        let (mut rec, mut ledger, _) = installed(&e, &d1);
        let old_edits = rec.edits.clone();
        let toml = fake(&e, "config.toml");
        let real_copy = fake(&e, "real.toml");
        // After the new table is written, the file becomes a link, so taking
        // the table out again is refused.
        let (t2, r2) = (toml.clone(), real_copy.clone());
        let hooks = ConfigHooks {
            after_edit: Box::new(move |n| {
                if n == 1 {
                    let text = fs::read_to_string(&t2).unwrap();
                    fs::remove_file(&t2).unwrap();
                    fs::write(&r2, text).unwrap();
                    std::os::unix::fs::symlink(&r2, &t2).unwrap();
                    StepHook::Fail
                } else {
                    StepHook::Go
                }
            }),
        };
        let mp = mp_of(&rec);
        let p = plan_for(&e, &d2, Some(&mp));
        let outs = translate_config(&FAKE, e.home.path(), &d2, &p, STORE);
        let f = update_config_typed(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks: &hooks,
            },
            &FAKE,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |_, _| Ok(()),
        )
        .err()
        .expect("the update fails");
        assert!(!f.stuck.is_empty(), "{f:?}");
        assert!(f.message.contains("could not be put back"), "{}", f.message);
        // The replaced member went back; the new table is still in the file.
        assert!(has(&e, "config.toml", "w-toml"));
        assert!(has(&e, "mcp.json", "\"1\""));
        // The record names the old edits, the added one and the `next` value.
        assert!(rec.edits.len() > old_edits.len(), "{:?}", rec.edits);
        assert!(
            rec.edits.iter().any(|x| x.next.is_some()),
            "{:?}",
            rec.edits
        );
        assert!(rec.edits.iter().any(|x| matches!(
            &x.op,
            EditOp::TomlBlock { tables, .. } if tables.iter().any(|(p, _)| p.last().is_some_and(|k| k == "w-toml"))
        )));
        // The user fixes the link; removing from that record leaves nothing.
        fs::remove_file(&toml).unwrap();
        scenery_core::fs_retry::rename(&real_copy, &toml).unwrap();
        remove_config(
            e.home.path(),
            &FAKE,
            "w",
            &mut rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(rec.edits.is_empty());
        assert_eq!(snapshot(&e), before_install);
    }

    fn settled_copies(e: &Env) -> String {
        let mut all = String::new();
        if let Ok(rd) = fs::read_dir(e.home.path().join("Scenery-restored")) {
            for d in rd {
                for f in fs::read_dir(d.unwrap().path()).unwrap() {
                    all.push_str(&fs::read_to_string(f.unwrap().path()).unwrap());
                }
            }
        }
        all
    }

    #[test]
    fn crash_in_an_update_never_loses_the_users_edit_or_leaves_scenerys_entries() {
        let d1 = desc_with(
            &[("a", "1"), ("b", "2"), ("c", "3"), ("toml", "t")],
            &["Stop"],
        );
        let d2 = desc_with(
            &[("a", "11"), ("c", "3"), ("new", "n"), ("toml", "t2")],
            &["Stop", "Fresh"],
        );
        let mut crashes = 0;
        for i in 0..30usize {
            let e = env();
            put(&e, "mcp.json", ALL);
            put(&e, "hooks.json", "{\"hooks\": {\"Other\": []}}\n");
            let (mut rec, mut ledger, _) = installed(&e, &d1);
            // The user edits one Scenery entry (the update replaces it) and
            // deletes another (the update drops it).
            let mut m = jread(&e, "mcp.json");
            m["mcpServers"]["w-a"] = json!({"command": "mine-a"});
            m["mcpServers"].as_object_mut().unwrap().remove("w-b");
            put(&e, "mcp.json", &serde_json::to_string_pretty(&m).unwrap());
            let saved: Saved = Saved::default();
            let hooks = ConfigHooks {
                after_edit: Box::new(move |n| {
                    if n == i {
                        StepHook::Crash
                    } else {
                        StepHook::Go
                    }
                }),
            };
            let mp = mp_of(&rec);
            let p = plan_for(&e, &d2, Some(&mp));
            let outs = translate_config(&FAKE, e.home.path(), &d2, &p, STORE);
            let r = update_config_deferred(
                &ConfigCtx {
                    home: e.home.path(),
                    key: KEY,
                    hooks: &hooks,
                },
                &FAKE,
                &outs,
                &mut rec,
                &mut ledger,
                &mut |r, l| {
                    saved.borrow_mut().push((r.clone(), l.clone()));
                    Ok(())
                },
            );
            let Err(msg) = r else { break };
            assert_eq!(msg, INJECTED_CRASH);
            crashes += 1;
            let (mut srec, mut sl) = saved.borrow().last().cloned().unwrap();
            remove_config(
                e.home.path(),
                &FAKE,
                "w",
                &mut srec,
                &mut sl,
                &mut Vec::new(),
            )
            .unwrap();
            let m = jread(&e, "mcp.json");
            assert_eq!(
                m,
                json!({"mcpServers": {"mine": {"command": "x"}}, "hooks": {}}),
                "crash after step {i}: no Scenery entry is left"
            );
            // The user's edited value is in the file or in a kept copy.
            assert!(
                settled_copies(&e).contains("mine-a"),
                "crash after step {i}: the user's edit was lost"
            );
            assert!(read(&e, "config.toml").is_none(), "{i}");
            assert_eq!(
                jread(&e, "hooks.json"),
                json!({"hooks": {"Other": []}}),
                "{i}"
            );
        }
        // Every one of the six steps was crashed after.
        assert_eq!(crashes, 6);
    }

    #[test]
    fn apply_saves_after_it_drops_an_emptied_toml_edit() {
        let e = env();
        let d = desc_with(&[("toml", "t"), ("lint", "x")], &[]);
        let p = plan_for(&e, &d, None);
        let outs = translate_config(&FAKE, e.home.path(), &d, &p, STORE);
        // The table appears between plan and write: the TOML edit is emptied.
        put(
            &e,
            "config.toml",
            "[mcp_servers.w-toml]\ncommand = \"mine\"\n",
        );
        let (mut rec, mut ledger) = (rec0(), CreatedLedger::default());
        let seen: RefCell<Vec<usize>> = RefCell::new(Vec::new());
        let toml_seen = RefCell::new(false);
        apply_config(
            &ConfigCtx {
                home: e.home.path(),
                key: KEY,
                hooks: &real(),
            },
            &FAKE,
            &p,
            &outs,
            &mut rec,
            &mut ledger,
            &mut |r, _| {
                let has_toml = r
                    .edits
                    .iter()
                    .any(|x| matches!(x.op, EditOp::TomlBlock { .. }));
                if has_toml {
                    *toml_seen.borrow_mut() = true;
                }
                // A save with no edit at all, after the TOML edit was recorded.
                if *toml_seen.borrow() && r.edits.is_empty() {
                    seen.borrow_mut().push(0);
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(
            !seen.borrow().is_empty(),
            "the dropped edit was never saved"
        );
        assert!(rec
            .skipped
            .iter()
            .any(|x| x.reason == Some(SkipReason::NameTaken)));
    }
}
