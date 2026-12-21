//! Codex: a plugin's commands become skills and its agents become subagent
//! TOML files; its MCP servers become `[mcp_servers.<key>]` tables in
//! `~/.codex/config.toml` and its hooks entries in `~/.codex/hooks.json`.
//! Scenery writes the files and runs nothing.
//!
//! Docs, checked 2026-12-07:
//! - <https://learn.chatgpt.com/docs/agent-configuration/subagents.md>
//!   (`~/.codex/agents/*.toml`; `name`, `description` and
//!   `developer_instructions` are required; `features.shell_tool` turns the
//!   shell off)
//! - <https://learn.chatgpt.com/docs/build-skills>
//!   (`$HOME/.agents/skills`; `agents/openai.yaml` with
//!   `policy.allow_implicit_invocation`)
//! - <https://learn.chatgpt.com/docs/extend/mcp?surface=cli> (checked
//!   2026-12-07: `[mcp_servers.<name>]`; stdio `command`, `args`, `env`,
//!   `env_vars`, `cwd`; streamable HTTP `url`, `http_headers`; SSE is not
//!   listed)
//! - <https://learn.chatgpt.com/codex/hooks.md> (checked 2026-12-07:
//!   `~/.codex/hooks.json`, `{"hooks": {"<Event>": [{"matcher", "hooks":
//!   [{"type": "command", "command", "timeout"}]}]}}`; `[features] hooks =
//!   false` turns hooks off; inline `[hooks]` in `config.toml` is the other
//!   representation)

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::config_parts::{
    argv_root, config_key, shell_root, vars_in, ConfigOut, ConfigTranslation, CODEX_HOOK_EVENTS,
    CODEX_MISSING_TOOLS,
};
use super::parts::PartsClient;
use super::translate::{
    self, front_str, has_argument_vars, has_file_ref, has_shell_line, names_a_model,
    valid_agent_name, Output, Source, Translation,
};
use super::{ClientId, Loss, PartKind, SkipReason};
use crate::managed_paths::local::toml_block::{self, TomlState};
use crate::managed_paths::local::valid_name;
use crate::market::plugin::{
    read_hooks, server_kind, url_variables, HookEvent, HookGroup, HookOrigin, HookShape, McpDef,
    PluginDescription, ServerKind, SERVER_BOTH_NOTE,
};

pub const CODEX_DOCS_CHECKED: &str = "2026-12-07";

/// The longest skill description Codex is given.
const MAX_DESCRIPTION: usize = 1024;
/// The longest line taken from a command body as its description.
const MAX_FIRST_LINE: usize = 200;
/// The longest command skill folder name.
const MAX_SLUG: usize = 64;

pub struct CodexParts;

pub static CODEX: CodexParts = CodexParts;

impl PartsClient for CodexParts {
    fn client(&self) -> ClientId {
        ClientId::Codex
    }

    fn target_dirs(&self, home: &Path, _plugin: &str) -> Vec<PathBuf> {
        vec![
            home.join(".codex"),
            home.join(".codex").join("agents"),
            home.join(".agents"),
            home.join(".agents").join("skills"),
        ]
    }

    fn command(&self, home: &Path, src: &Source) -> Translation {
        codex_command_skill(src, home)
    }

    fn agent(&self, home: &Path, src: &Source) -> Translation {
        codex_agent_toml(src, home)
    }

    fn name_taken(&self, home: &Path, out: &Output, kind: PartKind, name: &str) -> bool {
        match kind {
            PartKind::Agent => agent_name_taken(home, out, name),
            _ => fs::symlink_metadata(out.path()).is_ok(),
        }
    }

    fn config_files(&self, home: &Path) -> Vec<PathBuf> {
        vec![config_toml(home), hooks_json(home)]
    }

    fn mcp(&self, home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
        codex_mcp(home, plugin, def, root)
    }

    fn hooks(
        &self,
        home: &Path,
        desc: &PluginDescription,
        root: &str,
    ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
        codex_hooks(home, desc, root)
    }
}

fn config_toml(home: &Path) -> PathBuf {
    home.join(".codex").join("config.toml")
}

fn hooks_json(home: &Path) -> PathBuf {
    home.join(".codex").join("hooks.json")
}

// -- MCP servers as `[mcp_servers.<key>]` tables -------------------------------------

const ROOT_VAR: &str = "${CLAUDE_PLUGIN_ROOT}";

fn skip(reason: SkipReason, note: impl Into<String>) -> ConfigTranslation {
    ConfigTranslation::Skip {
        reason,
        note: Some(note.into()),
    }
}

fn names(list: &[String]) -> String {
    list.iter()
        .map(|n| format!("${{{n}}}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn str_list(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(str::to_string))
        .collect()
}

fn str_map(v: &Value) -> Option<Vec<(String, String)>> {
    v.as_object()?
        .iter()
        .map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string())))
        .collect()
}

fn inline_table(pairs: &[(String, String)]) -> toml_edit::Value {
    let mut t = toml_edit::InlineTable::new();
    for (k, v) in pairs {
        t.insert(k, toml_edit::Value::from(v.as_str()));
    }
    toml_edit::Value::InlineTable(t)
}

/// One MCP server as a table of `~/.codex/config.toml`. `root` is the plugin
/// store path.
pub fn codex_mcp(home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
    let Some(key) = config_key(plugin, &def.name) else {
        return ConfigTranslation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    };
    let cfg = &def.config;
    let kind = cfg.get("type").and_then(Value::as_str);
    if cfg.get("type").is_some_and(|t| !t.is_string()) {
        return skip(
            SkipReason::NoClientSupport,
            "the server type is not one Codex supports",
        );
    }
    // A variable in a remote server's url is never sent anywhere.
    if server_kind(cfg) == ServerKind::Remote {
        if let Some(why) = url_variables_note(cfg) {
            return skip(SkipReason::Variables, why);
        }
    }
    let remote = match (server_kind(cfg), kind) {
        (ServerKind::Conflicting, _) => return skip(SkipReason::Unreadable, SERVER_BOTH_NOTE),
        (ServerKind::Stdio, _) => false,
        (ServerKind::Remote, None | Some("http")) => true,
        (ServerKind::Remote, Some("sse") | Some("ws") | Some("websocket")) => {
            return skip(
                SkipReason::NoClientSupport,
                "Codex documents streamable HTTP only",
            )
        }
        (ServerKind::Remote, Some(other)) => {
            return skip(
                SkipReason::NoClientSupport,
                format!("the server type {other} is not one Codex supports"),
            )
        }
        (ServerKind::Neither, _) => {
            return skip(
                SkipReason::Unreadable,
                "the server has no command and no url Codex can use",
            )
        }
    };
    let known: &[&str] = if remote {
        &["type", "url", "headers"]
    } else {
        &["type", "command", "args", "cwd", "env"]
    };
    let mut extra: Vec<&str> = cfg
        .keys()
        .map(String::as_str)
        .filter(|k| !known.contains(k))
        .collect();
    extra.sort_unstable();

    // Variables: only what the table carries counts.
    let mut carried = Map::new();
    for k in known.iter().filter(|k| **k != "type") {
        if let Some(v) = cfg.get(*k) {
            carried.insert((*k).to_string(), v.clone());
        }
    }
    let blocked = vars_in(&Value::Object(carried.clone()));
    if !blocked.blocked.is_empty() {
        return skip(
            SkipReason::Variables,
            format!("uses {}", names(&blocked.blocked)),
        );
    }
    // `"N": "${N}"` in env is forwarded; every other `${NAME}` is not.
    let mut forward: Vec<String> = Vec::new();
    let mut env_pairs: Vec<(String, String)> = Vec::new();
    if !remote {
        if let Some(env) = cfg.get("env") {
            let Some(pairs) = str_map(env) else {
                return skip(SkipReason::Unreadable, "its env is not a map of text");
            };
            for (k, v) in pairs {
                // `CLAUDE_PLUGIN_ROOT` is not in Codex's environment at run time
                // for user-level config: it stays a literal value below.
                if v == format!("${{{k}}}") && k != "CLAUDE_PLUGIN_ROOT" {
                    forward.push(k);
                } else {
                    env_pairs.push((k, v));
                }
            }
        }
        carried.remove("env");
        carried.insert(
            "env".into(),
            Value::Object(
                env_pairs
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            ),
        );
    }
    let other = vars_in(&Value::Object(carried));
    let mut used: Vec<String> = other.env.clone();
    used.extend(other.defaults.clone());
    used.sort();
    used.dedup();
    if !used.is_empty() {
        return skip(
            SkipReason::Variables,
            format!("Codex has no variable syntax; uses {}", names(&used)),
        );
    }

    let mut t = toml_edit::Table::new();
    if remote {
        let Some(url) = cfg.get("url").and_then(Value::as_str) else {
            return skip(SkipReason::Unreadable, "its url is not text");
        };
        t["url"] = toml_edit::value(argv_root(url, ROOT_VAR, root));
        if let Some(h) = cfg.get("headers") {
            let Some(pairs) = str_map(h) else {
                return skip(SkipReason::Unreadable, "its headers are not a map of text");
            };
            if !pairs.is_empty() {
                let pairs: Vec<_> = pairs
                    .into_iter()
                    .map(|(k, v)| (k, argv_root(&v, ROOT_VAR, root)))
                    .collect();
                t["http_headers"] = toml_edit::Item::Value(inline_table(&pairs));
            }
        }
    } else {
        let Some(command) = cfg.get("command").and_then(Value::as_str) else {
            return skip(SkipReason::Unreadable, "its command is not text");
        };
        t["command"] = toml_edit::value(argv_root(command, ROOT_VAR, root));
        if let Some(a) = cfg.get("args") {
            let Some(args) = str_list(a) else {
                return skip(SkipReason::Unreadable, "its args are not a list of text");
            };
            let mut arr = toml_edit::Array::new();
            for x in args {
                arr.push(argv_root(&x, ROOT_VAR, root));
            }
            t["args"] = toml_edit::value(arr);
        }
        if let Some(c) = cfg.get("cwd") {
            let Some(cwd) = c.as_str() else {
                return skip(SkipReason::Unreadable, "its cwd is not text");
            };
            t["cwd"] = toml_edit::value(argv_root(cwd, ROOT_VAR, root));
        }
        if !env_pairs.is_empty() {
            let pairs: Vec<_> = env_pairs
                .into_iter()
                .map(|(k, v)| (k, argv_root(&v, ROOT_VAR, root)))
                .collect();
            t["env"] = toml_edit::Item::Value(inline_table(&pairs));
        }
        if !forward.is_empty() {
            let mut arr = toml_edit::Array::new();
            for n in &forward {
                arr.push(n.as_str());
            }
            t["env_vars"] = toml_edit::value(arr);
        }
    }
    let mut losses = Vec::new();
    if !extra.is_empty() {
        losses.push(Loss {
            code: "other_settings".into(),
            detail: Some(extra.join(", ")),
        });
    }
    ConfigTranslation::Write {
        outs: vec![ConfigOut::Table {
            file: config_toml(home),
            table: vec!["mcp_servers".into(), key.clone()],
            value: t,
        }],
        key: Some(key),
        losses,
    }
}

// -- hooks in `~/.codex/hooks.json` ---------------------------------------------------

/// Why Codex will not run hooks from `hooks.json` ("`features.hooks = false`"
/// or "an inline `[hooks]` table"), read from `config.toml`; `None` when
/// nothing there says so (or the file cannot be read: the planner reports that).
fn hooks_off(home: &Path) -> Option<String> {
    let Ok(TomlState::Text(text)) = toml_block::read(&config_toml(home)) else {
        return None;
    };
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    if let Some(f) = doc.get("features").and_then(|f| f.as_table_like()) {
        for k in ["hooks", "codex_hooks"] {
            if f.get(k).and_then(|v| v.as_bool()) == Some(false) {
                return Some(format!("`[features] {k} = false` in ~/.codex/config.toml"));
            }
        }
    }
    doc.get("hooks")
        .is_some()
        .then(|| "an inline `[hooks]` table in ~/.codex/config.toml".to_string())
}

/// The matcher's tokens that name a Claude tool Codex does not have, in order.
fn missing_tools(matcher: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tok in matcher.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if CODEX_MISSING_TOOLS.contains(&tok) && !out.iter().any(|o| o == tok) {
            out.push(tok.to_string());
        }
    }
    out
}

/// Why a remote server is skipped for the variables in its url, if it is
/// (shared by every client).
pub(crate) fn url_variables_note(cfg: &Map<String, Value>) -> Option<String> {
    let vars = url_variables(cfg);
    (!vars.is_empty()).then(|| {
        format!(
            "its url uses {}, so its value would be sent to that server",
            vars.iter()
                .map(|v| format!("${v}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

fn unreadable(note: &str) -> ConfigTranslation {
    skip(SkipReason::Unreadable, note)
}

/// One event of a hook source: the entries it becomes, or why not.
fn codex_event(
    home: &Path,
    event: &str,
    groups: &[HookGroup],
    origin: HookOrigin,
    root: &str,
    modules: bool,
) -> ConfigTranslation {
    if !CODEX_HOOK_EVENTS.contains(&event) {
        return skip(
            SkipReason::NoClientSupport,
            format!("Codex has no {event} event"),
        );
    }
    let mut outs = Vec::new();
    let mut dropped: BTreeSet<String> = BTreeSet::new();
    let mut not_carried: BTreeSet<String> = BTreeSet::new();
    let mut matcher_tools: Vec<String> = Vec::new();
    for g in groups {
        // `read_hooks` made sure a matcher is text.
        let matcher = g.settings.get("matcher").and_then(Value::as_str);
        let mut written = Vec::new();
        for handler in &g.handlers {
            let h = &handler.def;
            let kind = handler.kind.as_str();
            if kind != "command" {
                dropped.insert(format!("{kind} hooks"));
                continue;
            }
            if h.contains_key("args") {
                dropped.insert("exec-form (args) hooks".into());
                continue;
            }
            let Some(command) = handler.command.as_deref() else {
                return unreadable("a command hook has no command");
            };
            // Only a handler that is kept can skip the event for a variable.
            let used = vars_in(&Value::String(command.to_string()));
            if !used.blocked.is_empty() {
                return skip(
                    SkipReason::Variables,
                    format!("uses {}", names(&used.blocked)),
                );
            }
            let command = match shell_root(command, ROOT_VAR, root) {
                Ok(c) => c,
                Err(e) => return skip(SkipReason::Variables, e),
            };
            let mut one = Map::new();
            one.insert("type".into(), json!("command"));
            one.insert("command".into(), json!(command));
            match h.get("timeout") {
                Some(t) if t.is_number() => {
                    one.insert("timeout".into(), t.clone());
                }
                Some(_) => {
                    not_carried.insert("timeout (not a number)".into());
                }
                None => {}
            }
            // `async` has the same meaning on Codex's hooks page (checked
            // 2026-12-07): "Set `async` to `true` to run a command hook in the
            // background while Codex continues." `statusMessage` is documented
            // only in the MCP-tool hooks table there, so it is not carried
            // (it is a loss like any other undocumented handler key).
            if let Some(a) = h.get("async").and_then(Value::as_bool) {
                one.insert("async".into(), json!(a));
            }
            for k in h.keys() {
                match k.as_str() {
                    "type" | "command" | "timeout" => {}
                    "async" if h[k].is_boolean() => {}
                    "if" => {
                        not_carried.insert(
                            "if (without it the hook runs more often than the author intended)"
                                .into(),
                        );
                    }
                    other => {
                        not_carried.insert(other.to_string());
                    }
                }
            }
            written.push(Value::Object(one));
        }
        if written.is_empty() {
            continue;
        }
        let mut group = Map::new();
        if let Some(m) = matcher {
            group.insert("matcher".into(), json!(m));
        }
        group.insert("hooks".into(), Value::Array(written));
        if origin == HookOrigin::Claude {
            for t in matcher.map(missing_tools).unwrap_or_default() {
                if !matcher_tools.contains(&t) {
                    matcher_tools.push(t);
                }
            }
        }
        outs.push(ConfigOut::Element {
            file: hooks_json(home),
            path: vec!["hooks".into(), event.to_string()],
            value: Value::Object(group),
        });
    }
    if outs.is_empty() {
        return if dropped.is_empty() {
            unreadable("it has no command hook")
        } else {
            skip(
                SkipReason::NoClientSupport,
                format!(
                    "Codex runs command hooks here; {} are not carried",
                    dropped.into_iter().collect::<Vec<_>>().join(", ")
                ),
            )
        };
    }
    let mut losses = Vec::new();
    let mut other: Vec<String> = not_carried.into_iter().collect();
    if modules {
        other.push("modules".into());
    }
    other.extend(dropped.into_iter().map(|d| format!("{d} (not carried)")));
    if !other.is_empty() {
        losses.push(Loss {
            code: "other_settings".into(),
            detail: Some(other.join(", ")),
        });
    }
    if !matcher_tools.is_empty() {
        losses.push(Loss {
            code: "hook_matcher".into(),
            detail: Some(matcher_tools.join(", ")),
        });
    }
    ConfigTranslation::Write {
        outs,
        key: None,
        losses,
    }
}

/// `(event, what it becomes, the commands as written)` for the plugin's hooks.
/// The source is the plugin's Codex hook file or inline value when it ships
/// one (an empty one means no hooks for Codex), else its Claude hooks. Every
/// source is read by `read_hooks`, the reading the disclosure, the check and
/// the hash use: an event it cannot read is `unreadable` and never written.
pub fn codex_hooks(
    home: &Path,
    desc: &PluginDescription,
    root: &str,
) -> Vec<(String, ConfigTranslation, Vec<String>)> {
    let own = desc
        .hook_sources
        .iter()
        .any(|s| s.origin == HookOrigin::Codex);
    let origin = if own {
        HookOrigin::Codex
    } else {
        HookOrigin::Claude
    };
    let mut events: Vec<HookEvent> = Vec::new();
    let mut modules = false;
    let mut out = Vec::new();
    for s in desc.hook_sources.iter().filter(|s| s.origin == origin) {
        if !s.value.is_object() {
            let name = s.file.clone().unwrap_or_else(|| "hooks".into());
            out.push((
                name,
                unreadable("its hook file could not be read"),
                Vec::new(),
            ));
            continue;
        }
        modules |= s.value.get("modules").is_some();
        for ev in read_hooks(&s.value, HookShape::Grouped) {
            merge_event(&mut events, ev);
        }
    }
    if own && events.is_empty() && out.is_empty() {
        // Codex's own file says "no hooks": the Claude ones are not for it.
        for s in desc
            .hook_sources
            .iter()
            .filter(|s| s.origin == HookOrigin::Claude)
        {
            for ev in read_hooks(&s.value, HookShape::Grouped) {
                out.push((
                    ev.event().to_string(),
                    skip(
                        SkipReason::NotForThisClient,
                        "the plugin's Codex hook file declares no hooks",
                    ),
                    ev.commands(),
                ));
            }
        }
        return out;
    }
    let off = hooks_off(home);
    for ev in events {
        let commands = ev.commands();
        let t = match (&off, &ev) {
            (Some(why), _) => skip(SkipReason::ClientSettings, format!("hooks are off: {why}")),
            (None, HookEvent::Unreadable { note, .. }) => unreadable(note),
            (None, HookEvent::Read { event, groups }) => {
                codex_event(home, event, groups, origin, root, modules)
            }
        };
        out.push((ev.event().to_string(), t, commands));
    }
    if let Some(why) = &off {
        for (_, t, _) in out.iter_mut() {
            *t = skip(SkipReason::ClientSettings, format!("hooks are off: {why}"));
        }
    }
    out
}

/// Add `ev` to `events`, joining an event two sources both declare. Joined
/// with an unreadable part, the whole event is unreadable.
pub(crate) fn merge_event(events: &mut Vec<HookEvent>, ev: HookEvent) {
    let Some(i) = events.iter().position(|e| e.event() == ev.event()) else {
        events.push(ev);
        return;
    };
    let old = events.remove(i);
    let joined = match (old, ev) {
        (HookEvent::Read { event, mut groups }, HookEvent::Read { groups: more, .. }) => {
            groups.extend(more);
            HookEvent::Read { event, groups }
        }
        (a, b) => {
            let mut commands = a.commands();
            for c in b.commands() {
                if !commands.contains(&c) {
                    commands.push(c);
                }
            }
            let note = match (&a, &b) {
                (HookEvent::Unreadable { note, .. }, _)
                | (_, HookEvent::Unreadable { note, .. }) => note.clone(),
                _ => String::new(),
            };
            HookEvent::Unreadable {
                event: a.event().to_string(),
                note,
                commands,
            }
        }
    };
    events.insert(i, joined);
}

// -- commands as skills ----------------------------------------------------------

#[derive(Serialize)]
struct SkillFront<'a> {
    name: &'a str,
    description: &'a str,
}

const OPENAI_YAML: &str = "policy:\n  allow_implicit_invocation: false\n";

fn cut_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn codex_command_skill(src: &Source, home: &Path) -> Translation {
    let slug = format!("{}-{}", src.plugin, src.name);
    if slug.len() > MAX_SLUG || !valid_name(&slug) {
        return Translation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    }
    let parsed = translate::parse(src.text);
    let mut losses = vec![Loss {
        code: "slash_name".into(),
        detail: Some(format!("${slug}")),
    }];
    let body = translate::rewrite_vars(&parsed.body, src.plugin_root, &mut losses);
    let front = &parsed.front;
    translate::front_losses(&parsed, &mut losses);
    // The skill sits in the shared `~/.agents/skills`, which other clients
    // read as a skill too (`openai.yaml` is Codex only).
    losses.push(Loss {
        code: "shared_skill_visible".into(),
        detail: None,
    });

    if front.contains_key("allowed-tools") {
        losses.push(Loss {
            code: "tool_limits".into(),
            detail: None,
        });
    }
    if names_a_model(front) {
        losses.push(Loss {
            code: "model".into(),
            detail: None,
        });
    }
    if front.contains_key("argument-hint") || has_argument_vars(&parsed.body) {
        losses.push(Loss {
            code: "arguments".into(),
            detail: Some("text after the name is not passed in".into()),
        });
    }
    if has_shell_line(&parsed.body) {
        losses.push(Loss {
            code: "shell_lines".into(),
            detail: None,
        });
    }
    if has_file_ref(&parsed.body) {
        losses.push(Loss {
            code: "file_refs".into(),
            detail: None,
        });
    }
    if let Some(l) = translate::other_settings(
        front,
        &["description", "allowed-tools", "model", "argument-hint"],
    ) {
        losses.push(l);
    }

    let base = match front_str(front, "description") {
        Some(d) => d.to_string(),
        None => {
            let line = parsed
                .body
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            cut_chars(line, MAX_FIRST_LINE)
        }
    };
    let description = cut_chars(
        &format!(
            "{base} (The /{} command of the {} plugin.)",
            src.name, src.plugin
        ),
        MAX_DESCRIPTION,
    );
    let Ok(yaml) = serde_yaml::to_string(&SkillFront {
        name: &slug,
        description: &description,
    }) else {
        return Translation::Skip {
            reason: SkipReason::Unreadable,
            note: None,
        };
    };
    let skill_md = format!("---\n{yaml}---\n{body}");
    Translation::Write {
        out: Output::Dir {
            path: home.join(".agents").join("skills").join(&slug),
            files: vec![
                ("SKILL.md".into(), skill_md.into_bytes()),
                ("agents/openai.yaml".into(), OPENAI_YAML.as_bytes().to_vec()),
            ],
        },
        losses,
    }
}

// -- agents as TOML ----------------------------------------------------------------

fn has_bash(tools: &[String]) -> bool {
    tools.iter().any(|t| t == "Bash" || t.starts_with("Bash("))
}

pub fn codex_agent_toml(src: &Source, home: &Path) -> Translation {
    let parsed = translate::parse(src.text);
    if let Some(skip) = translate::unreadable_agent(&parsed) {
        return skip;
    }
    let front = &parsed.front;
    let name = front_str(front, "name").unwrap_or(src.name);
    if !valid_agent_name(name) {
        return Translation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    }
    let mut losses = Vec::new();
    translate::front_losses(&parsed, &mut losses);
    let body = translate::rewrite_vars(&parsed.body, src.plugin_root, &mut losses);
    let description = front_str(front, "description")
        .map(str::to_string)
        .unwrap_or_else(|| format!("The {name} agent of the {} plugin.", src.plugin));

    let tools = if front.contains_key("tools") {
        translate::tools_of(front)
    } else {
        None
    };
    // `disallowedTools` is read like `tools`; only a plain `Bash` bans the
    // shell (a `Bash(...)` pattern is a partial ban Codex cannot express).
    let disallowed = front.get("disallowedTools").and_then(|v| {
        let mut m = Map::new();
        m.insert("tools".into(), v.clone());
        translate::tools_of(&m)
    });
    let shell_off = tools.as_ref().is_some_and(|t| !has_bash(t))
        || disallowed
            .as_ref()
            .is_some_and(|d| d.iter().any(|t| t == "Bash"));
    if tools.is_some() || disallowed.is_some() {
        losses.push(Loss {
            code: "tool_list".into(),
            detail: Some(
                if shell_off {
                    "shell turned off"
                } else {
                    "can use every tool"
                }
                .into(),
            ),
        });
    }
    if names_a_model(front) {
        losses.push(Loss {
            code: "model".into(),
            detail: None,
        });
    }
    if let Some(l) = translate::other_settings(
        front,
        &["name", "description", "tools", "disallowedTools", "model"],
    ) {
        losses.push(l);
    }

    let mut doc = toml_edit::DocumentMut::new();
    doc["name"] = toml_edit::value(name);
    doc["description"] = toml_edit::value(description);
    doc["developer_instructions"] = toml_edit::value(body);
    if shell_off {
        let mut features = toml_edit::Table::new();
        features["shell_tool"] = toml_edit::value(false);
        doc["features"] = toml_edit::Item::Table(features);
    }
    Translation::Write {
        out: Output::File {
            path: home
                .join(".codex")
                .join("agents")
                .join(format!("{name}.toml")),
            bytes: doc.to_string().into_bytes(),
        },
        losses,
    }
}

/// The `name` of an agent file, if it parses and has one.
fn toml_name(text: &str) -> Option<String> {
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    doc.get("name")?.as_str().map(str::to_string)
}

fn agent_name_taken(home: &Path, out: &Output, name: &str) -> bool {
    if fs::symlink_metadata(out.path()).is_ok() {
        return true;
    }
    let wanted = match out {
        Output::File { bytes, .. } => std::str::from_utf8(bytes).ok().and_then(toml_name),
        Output::Dir { .. } => None,
    }
    .unwrap_or_else(|| name.to_string());
    let dir = home.join(".codex").join("agents");
    let Ok(entries) = fs::read_dir(&dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("toml") {
            return false;
        }
        translate::read_following(&p)
            .and_then(|t| toml_name(&t))
            .is_some_and(|n| n == wanted)
    })
}

#[cfg(test)]
#[path = "codex_tests.rs"]
mod codex_tests;
