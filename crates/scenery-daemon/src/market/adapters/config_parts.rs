//! Config parts: a plugin's MCP servers and hooks as entries in a client's
//! config file. This half is pure (names, quoting, variable detection and the
//! shapes a translation returns); the writing half comes with the config
//! engine.
//!
//! Formats and event names: Codex hooks
//! <https://learn.chatgpt.com/codex/hooks.md>, Cursor hooks
//! <https://docs.grok.com/build/agents-window/hooks> (both read 2026-12-07).

// The items below are used from Task 3 on (planner and engine).
#![allow(dead_code)]

use std::path::PathBuf;

use serde_json::Value;

use super::{Loss, SkipReason};

/// Codex's hook events (docs above).
pub const CODEX_HOOK_EVENTS: &[&str] = &[
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PreCompact",
    "PostCompact",
    "UserPromptSubmit",
    "SubagentStop",
    "Stop",
    "PreModelRequest",
    "PostModelRequest",
    "Interrupt",
    "SessionStart",
    "SubagentStart",
    "SessionEnd",
];

/// Cursor's hook events (docs above).
pub const CURSOR_HOOK_EVENTS: &[&str] = &[
    "sessionStart",
    "sessionEnd",
    "preToolUse",
    "postToolUse",
    "postToolUseFailure",
    "subagentStart",
    "subagentStop",
    "beforeShellExecution",
    "afterShellExecution",
    "beforeMCPExecution",
    "afterMCPExecution",
    "beforeReadFile",
    "afterFileEdit",
    "beforeSubmitPrompt",
    "preCompact",
    "stop",
    "afterAgentResponse",
    "afterAgentThought",
    "beforeTabFileRead",
    "afterTabFileEdit",
    "workspaceOpen",
];

/// Claude tools a Codex matcher has no equivalent for.
pub const CODEX_MISSING_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "WebFetch",
    "WebSearch",
    "NotebookEdit",
    "NotebookRead",
    "TodoWrite",
    "Task",
];

const MAX_KEY: usize = 64;

/// The entry name a client gets: `<plugin>-<server>`, or `<plugin>` when the
/// server has the plugin's name; every character outside `[A-Za-z0-9-]`
/// becomes `-`, runs of `-` collapse, ends are trimmed, at most 64 characters.
/// `None` when nothing is left.
pub fn config_key(plugin: &str, server: &str) -> Option<String> {
    let p = clean(plugin);
    let s = clean(server);
    let joined = if s.is_empty() || s == p {
        p
    } else if p.is_empty() {
        s
    } else {
        format!("{p}-{s}")
    };
    let mut key = clean(&joined);
    key.truncate(MAX_KEY);
    let key = key.trim_matches('-').to_string();
    (!key.is_empty()).then_some(key)
}

fn clean(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches('-').to_string()
}

/// `${CLAUDE_PLUGIN_ROOT}` (or `var`) in a shell-form command, replaced by
/// the plugin folder so the path stays one word under POSIX quoting: inside
/// `"..."` it is escaped, inside `'...'` it goes in as is, outside quotes it
/// is wrapped in `"..."`. `Err` when the path cannot be written there (a
/// newline or NUL, or a `'` inside single quotes), or when the command uses
/// shell features this walk does not model (`$(`, a backtick, `$'`, `$"`, a
/// comment): those are refused, never guessed at. A command without the
/// variable is returned unchanged whatever it holds.
///
/// Deliberate difference from a plain replace: an escaped `\${VAR}` is the
/// shell's literal text, so it is left as written.
pub fn shell_root(command: &str, var: &str, root: &str) -> Result<String, String> {
    const CANNOT: &str = "the plugin folder path cannot be written into this command";
    const UNMODELLED: &str = "this command uses shell features Scenery cannot rewrite safely";
    if !command.contains(var) {
        return Ok(command.to_string());
    }
    if ["$(", "`", "$'", "$\""].iter().any(|t| command.contains(t)) {
        return Err(UNMODELLED.into());
    }
    if root.contains(['\n', '\0']) || var.is_empty() {
        return Err(CANNOT.into());
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Q {
        None,
        Single,
        Double,
    }
    let escaped: String = root
        .chars()
        .flat_map(|c| {
            if matches!(c, '"' | '$' | '`' | '\\') {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect();
    let mut out = String::new();
    let mut q = Q::None;
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with(var) {
            match q {
                Q::None => {
                    out.push('"');
                    out.push_str(&escaped);
                    out.push('"');
                }
                Q::Double => out.push_str(&escaped),
                Q::Single => {
                    if root.contains('\'') {
                        return Err(CANNOT.into());
                    }
                    out.push_str(root);
                }
            }
            rest = &rest[var.len()..];
            continue;
        }
        let n = c.len_utf8();
        match (q, c) {
            // An unquoted `#` begins a comment unless a word character, `$`
            // or `{` comes right before it (`a#b`, `$#`, `${#X}`).
            (Q::None, '#')
                if !out
                    .chars()
                    .last()
                    .is_some_and(|p| p.is_ascii_alphanumeric() || matches!(p, '$' | '{' | '_')) =>
            {
                return Err(UNMODELLED.into());
            }
            // A here-document body is not quote-tracked by the shell.
            (Q::None, '<') if rest.starts_with("<<") => return Err(UNMODELLED.into()),
            (Q::None, '\'') => q = Q::Single,
            (Q::None, '"') => q = Q::Double,
            (Q::Single, '\'') | (Q::Double, '"') => q = Q::None,
            // A backslash outside quotes takes the next character literally;
            // inside double quotes only these four.
            (Q::None, '\\') | (Q::Double, '\\') => {
                let next = rest[n..].chars().next();
                let takes = match q {
                    Q::None => next.is_some(),
                    _ => next.is_some_and(|x| matches!(x, '"' | '$' | '`' | '\\' | '\n')),
                };
                if takes {
                    let m = next.map_or(0, char::len_utf8);
                    out.push_str(&rest[..n + m]);
                    rest = &rest[n + m..];
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
        rest = &rest[n..];
    }
    Ok(out)
}

/// `var` (for example `${CLAUDE_PLUGIN_ROOT}`) replaced as plain text (argv,
/// env value, url).
pub fn argv_root(s: &str, var: &str, root: &str) -> String {
    s.replace(var, root)
}

/// The variables a config value uses, each list sorted and without repeats.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Vars {
    pub plugin_root: bool,
    /// Variables no client can give: `CLAUDE_PLUGIN_DATA`,
    /// `CLAUDE_PROJECT_DIR`, `user_config.<KEY>` (names, without `${}`).
    pub blocked: Vec<String>,
    /// Any other `${NAME}`.
    pub env: Vec<String>,
    /// `${NAME:-default}` (the name).
    pub defaults: Vec<String>,
}

/// Look through every string value of `v` (keys are not looked at).
pub fn vars_in(v: &Value) -> Vars {
    let mut out = Vars::default();
    scan(v, &mut out);
    for l in [&mut out.blocked, &mut out.env, &mut out.defaults] {
        l.sort();
        l.dedup();
    }
    out
}

fn scan(v: &Value, out: &mut Vars) {
    match v {
        Value::String(s) => scan_str(s, out),
        Value::Array(a) => a.iter().for_each(|x| scan(x, out)),
        Value::Object(m) => m.values().for_each(|x| scan(x, out)),
        _ => {}
    }
}

fn scan_str(s: &str, out: &mut Vars) {
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else { break };
        let inner = &after[..end];
        rest = &after[end + 1..];
        let (name, has_default) = match inner.split_once(":-") {
            Some((n, _)) => (n, true),
            None => (inner, false),
        };
        if name.is_empty() {
            continue;
        }
        if name == "CLAUDE_PLUGIN_ROOT" {
            out.plugin_root = true;
        } else if matches!(name, "CLAUDE_PLUGIN_DATA" | "CLAUDE_PROJECT_DIR")
            || name.starts_with("user_config.")
        {
            out.blocked.push(name.to_string());
        } else if has_default {
            out.defaults.push(name.to_string());
        } else {
            out.env.push(name.to_string());
        }
    }
}

/// One planned write for a config entry.
#[derive(Debug, Clone)]
pub enum ConfigOut {
    /// A member of a JSON object at `path` (the last step is the key).
    Member {
        file: PathBuf,
        path: Vec<String>,
        value: Value,
    },
    /// An element appended to the JSON array at `path`.
    Element {
        file: PathBuf,
        path: Vec<String>,
        value: Value,
    },
    /// A TOML table to append.
    Table {
        file: PathBuf,
        table: Vec<String>,
        value: toml_edit::Table,
    },
}

// `toml_edit::Table` has no `PartialEq`: compare its text.
impl PartialEq for ConfigOut {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Member {
                    file: a,
                    path: b,
                    value: c,
                },
                Self::Member {
                    file: d,
                    path: e,
                    value: f,
                },
            )
            | (
                Self::Element {
                    file: a,
                    path: b,
                    value: c,
                },
                Self::Element {
                    file: d,
                    path: e,
                    value: f,
                },
            ) => a == d && b == e && c == f,
            (
                Self::Table {
                    file: a,
                    table: b,
                    value: c,
                },
                Self::Table {
                    file: d,
                    table: e,
                    value: f,
                },
            ) => a == d && b == e && c.to_string() == f.to_string(),
            _ => false,
        }
    }
}

/// What a client function makes of one MCP server or hook event.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigTranslation {
    Write {
        outs: Vec<ConfigOut>,
        /// The name the entry has in this client.
        key: Option<String>,
        losses: Vec<Loss>,
    },
    Skip {
        reason: SkipReason,
        note: Option<String>,
    },
}

#[cfg(test)]
#[path = "config_parts_tests.rs"]
mod tests;
