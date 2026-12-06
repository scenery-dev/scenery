//! Claude Code takes a whole plugin natively, through a marketplace Scenery
//! writes. The planner only looks for what would stop that.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{
    absent_plan, all_parts, has_record, Blocked, ClientId, ClientPlan, ClientPlanner, Delivery,
    PartDelivery, PlanCtx, SkipReason, Summary,
};
use crate::market::input::parse_repo_input;
use crate::market::plugin::{marketplace_name, PluginDescription};

pub struct ClaudeNativePlanner;

/// A JSON file: `Ok(None)` when it does not exist, `Err` when it is there
/// but not usable.
fn read_json(path: &Path) -> Result<Option<Value>, ()> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(None),
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => Err(()),
        Ok(_) => {
            let bytes = fs::read(path).map_err(|_| ())?;
            let text = String::from_utf8(bytes).map_err(|_| ())?;
            serde_json::from_str(&text).map(Some).map_err(|_| ())
        }
    }
}

fn blocked(reason: &str, message: &str) -> Option<Blocked> {
    Some(Blocked {
        reason: reason.into(),
        message: message.into(),
    })
}

/// The repo (`owner/repo`, lowercase) a `known_marketplaces.json` entry points at.
fn source_repo(entry: &Value) -> Option<String> {
    let src = entry.get("source")?;
    let text = match src.get("source").and_then(Value::as_str) {
        Some("github") => src.get("repo").and_then(Value::as_str)?,
        Some("git") => src.get("url").and_then(Value::as_str)?,
        _ => return None,
    };
    parse_repo_input(text).ok().map(|r| r.id().to_lowercase())
}

fn why_blocked(desc: &PluginDescription, ctx: &PlanCtx) -> Option<Blocked> {
    let home = ctx.home;
    let claude = ClientId::ClaudeCode.config_dir(home);
    let ours = marketplace_name(&desc.repo);
    let plugins_dir = claude.join("plugins");

    let installed = read_json(&plugins_dir.join("installed_plugins.json"))
        .ok()
        .flatten();
    let known = read_json(&plugins_dir.join("known_marketplaces.json"))
        .ok()
        .flatten();
    // 1. The same repo's plugin is already in Claude Code through another marketplace.
    if let (Some(inst), Some(known)) = (&installed, &known) {
        let plugins = inst.get("plugins").unwrap_or(inst);
        if let Some(map) = plugins.as_object() {
            let prefix = format!("{}@", desc.name);
            for key in map.keys() {
                let Some(m) = key.strip_prefix(&prefix) else {
                    continue;
                };
                if m == ours {
                    continue;
                }
                let theirs = known.get(m).and_then(source_repo);
                if theirs.as_deref() == Some(desc.repo.to_lowercase().as_str()) {
                    return blocked(
                        "installed_by_claude_code",
                        "Claude Code already has this plugin from this repository. Scenery left it alone.",
                    );
                }
            }
        }
    }

    // 3 first (it decides whether settings can be read at all).
    let settings = match read_json(&claude.join("settings.json")) {
        Ok(s) => s,
        Err(()) => {
            return blocked(
                "settings_unusable",
                "Claude Code's settings.json cannot be edited safely (a link, or not valid JSON). Scenery left it alone.",
            )
        }
    };
    let mut in_use = false;
    if let Some(s) = &settings {
        for key in ["enabledPlugins", "extraKnownMarketplaces"] {
            match s.get(key) {
                None => {}
                Some(Value::Object(m)) => {
                    let probe = if key == "enabledPlugins" {
                        format!("{}@{ours}", desc.name)
                    } else {
                        ours.clone()
                    };
                    in_use |= m.contains_key(&probe);
                }
                Some(_) => return blocked(
                    "settings_unusable",
                    "Claude Code's settings.json has an unexpected shape. Scenery left it alone.",
                ),
            }
        }
    }
    in_use |= known.as_ref().is_some_and(|k| k.get(&ours).is_some());
    in_use |= fs::symlink_metadata(plugins_dir.join("marketplaces").join(&ours)).is_ok();
    if in_use && !ctx.owned_marketplaces.contains(&ours) {
        return blocked(
            "name_in_use",
            "Claude Code already has a marketplace or plugin with Scenery's name for this repository, and Scenery did not create it. Scenery left it alone.",
        );
    }
    None
}

impl ClientPlanner for ClaudeNativePlanner {
    fn client(&self) -> ClientId {
        ClientId::ClaudeCode
    }

    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan {
        if !ClientId::ClaudeCode.is_present(ctx.home) {
            return absent_plan(ClientId::ClaudeCode, desc);
        }
        let installed = has_record(ctx, ClientId::ClaudeCode);
        let blocked = if installed {
            None
        } else {
            why_blocked(desc, ctx)
        };
        let native = blocked.is_none();
        ClientPlan {
            client: ClientId::ClaudeCode,
            present: true,
            delivery: if native {
                Delivery::Native
            } else {
                Delivery::None
            },
            summary: if installed {
                Summary::Installed
            } else if native {
                Summary::Everything
            } else {
                Summary::Blocked
            },
            parts: if native {
                all_parts(desc, PartDelivery::Native, None)
            } else {
                all_parts(desc, PartDelivery::Skipped, Some(SkipReason::Blocked))
            },
            runs_hooks: if native {
                desc.hooks.clone()
            } else {
                Vec::new()
            },
            starts_mcp: if native {
                desc.mcp_servers.clone()
            } else {
                Vec::new()
            },
            blocked,
            installed,
        }
    }
}
