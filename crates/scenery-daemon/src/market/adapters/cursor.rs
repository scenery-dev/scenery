//! Cursor: a plugin's commands become `~/.cursor/commands/<name>.md` and its
//! agents become subagent files in `~/.cursor/agents/<name>.md`. Scenery
//! writes the files and runs nothing.
//!
//! Docs, checked 2026-12-07 (cursor.com/docs redirects there):
//! - <https://docs.grok.com/build/agents-window/subagents>
//!   (`~/.cursor/agents/*.md` with YAML frontmatter `name`, `description`,
//!   `model` (default `inherit`), `readonly` (default false); Cursor also
//!   reads `~/.claude/agents/`)
//! - <https://docs.grok.com/build/agents-window/customize-cursor>
//!   (`~/.cursor/commands/` is read; the file format is not documented
//!   beyond markdown, so the command body is written as plain markdown)
//! - <https://docs.grok.com/build/agents-window/mcp> (checked 2026-12-07:
//!   `~/.cursor/mcp.json`, top level `mcpServers`; stdio `type: "stdio"`,
//!   `command`, `args`, `env`; remote `url`, `headers`; `${env:NAME}`
//!   interpolation in `command`, `args`, `env`, `url`, `headers`)
//! - <https://docs.grok.com/build/agents-window/hooks> (checked 2026-12-07:
//!   `~/.cursor/hooks.json` with `version: 1` and `hooks`, event name to a
//!   list of `{command, type, timeout, loop_limit, failClosed, matcher}`;
//!   user hooks run from `~/.cursor/`; the event list is
//!   [`CURSOR_HOOK_EVENTS`], unchanged from the plan)
//! - <https://docs.grok.com/build/agents-window/reference/plugins.md>
//!   (checked 2026-12-07: a plugin's `hooks` is a path or inline config;
//!   `${CURSOR_PLUGIN_ROOT}` and `${CLAUDE_PLUGIN_ROOT}` expand in it)

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::codex::{merge_event, url_variables_note};
use super::config_parts::{
    config_key, shell_root, vars_in, ConfigOut, ConfigTranslation, CURSOR_HOOK_EVENTS,
};
use super::parts::PartsClient;
use super::translate::{
    self, front_str, has_argument_vars, has_file_ref, has_shell_line, is_plain_list, names_a_model,
    valid_agent_name, Output, Source, Translation,
};
use super::{ClientId, Loss, PartKind, SkipReason};
use crate::managed_paths::local::valid_name;
use crate::market::plugin::{
    read_hooks, server_kind, HookEvent, HookHandler, HookOrigin, HookShape, McpDef,
    PluginDescription, ServerKind, SERVER_BOTH_NOTE,
};

pub const CURSOR_DOCS_CHECKED: &str = "2026-12-07";

/// The longest file name stem written.
const MAX_STEM: usize = 64;

/// Tools that cannot change anything: an agent limited to these is written
/// `readonly: true`.
pub const CURSOR_READ_ONLY_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "WebFetch",
    "WebSearch",
    "NotebookRead",
    "TodoWrite",
];

pub struct CursorParts;

pub static CURSOR: CursorParts = CursorParts;

impl PartsClient for CursorParts {
    fn client(&self) -> ClientId {
        ClientId::Cursor
    }

    fn target_dirs(&self, home: &Path, _plugin: &str) -> Vec<PathBuf> {
        vec![
            home.join(".cursor"),
            home.join(".cursor").join("commands"),
            home.join(".cursor").join("agents"),
        ]
    }

    fn command(&self, home: &Path, src: &Source) -> Translation {
        cursor_command_md(src, home)
    }

    fn agent(&self, home: &Path, src: &Source) -> Translation {
        cursor_agent_md(src, home)
    }

    fn name_taken(&self, home: &Path, out: &Output, kind: PartKind, name: &str) -> bool {
        match kind {
            PartKind::Agent => agent_name_taken(home, out, name),
            _ => fs::symlink_metadata(out.path()).is_ok(),
        }
    }

    fn config_files(&self, home: &Path) -> Vec<PathBuf> {
        vec![mcp_json(home), hooks_json(home)]
    }

    /// Cursor requires `version: 1` in a hooks file (checked 2026-12-07 on
    /// the hooks page); a file Scenery creates gets it, one that exists never.
    fn created_file_seed(&self, home: &Path, file: &Path) -> Option<(&'static str, Value)> {
        (file == hooks_json(home)).then(|| ("version", json!(1)))
    }

    fn mcp(&self, home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
        cursor_mcp(home, plugin, def, root)
    }

    fn hooks(
        &self,
        home: &Path,
        desc: &PluginDescription,
        root: &str,
    ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
        cursor_hooks(home, desc, root)
    }
}

fn mcp_json(home: &Path) -> PathBuf {
    home.join(".cursor").join("mcp.json")
}

fn hooks_json(home: &Path) -> PathBuf {
    home.join(".cursor").join("hooks.json")
}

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

// -- MCP servers as members of `mcpServers` ----------------------------------------

const CLAUDE_ROOT: &str = "${CLAUDE_PLUGIN_ROOT}";
const CURSOR_ROOT: &str = "${CURSOR_PLUGIN_ROOT}";

/// `${CLAUDE_PLUGIN_ROOT}` (and `${CURSOR_PLUGIN_ROOT}`) become the store
/// path; any other `${NAME}` becomes Cursor's `${env:NAME}`.
fn cursor_vars(s: &str, root: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let name = &after[..end];
        if name == "CLAUDE_PLUGIN_ROOT" || name == "CURSOR_PLUGIN_ROOT" {
            out.push_str(root);
        } else if name.starts_with("env:") {
            // Already Cursor's own form.
            out.push_str("${");
            out.push_str(name);
            out.push('}');
        } else {
            out.push_str("${env:");
            out.push_str(name);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn map_strings(v: &Value, root: &str) -> Value {
    match v {
        Value::String(s) => Value::String(cursor_vars(s, root)),
        Value::Array(a) => Value::Array(a.iter().map(|x| map_strings(x, root)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), map_strings(x, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One MCP server as a member of `~/.cursor/mcp.json` `mcpServers`.
pub fn cursor_mcp(home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
    let Some(key) = config_key(plugin, &def.name) else {
        return ConfigTranslation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    };
    let cfg = &def.config;
    // A variable in a remote server's url is never sent anywhere.
    if server_kind(cfg) == ServerKind::Remote {
        if let Some(why) = url_variables_note(cfg) {
            return skip(SkipReason::Variables, why);
        }
    }
    let remote = match (server_kind(cfg), cfg.get("type").and_then(Value::as_str)) {
        (ServerKind::Conflicting, _) => return skip(SkipReason::Unreadable, SERVER_BOTH_NOTE),
        (ServerKind::Stdio, _) => false,
        (ServerKind::Remote, None | Some("http") | Some("sse")) => true,
        _ => {
            return skip(
                SkipReason::Unreadable,
                "the server has no command and no url Cursor can use",
            )
        }
    };
    let known: &[&str] = if remote {
        &["type", "url", "headers"]
    } else {
        &["type", "command", "args", "env"]
    };
    let mut extra: Vec<&str> = cfg
        .keys()
        .map(String::as_str)
        .filter(|k| !known.contains(k))
        .collect();
    extra.sort_unstable();

    let mut carried = Map::new();
    for k in known.iter().filter(|k| **k != "type") {
        if let Some(v) = cfg.get(*k) {
            carried.insert((*k).to_string(), v.clone());
        }
    }
    let carried = Value::Object(carried);
    let v = vars_in(&carried);
    if !v.blocked.is_empty() {
        return skip(SkipReason::Variables, format!("uses {}", names(&v.blocked)));
    }
    let mut odd: Vec<String> = v.defaults.clone();
    odd.extend(
        v.env
            .iter()
            .filter(|n| n.contains(':') && !n.starts_with("env:"))
            .cloned(),
    );
    if !odd.is_empty() {
        odd.sort();
        odd.dedup();
        return skip(
            SkipReason::Variables,
            format!("Cursor cannot read {}", names(&odd)),
        );
    }
    // Shape checks, so a malformed server is a skip and never a half entry.
    let text_ok = |k: &str| cfg.get(k).map_or(true, Value::is_string);
    let list_ok = |k: &str| {
        cfg.get(k).map_or(true, |v| {
            v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
        })
    };
    let map_ok = |k: &str| {
        cfg.get(k).map_or(true, |v| {
            v.as_object()
                .is_some_and(|m| m.values().all(Value::is_string))
        })
    };
    let shaped = if remote {
        text_ok("url") && cfg.contains_key("url") && map_ok("headers")
    } else {
        text_ok("command") && list_ok("args") && map_ok("env")
    };
    if !shaped {
        return skip(SkipReason::Unreadable, "its settings are not text");
    }

    let Value::Object(carried) = map_strings(&carried, root) else {
        return skip(SkipReason::Unreadable, "its settings could not be read");
    };
    let mut entry = Map::new();
    if !remote {
        entry.insert("type".into(), json!("stdio"));
    }
    for (k, v) in carried {
        entry.insert(k, v);
    }
    let mut losses = Vec::new();
    if !extra.is_empty() {
        losses.push(Loss {
            code: "other_settings".into(),
            detail: Some(extra.join(", ")),
        });
    }
    ConfigTranslation::Write {
        outs: vec![ConfigOut::Member {
            file: mcp_json(home),
            path: vec!["mcpServers".into(), key.clone()],
            value: Value::Object(entry),
        }],
        key: Some(key),
        losses,
    }
}

// -- hooks in `~/.cursor/hooks.json` -----------------------------------------------

/// One word of a shell-style split: its byte span in the command and its text
/// with the quotes taken off.
struct Word {
    start: usize,
    end: usize,
    text: String,
}

/// Split on whitespace outside quotes. `None` when the split is ambiguous: a
/// quote that is never closed, or a backslash before a quote.
fn split_words(c: &str) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut cur: Option<Word> = None;
    let mut q: Option<char> = None;
    let mut prev_backslash = false;
    for (i, ch) in c.char_indices() {
        let n = ch.len_utf8();
        if matches!(ch, '"' | '\'') && prev_backslash {
            return None;
        }
        prev_backslash = ch == '\\';
        match q {
            Some(open) => {
                let w = cur.as_mut()?;
                w.end = i + n;
                if ch == open {
                    q = None;
                } else {
                    w.text.push(ch);
                }
            }
            None if ch.is_whitespace() => {
                if let Some(w) = cur.take() {
                    words.push(w);
                }
            }
            None => {
                let w = cur.get_or_insert(Word {
                    start: i,
                    end: i,
                    text: String::new(),
                });
                w.end = i + n;
                if matches!(ch, '"' | '\'') {
                    q = Some(ch);
                } else {
                    w.text.push(ch);
                }
            }
        }
    }
    if q.is_some() {
        return None;
    }
    words.extend(cur);
    Some(words)
}

/// A word that names a file Cursor would look for relative to `~/.cursor/`.
fn is_relative(w: &str) -> bool {
    w.contains('/') && !w.contains("://") && !w.starts_with(['/', '~', '$', '-', '@'])
}

/// The command with the plugin root variables and a leading `./` word made
/// absolute against `root`; any other relative path is refused.
fn cursor_command(command: &str, root: &str) -> Result<String, (SkipReason, String)> {
    let mut c = command.to_string();
    for var in [CURSOR_ROOT, CLAUDE_ROOT] {
        c = shell_root(&c, var, root).map_err(|e| (SkipReason::Variables, e))?;
    }
    let c = c.trim_start().to_string();
    let Some(words) = split_words(&c) else {
        return Err((
            SkipReason::RelativePath,
            "its quotes could not be read, so its paths could not be checked".into(),
        ));
    };
    let mut out = c.clone();
    for (i, w) in words.iter().enumerate().rev() {
        if i == 0 && w.text.starts_with("./") {
            let rest = &w.text[2..];
            let bad = |ch: char| {
                matches!(
                    ch,
                    '"' | '\'' | '\\' | '$' | '`' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
                )
            };
            if rest.contains(bad) || root.contains(['\n', '\0']) {
                return Err((
                    SkipReason::RelativePath,
                    format!("{} cannot be made absolute safely", w.text),
                ));
            }
            let escaped: String = root
                .chars()
                .flat_map(|ch| {
                    if matches!(ch, '"' | '$' | '`' | '\\') {
                        vec!['\\', ch]
                    } else {
                        vec![ch]
                    }
                })
                .collect();
            out.replace_range(w.start..w.end, &format!("\"{escaped}/{rest}\""));
        } else if is_relative(&w.text) {
            return Err((
                SkipReason::RelativePath,
                format!(
                    "{} is relative and Cursor runs user hooks from ~/.cursor",
                    w.text
                ),
            ));
        }
    }
    Ok(out)
}

fn cursor_event(
    home: &Path,
    event: &str,
    handlers: &[HookHandler],
    root: &str,
) -> ConfigTranslation {
    if !CURSOR_HOOK_EVENTS.contains(&event) {
        return skip(
            SkipReason::NoClientSupport,
            format!("Cursor has no {event} event"),
        );
    }
    let all = Value::Array(
        handlers
            .iter()
            .map(|h| Value::Object(h.def.clone()))
            .collect(),
    );
    let v = vars_in(&all);
    if !v.blocked.is_empty() {
        return skip(SkipReason::Variables, format!("uses {}", names(&v.blocked)));
    }
    let mut outs = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut not_carried: Vec<String> = Vec::new();
    for handler in handlers {
        let d = &handler.def;
        let kind = handler.kind.as_str();
        if kind != "command" {
            let word = format!("{kind} hooks (not carried)");
            if !dropped.contains(&word) {
                dropped.push(word);
            }
            continue;
        }
        let Some(command) = handler.command.as_deref() else {
            return skip(SkipReason::Unreadable, "a command hook has no command");
        };
        let command = match cursor_command(command, root) {
            Ok(c) => c,
            Err((r, note)) => return skip(r, note),
        };
        let mut one = Map::new();
        one.insert("command".into(), json!(command));
        if let Some(t) = d.get("type") {
            one.insert("type".into(), t.clone());
        }
        // A matcher that is not text cannot be dropped: the hook would then
        // run for every tool.
        if let Some(m) = d.get("matcher") {
            if !m.is_string() {
                return skip(SkipReason::Unreadable, "a hook matcher is not text");
            }
            one.insert("matcher".into(), m.clone());
        }
        for k in ["timeout", "loop_limit", "failClosed"] {
            let Some(v) = d.get(k) else { continue };
            let ok = match k {
                "timeout" => v.is_number(),
                "loop_limit" => v.is_number() || v.is_null(),
                _ => v.is_boolean(),
            };
            if ok {
                one.insert(k.into(), v.clone());
            } else if !not_carried.iter().any(|n| n == k) {
                not_carried.push(k.into());
            }
        }
        for k in d.keys() {
            if !matches!(
                k.as_str(),
                "command" | "type" | "matcher" | "timeout" | "loop_limit" | "failClosed"
            ) && !not_carried.contains(k)
            {
                not_carried.push(k.clone());
            }
        }
        outs.push(ConfigOut::Element {
            file: hooks_json(home),
            path: vec!["hooks".into(), event.to_string()],
            value: Value::Object(one),
        });
    }
    if outs.is_empty() {
        return skip(
            SkipReason::NoClientSupport,
            format!(
                "Cursor runs command hooks here; {} not carried",
                dropped.join(", ")
            ),
        );
    }
    let mut other = not_carried;
    other.sort();
    other.extend(dropped);
    let mut losses = Vec::new();
    if !other.is_empty() {
        losses.push(Loss {
            code: "other_settings".into(),
            detail: Some(other.join(", ")),
        });
    }
    ConfigTranslation::Write {
        outs,
        key: None,
        losses,
    }
}

/// `(event, what it becomes, the commands as written)`. Hooks come only from a
/// Cursor hook file the plugin ships; without one every hook is `no_hook_file`.
pub fn cursor_hooks(
    home: &Path,
    desc: &PluginDescription,
    root: &str,
) -> Vec<(String, ConfigTranslation, Vec<String>)> {
    let sources: Vec<_> = desc
        .hook_sources
        .iter()
        .filter(|s| s.origin == HookOrigin::Cursor)
        .collect();
    if sources.is_empty() {
        return desc
            .hooks
            .iter()
            .map(|h| {
                (
                    h.event.clone(),
                    skip(
                        SkipReason::NoHookFile,
                        "the plugin ships no Cursor hook file",
                    ),
                    h.commands.clone(),
                )
            })
            .collect();
    }
    let mut events: Vec<HookEvent> = Vec::new();
    let mut out = Vec::new();
    for s in sources {
        if !s.value.is_object() {
            let name = s.file.clone().unwrap_or_else(|| "hooks".into());
            out.push((
                name,
                skip(SkipReason::Unreadable, "its hook file could not be read"),
                Vec::new(),
            ));
            continue;
        }
        // The reading the disclosure, the check and the hash use: an event
        // it cannot read is `unreadable` and never written.
        for ev in read_hooks(&s.value, HookShape::Flat) {
            merge_event(&mut events, ev);
        }
    }
    for ev in events {
        let commands = ev.commands();
        let t = match &ev {
            HookEvent::Unreadable { note, .. } => skip(SkipReason::Unreadable, note.clone()),
            HookEvent::Read { event, groups } => {
                let handlers: Vec<HookHandler> =
                    groups.iter().flat_map(|g| g.handlers.clone()).collect();
                cursor_event(home, event, &handlers, root)
            }
        };
        out.push((ev.event().to_string(), t, commands));
    }
    out
}

// -- commands ------------------------------------------------------------------

pub fn cursor_command_md(src: &Source, home: &Path) -> Translation {
    if src.name.len() > MAX_STEM || !valid_name(src.name) {
        return Translation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    }
    let parsed = translate::parse(src.text);
    let front = &parsed.front;
    let mut losses = vec![Loss {
        code: "slash_name".into(),
        detail: Some(format!("/{}", src.name)),
    }];
    let mut body = translate::rewrite_vars(&parsed.body, src.plugin_root, &mut losses);
    translate::front_losses(&parsed, &mut losses);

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
            detail: Some("not documented for Cursor; left as text".into()),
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
    // The command file has no documented frontmatter, so `description` is
    // dropped too.
    if let Some(l) = translate::other_settings(front, &["allowed-tools", "model", "argument-hint"])
    {
        losses.push(l);
    }

    // A body that opens with `---` must not read as frontmatter.
    if body.starts_with("---") {
        body.insert(0, '\n');
    }
    Translation::Write {
        out: Output::File {
            path: home
                .join(".cursor")
                .join("commands")
                .join(format!("{}.md", src.name)),
            bytes: body.into_bytes(),
        },
        losses,
    }
}

// -- agents --------------------------------------------------------------------

#[derive(Serialize)]
struct AgentFront<'a> {
    name: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    readonly: Option<bool>,
}

pub fn cursor_agent_md(src: &Source, home: &Path) -> Translation {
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
    let read_only = is_plain_list(front, "tools")
        && tools.as_ref().is_some_and(|t| {
            !t.is_empty()
                && t.iter()
                    .all(|x| CURSOR_READ_ONLY_TOOLS.contains(&x.as_str()))
        });
    if tools.is_some() || front.contains_key("disallowedTools") {
        losses.push(Loss {
            code: "tool_list".into(),
            detail: Some(
                if read_only {
                    "read-only"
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

    let Ok(yaml) = serde_yaml::to_string(&AgentFront {
        name,
        description: &description,
        readonly: read_only.then_some(true),
    }) else {
        return Translation::Skip {
            reason: SkipReason::Unreadable,
            note: None,
        };
    };
    let text = format!("---\n{yaml}---\n{body}");
    Translation::Write {
        out: Output::File {
            path: home
                .join(".cursor")
                .join("agents")
                .join(format!("{name}.md")),
            bytes: text.into_bytes(),
        },
        losses,
    }
}

fn agent_name_taken(home: &Path, out: &Output, name: &str) -> bool {
    if fs::symlink_metadata(out.path()).is_ok() {
        return true;
    }
    let wanted = match out {
        Output::File { bytes, .. } => std::str::from_utf8(bytes)
            .ok()
            .and_then(translate::front_name),
        Output::Dir { .. } => None,
    }
    .unwrap_or_else(|| name.to_string());
    // Cursor also reads `~/.claude/agents`, so an agent there is a clash too.
    if valid_agent_name(&wanted)
        && fs::symlink_metadata(
            home.join(".claude")
                .join("agents")
                .join(format!("{wanted}.md")),
        )
        .is_ok()
    {
        return true;
    }
    translate::dir_has_agent(&home.join(".cursor").join("agents"), &wanted)
        || translate::dir_has_agent(&home.join(".claude").join("agents"), &wanted)
}

#[cfg(test)]
#[path = "cursor_tests.rs"]
mod cursor_tests;
