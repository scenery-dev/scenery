//! Codex: a plugin's commands become skills and its agents become subagent
//! TOML files. Scenery writes the files and runs nothing.
//!
//! Docs, checked 2026-12-07:
//! - <https://learn.chatgpt.com/docs/agent-configuration/subagents.md>
//!   (`~/.codex/agents/*.toml`; `name`, `description` and
//!   `developer_instructions` are required; `features.shell_tool` turns the
//!   shell off)
//! - <https://learn.chatgpt.com/docs/build-skills>
//!   (`$HOME/.agents/skills`; `agents/openai.yaml` with
//!   `policy.allow_implicit_invocation`)

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Map;

use super::parts::PartsClient;
use super::translate::{
    self, front_str, has_argument_vars, has_file_ref, has_shell_line, names_a_model,
    valid_agent_name, Output, Source, Translation,
};
use super::{ClientId, Loss, PartKind, SkipReason};
use crate::managed_paths::local::valid_name;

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
