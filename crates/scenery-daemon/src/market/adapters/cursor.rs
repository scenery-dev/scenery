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

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::parts::PartsClient;
use super::translate::{
    self, front_str, has_argument_vars, has_file_ref, has_shell_line, is_plain_list, names_a_model,
    valid_agent_name, Output, Source, Translation,
};
use super::{ClientId, Loss, PartKind, SkipReason};
use crate::managed_paths::local::valid_name;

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
