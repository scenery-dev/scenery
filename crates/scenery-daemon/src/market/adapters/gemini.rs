//! Gemini CLI: a plugin's commands become namespaced TOML commands in
//! `~/.gemini/commands/<plugin>/<name>.toml` (`/<plugin>:<name>`) and its
//! agents become subagent files in `~/.gemini/agents/<name>.md` with the tool
//! names mapped. Scenery writes the files and runs nothing.
//!
//! Docs, checked 2026-12-07:
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/cli/custom-commands.md>
//!   (`~/.gemini/commands/`, a subfolder is a `:` namespace, TOML fields
//!   `prompt` and `description`, `{{args}}`, `!{...}` with balanced braces,
//!   `@{...}`)
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/core/subagents.md>
//!   (`~/.gemini/agents/*.md`, frontmatter `name` (lowercase letters,
//!   numbers, hyphens, underscores), `description`, `tools` (omitted: all),
//!   `model`)
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/tools.md>
//!   (the built-in tool names in [`GEMINI_TOOL_MAP`])
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/tools/mcp-server.md>
//!   (checked 2026-12-07: `~/.gemini/settings.json` `mcpServers`; `command`,
//!   `url` (SSE), `httpUrl` (streamable HTTP), `args`, `env`, `cwd`,
//!   `headers`, `trust` (default false); `$VAR` and `${VAR}` in strings;
//!   no underscores in server names; `mcp.allowed` / `mcp.excluded`)
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/configuration.md>
//!   (checked 2026-12-07: settings file location and `mcp.*`; `${VAR:-DEFAULT}`)
//! - <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/extensions/reference.md>
//!   (checked 2026-12-07: extension hooks live in `hooks/hooks.json`, format
//!   not documented, so hooks ship `not_yet`)

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use super::codex::url_variables_note;
use super::config_parts::{config_key, vars_in, ConfigOut, ConfigTranslation};
use super::parts::PartsClient;
use super::translate::{self, front_str, has_file_ref, names_a_model, Output, Source, Translation};
use super::{ClientId, Loss, PartKind, SkipReason};
use crate::managed_paths::local::json_edit::read_member;
use crate::managed_paths::local::valid_name;
use crate::market::plugin::{server_kind, McpDef, PluginDescription, ServerKind, SERVER_BOTH_NOTE};

pub const GEMINI_DOCS_CHECKED: &str = "2026-12-07";

/// The longest name written, in bytes.
const MAX_STEM: usize = 64;

/// Claude Code tool name to Gemini CLI tool name.
pub const GEMINI_TOOL_MAP: &[(&str, &str)] = &[
    ("Read", "read_file"),
    ("Write", "write_file"),
    ("Edit", "replace"),
    ("MultiEdit", "replace"),
    ("Glob", "glob"),
    ("Grep", "grep_search"),
    ("LS", "list_directory"),
    ("Bash", "run_shell_command"),
    ("WebFetch", "web_fetch"),
    ("WebSearch", "google_web_search"),
    ("TodoWrite", "write_todos"),
    ("AskUserQuestion", "ask_user"),
];

const UNREADABLE: &str = "(unreadable entry)";
const ROOT_VAR: &str = "${CLAUDE_PLUGIN_ROOT}";

pub struct GeminiParts;

pub static GEMINI: GeminiParts = GeminiParts;

impl PartsClient for GeminiParts {
    fn client(&self) -> ClientId {
        ClientId::GeminiCli
    }

    fn target_dirs(&self, home: &Path, plugin: &str) -> Vec<PathBuf> {
        let g = home.join(".gemini");
        vec![
            g.clone(),
            g.join("commands"),
            g.join("commands").join(plugin),
            g.join("agents"),
        ]
    }

    fn command(&self, home: &Path, src: &Source) -> Translation {
        gemini_command_toml(src, home)
    }

    fn agent(&self, home: &Path, src: &Source) -> Translation {
        gemini_agent_md(src, home)
    }

    fn name_taken(&self, home: &Path, out: &Output, kind: PartKind, name: &str) -> bool {
        match kind {
            PartKind::Agent => agent_name_taken(home, out, name),
            _ => fs::symlink_metadata(out.path()).is_ok(),
        }
    }

    fn config_files(&self, home: &Path) -> Vec<PathBuf> {
        vec![settings_json(home)]
    }

    fn mcp(&self, home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
        gemini_mcp(home, plugin, def, root)
    }

    fn hooks(
        &self,
        _home: &Path,
        desc: &PluginDescription,
        _root: &str,
    ) -> Vec<(String, ConfigTranslation, Vec<String>)> {
        desc.hooks
            .iter()
            .map(|h| {
                (
                    h.event.clone(),
                    ConfigTranslation::Skip {
                        reason: SkipReason::NotYet,
                        note: Some(
                            "Gemini's hook file for extensions is not documented yet".into(),
                        ),
                    },
                    h.commands.clone(),
                )
            })
            .collect()
    }
}

fn settings_json(home: &Path) -> PathBuf {
    home.join(".gemini").join("settings.json")
}

fn skip(reason: SkipReason, note: impl Into<String>) -> ConfigTranslation {
    ConfigTranslation::Skip {
        reason,
        note: Some(note.into()),
    }
}

/// Does `s` hold `$NAME` (a `$` and a letter or `_`)? Gemini reads that as a
/// variable. `${NAME}` is the documented form and is not a loss.
fn has_lone_dollar(s: &str) -> bool {
    let b = s.as_bytes();
    b.windows(2)
        .any(|w| w[0] == b'$' && (w[1].is_ascii_alphabetic() || w[1] == b'_'))
}

fn any_lone_dollar(v: &Value) -> bool {
    match v {
        Value::String(s) => has_lone_dollar(s),
        Value::Array(a) => a.iter().any(any_lone_dollar),
        Value::Object(m) => m.values().any(any_lone_dollar),
        _ => false,
    }
}

fn root_in(v: &Value, root: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace(ROOT_VAR, root)),
        Value::Array(a) => Value::Array(a.iter().map(|x| root_in(x, root)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), root_in(x, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `mcp.allowed` / `mcp.excluded` of the user's settings, when they keep the
/// entry from running. An unreadable file is the planner's to report.
fn settings_block(home: &Path, key: &str) -> Option<String> {
    let mcp = read_member(&settings_json(home), &["mcp"]).ok()??;
    let list = |name: &str| -> Option<Vec<String>> {
        mcp.get(name)?.as_array().map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
    };
    // The configuration page says only "A list of MCP servers to allow." and
    // "A list of MCP servers to exclude."; it does not say what an empty list
    // means, so an empty `allowed` is treated like an absent one (no filter).
    if let Some(allowed) = list("allowed").filter(|a| !a.is_empty()) {
        if !allowed.iter().any(|a| a == key) {
            return Some(format!(
                "`mcp.allowed` in ~/.gemini/settings.json leaves out {key}"
            ));
        }
    }
    if list("excluded").is_some_and(|e| e.iter().any(|a| a == key)) {
        return Some(format!(
            "`mcp.excluded` in ~/.gemini/settings.json names {key}"
        ));
    }
    None
}

/// One MCP server as a member of `~/.gemini/settings.json` `mcpServers`.
pub fn gemini_mcp(home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation {
    let Some(key) = config_key(plugin, &def.name) else {
        return ConfigTranslation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    };
    let cfg = &def.config;
    // (Gemini field the url goes to, when remote.)
    // A variable in a remote server's url is never sent anywhere.
    if server_kind(cfg) == ServerKind::Remote {
        if let Some(why) = url_variables_note(cfg) {
            return skip(SkipReason::Variables, why);
        }
    }
    let (remote_field, remote) = match (server_kind(cfg), cfg.get("type").and_then(Value::as_str)) {
        (ServerKind::Conflicting, _) => return skip(SkipReason::Unreadable, SERVER_BOTH_NOTE),
        (ServerKind::Stdio, _) => ("", false),
        (ServerKind::Remote, None | Some("http")) => ("httpUrl", true),
        (ServerKind::Remote, Some("sse")) => ("url", true),
        _ => {
            return skip(
                SkipReason::Unreadable,
                "the server has no command and no url Gemini can use",
            )
        }
    };
    let known: &[&str] = if remote {
        &["type", "url", "headers"]
    } else {
        &["type", "command", "args", "env", "cwd"]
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
        let n: Vec<String> = v.blocked.iter().map(|n| format!("${{{n}}}")).collect();
        return skip(SkipReason::Variables, format!("uses {}", n.join(", ")));
    }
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
        text_ok("command") && list_ok("args") && map_ok("env") && text_ok("cwd")
    };
    if !shaped {
        return skip(SkipReason::Unreadable, "its settings are not text");
    }
    if let Some(why) = settings_block(home, &key) {
        return skip(SkipReason::ClientSettings, why);
    }
    let lone = any_lone_dollar(&carried);
    let Value::Object(carried) = root_in(&carried, root) else {
        return skip(SkipReason::Unreadable, "its settings could not be read");
    };
    let mut entry = Map::new();
    for (k, v) in carried {
        let name = if k == "url" {
            remote_field.to_string()
        } else {
            k
        };
        entry.insert(name, v);
    }
    let mut losses = Vec::new();
    if lone {
        losses.push(loss(
            "gemini_syntax",
            Some("a $ is read as a variable".into()),
        ));
    }
    if !extra.is_empty() {
        losses.push(loss("other_settings", Some(extra.join(", "))));
    }
    ConfigTranslation::Write {
        outs: vec![ConfigOut::Member {
            file: settings_json(home),
            path: vec!["mcpServers".into(), key.clone()],
            value: Value::Object(entry),
        }],
        key: Some(key),
        losses,
    }
}

fn loss(code: &str, detail: Option<String>) -> Loss {
    Loss {
        code: code.into(),
        detail,
    }
}

// -- commands ------------------------------------------------------------------

/// `` !`cmd` `` becomes `!{cmd}` where Gemini can read the command: the
/// braces inside `!{...}` must balance, and a lone `{` or `}` cannot be told
/// from the end of the block. A span that cannot be translated stays as text.
/// Decided on the source text (the plugin root variable aside), so it never
/// depends on the plugin root. Returns the new body, whether a span was left,
/// and whether a translated span holds the plugin root (a root path with a
/// space would split the command).
fn translate_shell_spans(body: &str) -> (String, bool, bool) {
    let mut out = String::with_capacity(body.len());
    let mut left = false;
    let mut root_in_span = false;
    let mut rest = 0;
    let mut i = 0;
    while let Some(p) = body[i..].find("!`") {
        let start = i + p;
        let Some(e) = body[start + 2..].find('`') else {
            break;
        };
        let end = start + 2 + e;
        let cmd = &body[start + 2..end];
        let bare = cmd.replace(ROOT_VAR, "");
        out.push_str(&body[rest..start]);
        if cmd.trim().is_empty() || bare.contains(['{', '}']) {
            out.push_str(&body[start..=end]);
            left = true;
        } else {
            root_in_span |= cmd.contains(ROOT_VAR);
            out.push_str("!{");
            out.push_str(cmd);
            out.push('}');
        }
        rest = end + 1;
        i = end + 1;
    }
    out.push_str(&body[rest..]);
    (out, left, root_in_span)
}

/// `$ARGUMENTS` becomes `{{args}}`, except right after `!` or `@`, where the
/// result would open a `!{` / `@{` block the source never had: that one stays
/// text. Returns the new body and whether one was left.
fn translate_arguments(body: &str) -> (String, bool) {
    let mut out = String::with_capacity(body.len());
    let mut left = false;
    let mut rest = 0;
    let mut i = 0;
    while let Some(p) = body[i..].find("$ARGUMENTS") {
        let at = i + p;
        let end = at + "$ARGUMENTS".len();
        out.push_str(&body[rest..at]);
        if body[..at].ends_with(['!', '@']) {
            out.push_str("$ARGUMENTS");
            left = true;
        } else {
            out.push_str("{{args}}");
        }
        rest = end;
        i = end;
    }
    out.push_str(&body[rest..]);
    (out, left)
}

/// `[A-Za-z0-9._-]+`, not starting with a dot, at most 64 bytes.
fn valid_part_name(n: &str) -> bool {
    n.len() <= MAX_STEM
        && valid_name(n)
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn gemini_command_toml(src: &Source, home: &Path) -> Translation {
    if !valid_part_name(src.name) || !valid_part_name(src.plugin) {
        return Translation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    }
    let parsed = translate::parse(src.text);
    let front = &parsed.front;
    let mut losses = Vec::new();
    translate::front_losses(&parsed, &mut losses);

    // `!{` and `@{` run a shell or embed a file: a source that has them was
    // never written for Gemini, so the command is not written at all.
    let live: Vec<&str> = ["!{", "@{"]
        .into_iter()
        .filter(|t| parsed.body.contains(t))
        .collect();
    if !live.is_empty() {
        return Translation::Skip {
            reason: SkipReason::GeminiSyntax,
            note: Some(format!("the command contains {}", live.join(" and "))),
        };
    }
    let mut own: Vec<&str> = Vec::new();
    if parsed.body.contains("{{args}}") {
        own.push("{{args}}");
    }

    let (shelled, shell_left, root_in_span) = translate_shell_spans(&parsed.body);
    let (with_args, args_left) = translate_arguments(&shelled);
    if args_left {
        own.push("$ARGUMENTS after ! or @");
    }
    if !own.is_empty() {
        losses.push(loss("gemini_syntax", Some(own.join(", "))));
    }
    let body = translate::rewrite_vars(&with_args, src.plugin_root, &mut losses);
    if root_in_span && !losses.iter().any(|l| l.code == "plugin_root_space") {
        losses.push(loss("plugin_root_space", None));
    }
    if body.trim().is_empty() {
        return Translation::Skip {
            reason: SkipReason::Unreadable,
            note: None,
        };
    }

    if front.contains_key("allowed-tools") {
        losses.push(loss("tool_limits", None));
    }
    if names_a_model(front) {
        losses.push(loss("model", None));
    }
    if translate::has_positional(&parsed.body) {
        losses.push(loss("arguments", Some("positional".into())));
    }
    if shell_left {
        losses.push(loss("shell_lines", None));
    }
    // Gemini runs a translated `!{...}` whatever `allowed-tools` said.
    if shelled != parsed.body {
        losses.push(loss("shell_runs", None));
    }
    if has_file_ref(&parsed.body) {
        losses.push(loss("file_refs", None));
    }
    if let Some(l) = translate::other_settings(
        front,
        &[
            handled_description(front),
            "allowed-tools",
            "model",
            "argument-hint",
        ],
    ) {
        losses.push(l);
    }

    let mut doc = toml_edit::DocumentMut::new();
    if let Some(d) = front_str(front, "description") {
        doc["description"] = toml_edit::value(d);
    }
    doc["prompt"] = toml_edit::value(body);
    Translation::Write {
        out: Output::File {
            path: home
                .join(".gemini")
                .join("commands")
                .join(src.plugin)
                .join(format!("{}.toml", src.name)),
            bytes: doc.to_string().into_bytes(),
        },
        losses,
    }
}

/// `description` counts as handled unless it is not a string (a list, a map,
/// a number), which is then named in `other_settings`.
fn handled_description(front: &serde_json::Map<String, Value>) -> &'static str {
    match front.get("description") {
        Some(Value::String(_)) | None => "description",
        Some(_) => "",
    }
}

// -- agents --------------------------------------------------------------------

#[derive(Serialize)]
struct AgentFront<'a> {
    name: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [String]>,
}

/// `^[a-z0-9_-]+$`, at most 64 bytes.
fn valid_gemini_agent_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_STEM
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// The entries of a `tools` / `disallowedTools` value: its strings (comma
/// list or YAML list, trimmed) and whether anything else was in it.
fn tool_entries(v: &Value) -> (Vec<String>, bool) {
    let strings = |v: Value| {
        let mut m = serde_json::Map::new();
        m.insert("tools".into(), v);
        translate::tools_of(&m).unwrap_or_default()
    };
    match v {
        Value::Array(a) => (
            strings(Value::Array(
                a.iter().filter(|x| x.is_string()).cloned().collect(),
            )),
            a.iter().any(|x| !x.is_string()),
        ),
        Value::String(_) => (strings(v.clone()), false),
        _ => (Vec::new(), true),
    }
}

/// The tool name before any `(pattern)`, and whether there was a pattern.
fn base_of(entry: &str) -> (&str, bool) {
    match entry.find('(') {
        Some(p) => (entry[..p].trim(), true),
        None => (entry.trim(), false),
    }
}

fn mapped(base: &str) -> Option<&'static str> {
    GEMINI_TOOL_MAP
        .iter()
        .find(|(c, _)| *c == base)
        .map(|(_, g)| *g)
}

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !s.is_empty() && !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

pub fn gemini_agent_md(src: &Source, home: &Path) -> Translation {
    let parsed = translate::parse(src.text);
    if let Some(skip) = translate::unreadable_agent(&parsed) {
        return skip;
    }
    let front = &parsed.front;
    let name = front_str(front, "name").unwrap_or(src.name);
    if !valid_gemini_agent_name(name) {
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

    let mut dropped: Vec<String> = Vec::new();
    let mut patterns: Vec<String> = Vec::new();
    let mut not_enforced: Vec<String> = Vec::new();
    let mut list: Option<Vec<String>> = None;
    let mut ban_unreadable = false;

    // A plain disallowed name is removed from the mapped list; a pattern
    // cannot be expressed, so it is reported as not enforced.
    let disallowed = front.get("disallowedTools").map(tool_entries);
    let mut banned: Vec<&'static str> = Vec::new();
    let mut banned_bases: Vec<&str> = Vec::new();
    if let Some((names, unreadable)) = &disallowed {
        ban_unreadable = *unreadable;
        for n in names {
            let (base, is_pattern) = base_of(n);
            if is_pattern {
                push_unique(&mut not_enforced, n.trim());
            } else if let Some(g) = mapped(base) {
                banned.push(g);
                banned_bases.push(base);
            }
        }
    }

    if let Some(v) = front.get("tools") {
        let (names, unreadable) = tool_entries(v);
        if unreadable {
            push_unique(&mut dropped, UNREADABLE);
        }
        let mut out: Vec<String> = Vec::new();
        for n in &names {
            let (base, is_pattern) = base_of(n);
            if is_pattern {
                push_unique(&mut patterns, base);
            }
            match mapped(base) {
                Some(g) if banned.contains(&g) => {
                    // `Edit` and `MultiEdit` are one Gemini tool.
                    if !banned_bases.contains(&base) {
                        push_unique(&mut dropped, &format!("{base} (same tool as a banned one)"));
                    }
                }
                Some(g) => push_unique(&mut out, g),
                None => push_unique(&mut dropped, base),
            }
        }
        if out.is_empty() {
            return Translation::Skip {
                reason: SkipReason::NoMappedTools,
                note: None,
            };
        }
        list = Some(out);
    }

    // No `tools` list means every tool, so a ban alone would be ignored:
    // list every built-in tool except the banned ones.
    let mut only_builtin = false;
    if list.is_none() && !banned.is_empty() {
        let mut all: Vec<String> = Vec::new();
        for (_, g) in GEMINI_TOOL_MAP {
            if !banned.contains(g) {
                push_unique(&mut all, g);
            }
        }
        list = Some(all);
        only_builtin = true;
    }
    if !dropped.is_empty() {
        losses.push(loss("tools_dropped", Some(dropped.join(", "))));
    }
    let mut pattern_detail: Vec<String> = Vec::new();
    if !patterns.is_empty() {
        pattern_detail.push(patterns.join(", "));
    }
    if !not_enforced.is_empty() {
        pattern_detail.push(format!("not enforced: {}", not_enforced.join(", ")));
    }
    if !pattern_detail.is_empty() {
        losses.push(loss("tool_patterns", Some(pattern_detail.join("; "))));
    }
    let mut list_detail: Vec<&str> = Vec::new();
    if only_builtin {
        list_detail.push("only its built-in tools");
    } else if list.is_none() && disallowed.is_some() {
        list_detail.push("can use every tool");
    }
    if ban_unreadable {
        list_detail.push("a ban could not be read");
    }
    if !list_detail.is_empty() {
        losses.push(loss("tool_list", Some(list_detail.join("; "))));
    }
    if names_a_model(front) {
        losses.push(loss("model", None));
    }
    if let Some(l) = translate::other_settings(
        front,
        &[
            "name",
            handled_description(front),
            "tools",
            "disallowedTools",
            "model",
        ],
    ) {
        losses.push(l);
    }

    let Ok(yaml) = serde_yaml::to_string(&AgentFront {
        name,
        description: &description,
        tools: list.as_deref(),
    }) else {
        return Translation::Skip {
            reason: SkipReason::Unreadable,
            note: None,
        };
    };
    // The name must read back as the same string, never as a YAML number,
    // boolean or null.
    let back = translate::parse(&format!("---\n{yaml}---\n"));
    if back.front.get("name").and_then(Value::as_str) != Some(name) {
        return Translation::Skip {
            reason: SkipReason::InvalidName,
            note: None,
        };
    }
    let text = format!("---\n{yaml}---\n{body}");
    Translation::Write {
        out: Output::File {
            path: home
                .join(".gemini")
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
    translate::dir_has_agent(&home.join(".gemini").join("agents"), &wanted)
}

#[cfg(test)]
#[path = "gemini_tests.rs"]
mod gemini_tests;
