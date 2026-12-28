//! Tool dispatch for the Scenery MCP server.
//!
//! All user-visible tool names are `scenery_*`.
//!
//! # Out-of-scope tools (not ported — deferred phases)
//!
//! - `scenery_author` / `_author_confirm` (AUTH2)
//! - `scenery_publish` / `_update` (registry write ops, M1.4)
//! - `scenery_plugin_*` (PL phases)
//! - `scenery_rate` (RAT1)
//! - `scenery_scan` (SEC3)
//!
//! # RegistryClient methods added (M1.4 must reconcile)
//!
//! The governance tool handlers call free functions in
//! `scenery_core::mcp_governance` that make direct HTTP calls. When M1.4
//! expands `HttpRegistryClient` those free functions should delegate to the
//! trait instead. Methods effectively added:
//! - `fetch_mcp_catalog(base_url)`
//! - `submit_mcp_request(base_url, …)`
//! - `list_mcp_requests(base_url, …)`
//! - `import_preview(base_url, …)`
//! - `import_submit(base_url, …)`

use crate::{
    aggregator::{sanitize_id, BackendRegistry},
    protocol::{ToolCallResult, ToolDefinition},
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::{
    auth::{self, AuthClient},
    executor::{run_skill, RunResult},
    installer::{install_unpacked_skill, uninstall_skill_by_user, InstallMode},
    mcp_governance,
    model::{ModelClient, ModelSource},
    policy::PolicyClient,
    ratings::{
        has_existing_rating, increment_execution_count, record_rating, should_prompt_for_rating,
    },
    registry::RegistryClient,
    scan::{HttpScanClient, ScanClient},
    state::AppState,
    updater::install_from_registry,
    validator::validate_bundle,
};
use scenery_manifest::SkillPackage;
use semver::Version;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::debug;

/// How long a cached update-check result is considered fresh before re-check.
const UPDATE_CHECK_TTL: Duration = Duration::from_secs(600); // 10 minutes

/// A single cached result from a registry update check for one skill.
pub struct UpdateCheckEntry {
    /// When this entry was populated.
    pub checked_at: Instant,
    /// The latest version from the registry if newer than installed.
    /// `None` means up-to-date or check failed.
    pub latest_version: Option<Version>,
}

/// Shared update-check cache passed from `ServerState` to the tools layer.
pub type UpdateCheckCache = Arc<Mutex<HashMap<String, UpdateCheckEntry>>>;

/// Pending rating prompt: `Some((skill_id, version))` when the previous skill
/// execution appended a thumbs-up/down prompt that has not yet been answered.
/// Shared across tool calls within a single MCP session via interior mutability.
pub type RatingState = Arc<Mutex<Option<(String, String)>>>;

const RATING_PROMPT: &str = "\n\nWas this skill helpful? Reply 'thumbs up' or 'thumbs down'.";

const GOVERNANCE_FOOTER: &str = "\n\n---\nTo add new MCP servers, use /mcp-request. Direct installation via /mcp bypasses governance.";

// ── Tool registry ─────────────────────────────────────────────────────────────

/// Builds the list of MCP tool definitions from installed skills + management tools.
///
/// The scenery_* management tools (search/install/uninstall/etc.) are
/// hidden by default because users now manage skills + MCP servers via the
/// portal — the management tools clutter the AI client's tool list. Set
/// `SCENERY_EXPOSE_BUILTIN_TOOLS=1` to surface them for CLI-style
/// workflows. The three authoring tools (`scenery_create_skill`,
/// `scenery_check_skill`, `scenery_share_skill`) are the exception: always
/// exposed.
///
/// `native_skills_dir` is the skills folder the connected client loads
/// natively (see [`native_skills_dir`]); skills with a Scenery copy there
/// are left out so each appears once.
pub fn build_tool_list(
    state: &AppState,
    registry_url: &Option<String>,
    native_skills_dir: Option<&Path>,
) -> Vec<ToolDefinition> {
    let expose = std::env::var("SCENERY_EXPOSE_BUILTIN_TOOLS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    build_tool_list_inner(state, registry_url, expose, native_skills_dir)
}

/// The skills folder the client that sent `params` loads natively, if any.
pub fn native_skills_dir(params: &serde_json::Value) -> Option<PathBuf> {
    if client_loads_native_skills(params) {
        crate::ownership::claude_skills_dir()
    } else {
        None
    }
}

pub use crate::protocol::{client_loads_native_skills, client_name, with_client_meta};

/// Test-only entry point: same as `build_tool_list` but takes the
/// `expose_builtins` flag explicitly so tests don't depend on env vars.
#[cfg(test)]
pub(crate) fn build_tool_list_with_builtins(
    state: &AppState,
    registry_url: &Option<String>,
) -> Vec<ToolDefinition> {
    build_tool_list_inner(state, registry_url, true, None)
}

fn build_tool_list_inner(
    state: &AppState,
    registry_url: &Option<String>,
    expose_builtins: bool,
    native_skills_dir: Option<&Path>,
) -> Vec<ToolDefinition> {
    let mut tools = Vec::new();

    let logged_in = registry_url
        .as_ref()
        .and_then(|url| auth::load_tokens(state, url).ok().flatten())
        .is_some();

    // Add installed skills as tools, except those the client already has natively.
    if let Ok(skill_tools) = skill_tools_from_db(state, native_skills_dir) {
        tools.extend(skill_tools);
    }

    // Login is the bootstrap tool: always expose it when a registry URL exists
    // and the user is not logged in — even when the builtin management tools are
    // gated off — otherwise a fresh, unauthenticated runner returns zero tools
    // and there is no way to authenticate over MCP (chicken-and-egg).
    if registry_url.is_some() && !logged_in {
        tools.push(ToolDefinition {
            name: "scenery_login".to_string(),
            description: "Log in to the Scenery registry to unlock searching, installing, \
                and governance features. Opens a browser-based OAuth login flow."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "registry_url": {
                        "type": "string",
                        "description": "Optional registry URL override (defaults to the server's configured registry URL)"
                    }
                },
                "required": []
            }),
        });
    }

    // Authoring with Scenery (plan 4.7): create / check / share a skill. Exposed
    // by default (unlike the other management tools below): the built-in
    // `authoring-with-scenery` skill steers the AI client to them, so hiding
    // them would leave that skill pointing at tools that do not exist.
    tools.extend(crate::authoring_tools::tool_definitions());

    // MCP server setup (plan 4.7): the built-in authoring skill steers the AI to
    // the catalog, then the request tool, so both are exposed by default once the
    // user is logged in (the rest of the MCP governance tools stay opt-in).
    if logged_in {
        tools.push(ToolDefinition {
            name: "scenery_mcp_catalog".to_string(),
            description: "Browse approved MCP servers in your organisation's catalog. Shows \
                available servers with their status, version pins, and credential notes."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        });

        tools.push(ToolDefinition {
            name: "scenery_mcp_request".to_string(),
            description: "Request access to a new MCP server. In trust mode the request is \
                auto-approved. In catalog-only mode, known servers are auto-approved. In strict \
                mode the request goes to IT for review."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "server_name": {
                        "type": "string",
                        "description": "Name of the MCP server to request (e.g., 'Slack MCP')"
                    },
                    "package_source": {
                        "type": "string",
                        "description": "Optional package source (e.g., '@modelcontextprotocol/server-slack')"
                    }
                },
                "required": ["server_name"]
            }),
        });
    }

    // Skills catalog on the backend's /mcp: always on once signed in.
    if logged_in {
        tools.extend(crate::remote_skills::tool_definitions());
    }

    if !expose_builtins {
        return tools;
    }

    // Management tools — opt-in via SCENERY_EXPOSE_BUILTIN_TOOLS.
    tools.push(ToolDefinition {
        name: "scenery_list".to_string(),
        description:
            "List all installed skills available to the user. Use this when the user asks \
            'what skills do I have', 'what tools are available', or 'what can you do'. \
            Shows skill IDs, versions, and descriptions."
                .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {},
            "required": []
        }),
    });

    tools.push(ToolDefinition {
        name: "scenery_validate".to_string(),
        description: "Validate a Scenery skill bundle directory. Checks manifest, workflow, \
            schemas, and file references."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the skill bundle directory to validate"
                }
            },
            "required": ["path"]
        }),
    });

    // Local-path install (CLI-style). Registry installs go through `install_skill`.
    tools.push(ToolDefinition {
        name: "scenery_install".to_string(),
        description: "Install a skill from a local bundle directory.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Local path to a skill bundle directory to install"
                }
            },
            "required": ["path"]
        }),
    });

    tools.push(ToolDefinition {
        name: "scenery_info".to_string(),
        description: "Show detailed information about an installed Scenery skill.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "skill_id": {
                    "type": "string",
                    "description": "The ID of the installed skill to get info about"
                }
            },
            "required": ["skill_id"]
        }),
    });

    tools.push(ToolDefinition {
        name: "scenery_uninstall".to_string(),
        description: "Uninstall an installed Scenery skill by its ID. Removes skill files and database records.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "skill_id": {
                    "type": "string",
                    "description": "The ID of the installed skill to uninstall"
                }
            },
            "required": ["skill_id"]
        }),
    });

    // Update is available whenever a registry URL is configured.
    if registry_url.is_some() {
        tools.push(ToolDefinition {
            name: "scenery_update".to_string(),
            description: "Update an installed skill to the latest version from the registry. \
                Call this after being notified that a newer version is available."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "skill_id": {
                        "type": "string",
                        "description": "The skill ID to update"
                    }
                },
                "required": ["skill_id"]
            }),
        });
    }

    tools.push(ToolDefinition {
        name: "scenery_import".to_string(),
        description: "Import an external skill or MCP server into your organization's governed \
            catalog. Pass a GitHub URL, npm package name (e.g. '@modelcontextprotocol/server-slack'), \
            or marketplace URL. Use action='preview' first to see what will be imported (this also \
            reports any duplicate already in the catalog), then action='submit' to request approval. \
            If a duplicate is detected on submit, re-run with duplicate_resolution set."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "input": {
                    "type": "string",
                    "description": "GitHub URL, npm package name (e.g. '@modelcontextprotocol/server-slack'), or marketplace URL to import"
                },
                "action": {
                    "type": "string",
                    "enum": ["preview", "submit"],
                    "description": "preview: see what will be imported without committing. submit: submit for approval (or auto-approve if policy allows)."
                },
                "duplicate_resolution": {
                    "type": "string",
                    "enum": ["use_existing", "new_version", "fork", "force"],
                    "description": "How to resolve a detected duplicate on submit: use_existing (adopt the existing catalog skill), new_version (add a version to it), fork (publish under a new name — set fork_name), or force (import anyway)."
                },
                "fork_name": {
                    "type": "string",
                    "description": "New skill name when duplicate_resolution='fork'."
                }
            },
            "required": ["input", "action"]
        }),
    });

    // MCP Governance tools — only shown when logged in
    if logged_in {
        tools.push(ToolDefinition {
            name: "scenery_mcp_status".to_string(),
            description: "Check the status of your MCP server access requests.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        });

        tools.push(ToolDefinition {
            name: "scenery_mcp_install".to_string(),
            description: "Activate an approved MCP server through Scenery's governance system. \
                Forces an immediate sync with the registry and makes the server's tools available \
                right away. The server must already be approved via scenery_mcp_request."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "server_name": {
                        "type": "string",
                        "description": "Name of the approved MCP server to activate"
                    }
                },
                "required": ["server_name"]
            }),
        });

        tools.push(ToolDefinition {
            name: "scenery_mcp_uninstall".to_string(),
            description: "Remove a governed MCP server from Scenery. Deactivates the server \
                and removes its tools immediately."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "server_name": {
                        "type": "string",
                        "description": "Name of the MCP server to deactivate"
                    }
                },
                "required": ["server_name"]
            }),
        });
    }

    // Registry tools requiring authentication
    if logged_in {
        tools.push(ToolDefinition {
            name: "scenery_logout".to_string(),
            description: "Log out of the Scenery registry. Clears stored authentication tokens."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        });
    }

    // Scan — public endpoint, no auth required
    if registry_url.is_some() {
        tools.push(ToolDefinition {
            name: "scenery_scan".to_string(),
            description: "Scan arbitrary content (SKILL.md, MCP JSON config, or package name) \
                for security threats using Scenery's AI scanner. Returns a verdict with \
                color-coded severity and findings. Use this before importing or installing \
                untrusted content."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "content": {
                        "type": "string",
                        "description": "Content to scan (SKILL.md text, JSON config, or package name/URL)"
                    },
                    "content_type": {
                        "type": "string",
                        "enum": ["skill_md", "mcp_json", "other"],
                        "description": "Hint about what the content is (default: other)"
                    }
                },
                "required": ["content"]
            }),
        });
    }

    // Plugin export/import tools — always available (local operations, no auth required)
    tools.push(ToolDefinition {
        name: "scenery_plugin_export".to_string(),
        description: "Export a Scenery plugin to Claude Code plugin or .mcpb Desktop Extension \
            format for distribution. Use 'mcpb' to produce a ZIP archive for Claude Desktop \
            one-click install with enterprise allowlist support."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the Scenery plugin directory"
                },
                "format": {
                    "type": "string",
                    "enum": ["claude-code", "mcpb"],
                    "description": "Export format: 'claude-code' for a Claude Code plugin directory, 'mcpb' for a Desktop Extension archive"
                },
                "output_dir": {
                    "type": "string",
                    "description": "Output directory where the exported artifact will be written (default: current directory)"
                }
            },
            "required": ["path", "format"]
        }),
    });

    tools.push(ToolDefinition {
        name: "scenery_plugin_import".to_string(),
        description: "Import a Claude Code plugin directory or .mcpb Desktop Extension into \
            Scenery plugin format. Auto-detects the external format and converts it."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the Claude Code plugin directory or .mcpb file"
                },
                "output_dir": {
                    "type": "string",
                    "description": "Output directory for the converted plugin (default: current directory)"
                }
            },
            "required": ["path"]
        }),
    });

    // AUTH2c: skill authoring tools — always available (local operations)
    tools.push(ToolDefinition {
        name: "scenery_author".to_string(),
        description: "Author a new Scenery skill from a name and system prompt. \
            In interactive mode (default) returns recommendations for you to review. \
            Pass mode='accept_suggestions' to apply recommendations automatically. \
            Pass mode='skip_metadata' to scaffold immediately with defaults."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Skill name (e.g. 'contract-compare')"
                },
                "description": {
                    "type": "string",
                    "description": "Brief description of what the skill does"
                },
                "system_prompt": {
                    "type": "string",
                    "description": "The system prompt text for the skill"
                },
                "triggers": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional list of trigger phrases for the skill"
                },
                "output_dir": {
                    "type": "string",
                    "description": "Output directory path (default: current directory)"
                },
                "mode": {
                    "type": "string",
                    "enum": ["interactive", "accept_suggestions", "skip_metadata"],
                    "description": "Authoring mode (default: interactive)"
                }
            },
            "required": ["name", "system_prompt"]
        }),
    });

    tools.push(ToolDefinition {
        name: "scenery_author_confirm".to_string(),
        description: "Confirm and scaffold a skill after reviewing recommendations from \
            scenery_author. Provide the final values to create the SKILL.md."
            .to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "skill_id": {
                    "type": "string",
                    "description": "The skill ID to create (e.g. 'contract-compare')"
                },
                "system_prompt": {
                    "type": "string",
                    "description": "The system prompt text for the skill"
                },
                "output_dir": {
                    "type": "string",
                    "description": "Output directory path (default: current directory)"
                },
                "triggers": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Trigger phrases for the skill"
                },
                "permissions": {
                    "type": "object",
                    "properties": {
                        "network": {"type": "string"},
                        "filesystem": {"type": "string"},
                        "clipboard": {"type": "string"}
                    },
                    "description": "Permission settings (network, filesystem, clipboard)"
                },
                "model": {
                    "type": "object",
                    "properties": {
                        "min_params_b": {"type": "number"},
                        "recommended": {
                            "type": "array",
                            "items": {"type": "string"}
                        },
                        "fallback": {"type": "string"}
                    },
                    "description": "Model requirements"
                },
                "execution": {
                    "type": "object",
                    "properties": {
                        "timeout_ms": {"type": "integer"},
                        "memory_mb": {"type": "integer"},
                        "sandbox": {"type": "string"}
                    },
                    "description": "Execution constraints"
                }
            },
            "required": ["skill_id", "system_prompt"]
        }),
    });

    tools
}

/// Load installed skills from SQLite and convert to MCP tool definitions.
///
/// # Invariant: never enumerates the filesystem
///
/// This is strictly DB-bound — it reads only `installed_skills` (skills that
/// Scenery itself installed and tracks). It never scans `~/.claude/skills/`
/// or `~/.claude/plugins/`, so Anthropic-native content (which Scenery never
/// records in `installed_skills`) can never be surfaced as a Scenery tool.
/// Do not add a filesystem walk here; native-vs-managed classification lives in
/// [`crate::ownership`] and adoption goes through the daemon reconciler.
///
/// With `native_skills_dir`, skills the client already has natively are
/// left out: those with a Scenery-managed folder (our marker) holding a
/// SKILL.md there. Anything else (push
/// or link failed, the user's own folder of that name, a deleted link) keeps
/// the tool, since it is then the only way to reach the skill.
fn skill_tools_from_db(
    state: &AppState,
    native_skills_dir: Option<&Path>,
) -> Result<Vec<ToolDefinition>> {
    let conn = Connection::open(&state.db_path)?;
    let mut stmt = conn.prepare(
        "SELECT skill_id, install_root FROM installed_skills WHERE current_status = 'active'",
    )?;

    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;

    let mut tools = Vec::new();
    for row in rows {
        // `skill_id` is the skill's local folder name (the reconciler maps
        // registry names to it), which is what ~/.claude/skills uses.
        let (skill_id, install_root) = row?;
        if native_skills_dir.is_some_and(|dir| has_native_copy(&conn, &dir.join(&skill_id))) {
            continue;
        }
        let active_path = format!("{}/active", install_root);
        if let Ok(tool) = skill_to_tool(&skill_id, &active_path) {
            tools.push(tool);
        }
    }

    Ok(tools)
}

/// True iff `dir` holds a `SKILL.md` and the state DB vouches for it: a
/// `managed_path_markers` row of `kind='skill'` at its canonical path (a
/// client link resolves to the row's path), or a recorded copy-mode
/// directory in `skill_link_copies`. The `.scenery-managed.json` file is
/// never trusted, since any skill author can ship one; unproven means the
/// tool stays listed.
fn has_native_copy(conn: &Connection, dir: &Path) -> bool {
    if !dir.join("SKILL.md").is_file() {
        return false;
    }
    let recorded = scenery_core::state::path_row_key(
        conn,
        "skill_link_copies",
        "path",
        &dir.to_string_lossy(),
    )
    .and_then(|key| {
        conn.query_row(
            "SELECT 1 FROM skill_link_copies WHERE path = ?1",
            [key],
            |_| Ok(()),
        )
    })
    .is_ok();
    if recorded {
        return true;
    }
    let Ok(canonical) = scenery_core::path_key::canonical(dir) else {
        return false;
    };
    let Ok(mut stmt) = conn.prepare("SELECT path FROM managed_path_markers WHERE kind = 'skill'")
    else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return false;
    };
    let paths: Vec<String> = rows.flatten().collect();
    paths.iter().any(|path| {
        scenery_core::path_key::canonical(Path::new(path))
            .is_ok_and(|p| scenery_core::path_key::same_place(&p, &canonical))
    })
}

/// Convert a single installed skill into an MCP tool definition.
fn skill_to_tool(skill_id: &str, active_path: &str) -> Result<ToolDefinition> {
    let pkg = SkillPackage::load_from_dir(active_path)?;

    let base_desc = pkg
        .manifest
        .description
        .clone()
        .unwrap_or_else(|| format!("Scenery skill: {}", pkg.manifest.name));

    let versioned_desc = format!("{} (v{})", base_desc, pkg.manifest.version);

    let triggers = pkg.manifest.triggers.clone();
    let description = if triggers.is_empty() {
        versioned_desc
    } else {
        format!(
            "{}\n\nUse this tool when the user asks to: {}",
            versioned_desc,
            triggers.join(", ")
        )
    };

    let input_schema = pkg.manifest.inputs_schema_or_default();

    Ok(ToolDefinition {
        name: skill_id.to_string(),
        description,
        input_schema,
    })
}

// ── Tool dispatch ─────────────────────────────────────────────────────────────

/// Scan a tool call's arguments for a thumbs-up or thumbs-down rating reply.
///
/// Checks the `_rating_reply` key first, then all string values in the arguments
/// map. Returns `"up"` or `"down"` (the canonical SQLite values), or `None`.
fn extract_rating_reply(arguments: &serde_json::Value) -> Option<&'static str> {
    let check = |s: &str| -> Option<&'static str> {
        let lower = s.to_lowercase();
        if lower.contains("thumbs up") || lower.contains("thumb up") {
            Some("up")
        } else if lower.contains("thumbs down") || lower.contains("thumb down") {
            Some("down")
        } else {
            None
        }
    };

    if let Some(reply) = arguments.get("_rating_reply").and_then(|v| v.as_str()) {
        if let Some(r) = check(reply) {
            return Some(r);
        }
    }

    if let Some(map) = arguments.as_object() {
        for v in map.values() {
            if let Some(s) = v.as_str() {
                if let Some(r) = check(s) {
                    return Some(r);
                }
            }
        }
    }

    None
}

/// Execute a tool call and return the MCP result.
#[allow(clippy::too_many_arguments)]
pub fn handle_tool_call(
    name: &str,
    arguments: &serde_json::Value,
    state: &AppState,
    policy_client: &dyn PolicyClient,
    model_client: Option<&dyn ModelClient>,
    registry_url: &Option<String>,
    update_check_cache: &UpdateCheckCache,
    aggregator: Option<&BackendRegistry>,
    rating_state: Option<&RatingState>,
) -> ToolCallResult {
    let result = handle_tool_call_inner(
        name,
        arguments,
        state,
        policy_client,
        model_client,
        registry_url,
        update_check_cache,
        aggregator,
        rating_state,
    );
    annotate_upgrade_required(result)
}

/// If the backend recently answered HTTP 426, append the upgrade notice to
/// the tool result so the AI client (and the user) can see why calls fail.
fn annotate_upgrade_required(result: ToolCallResult) -> ToolCallResult {
    annotate_with_upgrade(result, scenery_core::http::current_upgrade_required())
}

fn annotate_with_upgrade(
    mut result: ToolCallResult,
    upgrade: Option<scenery_core::http::UpgradeRequired>,
) -> ToolCallResult {
    let Some(upgrade) = upgrade else {
        return result;
    };
    result.content.push(crate::protocol::ToolResultContent {
        content_type: "text".to_string(),
        text: format!("Scenery runner upgrade required: {upgrade}"),
    });
    result
}

/// Built-in tools that edit an AI client's config file. Windows holds them
/// until the Clients plan; the skill, authoring and plugin import/export
/// tools only write in a skills root, Scenery's data folder or the caller's
/// `output_dir`, and run.
const CLIENT_CONFIG_TOOLS: [&str; 2] = ["scenery_mcp_install", "scenery_mcp_uninstall"];

#[allow(clippy::too_many_arguments)]
fn handle_tool_call_inner(
    name: &str,
    arguments: &serde_json::Value,
    state: &AppState,
    policy_client: &dyn PolicyClient,
    model_client: Option<&dyn ModelClient>,
    registry_url: &Option<String>,
    update_check_cache: &UpdateCheckCache,
    aggregator: Option<&BackendRegistry>,
    rating_state: Option<&RatingState>,
) -> ToolCallResult {
    // Check if this tool call is a rating reply to a pending prompt.
    if let Some(rs) = rating_state {
        if let Some(reply) = extract_rating_reply(arguments) {
            if let Ok(mut guard) = rs.lock() {
                if let Some((skill_id, version)) = guard.take() {
                    if let Ok(conn) = Connection::open(&state.db_path) {
                        let _ = record_rating(&conn, &skill_id, &version, reply);
                        debug!(
                            skill_id,
                            version,
                            rating = reply,
                            "recorded rating from tool call reply"
                        );
                    }
                    let rating_word = if reply == "up" {
                        "thumbs up"
                    } else {
                        "thumbs down"
                    };
                    return ToolCallResult::success(format!(
                        "Got it — {rating_word} recorded for {skill_id}@{version}. Thanks!"
                    ));
                }
            }
        }
    }

    // Task 9: out-param populated only on the skill-run dispatch path (the
    // `_` arm below), and only when `run_skill` returns Ok — see the
    // tool_called audit block after this match.
    let mut skill_run_model_source: Option<String> = None;

    // Windows: tools that edit a client config or write a plugin folder are
    // held (Clients plan); nothing is written and nothing is recorded.
    if CLIENT_CONFIG_TOOLS.contains(&name) {
        if let Err(e) =
            scenery_core::platform::require_client_config_ready("client config MCP tools")
        {
            return ToolCallResult::error_result(e.to_string());
        }
    }

    let result = match name {
        "scenery_list" => handle_list(state),
        n if crate::remote_skills::is_remote_skills_tool(n) => {
            crate::remote_skills::handle(n, arguments, state, registry_url)
        }
        "scenery_install" => handle_install(arguments, state),
        "scenery_info" => handle_info(arguments, state),
        "scenery_validate" => handle_validate(arguments),
        "scenery_import" => handle_import(arguments, state, registry_url),
        "scenery_scan" => handle_scan(arguments, state, registry_url),
        "scenery_login" => handle_login(arguments, state, registry_url, aggregator),
        "scenery_logout" => handle_logout(state, registry_url),
        "scenery_mcp_catalog" => handle_mcp_catalog(state, registry_url),
        "scenery_mcp_request" => handle_mcp_request(arguments, state, registry_url),
        "scenery_mcp_status" => handle_mcp_status(state, registry_url),
        "scenery_mcp_install" => handle_mcp_install(arguments, state, registry_url, aggregator),
        "scenery_mcp_uninstall" => handle_mcp_uninstall(arguments, registry_url, aggregator),
        "scenery_uninstall" => handle_uninstall(arguments, state, registry_url),
        "scenery_update" => handle_update(arguments, state, registry_url),
        "scenery_plugin_export" => handle_plugin_export(arguments),
        "scenery_plugin_import" => handle_plugin_import(arguments),
        "scenery_author" => handle_author(arguments, state, registry_url.as_deref()),
        "scenery_author_confirm" => {
            handle_author_confirm(arguments, state, registry_url.as_deref())
        }
        n if crate::authoring_tools::is_authoring_tool(n) => {
            crate::authoring_tools::handle(n, arguments, state, registry_url)
        }
        _ => handle_skill_run(
            name,
            arguments,
            state,
            policy_client,
            model_client,
            update_check_cache,
            rating_state,
            &mut skill_run_model_source,
        ),
    };

    // Buffer audit event (best-effort, non-blocking for the caller)
    if !name.starts_with("scenery_list") && !name.starts_with("scenery_info") {
        // Task 9: surface model_source (e.g. "local:llama3.1:8b") on the
        // tool_called audit event for skill runs, so IT can see local
        // inference rows in audit even when the gateway — which normally
        // logs the inference tier — is bypassed under the Block
        // Third-Party Inference policy. Only set when a skill RunResult
        // was actually produced (skill_run_model_source stays None for
        // every non-skill-run tool, and for skill runs that failed before
        // any LLM step executed); never fabricated.
        let metadata = skill_run_model_source
            .as_ref()
            .map(|ms| serde_json::json!({ "model_source": ms }));
        let event = mcp_governance::AuditEvent {
            server_name: None,
            user_id: None,
            user_email: None,
            machine_id: None,
            event_type: "tool_called".to_string(),
            tool_name: Some(name.to_string()),
            metadata,
            org_id: "default".to_string(),
        };
        let _ = mcp_governance::buffer_audit_event(state, &event);
    }

    result
}

// ── Management tool handlers ──────────────────────────────────────────────────

fn handle_list(state: &AppState) -> ToolCallResult {
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => return ToolCallResult::error_result(format!("Failed to open state DB: {e}")),
    };

    let mut stmt = match conn.prepare(
        "SELECT skill_id, active_version, current_status FROM installed_skills ORDER BY skill_id",
    ) {
        Ok(s) => s,
        Err(e) => return ToolCallResult::error_result(format!("Failed to query skills: {e}")),
    };

    let rows = match stmt.query_map([], |row| {
        Ok(serde_json::json!({
            "skill_id": row.get::<_, String>(0)?,
            "version": row.get::<_, String>(1)?,
            "status": row.get::<_, String>(2)?,
        }))
    }) {
        Ok(r) => r,
        Err(e) => return ToolCallResult::error_result(format!("Failed to read skills: {e}")),
    };

    let skills: Vec<serde_json::Value> = rows.filter_map(|r| r.ok()).collect();

    if skills.is_empty() {
        ToolCallResult::success(
            "No skills installed.\n\nTo get started:\n\
             - Use search_skills to browse the catalog\n\
             - Use scenery_install with a local path to install a bundle\n\
             - Use scenery_import to import an external skill or MCP server"
                .to_string(),
        )
    } else {
        match serde_json::to_string_pretty(&skills) {
            Ok(text) => ToolCallResult::success(text),
            Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
        }
    }
}

fn stored_access_token(state: &AppState, registry_url: &str) -> Option<String> {
    match auth::load_tokens(state, registry_url) {
        Ok(Some(t)) if !t.access_token.is_empty() => Some(t.access_token),
        Ok(_) | Err(_) => None,
    }
}

fn handle_install(arguments: &serde_json::Value, state: &AppState) -> ToolCallResult {
    let Some(local_path) = arguments.get("path").and_then(|v| v.as_str()) else {
        return ToolCallResult::error_result(
            "Provide 'path' to a local skill bundle. To install from the catalog, use install_skill.",
        );
    };
    let utf8_path = camino::Utf8Path::new(local_path);
    let pkg = match SkillPackage::load_from_dir(utf8_path) {
        Ok(p) => p,
        Err(e) => {
            return ToolCallResult::error_result(format!(
                "Failed to load skill bundle at {local_path}: {e}"
            ))
        }
    };
    let id = pkg.manifest.id.clone();
    let ver = pkg.manifest.version.to_string();
    match install_unpacked_skill(state, &pkg, InstallMode::Copy) {
        Ok(_) => ToolCallResult::success(format!(
            "Successfully installed {id}@{ver} from local path."
        )),
        Err(e) => ToolCallResult::error_result(format!("Failed to install {id}: {e}")),
    }
}

fn handle_info(arguments: &serde_json::Value, state: &AppState) -> ToolCallResult {
    let skill_id = match arguments.get("skill_id").and_then(|v| v.as_str()) {
        Some(id) => id,
        None => return ToolCallResult::error_result("Missing required parameter: skill_id"),
    };

    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => return ToolCallResult::error_result(format!("Failed to open state DB: {e}")),
    };

    let row: Option<(String, String, String, bool)> = match conn.query_row(
        "SELECT skill_id, active_version, install_root, \
         current_status = 'deactivated' OR COALESCE(deactivated, 0) != 0 \
         FROM installed_skills WHERE skill_id = ?1",
        [skill_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ) {
        Ok(r) => Some(r),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return ToolCallResult::error_result(format!("Failed to query skill: {e}")),
    };

    let (_, version, install_root, deactivated) = match row {
        Some(r) => r,
        None => {
            return ToolCallResult::error_result(format!("Skill '{skill_id}' is not installed"))
        }
    };
    // The row decides: a deactivation may have left an entry at `active`
    // that must never be read.
    if deactivated {
        return ToolCallResult::error_result(format!(
            "The skill '{skill_id}' has been deactivated by your organisation's administrator."
        ));
    }

    let active_path = format!("{}/active", install_root);
    match SkillPackage::load_from_dir(&active_path) {
        Ok(pkg) => {
            let info = serde_json::json!({
                "skill_id": pkg.manifest.id,
                "name": pkg.manifest.name,
                "version": version,
                "publisher": pkg.manifest.publisher,
                "description": pkg.manifest.description,
                "steps": pkg.workflow.steps.len(),
                "permissions": {
                    "filesystem": pkg.manifest.permissions.filesystem,
                    "network": pkg.manifest.permissions.network,
                    "clipboard": pkg.manifest.permissions.clipboard,
                },
                "model_requirements": pkg.manifest.model_requirements.as_ref().map(|r| serde_json::json!({
                    "min_params_b": r.min_params_b,
                    "recommended": r.recommended,
                    "fallback": r.fallback,
                })),
            });
            match serde_json::to_string_pretty(&info) {
                Ok(text) => ToolCallResult::success(text),
                Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
            }
        }
        Err(e) => ToolCallResult::error_result(format!("Failed to load skill package: {e}")),
    }
}

fn handle_validate(arguments: &serde_json::Value) -> ToolCallResult {
    let path = match arguments.get("path").and_then(|v| v.as_str()) {
        Some(p) => p,
        None => return ToolCallResult::error_result("Missing required parameter: path"),
    };

    let utf8_path = camino::Utf8Path::new(path);
    let report = validate_bundle(utf8_path);

    let checks: Vec<serde_json::Value> = report
        .checks
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "passed": c.passed,
                "detail": c.detail,
            })
        })
        .collect();

    let result = serde_json::json!({
        "all_passed": report.all_passed(),
        "checks": checks,
    });

    match serde_json::to_string_pretty(&result) {
        Ok(text) => ToolCallResult::success(text),
        Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
    }
}

// ── Auth helper with refresh + elicitation fallback ───────────────────────────

fn ensure_auth(
    state: &AppState,
    registry_url: &str,
) -> std::result::Result<String, ToolCallResult> {
    match auth::load_tokens(state, registry_url) {
        Ok(Some(tokens)) => Ok(tokens.access_token),
        Ok(None) => Err(auth_elicitation_prompt(registry_url)),
        Err(e) => Err(ToolCallResult::error_result(format!(
            "Failed to load auth tokens: {e}"
        ))),
    }
}

fn try_refresh_auth(
    state: &AppState,
    registry_url: &str,
    refresh_token: &str,
) -> std::result::Result<String, ToolCallResult> {
    debug!("access token expired, attempting refresh");

    // Cleared only when the server rejects the refresh; offline keeps the
    // session and says to retry (the daemon's loop recovers on its own).
    match auth::refresh_session(state, registry_url, refresh_token) {
        auth::SessionRefresh::Fresh(token) => Ok(token),
        auth::SessionRefresh::Ended => Err(auth_elicitation_prompt(registry_url)),
        auth::SessionRefresh::Unavailable(msg) => Err(ToolCallResult::error_result(msg)),
    }
}

fn auth_elicitation_prompt(registry_url: &str) -> ToolCallResult {
    ToolCallResult::error_result(format!(
        "Authentication required.\n\n\
        Use the `scenery_login` tool to authenticate.\n\
        Registry: {registry_url}\n\n\
        After logging in, retry this command."
    ))
}

// ── Auth tool handlers ────────────────────────────────────────────────────────

/// Login handler with optional OAuth completion support.
///
/// When `oauth` is `Some`, initiates a PKCE flow with the daemon's callback
/// port as the `redirect_uri`, then spawns a background task to await the
/// browser callback, exchange the code, and save the resulting tokens.
///
/// When `oauth` is `None` (shim fallback / test), falls back to the legacy
/// no-redirect URL and returns a hint that login cannot complete automatically.
///
/// `backend_registry`, when present, has its `notify_tokens_saved` hook fired
/// once the background task above finishes saving tokens — this is how the
/// daemon registers the device and starts sync for the MCP-tool login path,
/// mirroring what `auth/reload` already does for `scenery auth login`.
/// `None` in the shim, which never sets a hook (see `BackendRegistry`).
pub fn handle_login_with_oauth(
    arguments: &serde_json::Value,
    state: &AppState,
    server_registry_url: &Option<String>,
    oauth: Option<&crate::oauth::OAuthContext>,
    backend_registry: Option<&BackendRegistry>,
) -> ToolCallResult {
    let registry_url_arg = arguments
        .get("registry_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let registry_url = match registry_url_arg.as_ref().or(server_registry_url.as_ref()) {
        Some(u) => u.clone(),
        None => {
            return ToolCallResult::error_result(
                "No registry URL configured. Pass registry_url as an argument.",
            )
        }
    };

    // If tokens already exist, return immediately — don't start a new OAuth flow.
    if auth::load_tokens(state, &registry_url)
        .ok()
        .flatten()
        .is_some()
    {
        // Already logged in is not proof that sync is running: after a
        // binary upgrade the token read can be blocked at daemon boot, so
        // sync never starts even though the session is fine. Ask the daemon
        // to (re)start it; the hook is idempotent and a no-op when sync is
        // already healthy. No hook (shim) means no daemon-side sync to nudge.
        if let Some(registry) = backend_registry.cloned() {
            tokio::runtime::Handle::current().spawn(async move {
                registry.notify_tokens_saved().await;
            });
            return ToolCallResult::success(
                "Already logged in to Scenery. Asked the daemon to start syncing in the \
                 background if it was not running. No other action needed.",
            );
        }
        return ToolCallResult::success("Already logged in to Scenery. No action needed.");
    }

    // `AuthClient::new` eagerly builds a `reqwest::blocking::Client`.
    // Constructing (or dropping) that client on a thread Tokio is currently
    // using to poll an async task panics — "Cannot drop a runtime in a
    // context where blocking is not allowed". This function is synchronous
    // and MUST only be called from inside a `tokio::task::spawn_blocking`
    // closure — the dedicated blocking-pool thread that runs on does not have
    // Tokio's "blocking forbidden" flag set, so constructing (and later
    // dropping) the client here is safe. Both production call sites already
    // do this (`RealBackend::call_tool`'s `scenery_login` intercept and the
    // `handle_tool_call` dispatch it shares with every other management tool,
    // both in `backend.rs`); tests must do the same (see `tools::tests`).
    let auth_client = AuthClient::new(&registry_url);

    match oauth {
        Some(ctx) => {
            let redirect_uri = format!("http://127.0.0.1:{}/oauth/cli/callback", ctx.listener_port);
            match auth_client.initiate_oauth_flow_with_redirect(&redirect_uri) {
                Ok(initiation) => {
                    // Clone everything the background task needs before we move
                    // ownership into the async block.
                    let code_verifier = initiation.code_verifier.clone();
                    let oauth_state_val = initiation.state.clone();
                    let subscriber = std::sync::Arc::clone(&ctx.subscriber);
                    let reg_url = registry_url.clone();
                    let task_state = state.clone();
                    // Cloned (not just referenced) so it can move into the
                    // 'static async block below. `BackendRegistry::clone` is
                    // cheap — the inner state is an `Arc<Mutex<_>>`.
                    let task_backend_registry = backend_registry.cloned();

                    // Fire-and-forget: await browser callback → exchange code → save tokens.
                    // The AI client already has the URL; this completes silently in the background.
                    tokio::runtime::Handle::current().spawn(async move {
                        let code = match subscriber.wait_for_code(oauth_state_val, 300).await {
                            Some(c) => c,
                            None => {
                                tracing::warn!(
                                    "scenery_login: OAuth callback timed out or daemon shut down"
                                );
                                return;
                            }
                        };

                        let result = tokio::task::spawn_blocking(move || {
                            let client = AuthClient::new(&reg_url);
                            let tokens = client.exchange_oauth_code(&code, &code_verifier)?;
                            auth::save_tokens(
                                &task_state,
                                &reg_url,
                                &tokens.access_token,
                                &tokens.refresh_token,
                            )?;
                            Ok::<(), anyhow::Error>(())
                        })
                        .await;

                        match result {
                            Ok(Ok(())) => {
                                tracing::info!("scenery_login: PKCE complete, tokens saved");
                                // R1: register the device / start sync now that
                                // fresh tokens exist, same as the CLI's
                                // `auth/reload` path. `notify_tokens_saved` is a
                                // no-op when no hook was installed (shim) and
                                // the hook itself (daemon-side) is idempotent.
                                if let Some(registry) = &task_backend_registry {
                                    registry.notify_tokens_saved().await;
                                }
                            }
                            Ok(Err(e)) => tracing::warn!(
                                error = %e,
                                "scenery_login: token exchange/save failed"
                            ),
                            Err(e) => tracing::warn!(
                                error = %e,
                                "scenery_login: background task panicked"
                            ),
                        }
                    });

                    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
                    let port = ctx.listener_port;

                    // On Linux the daemon runs as a systemd service without a display.
                    // Always include SSH tunnel instructions — they're harmless on
                    // desktop and essential for headless/SSH use.
                    #[cfg(target_os = "linux")]
                    let ssh_note = {
                        let hostname = std::env::var("HOSTNAME")
                            .or_else(|_| {
                                std::fs::read_to_string("/etc/hostname")
                                    .map(|s| s.trim().to_string())
                            })
                            .unwrap_or_else(|_| "<this-machine>".to_string());
                        format!(
                            "\n\n**Option A — browser login (SSH tunnel required):**\n\
                             First run this in a new local terminal:\n\
                             ```\nssh -L {port}:localhost:{port} {hostname}\n```\
                             Then open the URL above. Keep the tunnel open until done.\n\n\
                             **Option B — Personal Access Token (easier for SSH):**\n\
                             1. Open https://app.scenery.dev/portal/settings\n\
                             2. Create a token (starts with `scn_pat_`)\n\
                             3. Run: `scenery auth token` and paste the token at the prompt"
                        )
                    };
                    #[cfg(not(target_os = "linux"))]
                    let ssh_note = String::new();

                    ToolCallResult::success(format!(
                        "Open this URL in your browser to log in:\n{}{ssh_note}\n\n\
                         After logging in, Scenery will automatically complete \
                         authentication. The `scenery_login` tool will no longer \
                         appear once you are logged in.",
                        initiation.auth_url
                    ))
                }
                Err(e) => ToolCallResult::error_result(format!("Failed to initiate login: {e}")),
            }
        }
        None => {
            // No OAuth callback listener available (shim fallback mode or no listener port).
            match auth_client.initiate_oauth_flow() {
                Ok(initiation) => ToolCallResult::success(format!(
                    "Open this URL in your browser to log in:\n{}\n\n\
                     Note: automatic completion is unavailable (daemon not running or \
                     OAuth listener failed to bind). After logging in, restart the \
                     Scenery daemon.",
                    initiation.auth_url
                )),
                Err(e) => ToolCallResult::error_result(format!("Failed to initiate login: {e}")),
            }
        }
    }
}

fn handle_login(
    arguments: &serde_json::Value,
    state: &AppState,
    server_registry_url: &Option<String>,
    aggregator: Option<&BackendRegistry>,
) -> ToolCallResult {
    // Delegate to the OAuth-aware handler with no OAuth context (legacy / shim fallback).
    handle_login_with_oauth(arguments, state, server_registry_url, None, aggregator)
}

fn handle_logout(state: &AppState, server_registry_url: &Option<String>) -> ToolCallResult {
    let registry_url = match server_registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    match auth::clear_tokens(state, registry_url) {
        Ok(()) => ToolCallResult::success("Logged out successfully."),
        Err(e) => ToolCallResult::error_result(format!("Failed to clear tokens: {e}")),
    }
}

// ── MCP import handler ────────────────────────────────────────────────────────

/// Import action variant parsed from the `action` field of a `scenery_import` call.
#[derive(Debug, PartialEq, Eq)]
enum ImportAction {
    Preview,
    Submit,
}

/// Parse the `action` field from tool arguments.
///
/// Returns `Err(ToolCallResult)` with an actionable error message when the
/// field is missing or contains an unrecognised value.
fn parse_import_action(arguments: &serde_json::Value) -> Result<ImportAction, ToolCallResult> {
    match arguments.get("action").and_then(|v| v.as_str()) {
        Some("preview") => Ok(ImportAction::Preview),
        Some("submit") => Ok(ImportAction::Submit),
        Some(other) => Err(ToolCallResult::error_result(format!(
            "Invalid action '{other}'. Must be 'preview' or 'submit'."
        ))),
        None => Err(ToolCallResult::error_result(
            "Missing required parameter: action. Use 'preview' to inspect, then 'submit' to request approval.",
        )),
    }
}

fn handle_import(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    let input = match arguments.get("input").and_then(|v| v.as_str()) {
        Some(i) if !i.is_empty() => i,
        _ => {
            return ToolCallResult::error_result(
                "Missing required parameter: input. Provide a GitHub URL, npm package name, or marketplace URL.",
            )
        }
    };

    let action = match parse_import_action(arguments) {
        Ok(a) => a,
        Err(e) => return e,
    };

    let access_token = match ensure_auth(state, url) {
        Ok(t) => t,
        Err(e) => return e,
    };

    let duplicate_resolution = arguments
        .get("duplicate_resolution")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let fork_name = arguments
        .get("fork_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());

    match action {
        ImportAction::Preview => handle_import_preview(url, input, &access_token, state),
        ImportAction::Submit => handle_import_submit(
            url,
            input,
            &access_token,
            duplicate_resolution,
            fork_name,
            state,
        ),
    }
}

/// Execute the preview step: call the registry and return a formatted preview.
///
/// Retries once with a refreshed token on 401.
fn handle_import_preview(
    url: &str,
    input: &str,
    access_token: &str,
    state: &AppState,
) -> ToolCallResult {
    match mcp_governance::import_preview(url, input, access_token) {
        Ok(preview) => ToolCallResult::success(format!(
            "{}\n\nUse action='submit' to request approval.",
            format_import_preview(&preview)
        )),
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("401") || err_str.contains("Unauthorized") {
                let refresh_token = match auth::load_tokens(state, url) {
                    Ok(Some(t)) => t.refresh_token,
                    _ => return auth_elicitation_prompt(url),
                };
                let new_token = match try_refresh_auth(state, url, &refresh_token) {
                    Ok(t) => t,
                    Err(e) => return e,
                };
                match mcp_governance::import_preview(url, input, &new_token) {
                    Ok(preview) => ToolCallResult::success(format!(
                        "{}\n\nUse action='submit' to request approval.",
                        format_import_preview(&preview)
                    )),
                    Err(e) => ToolCallResult::error_result(format!("Import preview failed: {e}")),
                }
            } else {
                ToolCallResult::error_result(format!("Import preview failed: {e}"))
            }
        }
    }
}

/// Execute the submit step: call the registry and return a formatted result.
///
/// Retries once with a refreshed token on 401.
fn handle_import_submit(
    url: &str,
    input: &str,
    access_token: &str,
    duplicate_resolution: Option<&str>,
    fork_name: Option<&str>,
    state: &AppState,
) -> ToolCallResult {
    match mcp_governance::import_submit(url, input, access_token, duplicate_resolution, fork_name) {
        Ok(result) => ToolCallResult::success(format_import_result(&result)),
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("DUPLICATE_CONFLICT") {
                return format_duplicate_conflict(&err_str);
            }
            if err_str.contains("401") || err_str.contains("Unauthorized") {
                let refresh_token = match auth::load_tokens(state, url) {
                    Ok(Some(t)) => t.refresh_token,
                    _ => return auth_elicitation_prompt(url),
                };
                let new_token = match try_refresh_auth(state, url, &refresh_token) {
                    Ok(t) => t,
                    Err(e) => return e,
                };
                match mcp_governance::import_submit(
                    url,
                    input,
                    &new_token,
                    duplicate_resolution,
                    fork_name,
                ) {
                    Ok(result) => ToolCallResult::success(format_import_result(&result)),
                    Err(e) => {
                        let err_str = e.to_string();
                        if err_str.contains("DUPLICATE_CONFLICT") {
                            return format_duplicate_conflict(&err_str);
                        }
                        ToolCallResult::error_result(format!("Import submit failed: {e}"))
                    }
                }
            } else {
                ToolCallResult::error_result(format!("Import submit failed: {e}"))
            }
        }
    }
}

/// Turn a 409 duplicate-conflict error into a user-facing prompt listing the
/// matched skill, overlapping tools, and the resolutions the user can pass.
fn format_duplicate_conflict(err_str: &str) -> ToolCallResult {
    // err_str is "DUPLICATE_CONFLICT: {json body}" — extract and parse the body.
    let body = err_str
        .split_once("DUPLICATE_CONFLICT: ")
        .map(|(_, b)| b)
        .unwrap_or("");
    let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    let dup = parsed
        .get("detail")
        .and_then(|d| d.get("duplicate_match"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);

    let mut text = String::from("Duplicate detected — this import was blocked.");
    if !dup.is_null() {
        text.push_str(&format_duplicate_match(&dup));
    } else {
        text.push_str(
            "\n  Re-run with duplicate_resolution=\"use_existing|new_version|fork|force\".",
        );
    }
    ToolCallResult::error_result(text)
}

// ── scenery_scan handler ───────────────────────────────────────────────────

fn handle_scan(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => {
            return ToolCallResult::error_result(
                "No registry URL configured — scan requires a registry connection.",
            )
        }
    };

    let content = match arguments.get("content").and_then(|v| v.as_str()) {
        Some(c) if !c.is_empty() => c,
        _ => return ToolCallResult::error_result("Missing required parameter: content"),
    };

    let content_type = arguments
        .get("content_type")
        .and_then(|v| v.as_str())
        .unwrap_or("other");

    let access_token = match ensure_auth(state, url) {
        Ok(t) => t,
        Err(e) => return e,
    };

    let client = HttpScanClient::new(url, access_token);
    let verdict = match client.scan(content.as_bytes(), content_type) {
        Ok(v) => v,
        Err(e) => return ToolCallResult::error_result(format!("Scan failed unexpectedly: {e}")),
    };

    let label = verdict.verdict.badge_label();
    let cached_note = if verdict.cached { " (cached)" } else { "" };
    let version_note = verdict
        .scanner_version
        .as_deref()
        .map(|v| format!(" scanner v{v}"))
        .unwrap_or_default();

    let mut output = format!("Verdict: {label}{cached_note}{version_note}\n");

    let findings_text = verdict.format_findings();
    if !findings_text.is_empty() {
        output.push('\n');
        output.push_str(&findings_text);
    }

    if verdict.requires_confirmation() {
        output.push_str(
            "\nWARNING: This content has been flagged as risky. \
             Review the findings above before importing or installing.",
        );
    }

    ToolCallResult::success(output)
}

fn format_import_preview(preview: &serde_json::Value) -> String {
    let import_type = preview
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    match import_type {
        "skill" => {
            let name = preview.get("name").and_then(|v| v.as_str()).unwrap_or("?");
            let skill_id = preview
                .get("skill_id")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let version = preview
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let publisher = preview
                .get("publisher")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let desc = preview
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut text = format!(
                "Skill Import Preview\n  Name: {name}\n  ID: {skill_id}\n  Version: {version}\n  Publisher: {publisher}\n  Description: {desc}"
            );
            if let Some(dup) = preview.get("duplicate_match").filter(|v| !v.is_null()) {
                text.push_str(&format_duplicate_match(dup));
            }
            text
        }
        "mcp_server" => {
            let pkg = preview
                .get("package_name")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let desc = preview
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let ver = preview
                .get("latest_version")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let license = preview
                .get("license")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let in_catalog = preview
                .get("already_in_catalog")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mode = preview
                .get("approval_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let mut text = format!(
                "MCP Server Import Preview\n  Package: {pkg}\n  Description: {desc}\n  Version: {ver}\n  License: {license}\n  In catalog: {in_catalog}\n  Approval mode: {mode}"
            );
            if let Some(keywords) = preview.get("keywords").and_then(|v| v.as_array()) {
                let kws: Vec<&str> = keywords.iter().filter_map(|k| k.as_str()).collect();
                if !kws.is_empty() {
                    text.push_str(&format!("\n  Keywords: {}", kws.join(", ")));
                }
            }
            text
        }
        _ => format!("Unknown import type: {import_type}"),
    }
}

/// Render a similarity-based duplicate report for the skill import preview.
///
/// The backend returns this when an incoming skill matches an existing one in
/// the org. It calls out the score, the matched skill, and — critically — the
/// specific overlapping tools, plus the resolution the user should pick.
fn format_duplicate_match(dup: &serde_json::Value) -> String {
    let band = dup.get("band").and_then(|v| v.as_str()).unwrap_or("?");
    let score = dup.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let matched_id = dup
        .get("matched_skill")
        .and_then(|m| m.get("skill_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let action = dup
        .get("recommended_action")
        .and_then(|v| v.as_str())
        .unwrap_or("?");

    let mut text = format!(
        "\n\n  ⚠ Possible duplicate ({band}, {score:.0}% match)\n    Matches existing skill: {matched_id}\n    Recommended: {action}"
    );

    if let Some(tools) = dup.get("matched_tools").and_then(|v| v.as_array()) {
        let names: Vec<&str> = tools.iter().filter_map(|t| t.as_str()).collect();
        if !names.is_empty() {
            text.push_str(&format!("\n    Overlapping tools: {}", names.join(", ")));
        }
    }
    if let Some(msg) = dup.get("message").and_then(|v| v.as_str()) {
        text.push_str(&format!("\n    {msg}"));
    }
    text.push_str(
        "\n    Resolve with scenery_import(confirm=true, duplicate_resolution=\
         \"use_existing|new_version|fork|force\").",
    );
    text
}

fn format_import_result(result: &serde_json::Value) -> String {
    let import_type = result
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    match import_type {
        "skill" => {
            let skill_id = result
                .get("skill_id")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let version = result
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let status = result
                .get("review_status")
                .and_then(|v| v.as_str())
                .unwrap_or("submitted");
            format!("Skill imported successfully!\n  ID: {skill_id}\n  Version: {version}\n  Status: {status}")
        }
        "mcp_server" => {
            let name = result
                .get("server_name")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let pkg = result
                .get("package_source")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let status = result.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let mut text = format!(
                "MCP Server import {}!\n  Server: {name}\n  Package: {pkg}\n  Status: {status}",
                if status == "approved" {
                    "approved"
                } else {
                    "submitted"
                }
            );
            if status == "approved" {
                text.push_str(
                    "\n\nThe server has been added to your catalog and will appear in your AI tools shortly.",
                );
            } else if status == "pending" {
                text.push_str("\n\nYour request has been submitted for admin review.");
            }
            text
        }
        _ => format!("Import completed (type: {import_type})"),
    }
}

// ── MCP Governance tool handlers ──────────────────────────────────────────────

fn handle_mcp_catalog(state: &AppState, registry_url: &Option<String>) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    let token = stored_access_token(state, url);
    match mcp_governance::fetch_mcp_catalog(url, token.as_deref()) {
        Ok(resp) => {
            // Cache for offline use (best-effort)
            let _ = mcp_governance::fetch_approved_servers_cached(state, resp.clone());

            let formatted: Vec<serde_json::Value> = resp
                .servers
                .iter()
                .filter(|s| s.status == "approved")
                .map(|s| {
                    let mut entry = serde_json::json!({
                        "name": s.name,
                        "package_source": s.package_source,
                        "status": s.status,
                    });
                    if let Some(pin) = &s.version_pin {
                        entry["version_pin"] = serde_json::json!(pin);
                    }
                    if let Some(note) = &s.credential_note {
                        entry["credential_note"] = serde_json::json!(note);
                    }
                    entry
                })
                .collect();

            if formatted.is_empty() {
                ToolCallResult::success(format!(
                    "No approved MCP servers in catalog (approval mode: {}).\n\
                     Ask your IT admin to add servers via the Scenery admin portal.{}",
                    resp.approval_mode, GOVERNANCE_FOOTER
                ))
            } else {
                let mut output = format!(
                    "Org approval mode: {}\n\nApproved MCP servers ({}):\n",
                    resp.approval_mode,
                    formatted.len()
                );
                match serde_json::to_string_pretty(&formatted) {
                    Ok(text) => {
                        output.push_str(&text);
                        output.push_str(GOVERNANCE_FOOTER);
                        ToolCallResult::success(output)
                    }
                    Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
                }
            }
        }
        Err(e) => ToolCallResult::error_result(format!("Failed to fetch MCP catalog: {e}")),
    }
}

fn handle_mcp_request(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    let server_name = match arguments.get("server_name").and_then(|v| v.as_str()) {
        Some(n) => n,
        None => return ToolCallResult::error_result("Missing required parameter: server_name"),
    };

    let package_source = arguments.get("package_source").and_then(|v| v.as_str());

    let access_token = match ensure_auth(state, url) {
        Ok(t) => t,
        Err(e) => return e,
    };

    let result =
        match mcp_governance::submit_mcp_request(url, server_name, package_source, &access_token) {
            Ok(v) => v,
            Err(e) => {
                let err_str = e.to_string();
                if err_str.contains("401") || err_str.contains("Unauthorized") {
                    let refresh_token = match auth::load_tokens(state, url) {
                        Ok(Some(t)) => t.refresh_token,
                        _ => return auth_elicitation_prompt(url),
                    };
                    let new_token = match try_refresh_auth(state, url, &refresh_token) {
                        Ok(t) => t,
                        Err(e) => return e,
                    };
                    match mcp_governance::submit_mcp_request(
                        url,
                        server_name,
                        package_source,
                        &new_token,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            return ToolCallResult::error_result(format!(
                                "Failed to submit request: {e}"
                            ))
                        }
                    }
                } else {
                    return ToolCallResult::error_result(format!("Failed to submit request: {e}"));
                }
            }
        };

    let req_status = result
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    match req_status {
        "approved" => ToolCallResult::success(format!(
            "Request for '{server_name}' was approved! \
             Use `scenery_mcp_install` with server_name '{server_name}' to activate it now."
        )),
        "pending" => ToolCallResult::success(format!(
            "Request for '{server_name}' has been submitted and is pending IT review.\n\n\
             Your admin will review it in the Scenery portal. \
             Run `scenery_mcp_status` to check on it later, then use \
             `scenery_mcp_install` to activate it once approved."
        )),
        _ => ToolCallResult::success(format!("Request submitted with status: {req_status}")),
    }
}

fn handle_mcp_status(state: &AppState, registry_url: &Option<String>) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    let access_token = match ensure_auth(state, url) {
        Ok(t) => t,
        Err(e) => return e,
    };

    let result = match mcp_governance::list_mcp_requests(url, &access_token) {
        Ok(v) => v,
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("401") || err_str.contains("Unauthorized") {
                let refresh_token = match auth::load_tokens(state, url) {
                    Ok(Some(t)) => t.refresh_token,
                    _ => return auth_elicitation_prompt(url),
                };
                let new_token = match try_refresh_auth(state, url, &refresh_token) {
                    Ok(t) => t,
                    Err(e) => return e,
                };
                match mcp_governance::list_mcp_requests(url, &new_token) {
                    Ok(v) => v,
                    Err(e) => {
                        return ToolCallResult::error_result(format!(
                            "Failed to fetch requests: {e}"
                        ))
                    }
                }
            } else {
                return ToolCallResult::error_result(format!("Failed to fetch requests: {e}"));
            }
        }
    };

    let items = result
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if items.is_empty() {
        ToolCallResult::success("No MCP server access requests found.")
    } else {
        let formatted: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "server_name": item.get("server_name").and_then(|v| v.as_str()).unwrap_or("?"),
                    "status": item.get("status").and_then(|v| v.as_str()).unwrap_or("?"),
                    "admin_notes": item.get("admin_notes").and_then(|v| v.as_str()),
                    "created_at": item.get("created_at").and_then(|v| v.as_str()),
                })
            })
            .collect();

        match serde_json::to_string_pretty(&formatted) {
            Ok(text) => ToolCallResult::success(text),
            Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
        }
    }
}

/// Activate an approved MCP server by forcing an immediate aggregator sync.
pub fn handle_mcp_install(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
    aggregator: Option<&BackendRegistry>,
) -> ToolCallResult {
    let url = match registry_url {
        Some(u) => u,
        None => return ToolCallResult::error_result("No registry URL configured"),
    };

    let server_name = match arguments.get("server_name").and_then(|v| v.as_str()) {
        Some(n) => n,
        None => return ToolCallResult::error_result("Missing required parameter: server_name"),
    };

    let aggregator = match aggregator {
        Some(a) => a,
        None => {
            return ToolCallResult::error_result(
                "Aggregator not available in this context (are you in shim fallback mode?)",
            )
        }
    };

    let server_id = sanitize_id(server_name);

    // Fetch the current catalog and cache it; then check if the server is in it
    let token = stored_access_token(state, url);
    match mcp_governance::fetch_mcp_catalog(url, token.as_deref()) {
        Ok(resp) => {
            let _ = mcp_governance::fetch_approved_servers_cached(state, resp.clone());

            let entry = resp
                .servers
                .iter()
                .find(|s| s.status == "approved" && sanitize_id(&s.name) == server_id);

            if entry.is_some() {
                // The aggregator sync (Stream M1.3) will wire the real backend
                // connection. For now we report success and note that the backend
                // will appear on the next full sync.
                let tools = aggregator.backend_tools(&server_id);
                let tool_list = if tools.is_empty() {
                    "Server will appear after the next aggregator sync.".to_string()
                } else {
                    tools.join(", ")
                };
                ToolCallResult::success(format!(
                    "MCP server '{server_name}' is approved and will be activated by Scenery governance.\n\nTools: {tool_list}"
                ))
            } else {
                ToolCallResult::error_result(format!(
                    "Server '{server_name}' is not in the approved server list. \
                     It may be pending approval, blocked, or not yet requested.\n\n\
                     Use scenery_mcp_request to request access, then retry \
                     scenery_mcp_install after approval."
                ))
            }
        }
        Err(e) => ToolCallResult::error_result(format!(
            "Failed to sync with registry: {e}. Check your network connection and registry URL."
        )),
    }
}

/// Remove a governed MCP server from the aggregator.
pub fn handle_mcp_uninstall(
    arguments: &serde_json::Value,
    registry_url: &Option<String>,
    aggregator: Option<&BackendRegistry>,
) -> ToolCallResult {
    if registry_url.is_none() {
        return ToolCallResult::error_result("No registry URL configured");
    }

    let server_name = match arguments.get("server_name").and_then(|v| v.as_str()) {
        Some(n) => n,
        None => return ToolCallResult::error_result("Missing required parameter: server_name"),
    };

    let aggregator = match aggregator {
        Some(a) => a,
        None => {
            return ToolCallResult::error_result(
                "Aggregator not available in this context (are you in shim fallback mode?)",
            )
        }
    };

    let server_id = sanitize_id(server_name);

    if aggregator.remove_backend(&server_id) {
        ToolCallResult::success(format!(
            "MCP server '{server_name}' has been deactivated. Its tools are no longer available."
        ))
    } else {
        ToolCallResult::error_result(format!(
            "No active MCP server found with name '{server_name}'. Use scenery_mcp_status to see your servers."
        ))
    }
}

// ── Skill lifecycle handlers (GAP-07, GAP-08) ─────────────────────────────────

fn handle_uninstall(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
) -> ToolCallResult {
    let skill_id = match arguments.get("skill_id").and_then(|v| v.as_str()) {
        Some(id) => id,
        None => return ToolCallResult::error_result("Missing required parameter: skill_id"),
    };

    // Read before the row is deleted: the backend install must be deactivated
    // too, or the reconciler would reinstall the skill on the next sync.
    let installation_id: Option<String> = Connection::open(&state.db_path).ok().and_then(|c| {
        c.query_row(
            "SELECT installation_id FROM installed_skills WHERE skill_id = ?1",
            [skill_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .filter(|i| !i.is_empty())
    });
    match uninstall_skill_by_user(state, skill_id) {
        Ok(Some(done)) => {
            let mut msg = format!("Successfully uninstalled {skill_id}@{}.", done.version);
            let url = registry_url
                .clone()
                .unwrap_or_else(|| scenery_core::DEFAULT_REGISTRY_URL.to_string());
            if let Some(own) = done.own {
                if own.local_edits {
                    msg.push_str(
                        " It had edits that were never uploaded; a copy was kept under \
                         restore-backups/*/removed-own/.",
                    );
                }
                let mut own = own;
                if own.installation_id.is_none() {
                    own.installation_id = installation_id;
                }
                // Queued durably first; the daemon retries until the backend confirms.
                match scenery_core::own_uninstall_outbox::submit(state, &url, &own) {
                    Ok(true) => msg.push_str(
                        " Your private copy was archived in the registry; reinstall it from the portal.",
                    ),
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(skill_id, error = %e, "uninstall: registry not told yet; queued for retry");
                        msg.push_str(
                            " The registry could not be reached; it is queued and the daemon will retry.",
                        );
                    }
                }
            } else if let Some(iid) = installation_id {
                // Not an own skill: still deactivate the backend install so the
                // reconciler does not reinstall it.
                let registry = RegistryClient::new(&url).with_stored_auth(state);
                if let Err(e) = registry.deactivate_installation(&iid) {
                    tracing::warn!(skill_id, error = %e, "uninstall: could not deactivate the backend installation");
                    msg.push_str(
                        " Warning: could not deactivate the managed installation on the backend; \
                         it may be reinstalled on the next sync.",
                    );
                }
            }
            ToolCallResult::success(msg)
        }
        Ok(None) => ToolCallResult::error_result(format!("Skill '{skill_id}' is not installed.")),
        Err(e) => ToolCallResult::error_result(format!("Failed to uninstall '{skill_id}': {e}")),
    }
}

fn handle_update(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: &Option<String>,
) -> ToolCallResult {
    let skill_id = match arguments.get("skill_id").and_then(|v| v.as_str()) {
        Some(id) => id,
        None => return ToolCallResult::error_result("Missing required parameter: skill_id"),
    };

    let url = match registry_url {
        Some(u) => u,
        None => {
            return ToolCallResult::error_result("No registry configured — cannot update skills")
        }
    };

    let registry = RegistryClient::new(url).with_stored_auth(state);
    match install_from_registry(state, &registry, skill_id, None) {
        Ok(version) => ToolCallResult::success(format!("Updated {skill_id} to v{version}.")),
        Err(e) => ToolCallResult::error_result(format!("Update failed: {e}")),
    }
}

// ── Skill execution handler ───────────────────────────────────────────────────

fn build_llm_execution_summary(result: &RunResult) -> Option<String> {
    let llm_steps: Vec<_> = result
        .steps
        .iter()
        .filter(|s| s.model_source.is_some())
        .collect();

    if llm_steps.is_empty() {
        return None;
    }

    let total_prompt: u64 = llm_steps.iter().filter_map(|s| s.prompt_tokens).sum();
    let total_completion: u64 = llm_steps.iter().filter_map(|s| s.completion_tokens).sum();
    let total_latency: u64 = llm_steps.iter().filter_map(|s| s.latency_ms).sum();
    let step_count = llm_steps.len();

    let has_sampling = llm_steps
        .iter()
        .any(|s| matches!(&s.model_source, Some(ModelSource::McpSampling)));

    let source_label = if has_sampling {
        "remote model via MCP sampling".to_string()
    } else {
        let model_name = llm_steps
            .iter()
            .find_map(|s| match &s.model_source {
                Some(ModelSource::Local(name)) => Some(name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "local model".to_string());
        format!("local model {model_name}")
    };

    let step_phrase = if step_count == 1 {
        "1 step".to_string()
    } else {
        format!("{step_count} steps")
    };

    Some(format!(
        "\u{25b6} Ran {} v{} \u{2014} used {source_label} across {step_phrase} \
         ({total_prompt}\u{2192}{total_completion} tokens, {total_latency}ms)",
        result.skill_id, result.version,
    ))
}

#[allow(clippy::too_many_arguments)]
fn handle_skill_run(
    skill_id: &str,
    arguments: &serde_json::Value,
    state: &AppState,
    policy_client: &dyn PolicyClient,
    model_client: Option<&dyn ModelClient>,
    update_check_cache: &UpdateCheckCache,
    rating_state: Option<&RatingState>,
    model_source_out: &mut Option<String>,
) -> ToolCallResult {
    // Check if skill is deactivated before attempting execution
    if let Ok(conn) = Connection::open(&state.db_path) {
        if let Ok(status) = conn.query_row(
            "SELECT current_status FROM installed_skills WHERE skill_id = ?1",
            [skill_id],
            |row| row.get::<_, String>(0),
        ) {
            if status == "deactivated" {
                return ToolCallResult::error_result(format!(
                    "The skill '{skill_id}' has been deactivated by your organisation's \
                     administrator. Please contact your IT department to resolve this or \
                     request reactivation."
                ));
            }
        }
    }

    // Update-check gate (cache-backed, best-effort)
    let skip_update_check = arguments
        .get("skip_update_check")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if !skip_update_check {
        if let Some(update_prompt) = maybe_build_update_prompt(skill_id, update_check_cache) {
            return update_prompt;
        }
    }

    match run_skill(state, policy_client, skill_id, arguments, model_client) {
        Ok(result) => {
            *model_source_out = result.model_source.clone();

            let output = result
                .steps
                .iter()
                .rev()
                .find_map(|s| s.output.as_ref())
                .cloned()
                .unwrap_or_else(|| {
                    serde_json::json!({
                        "status": "completed",
                        "skill_id": result.skill_id,
                        "version": result.version,
                        "steps_completed": result.steps.len(),
                    })
                });

            let output_text = match &output {
                serde_json::Value::String(s) => s.clone(),
                other => serde_json::to_string_pretty(other).unwrap_or_default(),
            };

            let llm_summary = build_llm_execution_summary(&result);
            let base_text = match llm_summary {
                Some(summary) => format!("{summary}\n\n{output_text}"),
                None => output_text,
            };

            // RAT1-B: increment execution count and maybe append rating prompt.
            let rating_suffix =
                maybe_rating_prompt(state, &result.skill_id, &result.version, rating_state);
            let text = format!("{base_text}{rating_suffix}");

            ToolCallResult::success(text)
        }
        Err(e) => {
            let err_str = e.to_string();
            if let Some((_, reason_raw)) = err_str.split_once("is blocked:") {
                let reason = reason_raw.trim();
                return ToolCallResult::error_result(format!(
                    "\u{26d4} Skill '{skill_id}' is blocked: {reason}\n\n\
                     If this skill was recently unpublished, run `scenery_list` to review your skills.\n\
                     If you believe this is an error, contact your administrator."
                ));
            }

            let mut chain = format!("Skill execution failed: {e}");
            let mut source = e.source();
            while let Some(src) = source {
                chain.push_str(&format!("\n  caused by: {src}"));
                source = src.source();
            }
            ToolCallResult::error_result(chain)
        }
    }
}

/// Increment the execution count for a successful skill run, check the rating
/// prompt schedule, and return the prompt suffix string if a prompt is due.
///
/// Returns an empty string when no prompt is needed. When a prompt is returned,
/// also sets `rating_state` so the next tool call can capture the reply.
fn maybe_rating_prompt(
    state: &AppState,
    skill_id: &str,
    version: &str,
    rating_state: Option<&RatingState>,
) -> String {
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    let count = match increment_execution_count(&conn, skill_id, version) {
        Ok(c) => c,
        Err(e) => {
            debug!(error = %e, "failed to increment execution count");
            return String::new();
        }
    };

    if !should_prompt_for_rating(count) {
        return String::new();
    }

    // Skip if a rating already exists for this version.
    if has_existing_rating(&conn, skill_id, version).unwrap_or(false) {
        return String::new();
    }

    // Only prompt if we have session state to track the reply. Without it there
    // is no mechanism to capture a thumbs-up/down, so the prompt would be noise.
    let rs = match rating_state {
        Some(rs) => rs,
        None => return String::new(),
    };

    if let Ok(mut guard) = rs.lock() {
        *guard = Some((skill_id.to_string(), version.to_string()));
    }

    RATING_PROMPT.to_string()
}

/// Consult the update-check cache for `skill_id`.
///
/// Returns `Some(ToolCallResult)` when a newer version is known to be
/// available (prompting the user to update). Returns `None` when up-to-date,
/// check failed, or no registry client is configured.
///
/// M1.4: wire to the real update-check when `HttpRegistryClient` gains
/// `check_for_update`. For now the cache is populated externally (e.g. by
/// the daemon's registry sync loop).
fn maybe_build_update_prompt(skill_id: &str, cache: &UpdateCheckCache) -> Option<ToolCallResult> {
    let cached = cache.lock().ok().and_then(|guard| {
        guard.get(skill_id).and_then(|entry| {
            if entry.checked_at.elapsed() < UPDATE_CHECK_TTL {
                Some(entry.latest_version.clone())
            } else {
                None
            }
        })
    });

    let latest = cached.flatten()?;

    Some(ToolCallResult::error_result(format!(
        "Update available for '{skill_id}' (v{latest} in registry).\n\n\
         Would you like to update before running? Options:\n\
         1. Call install_skill(skill_ids=[\"{skill_id}\"]) to install v{latest}, then retry.\n\
         2. Call this skill again with skip_update_check=true to run the current version."
    )))
}

// ── Plugin export handler ─────────────────────────────────────────────────────

fn handle_plugin_export(arguments: &serde_json::Value) -> ToolCallResult {
    use scenery_core::plugin_export;

    let path = match arguments.get("path").and_then(|v| v.as_str()) {
        Some(p) => p,
        None => return ToolCallResult::error_result("Missing required parameter: path"),
    };

    let format = match arguments.get("format").and_then(|v| v.as_str()) {
        Some(f) => f,
        None => return ToolCallResult::error_result("Missing required parameter: format"),
    };

    let output_dir = arguments
        .get("output_dir")
        .and_then(|v| v.as_str())
        .unwrap_or(".");

    let plugin_path = camino::Utf8Path::new(path);
    let out_path = camino::Utf8Path::new(output_dir);

    let result = match format {
        "claude-code" => plugin_export::export_claude_code(plugin_path, out_path),
        "mcpb" => plugin_export::export_mcpb(plugin_path, out_path),
        other => {
            return ToolCallResult::error_result(format!(
                "Unsupported format '{other}'. Use 'claude-code' or 'mcpb'."
            ))
        }
    };

    match result {
        Ok(exported_path) => {
            ToolCallResult::success(format!("Plugin exported successfully to: {exported_path}"))
        }
        Err(e) => ToolCallResult::error_result(format!("Export failed: {e}")),
    }
}

// ── Plugin import handler ─────────────────────────────────────────────────────

fn handle_plugin_import(arguments: &serde_json::Value) -> ToolCallResult {
    use scenery_core::plugin_import;

    let path = match arguments.get("path").and_then(|v| v.as_str()) {
        Some(p) => camino::Utf8PathBuf::from(p),
        None => return ToolCallResult::error_result("Missing required parameter: path"),
    };

    let output_dir = arguments
        .get("output_dir")
        .and_then(|v| v.as_str())
        .unwrap_or(".");
    let out = camino::Utf8PathBuf::from(output_dir);

    let format = match plugin_import::detect_plugin_format(&path) {
        Some(f) => f,
        None => {
            return ToolCallResult::error_result(format!(
                "Could not detect plugin format at '{}'. \
             Expected a Claude Code plugin directory (with .claude-plugin/) or a .mcpb file.",
                path
            ))
        }
    };

    let format_label = format!("{:?}", format);

    let result = match format {
        plugin_import::ExternalPluginFormat::ClaudeCode => {
            plugin_import::import_claude_code_plugin(&path, &out)
        }
        plugin_import::ExternalPluginFormat::Mcpb => plugin_import::import_mcpb(&path, &out),
    };

    match result {
        Ok(p) => {
            let payload = serde_json::json!({
                "status": "imported",
                "format": format_label,
                "output_path": p.as_str(),
                "next_steps": format!(
                    "Plugin converted to Scenery format at '{p}'.\n\
                     Next: run 'scenery plugin validate {p}' to validate the bundle."
                ),
            });
            ToolCallResult::success(
                serde_json::to_string_pretty(&payload)
                    .unwrap_or_else(|_| format!("Imported to {p}")),
            )
        }
        Err(e) => ToolCallResult::error_result(format!("Import failed: {e}")),
    }
}

// ── scenery_author / scenery_author_confirm handlers ─────────────────────

/// Derive a skill directory name and display name from a raw skill ID or name.
///
/// Converts spaces to hyphens and lowercases the result so the directory
/// matches the convention used by `scenery skill init`.
fn normalize_skill_id(raw: &str) -> String {
    raw.to_lowercase()
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join("-")
        .replace('_', "-")
}

/// Parameters for `scaffold_skill_md`. Groups the SKILL.md fields to keep the
/// function signature within clippy's argument-count limit.
struct SkillMdParams<'a> {
    skill_id: &'a str,
    system_prompt: &'a str,
    output_dir: &'a str,
    publisher_id: &'a str,
    triggers: &'a [String],
    network: &'a str,
    filesystem: &'a str,
    clipboard: &'a str,
    min_params_b: f32,
    recommended_models: &'a [String],
    fallback: &'a str,
    timeout_ms: u32,
    memory_mb: u32,
    sandbox: &'a str,
}

/// Indent each line of `text` by `spaces` spaces, returning the result with a trailing newline.
/// Used to embed system prompts as YAML block scalars.
fn indent_block(text: &str, spaces: usize) -> String {
    let prefix = " ".repeat(spaces);
    let mut out = String::new();
    for line in text.trim().lines() {
        out.push_str(&prefix);
        out.push_str(line);
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str(&prefix);
        out.push('\n');
    }
    out
}

/// Scaffold a SKILL.md in `output_dir/<skill_id>/` with the provided values.
///
/// Returns the path that was written on success.
fn scaffold_skill_md(params: SkillMdParams<'_>) -> Result<String> {
    let SkillMdParams {
        skill_id,
        system_prompt,
        output_dir,
        publisher_id,
        triggers,
        network,
        filesystem,
        clipboard,
        min_params_b,
        recommended_models,
        fallback,
        timeout_ms,
        memory_mb,
        sandbox,
    } = params;
    use std::fs;

    // The id becomes a directory name and lands unquoted in the YAML below,
    // so the same rule as SKILL.md import applies (no `..`, `/` or quotes).
    scenery_core::importer::validate_skill_id(skill_id)?;
    let base = camino::Utf8PathBuf::from(output_dir);
    let skill_dir = base.join(skill_id);

    // symlink_metadata, not exists(): a dangling symlink counts as taken.
    if skill_dir.symlink_metadata().is_ok() {
        anyhow::bail!("directory '{}' already exists", skill_dir);
    }

    fs::create_dir_all(&base).with_context(|| format!("failed to create directory '{base}'"))?;
    // Plain create_dir fails on anything already there, a symlink planted
    // since the check included, so the files below land in a fresh directory.
    fs::create_dir(&skill_dir)
        .with_context(|| format!("failed to create directory '{skill_dir}'"))?;

    // Produce the triggers YAML block nested under metadata.scenery.
    let triggers_yaml = if triggers.is_empty() {
        String::new()
    } else {
        let items = triggers
            .iter()
            .map(|t| format!("      - {t}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("    triggers:\n{items}\n")
    };

    // Produce the model recommended list (6-space indent: inside metadata.scenery.model).
    let recommended_yaml = recommended_models
        .iter()
        .map(|m| format!("      - {m}"))
        .collect::<Vec<_>>()
        .join("\n");

    // Use skill_id as the name (the caller normalizes it from the user input).
    let body_block = indent_block(system_prompt, 12);
    let skill_md = format!(
        "---\nname: {skill_id}\ndescription: \"TODO: describe what this skill does\"\nlicense: MIT\n\
         metadata:\n  scenery:\n    version: 0.1.0\n    publisher: {publisher_id}\n\
         {triggers_yaml}\
         \n    permissions:\n      network: {network}\n      filesystem: {filesystem}\n      clipboard: {clipboard}\n\
         \n    execution:\n      timeout_ms: {timeout_ms}\n      memory_mb: {memory_mb}\n      sandbox: {sandbox}\n\
         \n    model:\n      min_params_b: {min_params_b}\n      recommended:\n{recommended_yaml}\n      fallback: {fallback}\n\
         \n    workflow:\n      - id: run\n        type: llm\n        prompt:\n          kind: inline\n          body: |\n\
         {body_block}\
         \n        inputs:\n          text: input.text\n\
         \n    schemas:\n      inputs:\n        type: object\n        properties:\n          text:\n            type: string\n\
         \n        required:\n          - text\n---\n"
    );

    let skill_md_path = skill_dir.join("SKILL.md");
    fs::write(&skill_md_path, &skill_md)
        .with_context(|| format!("failed to write {skill_md_path}"))?;

    Ok(skill_dir.to_string())
}

/// Derive a publisher slug from a display name: lowercase + hyphenate.
fn derive_publisher_slug(display_name: &str) -> String {
    let slug: String = display_name
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    slug.chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Try to look up the logged-in user's publisher slug from auth state.
///
/// Returns `None` silently on any failure.
fn try_infer_publisher_id(state: &AppState, registry_url: Option<&str>) -> Option<String> {
    use scenery_core::auth::{load_tokens, AuthClient};

    let url = registry_url.unwrap_or(scenery_core::DEFAULT_REGISTRY_URL);
    let tokens = load_tokens(state, url).ok().flatten()?;
    let client = AuthClient::new(url);
    let user_info = client.me(&tokens.access_token).ok()?;
    let slug = derive_publisher_slug(&user_info.display_name);
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

/// Format milliseconds as a human-readable duration string.
fn format_duration_ms(ms: u32) -> String {
    if ms < 60_000 {
        format!("{}s", ms / 1000)
    } else {
        format!("{} min", ms / 60_000)
    }
}

fn handle_author(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: Option<&str>,
) -> ToolCallResult {
    use scenery_core::recommend::recommend_from_prompt;

    let name = match arguments.get("name").and_then(|v| v.as_str()) {
        Some(n) if !n.is_empty() => n,
        _ => return ToolCallResult::error_result("Missing required parameter: name"),
    };

    let system_prompt = match arguments.get("system_prompt").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => p,
        _ => return ToolCallResult::error_result("Missing required parameter: system_prompt"),
    };

    let description = arguments
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let mode = arguments
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("interactive");

    let output_dir = arguments
        .get("output_dir")
        .and_then(|v| v.as_str())
        .unwrap_or(".");

    let skill_id = normalize_skill_id(name);
    let publisher_id = try_infer_publisher_id(state, registry_url)
        .unwrap_or_else(|| "YOUR_PUBLISHER_ID".to_string());

    match mode {
        "skip_metadata" => {
            // Scaffold immediately with hardcoded defaults.
            let explicit_triggers: Vec<String> = arguments
                .get("triggers")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            match scaffold_skill_md(SkillMdParams {
                skill_id: &skill_id,
                system_prompt,
                output_dir,
                publisher_id: &publisher_id,
                triggers: &explicit_triggers,
                network: "none",
                filesystem: "none",
                clipboard: "none",
                min_params_b: 1.0,
                recommended_models: &["gemma3:2b".to_string()],
                fallback: "error",
                timeout_ms: 30000,
                memory_mb: 256,
                sandbox: "strict",
            }) {
                Ok(path) => ToolCallResult::success(format!(
                    "Skill '{skill_id}' created at {path}/SKILL.md\n\
                     Next: scenery skill validate {path}/"
                )),
                Err(e) => ToolCallResult::error_result(format!("Failed to scaffold skill: {e}")),
            }
        }

        "accept_suggestions" => {
            // Run recommendations and scaffold immediately.
            let rec = recommend_from_prompt(name, description, system_prompt);

            match scaffold_skill_md(SkillMdParams {
                skill_id: &skill_id,
                system_prompt,
                output_dir,
                publisher_id: &publisher_id,
                triggers: &rec.triggers,
                network: rec.permissions.network,
                filesystem: rec.permissions.filesystem,
                clipboard: rec.permissions.clipboard,
                min_params_b: rec.model.min_params_b,
                recommended_models: &rec.model.recommended,
                fallback: rec.model.fallback,
                timeout_ms: rec.execution.timeout_ms,
                memory_mb: rec.execution.memory_mb,
                sandbox: rec.execution.sandbox,
            }) {
                Ok(path) => {
                    let confidence = format!("{:?}", rec.confidence).to_lowercase();
                    let model_primary = rec
                        .model
                        .recommended
                        .first()
                        .map(|s| s.as_str())
                        .unwrap_or("gemma3:2b");
                    let fallback_note = if rec.model.fallback == "mcp_sampling" {
                        "falls back to AI client"
                    } else {
                        "no fallback"
                    };
                    let publisher_note = if publisher_id == "YOUR_PUBLISHER_ID" {
                        String::new()
                    } else {
                        format!("\n- Publisher: {publisher_id}")
                    };
                    ToolCallResult::success(format!(
                        "Skill '{skill_id}' created at {path}/SKILL.md\n\
                         Applied recommendations (confidence: {confidence}):\n\
                         - Network: {}\n\
                         - Filesystem: {}\n\
                         - Offline model: {model_primary} ({fallback_note})\n\
                         - Timeout: {}\n\
                         - Sandbox: {}{publisher_note}\n\
                         Next: scenery skill validate {path}/",
                        rec.permissions.network,
                        rec.permissions.filesystem,
                        format_duration_ms(rec.execution.timeout_ms),
                        rec.execution.sandbox,
                    ))
                }
                Err(e) => ToolCallResult::error_result(format!("Failed to scaffold skill: {e}")),
            }
        }

        // "interactive" is the default — return structured recommendations without scaffolding.
        _ => {
            let rec = recommend_from_prompt(name, description, system_prompt);
            let confidence_str = format!("{:?}", rec.confidence).to_lowercase();

            let recommended_models: Vec<serde_json::Value> = rec
                .model
                .recommended
                .iter()
                .map(|m| serde_json::json!(m))
                .collect();

            let triggers_json: Vec<serde_json::Value> =
                rec.triggers.iter().map(|t| serde_json::json!(t)).collect();

            let model_primary = rec
                .model
                .recommended
                .first()
                .map(|s| s.as_str())
                .unwrap_or("gemma3:2b");
            let fallback_note = if rec.model.fallback == "mcp_sampling" {
                "falls back to your AI client if unavailable"
            } else {
                "returns an error if unavailable"
            };

            let payload = serde_json::json!({
                "status": "recommendations_ready",
                "skill_id": skill_id,
                "publisher_id": publisher_id,
                "summary": {
                    "network": rec.permissions.network,
                    "filesystem": rec.permissions.filesystem,
                    "offline_model": format!("{model_primary} (≥{}B params) — {fallback_note}", rec.model.min_params_b),
                    "timeout": format_duration_ms(rec.execution.timeout_ms),
                    "sandbox": rec.execution.sandbox,
                    "triggers": triggers_json,
                },
                "raw": {
                    "triggers": triggers_json,
                    "permissions": {
                        "network": rec.permissions.network,
                        "filesystem": rec.permissions.filesystem,
                        "clipboard": rec.permissions.clipboard
                    },
                    "model": {
                        "min_params_b": rec.model.min_params_b,
                        "recommended": recommended_models,
                        "fallback": rec.model.fallback
                    },
                    "execution": {
                        "timeout_ms": rec.execution.timeout_ms,
                        "memory_mb": rec.execution.memory_mb,
                        "sandbox": rec.execution.sandbox
                    }
                },
                "confidence": confidence_str,
                "message": "Recommendations ready. Review the summary above and call scenery_author_confirm with your final values, or pass mode: accept_suggestions to apply these directly."
            });

            match serde_json::to_string_pretty(&payload) {
                Ok(text) => ToolCallResult::success(text),
                Err(e) => ToolCallResult::error_result(format!("Failed to serialize: {e}")),
            }
        }
    }
}

fn handle_author_confirm(
    arguments: &serde_json::Value,
    state: &AppState,
    registry_url: Option<&str>,
) -> ToolCallResult {
    let skill_id = match arguments.get("skill_id").and_then(|v| v.as_str()) {
        Some(id) if !id.is_empty() => id,
        _ => return ToolCallResult::error_result("Missing required parameter: skill_id"),
    };

    let system_prompt = match arguments.get("system_prompt").and_then(|v| v.as_str()) {
        Some(p) if !p.is_empty() => p,
        _ => return ToolCallResult::error_result("Missing required parameter: system_prompt"),
    };

    let output_dir = arguments
        .get("output_dir")
        .and_then(|v| v.as_str())
        .unwrap_or(".");

    // Extract triggers.
    let triggers: Vec<String> = arguments
        .get("triggers")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    // Extract permissions with defaults.
    let perms = arguments.get("permissions");
    let network = perms
        .and_then(|p| p.get("network"))
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();
    let filesystem = perms
        .and_then(|p| p.get("filesystem"))
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();
    let clipboard = perms
        .and_then(|p| p.get("clipboard"))
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();

    // Extract model with defaults.
    let model = arguments.get("model");
    let min_params_b = model
        .and_then(|m| m.get("min_params_b"))
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0) as f32;
    let recommended_models: Vec<String> = model
        .and_then(|m| m.get("recommended"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_else(|| vec!["gemma3:2b".to_string()]);
    let fallback = model
        .and_then(|m| m.get("fallback"))
        .and_then(|v| v.as_str())
        .unwrap_or("error")
        .to_string();

    // Extract execution with defaults.
    let exec = arguments.get("execution");
    let timeout_ms = exec
        .and_then(|e| e.get("timeout_ms"))
        .and_then(|v| v.as_u64())
        .unwrap_or(30000) as u32;
    let memory_mb = exec
        .and_then(|e| e.get("memory_mb"))
        .and_then(|v| v.as_u64())
        .unwrap_or(256) as u32;
    let sandbox = exec
        .and_then(|e| e.get("sandbox"))
        .and_then(|v| v.as_str())
        .unwrap_or("strict")
        .to_string();

    let normalized_id = normalize_skill_id(skill_id);

    // Publisher ID: use explicit arg if provided, otherwise infer from auth.
    let publisher_id = arguments
        .get("publisher_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| try_infer_publisher_id(state, registry_url))
        .unwrap_or_else(|| "YOUR_PUBLISHER_ID".to_string());

    match scaffold_skill_md(SkillMdParams {
        skill_id: &normalized_id,
        system_prompt,
        output_dir,
        publisher_id: &publisher_id,
        triggers: &triggers,
        network: &network,
        filesystem: &filesystem,
        clipboard: &clipboard,
        min_params_b,
        recommended_models: &recommended_models,
        fallback: &fallback,
        timeout_ms,
        memory_mb,
        sandbox: &sandbox,
    }) {
        Ok(path) => ToolCallResult::success(format!(
            "Skill '{normalized_id}' created at {path}/SKILL.md\n\
             Next: scenery skill validate {path}/"
        )),
        Err(e) => ToolCallResult::error_result(format!("Failed to scaffold skill: {e}")),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use scenery_core::installer::install_unpacked_skill;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn upgrade_required_is_appended_to_tool_results() {
        let upgrade = scenery_core::http::UpgradeRequired {
            min: Some("2.1.0".into()),
        };
        let out = annotate_with_upgrade(ToolCallResult::success("ok"), Some(upgrade));
        assert_eq!(out.content.len(), 2);
        assert!(out.content[1]
            .text
            .contains("Scenery 2.1.0 or newer required; run `brew upgrade scenery`"));

        let untouched = annotate_with_upgrade(ToolCallResult::success("ok"), None);
        assert_eq!(untouched.content.len(), 1);
    }

    /// Offline (nothing listening) keeps the session and says to retry; only
    /// a server rejection clears it and asks for a sign-in.
    #[test]
    fn try_refresh_auth_keeps_the_session_offline() {
        let root = temp_root("refresh-offline");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        auth::save_tokens(&state, &dead, "acc", "ref").unwrap();
        let err = try_refresh_auth(&state, &dead, "ref").unwrap_err();
        assert!(err.content[0].text.contains("try again shortly"));
        assert!(auth::load_tokens(&state, &dead).unwrap().is_some());

        let mut server = mockito::Server::new();
        let url = server.url();
        auth::save_tokens(&state, &url, "acc", "ref").unwrap();
        let _m = server
            .mock("POST", "/portal/auth/refresh")
            .with_status(401)
            .create();
        let err = try_refresh_auth(&state, &url, "ref").unwrap_err();
        assert!(err.content[0].text.contains("Authentication required"));
        assert!(auth::load_tokens(&state, &url).unwrap().is_none());
        let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn temp_root(label: &str) -> camino::Utf8PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        camino::Utf8PathBuf::from_path_buf(
            std::env::temp_dir().join(format!("mcp-tools-tests-{label}-{nanos}")),
        )
        .unwrap()
    }

    fn author_confirm_in(out: &camino::Utf8Path, skill_id: &str) -> ToolCallResult {
        let state = AppState::bootstrap_in(out.join("state")).unwrap();
        handle_author_confirm(
            &serde_json::json!({
                "skill_id": skill_id,
                "system_prompt": "Do the thing.",
                "output_dir": out.join("skills").as_str(),
                "publisher_id": "acme",
            }),
            &state,
            None,
        )
    }

    #[test]
    fn author_confirm_refuses_ids_that_leave_the_output_dir() {
        let out = temp_root("author-traversal");
        for id in ["../escaped", "/tmp/escaped", "a/b", "x\"y"] {
            let result = author_confirm_in(&out, id);
            assert_eq!(result.is_error, Some(true), "{id} must be refused");
        }
        assert!(!out.join("escaped").exists());
        assert!(!out.join("skills/a").exists());
        let _ = scenery_core::fs_retry::remove_dir_all(out.as_std_path());
    }

    #[cfg(unix)]
    #[test]
    fn author_confirm_refuses_a_planted_symlink_at_the_skill_dir() {
        let out = temp_root("author-symlink");
        let elsewhere = out.join("elsewhere");
        fs::create_dir_all(out.join("skills")).unwrap();
        // Dangling: exists() says false, so the old check let it through.
        std::os::unix::fs::symlink(&elsewhere, out.join("skills/my-skill")).unwrap();

        let result = author_confirm_in(&out, "my-skill");

        assert_eq!(result.is_error, Some(true));
        assert!(
            !elsewhere.exists(),
            "nothing may be written through the link"
        );
        let _ = scenery_core::fs_retry::remove_dir_all(out.as_std_path());
    }

    #[test]
    fn author_confirm_still_scaffolds_a_normal_skill() {
        let out = temp_root("author-ok");
        let result = author_confirm_in(&out, "My Skill");
        assert_ne!(result.is_error, Some(true));
        assert!(out.join("skills/my-skill/SKILL.md").exists());
        let _ = scenery_core::fs_retry::remove_dir_all(out.as_std_path());
    }

    fn write_test_skill(root: &camino::Utf8PathBuf) {
        fs::create_dir_all(root.join("prompts")).unwrap();
        fs::write(
            root.join("SKILL.md"),
            "---\nname: Test Skill\ndescription: A test skill for MCP testing\nmetadata:\n  scenery:\n    version: 0.1.0\n    publisher: scenery\n    permissions:\n      network: none\n      filesystem: none\n      clipboard: none\n    execution:\n      sandbox: strict\n      timeout_ms: 30000\n      memory_mb: 256\n    schemas:\n      inputs:\n        type: object\n        properties:\n          query:\n            type: string\n        required:\n          - query\n      outputs:\n        type: object\n    workflow_ref: workflow.yaml\n---\n\nDo the thing.\n",
        )
        .unwrap();
        fs::write(
            root.join("workflow.yaml"),
            "name: test_skill\nsteps:\n  - id: run\n    type: llm\n    prompt: prompts/system.txt\n    inputs: {}\n",
        )
        .unwrap();
        fs::write(root.join("prompts/system.txt"), "Do the thing.").unwrap();
    }

    /// `scenery_core::auth::save_tokens`/`load_tokens`/`clear_tokens`
    /// touch the real OS keychain by default — `load_tokens` calls
    /// `keychain_get` on *every* call, not only when something was actually
    /// saved there, so this isn't limited to the handful of tests that call
    /// `fake_login` below. Any test here that exercises `handle_login`,
    /// `handle_logout`, `handle_import`, `ensure_auth`, etc. reaches it too.
    /// Several tests also share the literal registry URL
    /// `"http://localhost:8000"`, so without disabling the keychain,
    /// concurrent tests (cargo runs `#[test]`s on different threads of the
    /// same process by default) would race on the very same real keychain
    /// entry — e.g. `handle_logout_clears_tokens` deleting it out from under
    /// another test's in-flight "am I logged in" check. That's the
    /// auth/login nondeterminism this eliminates.
    ///
    /// `disable_real_keychain_for_tests` (via `#[ctor]`, see
    /// `scenery_core::auth`'s own copy of this pattern for the full
    /// rationale) runs once, automatically, before any `#[test]` in this
    /// binary even starts — a per-test opt-in guard can't give that
    /// guarantee, and a prior incident (a real macOS Keychain-access popup
    /// firing during `cargo test`) showed per-test guards aren't reliably
    /// applied to every test that needs them.
    #[ctor::ctor]
    fn disable_real_keychain_for_tests() {
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    }

    /// Regression guard for the safety net itself — see the identical test
    /// in `scenery_core::auth::tests`.
    #[test]
    fn real_keychain_is_disabled_for_this_test_binary() {
        assert_eq!(
            std::env::var("SCENERY_DISABLE_KEYCHAIN").as_deref(),
            Ok("1"),
            "disable_real_keychain_for_tests' #[ctor] must run before any test in this binary"
        );
    }

    fn fake_login(state: &AppState, url: &str) {
        scenery_core::auth::save_tokens(state, url, "fake-access", "fake-refresh").unwrap();
    }

    fn empty_cache() -> UpdateCheckCache {
        Arc::new(Mutex::new(HashMap::new()))
    }

    #[test]
    fn the_authoring_tools_are_exposed_even_with_builtins_hidden() {
        let state_root = temp_root("authoring-default");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        // `build_tool_list_inner(.., expose_builtins = false, ..)` is the default surface.
        let tools = build_tool_list_inner(&state, &None, false, None);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        for n in crate::authoring_tools::TOOL_NAMES {
            assert!(
                names.contains(&n),
                "{n} must be on the default surface: {names:?}"
            );
        }
        assert!(
            !names.contains(&"scenery_list"),
            "other management tools stay hidden"
        );
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn mcp_catalog_and_request_are_on_the_default_surface_when_logged_in() {
        let state_root = temp_root("mcp-default");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = Some("https://registry.test".to_string());
        let names = |s: &AppState| -> Vec<String> {
            build_tool_list_inner(s, &url, false, None)
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        let before = names(&state);
        assert!(
            !before.iter().any(|n| n == "scenery_mcp_catalog"),
            "{before:?}"
        );
        auth::save_tokens(&state, "https://registry.test", "a", "r").unwrap();
        let after = names(&state);
        for n in ["scenery_mcp_catalog", "scenery_mcp_request"] {
            assert!(after.iter().any(|x| x == n), "{n} missing: {after:?}");
        }
        // the rest of MCP governance stays opt-in
        assert!(
            !after.iter().any(|n| n == "scenery_mcp_install"),
            "{after:?}"
        );
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn build_tool_list_includes_management_tools() {
        let state_root = temp_root("tool-list");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        fake_login(&state, &url);

        let tools = build_tool_list_with_builtins(&state, &Some(url));
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

        assert!(names.contains(&"scenery_list"));
        assert!(!names.contains(&"scenery_search"));
        assert!(names.contains(&"scenery_install"));
        assert!(names.contains(&"scenery_info"));
        assert!(names.contains(&"scenery_validate"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn build_tool_list_without_registry_omits_registry_tools() {
        let state_root = temp_root("tool-list-no-reg");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let tools = build_tool_list_with_builtins(&state, &None);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

        assert!(names.contains(&"scenery_list"));
        assert!(names.contains(&"scenery_validate"));
        assert!(names.contains(&"scenery_install"));
        assert!(!names.contains(&"scenery_logout"));
        for n in crate::remote_skills::TOOL_NAMES {
            assert!(!names.contains(&n), "{n} needs a registry");
        }

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn build_tool_list_logged_out_has_login_but_no_skill_tools() {
        let state_root = temp_root("tool-list-search-no-login");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        // No fake_login — user is not authenticated

        let tools = build_tool_list_with_builtins(&state, &Some(url));
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

        for n in crate::remote_skills::TOOL_NAMES {
            assert!(!names.contains(&n), "{n} requires sign-in");
        }
        assert!(
            names.contains(&"scenery_login"),
            "login should appear when not logged in"
        );
        assert!(
            !names.contains(&"scenery_logout"),
            "logout should not appear when not logged in"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn tool_list_includes_remote_skill_tools_when_logged_in_without_builtins_flag() {
        let state_root = temp_root("tool-list-remote-skills");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        fake_login(&state, &url);

        // expose_builtins = false: the default surface.
        let tools = build_tool_list_inner(&state, &Some(url), false, None);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        for n in ["search_skills", "load_skill", "install_skill"] {
            assert!(names.contains(&n), "{n} missing: {names:?}");
        }
        assert!(!names.contains(&"scenery_list"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn tool_list_excludes_scenery_search() {
        let state_root = temp_root("tool-list-no-scenery-search");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        fake_login(&state, &url);

        for expose in [false, true] {
            let tools = build_tool_list_inner(&state, &Some(url.clone()), expose, None);
            assert!(
                !tools.iter().any(|t| t.name == "scenery_search"),
                "scenery_search must be gone (expose_builtins={expose})"
            );
        }

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn install_skill_dispatch_forwards_and_returns_backend_content() {
        let state_root = temp_root("install-skill-dispatch");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        state.set_sync_state("device_id", "dev-123").unwrap();

        let mut server = mockito::Server::new();
        let url = server.url();
        fake_login(&state, &url);
        let mock = server
            .mock("POST", "/mcp")
            .match_header("authorization", "Bearer fake-access")
            .match_header("x-device-id", "dev-123")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "method": "tools/call",
                "params": {"name": "install_skill", "arguments": {"skill_ids": ["pdf-tools"]}}
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"- pdf-tools: queued v1.0.0"}],"isError":true}}"#,
            )
            .create();

        let policy = scenery_core::policy::MockPolicyClient::new();
        let result = handle_tool_call(
            "install_skill",
            &serde_json::json!({"skill_ids": ["pdf-tools"]}),
            &state,
            &policy,
            None,
            &Some(url),
            &empty_cache(),
            None,
            None,
        );
        mock.assert();
        assert_eq!(result.content[0].text, "- pdf-tools: queued v1.0.0");
        assert_eq!(result.is_error, Some(true), "isError is passed through");

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn login_exposed_without_builtins_when_logged_out() {
        // Regression: scenery_login must surface even when builtin management
        // tools are gated off (SCENERY_EXPOSE_BUILTIN_TOOLS unset), otherwise
        // a fresh unauthenticated runner exposes zero tools and cannot log in.
        let state_root = temp_root("tool-list-login-no-builtins");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();

        let tools = build_tool_list_inner(&state, &Some(url), false, None);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

        assert!(
            names.contains(&"scenery_login"),
            "login must appear when logged out even with builtins off: {names:?}"
        );
        assert!(
            !names.contains(&"scenery_list"),
            "builtin management tools must remain gated off: {names:?}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn build_tool_list_includes_installed_skill() {
        let state_root = temp_root("tool-list-skill");
        let skill_root = temp_root("tool-list-skill-bundle");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        let tools = build_tool_list_with_builtins(&state, &None);
        let skill_tool = tools.iter().find(|t| t.name == "test-skill");

        assert!(
            skill_tool.is_some(),
            "installed skill should appear as tool"
        );
        let tool = skill_tool.unwrap();
        assert!(
            tool.description
                .starts_with("A test skill for MCP testing (v0.1.0)"),
            "description should start with versioned desc, got: {}",
            tool.description
        );
        assert_eq!(tool.input_schema["type"], "object");
        assert!(tool.input_schema["properties"]["query"].is_object());

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    /// Claude Code loads governed skills natively from ~/.claude/skills, so
    /// listing them again as MCP tools makes each one appear twice. The tool
    /// is only left out when Claude Code's copy is really there and ours.
    #[test]
    fn build_tool_list_leaves_out_skills_claude_code_already_has() {
        let state_root = temp_root("tool-list-native");
        let skill_root = temp_root("tool-list-native-bundle");
        let claude_skills = temp_root("tool-list-native-claude");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();
        let url = Some("http://localhost:8000".to_string());
        let native_dir = Some(claude_skills.as_std_path());
        let lists_skill = |dir| {
            build_tool_list_inner(&state, &url, false, dir)
                .iter()
                .any(|t| t.name == "test-skill")
        };

        // No copy in ~/.claude/skills (push or link failed, or deleted): keep the tool.
        assert!(lists_skill(native_dir));

        // The user's own folder under that name is not the governed skill.
        let dir = claude_skills.join("test-skill");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "the user's own skill").unwrap();
        assert!(lists_skill(native_dir));

        // A forged marker file next to it proves nothing.
        fs::write(dir.join(crate::ownership::MANAGED_MARKER_FILENAME), "{}").unwrap();
        assert!(lists_skill(native_dir));

        // Scenery's copy is there: our DB row at this path matches its hash.
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at) VALUES (?1, 'skill', 'test-skill', ?2, 'now')",
            rusqlite::params![
                dir.as_str(),
                scenery_core::restore_journal::sha256_hex(b"the user's own skill")
            ],
        )
        .unwrap();
        assert!(!lists_skill(native_dir));
        assert!(build_tool_list_inner(&state, &url, false, native_dir)
            .iter()
            .any(|t| t.name == "scenery_login"));

        // Clients without native skills always get the tool.
        assert!(lists_skill(None));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(claude_skills.as_std_path());
    }

    #[test]
    fn only_claude_code_loads_skills_natively() {
        let init = |name: &str| serde_json::json!({"clientInfo": {"name": name, "version": "1"}});
        assert!(client_loads_native_skills(&init("claude-code")));
        assert!(!client_loads_native_skills(&init("cursor-vscode")));
        assert!(!client_loads_native_skills(&init("claude-ai")));
        assert!(!client_loads_native_skills(&serde_json::json!({})));
        // tools/list carries no clientInfo; the transport forwards it in _meta.
        assert!(client_loads_native_skills(&with_client_meta(
            serde_json::json!({}),
            "claude-code"
        )));
        assert!(!client_loads_native_skills(&with_client_meta(
            serde_json::json!({}),
            "windsurf"
        )));
    }

    #[test]
    fn handle_list_returns_installed_skills() {
        let state_root = temp_root("handle-list");
        let skill_root = temp_root("handle-list-skill");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        let result = handle_list(&state);
        assert!(result.is_error.is_none());
        let text = &result.content[0].text;
        assert!(
            text.contains("test-skill"),
            "should list test-skill, got: {text}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    #[test]
    fn handle_list_empty() {
        let state_root = temp_root("handle-list-empty");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let result = handle_list(&state);
        assert!(result.is_error.is_none());
        assert!(result.content[0].text.contains("No skills installed"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_install_requires_path_or_skill_id() {
        let state_root = temp_root("handle-install-no-id");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let result = handle_install(&serde_json::json!({}), &state);
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("path"));
        assert!(result.content[0].text.contains("install_skill"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_install_local_path() {
        let state_root = temp_root("handle-install-local");
        let skill_root = temp_root("handle-install-local-skill");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);

        let result = handle_install(&serde_json::json!({"path": skill_root.as_str()}), &state);
        assert!(
            result.is_error.is_none(),
            "got: {:?}",
            result.content[0].text
        );
        assert!(result.content[0].text.contains("test-skill"));
        assert!(result.content[0].text.contains("0.1.0"));

        let list_result = handle_list(&state);
        assert!(list_result.content[0].text.contains("test-skill"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    #[test]
    fn handle_info_not_installed() {
        let state_root = temp_root("handle-info-missing");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let result = handle_info(&serde_json::json!({"skill_id": "ghost"}), &state);
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("not installed"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    #[test]
    fn handle_info_returns_skill_details() {
        let state_root = temp_root("handle-info-ok");
        let skill_root = temp_root("handle-info-ok-skill");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        let result = handle_info(&serde_json::json!({"skill_id": "test-skill"}), &state);
        assert!(result.is_error.is_none());
        let text = &result.content[0].text;
        assert!(text.contains("test-skill"), "got: {text}");
        assert!(text.contains("Test Skill"), "got: {text}");

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    #[test]
    fn handle_validate_validates_bundle() {
        let skill_root = temp_root("handle-validate-skill");
        write_test_skill(&skill_root);

        let result = handle_validate(&serde_json::json!({"path": skill_root.as_str()}));
        assert!(result.is_error.is_none());
        let text = &result.content[0].text;
        assert!(text.contains("all_passed"), "got: {text}");

        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    #[test]
    fn handle_validate_requires_path() {
        let result = handle_validate(&serde_json::json!({}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("path"));
    }

    #[test]
    fn handle_login_already_authenticated_returns_success_without_new_flow() {
        let state_root = temp_root("handle-login-already-authed");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        fake_login(&state, &url);

        let result = handle_login(
            &serde_json::json!({"registry_url": url}),
            &state,
            &None,
            None,
        );
        // Should succeed without starting an OAuth flow
        assert_eq!(result.is_error, None);
        assert!(result.content[0].text.contains("Already logged in"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_login_no_registry_url() {
        let state_root = temp_root("handle-login-no-url");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let result = handle_login(&serde_json::json!({}), &state, &None, None);
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("registry"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    // ── R1: device registration on the scenery_login MCP-tool path ───────
    //
    // These exercise `handle_login_with_oauth`'s `backend_registry` hook: a
    // successful PKCE completion must fire `TokensSavedHook::on_tokens_saved`
    // exactly once, and the "already logged in" short-circuit also fires
    // it (mirrors the CLI's idempotent `auth/reload` behavior, but this test
    // only needs to prove the tool path *reaches* the hook — idempotency of
    // repeated `ensure_started` calls is the daemon-side `SyncController`'s
    // own contract, already covered elsewhere).

    /// Always resolves immediately with a fixed code, regardless of the
    /// `state` value passed in — good enough for driving the background task
    /// deterministically in a test.
    struct ImmediateCodeSubscriber;

    impl crate::oauth::OAuthSubscriber for ImmediateCodeSubscriber {
        fn wait_for_code(
            &self,
            _state: String,
            _timeout_secs: u64,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send>> {
            Box::pin(async { Some("test-auth-code".to_string()) })
        }
    }

    /// Counts invocations and wakes a `Notify` so the test can await
    /// completion of the background task instead of polling with a sleep.
    struct SpyHook {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        notify: Arc<tokio::sync::Notify>,
    }

    impl crate::aggregator::TokensSavedHook for SpyHook {
        fn on_tokens_saved(
            &self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            let calls = Arc::clone(&self.calls);
            let notify = Arc::clone(&self.notify);
            Box::pin(async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                notify.notify_one();
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn login_with_oauth_triggers_device_registration_hook_exactly_once() {
        use mockito::Server;

        let state_root = temp_root("login-hook-fires");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        // `Server::new()` (sync) spins up its own blocking runtime internally
        // and panics with "Cannot start a runtime from within a runtime" when
        // called from inside a `#[tokio::test]`. Use the async constructor —
        // this test needs `#[tokio::test]` regardless, since it awaits the
        // background task's completion signal below.
        let mut server = Server::new_async().await;
        let _mock = server
            .mock("POST", "/portal/auth/cli/token")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"access_token":"acc","refresh_token":"ref","token_type":"bearer"}"#)
            .create_async()
            .await;
        let registry_url = Some(server.url());

        let registry = BackendRegistry::new();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let notify = Arc::new(tokio::sync::Notify::new());
        registry.set_tokens_saved_hook(Arc::new(SpyHook {
            calls: Arc::clone(&calls),
            notify: Arc::clone(&notify),
        }));

        let oauth_ctx = crate::oauth::OAuthContext {
            listener_port: 39127,
            subscriber: Arc::new(ImmediateCodeSubscriber),
        };

        // Production only ever calls `handle_login_with_oauth` from inside a
        // `tokio::task::spawn_blocking` closure (see `RealBackend::call_tool`'s
        // `scenery_login` intercept and the `handle_tool_call` dispatch it
        // shares with every other management tool, both in backend.rs) —
        // required because the function constructs a blocking
        // `reqwest::blocking::Client`. Mirror that here rather than calling it
        // directly on the test's own async task.
        let task_state = state.clone();
        let task_registry_url = registry_url.clone();
        let result = tokio::task::spawn_blocking(move || {
            handle_login_with_oauth(
                &serde_json::json!({}),
                &task_state,
                &task_registry_url,
                Some(&oauth_ctx),
                Some(&registry),
            )
        })
        .await
        .expect("handle_login_with_oauth should not panic");
        assert_ne!(result.is_error, Some(true), "initiation should succeed");

        tokio::time::timeout(std::time::Duration::from_secs(5), notify.notified())
            .await
            .expect("hook should fire once the background task saves tokens");

        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "hook must fire exactly once"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[tokio::test]
    async fn login_with_oauth_already_logged_in_kicks_sync_without_new_flow() {
        let state_root = temp_root("login-hook-short-circuit");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let registry_url = Some("http://localhost:1".to_string());
        fake_login(&state, registry_url.as_ref().unwrap());

        let registry = BackendRegistry::new();
        let notify = Arc::new(tokio::sync::Notify::new());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        registry.set_tokens_saved_hook(Arc::new(SpyHook {
            calls: Arc::clone(&calls),
            notify: Arc::clone(&notify),
        }));

        let oauth_ctx = crate::oauth::OAuthContext {
            listener_port: 39127,
            subscriber: Arc::new(ImmediateCodeSubscriber),
        };

        // See the matching comment in the "fires exactly once" test above:
        // mirror production's spawn_blocking call site.
        let task_state = state.clone();
        let task_registry_url = registry_url.clone();
        let result = tokio::task::spawn_blocking(move || {
            handle_login_with_oauth(
                &serde_json::json!({}),
                &task_state,
                &task_registry_url,
                Some(&oauth_ctx),
                Some(&registry),
            )
        })
        .await
        .expect("handle_login_with_oauth should not panic");
        assert_ne!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("Already logged in"));

        // No OAuth flow was started, but the daemon is asked once to start
        // sync if it is not running (the hook is idempotent daemon-side).
        tokio::time::timeout(std::time::Duration::from_secs(5), notify.notified())
            .await
            .expect("already-logged-in login must kick sync via the hook");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(result.content[0].text.contains("syncing"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_logout_no_registry_url() {
        let state_root = temp_root("handle-logout-no-url");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let result = handle_logout(&state, &None);
        assert_eq!(result.is_error, Some(true));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_logout_clears_tokens() {
        let state_root = temp_root("handle-logout-ok");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let url = "http://localhost:8000".to_string();
        fake_login(&state, &url);

        let result = handle_logout(&state, &Some(url.clone()));
        assert!(result.is_error.is_none());

        // Tokens should be gone
        let tokens = scenery_core::auth::load_tokens(&state, &url).unwrap();
        assert!(tokens.is_none());

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_mcp_catalog_requires_registry() {
        let state_root = temp_root("mcp-catalog-no-url");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let result = handle_mcp_catalog(&state, &None);
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("registry"));
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_mcp_request_requires_server_name() {
        let state_root = temp_root("mcp-request-no-name");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let result = handle_mcp_request(
            &serde_json::json!({}),
            &state,
            &Some("http://localhost:8000".to_string()),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("server_name"));
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_mcp_uninstall_requires_server_name() {
        let result = handle_mcp_uninstall(
            &serde_json::json!({}),
            &Some("http://localhost:8000".to_string()),
            None,
        );
        // No aggregator provided — returns aggregator error first
        assert_eq!(result.is_error, Some(true));
    }

    #[test]
    fn handle_mcp_uninstall_unknown_server() {
        let registry = BackendRegistry::new();
        let result = handle_mcp_uninstall(
            &serde_json::json!({"server_name": "nonexistent"}),
            &Some("http://localhost:8000".to_string()),
            Some(&registry),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("No active MCP server"));
    }

    // ── parse_import_action unit tests ────────────────────────────────────────

    #[test]
    fn parse_import_action_accepts_preview() {
        let args = serde_json::json!({"action": "preview"});
        assert_eq!(parse_import_action(&args).unwrap(), ImportAction::Preview);
    }

    #[test]
    fn parse_import_action_accepts_submit() {
        let args = serde_json::json!({"action": "submit"});
        assert_eq!(parse_import_action(&args).unwrap(), ImportAction::Submit);
    }

    #[test]
    fn parse_import_action_rejects_unknown_value() {
        let args = serde_json::json!({"action": "confirm"});
        let err = parse_import_action(&args).unwrap_err();
        assert_eq!(err.is_error, Some(true));
        assert!(err.content[0].text.contains("Invalid action"));
        assert!(err.content[0].text.contains("preview"));
        assert!(err.content[0].text.contains("submit"));
    }

    #[test]
    fn parse_import_action_errors_when_missing() {
        let args = serde_json::json!({"input": "some-package"});
        let err = parse_import_action(&args).unwrap_err();
        assert_eq!(err.is_error, Some(true));
        assert!(err.content[0].text.contains("action"));
    }

    // ── handle_import integration tests ───────────────────────────────────────

    #[test]
    fn handle_import_requires_input() {
        let state_root = temp_root("import-no-input");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let result = handle_import(
            &serde_json::json!({"action": "preview"}),
            &state,
            &Some("http://localhost:8000".to_string()),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("input"));
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_requires_action() {
        let state_root = temp_root("import-no-action");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        fake_login(&state, "http://localhost:8000");
        let result = handle_import(
            &serde_json::json!({"input": "some-package"}),
            &state,
            &Some("http://localhost:8000".to_string()),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("action"));
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_no_registry() {
        let state_root = temp_root("import-no-reg");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let result = handle_import(
            &serde_json::json!({"input": "some-package", "action": "preview"}),
            &state,
            &None,
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("registry"));
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_preview_requires_auth() {
        let state_root = temp_root("import-preview-no-auth");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        // No fake_login — user is not authenticated
        let result = handle_import(
            &serde_json::json!({"input": "@modelcontextprotocol/server-slack", "action": "preview"}),
            &state,
            &Some("http://localhost:8000".to_string()),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(
            result.content[0].text.contains("login") || result.content[0].text.contains("auth"),
            "expected auth error, got: {}",
            result.content[0].text
        );
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_submit_requires_auth() {
        let state_root = temp_root("import-submit-no-auth");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        // No fake_login — user is not authenticated
        let result = handle_import(
            &serde_json::json!({"input": "@modelcontextprotocol/server-slack", "action": "submit"}),
            &state,
            &Some("http://localhost:8000".to_string()),
        );
        assert_eq!(result.is_error, Some(true));
        assert!(
            result.content[0].text.contains("login") || result.content[0].text.contains("auth"),
            "expected auth error, got: {}",
            result.content[0].text
        );
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_preview_skill_formats_output() {
        use mockito::Server;

        let state_root = temp_root("import-preview-skill-ok");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let mut server = Server::new();
        let url = server.url();
        fake_login(&state, &url);

        let _mock = server
            .mock("POST", "/portal/import/preview")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "skill",
                    "skill_id": "contract-compare",
                    "name": "Contract Compare",
                    "version": "0.3.0",
                    "publisher": "acme-corp",
                    "description": "Compare two contracts side by side.",
                    "license": "MIT"
                }"#,
            )
            .create();

        let result = handle_import(
            &serde_json::json!({
                "input": "https://github.com/acme/contract-compare",
                "action": "preview"
            }),
            &state,
            &Some(url),
        );

        assert_eq!(
            result.is_error, None,
            "expected success, got: {}",
            result.content[0].text
        );
        let text = &result.content[0].text;
        assert!(text.contains("Contract Compare"), "got: {text}");
        assert!(text.contains("0.3.0"), "got: {text}");
        assert!(text.contains("acme-corp"), "got: {text}");
        assert!(
            text.contains("submit"),
            "preview should suggest submit step, got: {text}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_preview_mcp_server_formats_output() {
        use mockito::Server;

        let state_root = temp_root("import-preview-mcp-ok");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let mut server = Server::new();
        let url = server.url();
        fake_login(&state, &url);

        let _mock = server
            .mock("POST", "/portal/import/preview")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "mcp_server",
                    "package_name": "@modelcontextprotocol/server-slack",
                    "description": "Slack integration for MCP.",
                    "latest_version": "1.2.0",
                    "license": "Apache-2.0",
                    "keywords": ["slack", "messaging"],
                    "already_in_catalog": false,
                    "approval_mode": "strict"
                }"#,
            )
            .create();

        let result = handle_import(
            &serde_json::json!({
                "input": "@modelcontextprotocol/server-slack",
                "action": "preview"
            }),
            &state,
            &Some(url),
        );

        assert_eq!(
            result.is_error, None,
            "expected success, got: {}",
            result.content[0].text
        );
        let text = &result.content[0].text;
        assert!(
            text.contains("@modelcontextprotocol/server-slack"),
            "got: {text}"
        );
        assert!(text.contains("strict"), "got: {text}");
        assert!(
            text.contains("submit"),
            "preview should suggest submit step, got: {text}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_submit_mcp_server_approved() {
        use mockito::Server;

        let state_root = temp_root("import-submit-mcp-approved");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let mut server = Server::new();
        let url = server.url();
        fake_login(&state, &url);

        let _mock = server
            .mock("POST", "/portal/import/submit")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "mcp_server",
                    "request_id": "req-abc-123",
                    "server_name": "Slack MCP",
                    "package_source": "@modelcontextprotocol/server-slack",
                    "status": "approved",
                    "approval_mode": "trust"
                }"#,
            )
            .create();

        let result = handle_import(
            &serde_json::json!({
                "input": "@modelcontextprotocol/server-slack",
                "action": "submit"
            }),
            &state,
            &Some(url),
        );

        assert_eq!(
            result.is_error, None,
            "expected success, got: {}",
            result.content[0].text
        );
        let text = &result.content[0].text;
        assert!(text.contains("Slack MCP"), "got: {text}");
        assert!(text.contains("approved"), "got: {text}");
        assert!(
            text.contains("catalog"),
            "approved result should mention catalog, got: {text}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_submit_mcp_server_pending() {
        use mockito::Server;

        let state_root = temp_root("import-submit-mcp-pending");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let mut server = Server::new();
        let url = server.url();
        fake_login(&state, &url);

        let _mock = server
            .mock("POST", "/portal/import/submit")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "mcp_server",
                    "request_id": "req-xyz-789",
                    "server_name": "Custom MCP",
                    "package_source": "my-org/custom-mcp",
                    "status": "pending",
                    "approval_mode": "strict"
                }"#,
            )
            .create();

        let result = handle_import(
            &serde_json::json!({
                "input": "my-org/custom-mcp",
                "action": "submit"
            }),
            &state,
            &Some(url),
        );

        assert_eq!(
            result.is_error, None,
            "expected success, got: {}",
            result.content[0].text
        );
        let text = &result.content[0].text;
        assert!(text.contains("pending"), "got: {text}");
        assert!(
            text.contains("review"),
            "pending result should mention review, got: {text}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_import_submit_skill_ok() {
        use mockito::Server;

        let state_root = temp_root("import-submit-skill-ok");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let mut server = Server::new();
        let url = server.url();
        fake_login(&state, &url);

        let _mock = server
            .mock("POST", "/portal/import/submit")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "skill",
                    "skill_id": "contract-compare",
                    "version": "0.3.0",
                    "review_status": "approved",
                    "is_published": true,
                    "source_url": "https://github.com/acme/contract-compare"
                }"#,
            )
            .create();

        let result = handle_import(
            &serde_json::json!({
                "input": "https://github.com/acme/contract-compare",
                "action": "submit"
            }),
            &state,
            &Some(url),
        );

        assert_eq!(
            result.is_error, None,
            "expected success, got: {}",
            result.content[0].text
        );
        let text = &result.content[0].text;
        assert!(text.contains("contract-compare"), "got: {text}");
        assert!(text.contains("0.3.0"), "got: {text}");

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn handle_info_refuses_a_deactivated_skill() {
        let state_root = temp_root("info-deactivated");
        let skill_root = temp_root("info-deactivated-bundle");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();
        let args = serde_json::json!({"skill_id": "test-skill"});
        assert_eq!(handle_info(&args, &state).is_error, None);

        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "UPDATE installed_skills SET deactivated = 1 WHERE skill_id = 'test-skill'",
            [],
        )
        .unwrap();
        let result = handle_info(&args, &state);
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("deactivated"));

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    #[test]
    fn handle_skill_run_deactivated_skill() {
        let state_root = temp_root("skill-run-deactivated");
        let skill_root = temp_root("skill-run-deactivated-bundle");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        // Mark the skill as deactivated
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "UPDATE installed_skills SET current_status = 'deactivated' WHERE skill_id = ?1",
            ["test-skill"],
        )
        .unwrap();

        let policy = scenery_core::policy::MockPolicyClient::new();
        let mut model_source_out = None;
        let result = handle_skill_run(
            "test-skill",
            &serde_json::json!({"query": "test"}),
            &state,
            &policy,
            None,
            &empty_cache(),
            None,
            &mut model_source_out,
        );
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("deactivated"));
        assert_eq!(
            model_source_out, None,
            "deactivated skill never reaches run_skill, so no model_source should be set"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    // Windows: AI-client config locations and files differ on Windows (Clients plan).
    #[cfg(unix)]
    /// Task 9: the `tool_called` audit event buffered for a skill run must
    /// carry `model_source` so IT can see `local:*` rows even when the
    /// gateway (which normally logs the inference tier) is bypassed under
    /// the Block Third-Party Inference policy.
    #[test]
    fn tool_called_audit_event_includes_model_source_for_llm_skill() {
        use scenery_core::model::MockModelClient;

        let state_root = temp_root("tool-called-model-source");
        let skill_root = temp_root("tool-called-model-source-bundle");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        write_test_skill(&skill_root);
        let pkg = SkillPackage::load_from_dir(&skill_root).unwrap();
        install_unpacked_skill(&state, &pkg, InstallMode::Copy).unwrap();

        let policy = scenery_core::policy::MockPolicyClient::new();
        // MockModelClient reports ModelSource::Local("mock-model") — see
        // scenery-core/src/model.rs.
        let model = MockModelClient::new("mock response");

        let result = handle_tool_call(
            "test-skill",
            &serde_json::json!({"query": "test"}),
            &state,
            &policy,
            Some(&model),
            &None,
            &empty_cache(),
            None,
            None,
        );
        assert!(
            result.is_error.is_none() || result.is_error == Some(false),
            "expected success, got: {}",
            result.content[0].text
        );

        // The buffered tool_called event should carry model_source in its
        // metadata JSON.
        let conn = Connection::open(&state.db_path).unwrap();
        let event_json: String = conn
            .query_row(
                "SELECT event_json FROM mcp_audit_buffer ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let event: serde_json::Value = serde_json::from_str(&event_json).unwrap();
        assert_eq!(event["event_type"], "tool_called");
        assert_eq!(
            event["metadata"]["model_source"], "local:mock-model",
            "expected model_source in tool_called audit metadata, got: {event}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
        let _ = scenery_core::fs_retry::remove_dir_all(skill_root.as_std_path());
    }

    /// Non-skill tool calls (no RunResult exists) must not fabricate a
    /// model_source in the audit metadata.
    #[test]
    fn tool_called_audit_event_omits_model_source_for_non_skill_tool() {
        let state_root = temp_root("tool-called-no-model-source");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let policy = scenery_core::policy::MockPolicyClient::new();

        let result = handle_tool_call(
            "scenery_validate",
            &serde_json::json!({}),
            &state,
            &policy,
            None,
            &None,
            &empty_cache(),
            None,
            None,
        );
        // scenery_validate with no args is expected to error, but the
        // audit event should still be buffered without a fabricated
        // model_source.
        let _ = result;

        let conn = Connection::open(&state.db_path).unwrap();
        let event_json: String = conn
            .query_row(
                "SELECT event_json FROM mcp_audit_buffer ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let event: serde_json::Value = serde_json::from_str(&event_json).unwrap();
        assert_eq!(event["event_type"], "tool_called");
        assert!(
            event["metadata"].is_null() || event["metadata"].get("model_source").is_none(),
            "non-skill tool call should not fabricate model_source, got: {event}"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    // ── plugin export/import tool handler tests ───────────────────────────────

    #[test]
    fn handle_plugin_export_requires_path() {
        let result = handle_plugin_export(&serde_json::json!({"format": "mcpb"}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("path"));
    }

    #[test]
    fn handle_plugin_export_requires_format() {
        let result = handle_plugin_export(&serde_json::json!({"path": "/some/plugin"}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("format"));
    }

    #[test]
    fn handle_plugin_export_rejects_unknown_format() {
        let result =
            handle_plugin_export(&serde_json::json!({"path": "/some/plugin", "format": "tarball"}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("Unsupported format"));
    }

    #[test]
    fn handle_plugin_import_requires_path() {
        let result = handle_plugin_import(&serde_json::json!({}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].text.contains("path"));
    }

    #[test]
    fn handle_plugin_import_unknown_format() {
        let root = temp_root("pi-unknown");
        fs::create_dir_all(&root).unwrap();
        // A plain directory with no recognized format markers
        let result = handle_plugin_import(&serde_json::json!({"path": root.to_string()}));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0]
            .text
            .contains("Could not detect plugin format"));
        let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Every file under `dir`, relative, with `/` separators, sorted.
    fn files_under(dir: &std::path::Path) -> Vec<String> {
        fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else {
                    let rel = p.strip_prefix(base).unwrap();
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    /// The answer carries no home folder beyond the paths the caller passed.
    fn assert_no_home_path(answer: &str, caller_paths: &[&str]) {
        let mut rest = answer.replace('\\', "/");
        for p in caller_paths {
            rest = rest.replace(&p.replace('\\', "/"), "");
        }
        let mut checked = false;
        for var in ["HOME", "USERPROFILE"] {
            if let Ok(h) = std::env::var(var) {
                let h = h.replace('\\', "/");
                if !h.is_empty() {
                    checked = true;
                    assert!(!rest.contains(&h), "answer names the home folder: {answer}");
                }
            }
        }
        assert!(
            checked,
            "no HOME or USERPROFILE to check the answer against"
        );
    }

    /// The plugin tools run on every platform: output lands only under
    /// `output_dir`, the source folder is not changed, and the answer names
    /// no home path of its own.
    #[test]
    fn plugin_export_and_import_tools_write_only_under_output_dir() {
        let root = temp_root("plugin-tools-run");
        let plugin = root.join("src-plugin");
        let skill = plugin.join("skills").join("my-skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: My Skill\ndescription: A test skill.\nlicense: MIT\n---\n\nDo the thing.\n",
        )
        .unwrap();
        fs::write(
            plugin.join("plugin.json"),
            r#"{"schema_version": "1.0", "id": "run-export", "name": "Run Export",
                "version": "0.1.0", "publisher": "test-publisher",
                "description": "A test plugin", "category": "testing", "tags": ["test"],
                "mcp_servers": [{"name": "my-server", "package_source": "npx -y @test/mcp-server"}],
                "skills": [{"path": "./skills/my-skill"}]}"#,
        )
        .unwrap();
        let src_before = files_under(plugin.as_std_path());
        let state = AppState::bootstrap_in(root.join("state")).unwrap();
        let policy = scenery_core::policy::MockPolicyClient::new();
        let call = |name: &str, args: serde_json::Value| {
            handle_tool_call(
                name,
                &args,
                &state,
                &policy,
                None,
                &None,
                &empty_cache(),
                None,
                None,
            )
        };

        // Export, both formats, each into its own folder.
        let mut outs = Vec::new();
        for format in ["claude-code", "mcpb"] {
            let out = root.join(format!("out-{format}"));
            fs::create_dir_all(&out).unwrap();
            let r = call(
                "scenery_plugin_export",
                serde_json::json!({"path": plugin.as_str(), "format": format, "output_dir": out.as_str()}),
            );
            let text = r.content[0].text.clone();
            assert_ne!(r.is_error, Some(true), "{format}: {text}");
            assert!(
                !text.contains(scenery_core::platform::WINDOWS_NOT_READY),
                "{format}: {text}"
            );
            assert_no_home_path(&text, &[plugin.as_str(), out.as_str()]);
            let written = files_under(out.as_std_path());
            assert!(!written.is_empty(), "{format} wrote nothing");
            for f in &written {
                assert!(
                    !f.starts_with('/') && !f.contains(':') && !f.contains(".."),
                    "{format}: odd entry {f}"
                );
            }
            outs.push((format, out, written));
        }
        assert_eq!(files_under(plugin.as_std_path()), src_before);

        let mcpb = fs::read_dir(&outs[1].1)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "mcpb"))
            .expect("an .mcpb file");

        // Import both products back, each into a fresh folder.
        let claude_dir = outs[0].1.join("run-export");
        let mut sources = vec![claude_dir.clone()];
        if !claude_dir.join(".claude-plugin").exists() {
            // Export names its folder itself; take the one folder it made.
            let only = fs::read_dir(&outs[0].1)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.is_dir())
                .expect("an exported plugin folder");
            sources = vec![camino::Utf8PathBuf::from_path_buf(only).unwrap()];
        }
        sources.push(camino::Utf8PathBuf::from_path_buf(mcpb).unwrap());
        for (i, src) in sources.iter().enumerate() {
            let imp = root.join(format!("imp-{i}"));
            fs::create_dir_all(&imp).unwrap();
            let before = files_under(src.as_std_path().parent().unwrap());
            let r = call(
                "scenery_plugin_import",
                serde_json::json!({"path": src.as_str(), "output_dir": imp.as_str()}),
            );
            let text = r.content[0].text.clone();
            assert_ne!(r.is_error, Some(true), "{src}: {text}");
            assert!(
                !text.contains(scenery_core::platform::WINDOWS_NOT_READY),
                "{text}"
            );
            assert_no_home_path(&text, &[src.as_str(), imp.as_str()]);
            let written = files_under(imp.as_std_path());
            assert!(!written.is_empty(), "import {i} wrote nothing");
            assert_eq!(files_under(src.as_std_path().parent().unwrap()), before);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn skill_tools_run_and_mcp_tools_stay_held() {
        let root = temp_root("skill-tools-run");
        let state = AppState::bootstrap_in(root.join("state")).unwrap();
        let policy = scenery_core::policy::MockPolicyClient::new();
        let call = |name: &str, args: serde_json::Value| {
            handle_tool_call(
                name,
                &args,
                &state,
                &policy,
                None,
                &None,
                &empty_cache(),
                None,
                None,
            )
        };
        for name in [
            "scenery_install",
            "scenery_uninstall",
            "scenery_update",
            "scenery_author",
            "scenery_author_confirm",
            "scenery_plugin_export",
            "scenery_plugin_import",
        ] {
            let r = call(name, serde_json::json!({}));
            assert_eq!(r.is_error, Some(true), "{name}");
            assert!(
                !r.content[0]
                    .text
                    .contains(scenery_core::platform::WINDOWS_NOT_READY),
                "{name} is held: {}",
                r.content[0].text
            );
        }
        for name in ["scenery_mcp_install", "scenery_mcp_uninstall"] {
            let r = call(name, serde_json::json!({}));
            assert_eq!(r.is_error, Some(true), "{name}");
            assert!(
                r.content[0]
                    .text
                    .contains(scenery_core::platform::WINDOWS_NOT_READY),
                "{name}: {}",
                r.content[0].text
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_tool_list_includes_plugin_tools() {
        let state_root = temp_root("tool-list-plugin");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let tools = build_tool_list_with_builtins(&state, &None);
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(
            names.contains(&"scenery_plugin_export"),
            "tool list should include scenery_plugin_export"
        );
        assert!(
            names.contains(&"scenery_plugin_import"),
            "tool list should include scenery_plugin_import"
        );
        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    // ── RAT1-B: rating prompt and capture ─────────────────────────────────────

    fn make_rating_state() -> RatingState {
        Arc::new(Mutex::new(None))
    }

    #[test]
    fn extract_rating_reply_detects_thumbs_up() {
        let args = serde_json::json!({"message": "thumbs up"});
        assert_eq!(extract_rating_reply(&args), Some("up"));
    }

    #[test]
    fn extract_rating_reply_detects_thumbs_down_case_insensitive() {
        let args = serde_json::json!({"message": "THUMBS DOWN please"});
        assert_eq!(extract_rating_reply(&args), Some("down"));
    }

    #[test]
    fn extract_rating_reply_checks_rating_reply_key_first() {
        let args = serde_json::json!({"_rating_reply": "thumbs up", "other": "thumbs down"});
        assert_eq!(extract_rating_reply(&args), Some("up"));
    }

    #[test]
    fn extract_rating_reply_returns_none_for_unrelated_args() {
        let args = serde_json::json!({"query": "summarize this document"});
        assert_eq!(extract_rating_reply(&args), None);
    }

    #[test]
    fn should_prompt_for_rating_triggers_at_3_then_every_5() {
        use scenery_core::ratings::should_prompt_for_rating;
        assert!(!should_prompt_for_rating(1));
        assert!(!should_prompt_for_rating(2));
        assert!(should_prompt_for_rating(3));
        assert!(!should_prompt_for_rating(4));
        assert!(!should_prompt_for_rating(7));
        assert!(should_prompt_for_rating(8));
        assert!(should_prompt_for_rating(13));
        assert!(should_prompt_for_rating(18));
    }

    #[test]
    fn rating_prompt_appended_on_3rd_successful_execution() {
        use rusqlite::Connection;
        use scenery_core::ratings::increment_execution_count;

        let state_root = temp_root("rat1b-prompt");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let rs = make_rating_state();

        // Pre-seed count to 2 so the next call makes it 3.
        let conn = Connection::open(&state.db_path).unwrap();
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        drop(conn);

        let suffix = maybe_rating_prompt(&state, "my-skill", "1.0.0", Some(&rs));
        assert!(
            suffix.contains("thumbs up") || suffix.contains("thumbs down"),
            "prompt suffix should contain rating text: {suffix:?}"
        );

        // Pending state should now be set.
        let guard = rs.lock().unwrap();
        assert_eq!(
            guard.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            Some(("my-skill", "1.0.0"))
        );
        drop(guard);

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn rating_not_appended_when_no_rating_state() {
        use rusqlite::Connection;
        use scenery_core::ratings::increment_execution_count;

        let state_root = temp_root("rat1b-no-rs");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();

        let conn = Connection::open(&state.db_path).unwrap();
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        drop(conn);

        let suffix = maybe_rating_prompt(&state, "my-skill", "1.0.0", None);
        assert!(suffix.is_empty(), "no rating state → no prompt suffix");

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn rating_reply_captured_and_state_cleared() {
        use rusqlite::Connection;
        use scenery_core::ratings::get_unsynced_ratings;

        let state_root = temp_root("rat1b-capture");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let rs = make_rating_state();

        // Set a pending rating prompt manually.
        {
            let mut guard = rs.lock().unwrap();
            *guard = Some(("cool-skill".to_string(), "2.0.0".to_string()));
        }

        let policy = scenery_core::policy::MockPolicyClient::new();
        let result = handle_tool_call(
            "scenery_list",
            &serde_json::json!({"_rating_reply": "thumbs up"}),
            &state,
            &policy,
            None,
            &None,
            &empty_cache(),
            None,
            Some(&rs),
        );

        assert!(result.is_error.is_none() || result.is_error == Some(false));
        assert!(result.content[0].text.contains("thumbs up"));

        // Pending state should be cleared.
        let guard = rs.lock().unwrap();
        assert!(
            guard.is_none(),
            "pending rating should be cleared after capture"
        );
        drop(guard);

        // Rating should be recorded in SQLite.
        let conn = Connection::open(&state.db_path).unwrap();
        let ratings = get_unsynced_ratings(&conn).unwrap();
        assert_eq!(ratings.len(), 1);
        assert_eq!(ratings[0].skill_id, "cool-skill");
        assert_eq!(ratings[0].version, "2.0.0");
        assert_eq!(ratings[0].rating, "up");

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }

    #[test]
    fn rating_prompt_skipped_when_already_rated() {
        use rusqlite::Connection;
        use scenery_core::ratings::{increment_execution_count, record_rating};

        let state_root = temp_root("rat1b-skip");
        let state = AppState::bootstrap_in(state_root.clone()).unwrap();
        let rs = make_rating_state();

        let conn = Connection::open(&state.db_path).unwrap();
        // Seed count to 2 and record an existing rating.
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        increment_execution_count(&conn, "my-skill", "1.0.0").unwrap();
        record_rating(&conn, "my-skill", "1.0.0", "up").unwrap();
        drop(conn);

        let suffix = maybe_rating_prompt(&state, "my-skill", "1.0.0", Some(&rs));
        assert!(
            suffix.is_empty(),
            "prompt should be skipped when already rated"
        );

        let guard = rs.lock().unwrap();
        assert!(
            guard.is_none(),
            "pending state should not be set when skipped"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(state_root.as_std_path());
    }
}
