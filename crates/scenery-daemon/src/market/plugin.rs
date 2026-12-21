//! A client-neutral description of one repo plugin, and the exact set of
//! files a plugin install would materialise. Everything here reads the
//! snapshot only (`plugin_hash`, `plugin_check`) or writes to a folder the
//! caller names (`materialise`); describing and hashing write nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use scenery_core::basic_check::{check_files, CheckResult, MAX_FILES_PER_ITEM};
use scenery_core::safe_path::validate_single_component;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::adapters::config_parts::CURSOR_HOOK_EVENTS;
use super::catalog::{join_rel, normalise_folder, read_json_capped, CatalogItem};
use super::store::StoredSource;

const PLUGIN_FILE: &str = ".claude-plugin/plugin.json";
const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
/// Component fields of an entry or `plugin.json` that name paths or inline data.
const COMPONENT_KEYS: [&str; 5] = ["commands", "agents", "hooks", "mcpServers", "lspServers"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginDescription {
    pub item_id: String,
    pub name: String,
    pub description: Option<String>,
    /// Never empty: the plugin's own version, else a prefix of the plugin hash.
    pub version: String,
    pub repo: String,
    pub commit: String,
    /// Repo-relative plugin folder, "" = repo root.
    pub folder: String,
    pub skills: Vec<SkillPart>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    /// The `.md` file behind each of `commands` (same stems, same order).
    #[serde(default)]
    pub command_files: Vec<FilePart>,
    /// The `.md` file behind each of `agents`.
    #[serde(default)]
    pub agent_files: Vec<FilePart>,
    /// Stems of further `.md` files (in another folder) whose stem is already
    /// in `commands` / `agents`: listed as skipped parts, never translated.
    #[serde(default)]
    pub command_dupes: Vec<String>,
    #[serde(default)]
    pub agent_dupes: Vec<String>,
    pub hooks: Vec<HookPart>,
    pub mcp_servers: Vec<McpPart>,
    /// Name and command line, like `mcp_servers` (the environment is never
    /// included).
    pub lsp_servers: Vec<McpPart>,
    /// Other things the plugin runs or changes in Claude Code that no other
    /// list shows: `bin/` programs, monitors, workflows, output styles, hook
    /// modules, MCP bundles and hooks written in skill or command frontmatter.
    pub also_runs: Vec<AlsoRuns>,
    /// Which of "claude", "codex", "cursor", "gemini" the plugin ships.
    pub manifests: Vec<String>,
    /// The marketplace entry's component fields, verbatim. Never serialised:
    /// inline server definitions can hold secrets. Re-read from the snapshot.
    #[serde(skip)]
    pub entry: Map<String, Value>,
    /// The whole config of each MCP server, same names and order as
    /// `mcp_servers` (the last declaration of a name wins, as in Claude Code's
    /// docs). Never serialised (it can hold secrets): re-read from the snapshot.
    #[serde(skip)]
    pub mcp_defs: Vec<McpDef>,
    /// Where each client's hook definitions come from. Never serialised.
    #[serde(skip)]
    pub hook_sources: Vec<HookSource>,
    /// Repo-relative files the materialised tree holds, sorted.
    pub files: Vec<String>,
    /// What of the definition could not be read: an item of a `hooks`,
    /// `mcpServers` or `lspServers` list that is neither a path nor an inline
    /// definition, or such a field that is neither. The check is then
    /// `incomplete` and Claude Code, which loads the definition whole, is
    /// blocked (`definition_unreadable`). Absent when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillPart {
    /// The install name.
    pub name: String,
    /// Repo-relative.
    pub path: String,
    /// Path inside the plugin tree.
    pub dest: String,
}

/// One command or agent file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FilePart {
    /// The file stem.
    pub name: String,
    /// Path inside the materialised tree.
    pub dest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HookPart {
    pub event: String,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpPart {
    pub name: String,
    /// `cmd arg1 arg2`, or the url (`scheme://host/path`). The environment
    /// is never included. A server that names both a command and a url shows
    /// both (`server_text`).
    pub command: String,
    /// Names of the environment variables the server reads (`${NAME}` or
    /// `$NAME` anywhere in its config: command, args, env, url, headers),
    /// never their values. Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_vars: Vec<String>,
}

/// One MCP server with its full config (env and headers included).
#[derive(Debug, Clone, PartialEq)]
pub struct McpDef {
    pub name: String,
    pub config: Map<String, Value>,
}

/// Whose hook format a `HookSource` is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookOrigin {
    Claude,
    Codex,
    Cursor,
}

impl HookOrigin {
    /// How this format nests its commands.
    pub fn shape(self) -> HookShape {
        match self {
            HookOrigin::Cursor => HookShape::Flat,
            HookOrigin::Claude | HookOrigin::Codex => HookShape::Grouped,
        }
    }
}

/// One place hooks are declared. `value` is the event map (a `hooks` wrapper
/// is already taken off); `Value::Null` means the source is named but
/// unreadable (a hook file that is not in the plugin tree or not JSON). `{}`
/// is a source that declares no hooks. `file` is the plugin-folder-relative
/// path of the file it came from, `None` for an inline value.
#[derive(Debug, Clone, PartialEq)]
pub struct HookSource {
    pub origin: HookOrigin,
    pub value: Value,
    pub file: Option<String>,
}

/// One more thing a plugin runs or changes. `kind` is one of `frontmatter_hook`,
/// `bin`, `monitor`, `workflow`, `output_style`, `hook_module`, `mcp_bundle`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlsoRuns {
    pub kind: String,
    pub detail: String,
    /// The command line the basic check looks at, when there is one. Never
    /// serialised (the detail already shows it).
    #[serde(skip)]
    pub check: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum DescribeError {
    NotAPlugin,
    InvalidName,
    External,
    Unreadable(String),
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, one plain path component, no `@`.
pub fn valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && validate_single_component("plugin name", name).is_ok()
}

/// Hex digits of the repo hash at the end of a marketplace name.
const MARKETPLACE_HASH_LEN: usize = 12;
/// What Scenery's own name check (and every id built from it) allows.
const MARKETPLACE_NAME_MAX: usize = 128;

/// `scn-<owner>-<repo>-<hash>`, lowercase kebab-case: one marketplace name per
/// repo. `<owner>-<repo>` alone is not unique (`acme/dev-tools` and
/// `acme-dev/tools` read the same), so the name ends in the first 12 hex
/// digits of SHA-256 of the lowercase `owner/repo`, which tells them apart.
/// The readable part is only a label: every character outside `[a-z0-9]`
/// becomes `-` (runs collapsed), and it is cut so the name stays within 128
/// characters.
pub fn marketplace_name(repo_id: &str) -> String {
    let id = repo_id.to_lowercase();
    let hash = hex::encode(Sha256::digest(id.as_bytes()));
    let mut label = String::new();
    for c in id.chars() {
        if c.is_ascii_alphanumeric() {
            label.push(c);
        } else if !label.ends_with('-') {
            label.push('-');
        }
    }
    let room = MARKETPLACE_NAME_MAX - "scn-".len() - 1 - MARKETPLACE_HASH_LEN;
    label.truncate(room);
    let label = label.trim_matches('-');
    if label.is_empty() {
        format!("scn-{}", &hash[..MARKETPLACE_HASH_LEN])
    } else {
        format!("scn-{label}-{}", &hash[..MARKETPLACE_HASH_LEN])
    }
}

pub fn describe(
    snapshot: &Path,
    source: &StoredSource,
    item: &CatalogItem,
) -> Result<PluginDescription, DescribeError> {
    describe_in(snapshot, &source.id, &source.commit, item, &source.items)
}

fn unreadable(m: impl Into<String>) -> DescribeError {
    DescribeError::Unreadable(m.into())
}

fn folder_dir(snapshot: &Path, folder: &str) -> PathBuf {
    if folder.is_empty() {
        snapshot.to_path_buf()
    } else {
        snapshot.join(folder)
    }
}

/// `describe` with the source's pieces passed separately (the catalog calls it
/// before a commit exists, with `commit` empty).
pub(super) fn describe_in(
    snapshot: &Path,
    repo: &str,
    commit: &str,
    item: &CatalogItem,
    siblings: &[CatalogItem],
) -> Result<PluginDescription, DescribeError> {
    if item.kind != "plugin" {
        return Err(DescribeError::NotAPlugin);
    }
    match item.source_kind.as_deref() {
        Some("folder") => {}
        Some(_) => return Err(DescribeError::External),
        None => return Err(DescribeError::NotAPlugin),
    }
    if !valid_plugin_name(&item.name) {
        return Err(DescribeError::InvalidName);
    }
    let folder = item.path.clone();
    let dir = folder_dir(snapshot, &folder);
    if !dir.is_dir() {
        return Err(DescribeError::NotAPlugin);
    }

    let pj_path = dir.join(PLUGIN_FILE);
    let plugin_json = if fs::symlink_metadata(&pj_path).is_ok() {
        match read_json_capped(&pj_path) {
            Ok(v) => Some(v),
            Err(true) => return Err(unreadable("plugin.json is too large")),
            Err(false) => return Err(unreadable("plugin.json could not be read")),
        }
    } else {
        None
    };
    let entry_value = marketplace_entry_of(snapshot, item);
    let entry = entry_value
        .as_ref()
        .map(component_entry)
        .unwrap_or_default();

    // A folder nothing else shares and no skills list narrows is copied whole
    // (the repo root included).
    let dedicated = !entry.contains_key("skills")
        && !siblings.iter().any(|o| {
            o.id != item.id
                && o.kind == "plugin"
                && o.source_kind.as_deref() == Some("folder")
                && o.path == folder
        });

    // Default component locations travel unless the entry says `strict: false`.
    let defaults = dedicated || entry.get("strict").and_then(Value::as_bool) != Some(false);

    // Member skills.
    let mut skills: Vec<SkillPart> = Vec::new();
    for sid in &item.skills {
        let Some(sk) = siblings.iter().find(|s| s.id == *sid && s.kind == "skill") else {
            continue;
        };
        if sk.state == "not_supported" && sk.reason.as_deref() == Some("invalid_name") {
            continue;
        }
        let rel = relative_to(&sk.path, &folder);
        if rel.is_empty() && !dedicated {
            continue;
        }
        skills.push(SkillPart {
            name: sk.install_name.clone().unwrap_or_else(|| sk.name.clone()),
            path: sk.path.clone(),
            dest: rel,
        });
    }
    skills.sort_by(|a, b| a.path.cmp(&b.path));

    // Named component paths (relative to the plugin folder, inside it).
    let mut named: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for key in COMPONENT_KEYS {
        let mut paths = Vec::new();
        for src in [
            Some(&entry),
            plugin_json.as_ref().and_then(Value::as_object),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(v) = src.get(key) {
                paths.extend(path_values(v)?);
            }
        }
        named.insert(key, paths);
    }

    // The files.
    let mut files: BTreeSet<String> = BTreeSet::new();
    if dedicated {
        add_tree(snapshot, &folder, &mut files)?;
    } else {
        if dir.join(PLUGIN_FILE).is_file() {
            files.insert(join_path(&folder, PLUGIN_FILE)?);
        }
        for s in &skills {
            add_tree(snapshot, &s.path, &mut files)?;
        }
        if defaults {
            for d in ["commands", "agents", "hooks", ".mcp.json", ".lsp.json"] {
                add_tree(snapshot, &join_path(&folder, d)?, &mut files)?;
            }
        }
        for paths in named.values() {
            for p in paths {
                let repo_rel = join_path(&folder, p)?;
                if fs::symlink_metadata(snapshot.join(&repo_rel)).is_ok() {
                    add_tree(snapshot, &repo_rel, &mut files)?;
                }
            }
        }
    }
    if files.len() > MAX_FILES_PER_ITEM {
        return Err(unreadable("the plugin holds too many files"));
    }
    if files.is_empty() {
        return Err(DescribeError::NotAPlugin);
    }
    let files: Vec<String> = files.into_iter().collect();

    // Parts.
    let in_dir = |rel: &str| dir.join(rel);
    let (command_files, command_dupes) =
        md_files(snapshot, &folder, defaults, "commands", &named["commands"])?;
    let (agent_files, agent_dupes) =
        md_files(snapshot, &folder, defaults, "agents", &named["agents"])?;
    let commands: Vec<String> = command_files.iter().map(|f| f.name.clone()).collect();
    let agents: Vec<String> = agent_files.iter().map(|f| f.name.clone()).collect();

    let mut gaps: Vec<String> = Vec::new();
    let mut hook_tagged: Vec<(Value, Option<String>)> = Vec::new();
    if defaults {
        let mut one = Vec::new();
        push_json_file(&in_dir("hooks/hooks.json"), &mut one)?;
        hook_tagged.extend(
            one.into_iter()
                .map(|v| (v, Some("hooks/hooks.json".to_string()))),
        );
    }
    for src in [
        Some(&entry),
        plugin_json.as_ref().and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(v) = src.get("hooks") {
            resolve_tagged(&dir, "hooks", v, &mut hook_tagged, &mut gaps)?;
        }
    }
    let hook_values: Vec<Value> = hook_tagged.iter().map(|(v, _)| v.clone()).collect();
    let hooks = hooks_of(&hook_values);

    let mut mcp_values = Vec::new();
    if defaults {
        push_json_file(&in_dir(".mcp.json"), &mut mcp_values)?;
    }
    for src in [
        Some(&entry),
        plugin_json.as_ref().and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(v) = src.get("mcpServers") {
            resolve_value(&dir, "mcpServers", v, &mut mcp_values, &mut gaps)?;
        }
    }
    let mcp_servers = mcp_of(&mcp_values);
    let mcp_defs = server_defs(&mcp_values, "mcpServers");

    let mut lsp_values = Vec::new();
    if defaults {
        push_json_file(&in_dir(".lsp.json"), &mut lsp_values)?;
    }
    for src in [
        Some(&entry),
        plugin_json.as_ref().and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(v) = src.get("lspServers") {
            resolve_value(&dir, "lspServers", v, &mut lsp_values, &mut gaps)?;
        }
    }
    let lsp_servers = lsp_of(&lsp_values);
    let also_runs = also_runs_of(&AlsoCtx {
        snapshot,
        dir: &dir,
        folder: &folder,
        files: &files,
        skills: &skills,
        command_roots: &named["commands"],
        plugin_json: plugin_json.as_ref().and_then(Value::as_object),
        entry: &entry,
        hook_values: &hook_values,
    })?;

    let mut manifests = Vec::new();
    for (f, n) in [
        (".claude-plugin/plugin.json", "claude"),
        (".codex-plugin/plugin.json", "codex"),
        (".cursor-plugin/plugin.json", "cursor"),
        ("gemini-extension.json", "gemini"),
    ] {
        if dir.join(f).is_file() {
            manifests.push(n.to_string());
        }
    }

    let description = item.description.clone().or_else(|| {
        plugin_json
            .as_ref()
            .and_then(|v| v.get("description"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });

    let hook_sources = hook_sources_of(&dir, &folder, &files, defaults, &hook_tagged);
    let hash = hash_files(snapshot, &folder, &files, &entry, &hook_sources)
        .map_err(|e| unreadable(format!("{e:#}")))?;
    let version_of = |v: Option<&Value>| {
        v.and_then(|v| v.get("version"))
            .and_then(Value::as_str)
            .filter(|v| safe_version(v))
            .map(str::to_string)
    };
    let version = version_of(plugin_json.as_ref())
        .or_else(|| version_of(entry_value.as_ref()))
        .unwrap_or_else(|| hash[..12].to_string());

    Ok(PluginDescription {
        item_id: item.id.clone(),
        name: item.name.clone(),
        description,
        version,
        repo: repo.to_string(),
        commit: commit.to_string(),
        folder,
        skills,
        commands,
        agents,
        command_files,
        agent_files,
        command_dupes,
        agent_dupes,
        hooks,
        mcp_servers,
        lsp_servers,
        also_runs,
        manifests,
        entry,
        mcp_defs,
        hook_sources,
        files,
        unreadable: gaps,
    })
}

struct AlsoCtx<'a> {
    snapshot: &'a Path,
    dir: &'a Path,
    folder: &'a str,
    /// Repo-relative files of the tree that gets installed.
    files: &'a [String],
    skills: &'a [SkillPart],
    /// Command folders or files the plugin names (`commands`).
    command_roots: &'a [String],
    plugin_json: Option<&'a Map<String, Value>>,
    entry: &'a Map<String, Value>,
    hook_values: &'a [Value],
}

const FRONTMATTER_CAP: u64 = 1024 * 1024;

fn under(dest: &str, root: &str) -> bool {
    dest == root || dest.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
}

/// What the install holds that runs code or changes how Claude Code behaves
/// and is not a command, agent, skill, hook file, MCP or LSP server (those have
/// their own lists). Only what the install copies is looked at, so what is
/// listed is what Claude Code would load.
fn also_runs_of(c: &AlsoCtx) -> Result<Vec<AlsoRuns>, DescribeError> {
    let mut out: Vec<AlsoRuns> = Vec::new();
    let mut add = |kind: &str, detail: String, check: Option<String>| {
        out.push(AlsoRuns {
            kind: kind.into(),
            detail,
            check,
        });
    };
    let roots = |key: &str| -> Result<Vec<String>, DescribeError> {
        match c.plugin_json.and_then(|m| m.get(key)) {
            Some(v) => path_values(v),
            None => Ok(Vec::new()),
        }
    };
    let workflow_roots = roots("workflows")?;
    let style_roots = roots("outputStyles")?;
    let dests: Vec<(String, &String)> = c.files.iter().map(|f| (dest_of(c.folder, f), f)).collect();

    for (d, _) in &dests {
        if d.starts_with("bin/") {
            add("bin", d.clone(), None);
        }
        if d.ends_with(".js")
            && (d.starts_with("workflows/") || workflow_roots.iter().any(|r| under(d, r)))
        {
            add("workflow", d.clone(), None);
        }
        if d.ends_with(".md")
            && (d.starts_with("output-styles/") || style_roots.iter().any(|r| under(d, r)))
        {
            add("output_style", d.clone(), None);
        }
    }

    // Monitors: shell commands Claude Code keeps running in the background.
    let mut monitor_values: Vec<Value> = Vec::new();
    if dests.iter().any(|(d, _)| d == "monitors/monitors.json") {
        push_json_file(&c.dir.join("monitors/monitors.json"), &mut monitor_values)?;
    }
    let experimental = c
        .plugin_json
        .and_then(|m| m.get("experimental"))
        .and_then(Value::as_object);
    for v in [
        experimental.and_then(|e| e.get("monitors")),
        c.plugin_json.and_then(|m| m.get("monitors")),
    ]
    .into_iter()
    .flatten()
    {
        if v.is_array() {
            monitor_values.push(v.clone());
        } else {
            for p in path_values(v)? {
                push_json_file(&c.dir.join(p), &mut monitor_values)?;
            }
        }
    }
    for list in monitor_values.iter().filter_map(Value::as_array) {
        for m in list {
            if let Some(cmd) = m.get("command").and_then(Value::as_str) {
                let name = m.get("name").and_then(Value::as_str).unwrap_or("monitor");
                add("monitor", format!("{name}: {cmd}"), Some(cmd.to_string()));
            }
        }
    }

    // Hook modules: JavaScript that runs inside Claude Code.
    for v in c.hook_values {
        if let Some(mods) = v.get("modules").and_then(Value::as_array) {
            for m in mods.iter().filter_map(Value::as_str) {
                add("hook_module", m.to_string(), None);
            }
        }
    }

    // Packaged MCP servers.
    for src in [c.plugin_json, Some(c.entry)].into_iter().flatten() {
        if let Some(v) = src.get("mcpServers") {
            for p in path_values(v)? {
                if is_bundle(&p) {
                    add("mcp_bundle", p, None);
                }
            }
        }
    }

    // Hooks written in a skill's or command's own frontmatter.
    for (d, repo_rel) in &dests {
        let base = d.rsplit('/').next().unwrap_or(d);
        let label = if base == "SKILL.md" {
            let parent = d
                .strip_suffix("SKILL.md")
                .unwrap_or("")
                .trim_end_matches('/');
            let name = c
                .skills
                .iter()
                .find(|s| s.dest == parent)
                .map(|s| s.name.clone())
                .or_else(|| {
                    parent
                        .rsplit('/')
                        .next()
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "skill".to_string());
            format!("skill {name}")
        } else if d.ends_with(".md")
            && (d.starts_with("commands/") || c.command_roots.iter().any(|r| under(d, r)))
        {
            format!("command {}", base.trim_end_matches(".md"))
        } else {
            continue;
        };
        let path = c.snapshot.join(repo_rel);
        if fs::metadata(&path).map_or(true, |m| m.len() > FRONTMATTER_CAP) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(hooks) = scenery_manifest::skill_md::frontmatter_as_json(&text)
            .and_then(|fm| fm.get("hooks").cloned())
        else {
            continue;
        };
        for h in hooks_of(&[hooks]) {
            for cmd in h.commands {
                add(
                    "frontmatter_hook",
                    format!("{label}, {}: {cmd}", h.event),
                    Some(cmd),
                );
            }
        }
    }

    out.sort_by(|a, b| (&a.kind, &a.detail).cmp(&(&b.kind, &b.detail)));
    out.dedup_by(|a, b| a.kind == b.kind && a.detail == b.detail);
    Ok(out)
}

/// This plugin's entry in the snapshot's `marketplace.json` (by the position
/// the catalog recorded).
fn marketplace_entry_of(snapshot: &Path, item: &CatalogItem) -> Option<Value> {
    let i = item.entry_index?;
    let v = read_json_capped(&snapshot.join(MARKETPLACE_FILE)).ok()?;
    v.get("plugins")?.as_array()?.get(i).cloned()
}

/// The component fields of an entry, verbatim.
fn component_entry(e: &Value) -> Map<String, Value> {
    let mut m = Map::new();
    for k in [
        "skills",
        "commands",
        "agents",
        "hooks",
        "mcpServers",
        "lspServers",
        "strict",
    ] {
        if let Some(v) = e.get(k) {
            m.insert(k.to_string(), v.clone());
        }
    }
    m
}

fn safe_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        && !v.contains("..")
}

fn join_path(folder: &str, rel: &str) -> Result<String, DescribeError> {
    join_rel(folder, rel).ok_or_else(|| unreadable(format!("{rel} points outside the plugin")))
}

fn relative_to(path: &str, folder: &str) -> String {
    if folder.is_empty() {
        path.to_string()
    } else if path == folder {
        String::new()
    } else {
        path.strip_prefix(folder)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(path)
            .to_string()
    }
}

/// The path strings a component field holds (a string or an array of
/// strings), normalised; one that leaves the plugin folder is `Unreadable`.
/// Objects and anything else name no path.
fn path_values(v: &Value) -> Result<Vec<String>, DescribeError> {
    let raw: Vec<&str> = match v {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    raw.into_iter()
        .map(|s| {
            normalise_folder(s).ok_or_else(|| unreadable(format!("{s} points outside the plugin")))
        })
        .collect()
}

/// A component field's JSON: an object as is, a path (or paths) read from the
/// plugin folder (a missing file adds nothing), and in a list each item the
/// same way. Anything else is named in `gaps`.
fn resolve_value(
    dir: &Path,
    field: &str,
    v: &Value,
    out: &mut Vec<Value>,
    gaps: &mut Vec<String>,
) -> Result<(), DescribeError> {
    let mut tagged = Vec::new();
    resolve_tagged(dir, field, v, &mut tagged, gaps)?;
    out.extend(tagged.into_iter().map(|(v, _)| v));
    Ok(())
}

/// `resolve_value` that also keeps the plugin-relative path each file value
/// came from (`None` for an inline object). Claude Code reads an inline
/// object inside a list as a definition too, so it is disclosed, checked and
/// hashed like one given alone; an item that is neither a path nor an object
/// is a gap (the definition could not be fully read).
fn resolve_tagged(
    dir: &Path,
    field: &str,
    v: &Value,
    out: &mut Vec<(Value, Option<String>)>,
    gaps: &mut Vec<String>,
) -> Result<(), DescribeError> {
    let path = |s: &str, out: &mut Vec<(Value, Option<String>)>| {
        let p = normalise_folder(s)
            .ok_or_else(|| unreadable(format!("{s} points outside the plugin")))?;
        if is_bundle(&p) {
            return Ok(());
        }
        let mut one = Vec::new();
        push_json_file(&dir.join(&p), &mut one)?;
        out.extend(one.into_iter().map(|x| (x, Some(p.clone()))));
        Ok::<(), DescribeError>(())
    };
    match v {
        Value::Object(_) => out.push((v.clone(), None)),
        Value::String(s) => path(s, out)?,
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(s) => path(s, out)?,
                    Value::Object(_) => out.push((item.clone(), None)),
                    other => gaps.push(format!(
                        "an item of {field} is {}, not a path or a definition",
                        json_kind(other)
                    )),
                }
            }
        }
        other => gaps.push(format!(
            "{field} is {}, not a path, a list or a definition",
            json_kind(other)
        )),
    }
    Ok(())
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// A packaged MCP server (`.mcpb` or the older `.dxt`), not a JSON file.
fn is_bundle(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".mcpb") || p.ends_with(".dxt")
}

/// Add a JSON file's content when it exists. One that is there but too big
/// or not JSON is an error: it would be installed without being disclosed.
fn push_json_file(path: &Path, out: &mut Vec<Value>) -> Result<(), DescribeError> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        match read_json_capped(path) {
            Ok(v) => out.push(v),
            Err(too_big) => {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string());
                return Err(unreadable(format!(
                    "{} is {}",
                    name.unwrap_or_default(),
                    if too_big {
                        "too large"
                    } else {
                        "not valid JSON"
                    }
                )));
            }
        }
    }
    Ok(())
}

/// Add `rel` (a file or a folder, repo-relative) and everything under it,
/// leaving out `.git` and `.DS_Store`. Links and special files are not part
/// of a plugin.
fn add_tree(snapshot: &Path, rel: &str, out: &mut BTreeSet<String>) -> Result<(), DescribeError> {
    let abs = folder_dir(snapshot, rel);
    let Ok(meta) = fs::symlink_metadata(&abs) else {
        return Ok(());
    };
    if meta.is_file() {
        out.insert(rel.to_string());
        return Ok(());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    let rd = fs::read_dir(&abs).map_err(|e| unreadable(format!("{rel}: {e}")))?;
    for e in rd.flatten() {
        let Ok(name) = e.file_name().into_string() else {
            return Err(unreadable("a file name is not UTF-8"));
        };
        if name == ".git" || name == ".DS_Store" {
            continue;
        }
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        add_tree(snapshot, &child, out)?;
        if out.len() > MAX_FILES_PER_ITEM {
            return Err(unreadable("the plugin holds too many files"));
        }
    }
    Ok(())
}

/// The `.md` files of a plugin's `commands`/`agents`, one per file stem
/// (the first file wins for a repeated stem), sorted by stem.
fn md_files(
    snapshot: &Path,
    folder: &str,
    defaults: bool,
    default_dir: &str,
    named: &[String],
) -> Result<(Vec<FilePart>, Vec<String>), DescribeError> {
    let mut roots: Vec<String> = named
        .iter()
        .map(|p| join_path(folder, p))
        .collect::<Result<_, _>>()?;
    if defaults {
        roots.push(join_path(folder, default_dir)?);
    }
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    let mut dupes: BTreeSet<String> = BTreeSet::new();
    for r in roots {
        let mut files = BTreeSet::new();
        if add_tree(snapshot, &r, &mut files).is_err() {
            continue;
        }
        for f in files {
            if let Some(stem) = f.strip_suffix(".md") {
                if let Some(n) = stem.rsplit('/').next().filter(|n| !n.is_empty()) {
                    let dest = dest_of(folder, &f);
                    match found.get(n) {
                        None => {
                            found.insert(n.to_string(), dest);
                        }
                        // The same file reached through two roots is one file.
                        Some(first) if *first == dest => {}
                        Some(_) => {
                            dupes.insert(n.to_string());
                        }
                    }
                }
            }
        }
    }
    Ok((
        found
            .into_iter()
            .map(|(name, dest)| FilePart { name, dest })
            .collect(),
        dupes.into_iter().collect(),
    ))
}

/// Claude-format hooks for disclosure, one entry per event, read by
/// [`read_hooks`] (an event it cannot read lists every command line found in
/// it; `definition_gaps` names it).
fn hooks_of(values: &[Value]) -> Vec<HookPart> {
    let mut by_event: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for v in values {
        let Some(map) = event_map(v) else { continue };
        for ev in read_hooks(&map, HookShape::Grouped) {
            let list = by_event.entry(ev.event().to_string()).or_default();
            for text in ev.texts() {
                if !list.contains(&text) {
                    list.push(text);
                }
            }
        }
    }
    by_event
        .into_iter()
        .map(|(event, commands)| HookPart { event, commands })
        .collect()
}

// ------------------------------------------------------------ hooks, read once

/// How a hook format nests its commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookShape {
    /// Claude Code and Codex: `{"<Event>": [{"matcher", "hooks": [{"type",
    /// "command", ...}]}]}`.
    Grouped,
    /// Cursor: `{"<event>": [{"command", "type", "matcher", ...}]}`.
    Flat,
}

/// One handler as written, and its command when it is a command hook.
#[derive(Debug, Clone, PartialEq)]
pub struct HookHandler {
    pub def: Map<String, Value>,
    /// `type`, `command` when absent.
    pub kind: String,
    /// The command line of a `command` hook (`None` for an exec-form one and
    /// for every other kind, whose `command` text, if any, is not run as a
    /// shell line).
    pub command: Option<String>,
}

/// One group of handlers; `settings` is the group object without `hooks`
/// (`matcher`, ...), empty for the flat shape.
#[derive(Debug, Clone, PartialEq)]
pub struct HookGroup {
    pub settings: Map<String, Value>,
    pub handlers: Vec<HookHandler>,
}

/// One event of a hook map, read the one way the disclosure, the check, the
/// hash and every writer read it.
#[derive(Debug, Clone, PartialEq)]
pub enum HookEvent {
    Read {
        event: String,
        groups: Vec<HookGroup>,
    },
    /// A shape Scenery does not read: nothing of it is written for a
    /// translated client (`unreadable`), the check runs on every command line
    /// found in it and counts as incomplete.
    Unreadable {
        event: String,
        note: String,
        commands: Vec<String>,
    },
}

impl HookEvent {
    pub fn event(&self) -> &str {
        match self {
            HookEvent::Read { event, .. } | HookEvent::Unreadable { event, .. } => event,
        }
    }

    pub fn is_unreadable(&self) -> bool {
        matches!(self, HookEvent::Unreadable { .. })
    }

    /// The command line of each command hook (or, unreadable, every command
    /// line found).
    pub fn commands(&self) -> Vec<String> {
        match self {
            HookEvent::Read { groups, .. } => groups
                .iter()
                .flat_map(|g| g.handlers.iter())
                .filter_map(|h| h.command.clone())
                .collect(),
            HookEvent::Unreadable { commands, .. } => commands.clone(),
        }
    }

    /// What each handler runs, for disclosure and the check: a command line,
    /// or for another kind its type and where a url goes.
    pub fn texts(&self) -> Vec<String> {
        match self {
            HookEvent::Read { groups, .. } => groups
                .iter()
                .flat_map(|g| g.handlers.iter())
                .map(|h| hook_text(&Value::Object(h.def.clone())))
                .collect(),
            HookEvent::Unreadable { commands, .. } => commands.clone(),
        }
    }

    /// A canonical value of what was read, for the plugin hash.
    fn to_value(&self) -> Value {
        match self {
            HookEvent::Read { event, groups } => serde_json::json!({
                "event": event,
                "groups": groups.iter().map(|g| serde_json::json!({
                    "settings": Value::Object(g.settings.clone()),
                    "handlers": g.handlers.iter().map(|h| Value::Object(h.def.clone())).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            }),
            HookEvent::Unreadable {
                event,
                note,
                commands,
            } => serde_json::json!({
                "event": event,
                "unreadable": note,
                "commands": commands,
            }),
        }
    }
}

/// Keys of a hook map that are not events.
fn hook_meta_keys(shape: HookShape) -> &'static [&'static str] {
    match shape {
        HookShape::Grouped => &["description", "modules"],
        HookShape::Flat => &["version"],
    }
}

/// Read an event map (the `hooks` wrapper already taken off) in `shape`. Not
/// an object: no events. Every shape this does not understand is an
/// `Unreadable` event, never dropped.
pub fn read_hooks(events: &Value, shape: HookShape) -> Vec<HookEvent> {
    let Some(map) = events.as_object() else {
        return Vec::new();
    };
    map.iter()
        .filter(|(k, _)| !hook_meta_keys(shape).contains(&k.as_str()))
        .map(|(event, v)| match read_event(v, shape) {
            Ok(groups) => HookEvent::Read {
                event: event.clone(),
                groups,
            },
            Err(note) => HookEvent::Unreadable {
                event: event.clone(),
                note: note.to_string(),
                commands: loose_commands(v),
            },
        })
        .collect()
}

fn read_event(v: &Value, shape: HookShape) -> Result<Vec<HookGroup>, &'static str> {
    let list = v.as_array().ok_or("its hooks are not a list")?;
    match shape {
        HookShape::Grouped => list
            .iter()
            .map(|g| {
                let g = g.as_object().ok_or("a hook group is not an object")?;
                if g.contains_key("command") || g.contains_key("type") {
                    return Err("a hook group names a command outside its hooks list");
                }
                if g.get("matcher").is_some_and(|m| !m.is_string()) {
                    return Err("a hook matcher is not text");
                }
                let hs = g
                    .get("hooks")
                    .and_then(Value::as_array)
                    .ok_or("a hook group has no hooks list")?;
                let handlers = hs.iter().map(read_handler).collect::<Result<_, _>>()?;
                let mut settings = g.clone();
                settings.remove("hooks");
                Ok(HookGroup { settings, handlers })
            })
            .collect(),
        HookShape::Flat => Ok(vec![HookGroup {
            settings: Map::new(),
            handlers: list.iter().map(read_handler).collect::<Result<_, _>>()?,
        }]),
    }
}

fn read_handler(h: &Value) -> Result<HookHandler, &'static str> {
    let h = h.as_object().ok_or("a hook is not an object")?;
    if h.contains_key("hooks") {
        return Err("a hook holds further hooks");
    }
    let kind = match h.get("type") {
        None => "command".to_string(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return Err("a hook type is not text"),
    };
    let command = match h.get("command") {
        None => None,
        Some(Value::String(c)) => Some(c.clone()),
        Some(_) => return Err("a hook command is not text"),
    };
    // An exec-form hook (`args`, no `command`) is a command hook with no
    // command line: the writers leave it out, the disclosure shows its args.
    let exec_form = h
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().all(Value::is_string));
    if kind == "command" && command.is_none() && !exec_form {
        return Err("a command hook has no command");
    }
    if h.contains_key("args") && !exec_form {
        return Err("a hook's args are not a list of text");
    }
    Ok(HookHandler {
        def: h.clone(),
        command: if kind == "command" { command } else { None },
        kind,
    })
}

/// Every command line in a hook value Scenery could not read: each text
/// under a `command` key at any depth, and each bare text (the value itself
/// or a list item).
fn loose_commands(v: &Value) -> Vec<String> {
    fn walk(v: &Value, bare: bool, out: &mut Vec<String>) {
        match v {
            Value::String(s) if bare => {
                if !out.contains(s) {
                    out.push(s.clone());
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, true, out)),
            Value::Object(m) => {
                for (k, x) in m {
                    walk(x, k == "command", out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, true, &mut out);
    out
}

/// What a hook runs, for disclosure: its command line, or for any other kind
/// its type and, for a url, where it goes (`scheme://host/path` only).
fn hook_text(h: &Value) -> String {
    if let Some(c) = h.get("command").and_then(Value::as_str) {
        return c.to_string();
    }
    if let Some(args) = h.get("args").and_then(Value::as_array) {
        let words: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
        if !words.is_empty() {
            return words.join(" ");
        }
    }
    let kind = h.get("type").and_then(Value::as_str).unwrap_or("unknown");
    match h.get("url").and_then(Value::as_str) {
        Some(u) => format!("{kind} {}", safe_url(u)),
        None => kind.to_string(),
    }
}

/// `scheme://host[:port]/path` of a url: no user info, query or fragment.
fn safe_url(u: &str) -> String {
    let Some((scheme, rest)) = u.split_once("://") else {
        return u.split(['?', '#']).next().unwrap_or_default().to_string();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

pub(super) fn mcp_of(values: &[Value]) -> Vec<McpPart> {
    servers_of(values, "mcpServers")
}

/// Language servers: a file maps each name straight to its config, an inline
/// value may wrap the map in `lspServers`.
fn lsp_of(values: &[Value]) -> Vec<McpPart> {
    servers_of(values, "lspServers")
}

fn servers_of(values: &[Value], wrapper: &str) -> Vec<McpPart> {
    let mut out: BTreeMap<String, McpPart> = BTreeMap::new();
    for v in values {
        let map = v
            .get(wrapper)
            .and_then(Value::as_object)
            .or_else(|| v.as_object());
        let Some(map) = map else { continue };
        for (name, srv) in map {
            let Some(obj) = srv.as_object() else { continue };
            let Some(command) = server_text(obj) else {
                continue;
            };
            // The last declaration of a name wins (Claude Code's rule), the same
            // one `server_defs` writes.
            out.insert(
                name.clone(),
                McpPart {
                    name: name.clone(),
                    command,
                    env_vars: env_var_names(obj),
                },
            );
        }
    }
    out.into_values().collect()
}

// ------------------------------------------------------------ servers, read once

/// How an MCP (or language) server runs, the one reading the disclosure, the
/// check and every writer use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    /// A `command` and no `url`, with no `type` or `type: "stdio"`.
    Stdio,
    /// A `url` and no `command`, with no `type` or a remote one.
    Remote,
    /// Both a `command` and a `url`, a `command` with a remote `type`, or a
    /// `url` with `type: "stdio"`: which one runs is a guess, so no
    /// translated client gets it.
    Conflicting,
    /// Neither a `command` nor a `url`.
    Neither,
}

/// The note of a skipped `Conflicting` server.
pub const SERVER_BOTH_NOTE: &str =
    "it names both a command to run and a remote server, so Scenery cannot tell which one would run";

pub fn server_kind(cfg: &Map<String, Value>) -> ServerKind {
    let has_command = cfg.contains_key("command");
    let has_url = cfg.contains_key("url");
    let ty = cfg.get("type");
    let says_stdio = ty.and_then(Value::as_str) == Some("stdio");
    match (has_command, has_url) {
        (true, true) => ServerKind::Conflicting,
        (true, false) if ty.is_none() || says_stdio => ServerKind::Stdio,
        (true, false) => ServerKind::Conflicting,
        (false, true) if says_stdio => ServerKind::Conflicting,
        (false, true) => ServerKind::Remote,
        (false, false) => ServerKind::Neither,
    }
}

fn command_line(cfg: &Map<String, Value>) -> Option<String> {
    let mut text = cfg.get("command")?.as_str()?.to_string();
    if let Some(args) = cfg.get("args").and_then(Value::as_array) {
        for a in args.iter().filter_map(Value::as_str) {
            text.push(' ');
            text.push_str(a);
        }
    }
    Some(text)
}

/// What a server runs, for disclosure: its command line or its url
/// (`scheme://host/path`), and both when it names both. `None` when it
/// names neither as text.
pub fn server_text(cfg: &Map<String, Value>) -> Option<String> {
    let command = command_line(cfg);
    let url = cfg.get("url").and_then(Value::as_str).map(safe_url);
    let ty = cfg.get("type").map(|t| match t {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    });
    match server_kind(cfg) {
        ServerKind::Stdio => command,
        ServerKind::Remote => url,
        ServerKind::Neither => None,
        ServerKind::Conflicting => match (command, url) {
            (Some(c), Some(u)) => Some(format!("{c} (and url {u})")),
            (Some(c), None) => Some(format!("{c} (but its type is {})", ty.unwrap_or_default())),
            (None, Some(u)) => Some(format!("{u} (but its type is stdio)")),
            (None, None) => None,
        },
    }
}

/// What the check reads of a server: its command line and its whole url
/// (query included), each that it names as text.
pub fn server_check_texts(cfg: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(command_line(cfg));
    out.extend(cfg.get("url").and_then(Value::as_str).map(str::to_string));
    out
}

/// Variable names in `s`: `${NAME}` (an `env:` prefix and a `:-default` or
/// `:` tail taken off) and `$NAME`.
fn vars_in_text(s: &str, out: &mut BTreeSet<String>) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' {
            i += 1;
            continue;
        }
        if b.get(i + 1) == Some(&b'{') {
            if let Some(end) = s[i + 2..].find('}') {
                let inner = &s[i + 2..i + 2 + end];
                let inner = inner.strip_prefix("env:").unwrap_or(inner);
                let name = inner.split(':').next().unwrap_or("");
                if !name.is_empty() {
                    out.insert(name.to_string());
                }
                i += 3 + end;
                continue;
            }
        }
        let start = i + 1;
        let mut j = start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        if j > start && !b[start].is_ascii_digit() {
            out.insert(s[start..j].to_string());
        }
        i = j.max(i + 1);
    }
}

/// The names of the environment variables a server reads, sorted, never
/// their values; the plugin-root variables Scenery fills in are left out.
pub fn env_var_names(cfg: &Map<String, Value>) -> Vec<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::String(s) => vars_in_text(s, out),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(m) => m.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(&Value::Object(cfg.clone()), &mut out);
    out.remove("CLAUDE_PLUGIN_ROOT");
    out.remove("CURSOR_PLUGIN_ROOT");
    out.into_iter().collect()
}

/// The variables a remote server puts into its url (path or query): such a
/// server is skipped `variables` for every translated client, so no
/// environment value is ever sent to a host the repo chose.
pub fn url_variables(cfg: &Map<String, Value>) -> Vec<String> {
    let mut out = BTreeSet::new();
    if let Some(u) = cfg.get("url").and_then(Value::as_str) {
        vars_in_text(u, &mut out);
    }
    out.into_iter().collect()
}

/// The full config of each MCP server, in name order; the last valid
/// declaration of a name wins. Same filter as `servers_of`, so the names match
/// `mcp_servers` exactly.
fn server_defs(values: &[Value], wrapper: &str) -> Vec<McpDef> {
    let mut out: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for v in values {
        let map = v
            .get(wrapper)
            .and_then(Value::as_object)
            .or_else(|| v.as_object());
        let Some(map) = map else { continue };
        for (name, srv) in map {
            let Some(obj) = srv.as_object() else { continue };
            // The same filter as `servers_of`.
            if server_text(obj).is_some() {
                out.insert(name.clone(), obj.clone());
            }
        }
    }
    out.into_iter()
        .map(|(name, config)| McpDef { name, config })
        .collect()
}

/// A hook value's event map: the `hooks` wrapper taken off, else the object.
fn event_map(v: &Value) -> Option<Value> {
    v.get("hooks")
        .filter(|h| h.is_object())
        .or_else(|| v.is_object().then_some(v))
        .cloned()
}

/// Resolve `p` against the folder `base` (components, relative to the plugin
/// folder); `None` when it leaves the plugin.
fn resolve_from(base: &[&str], p: &str) -> Option<String> {
    let mut parts: Vec<String> = base.iter().map(|b| b.to_string()).collect();
    for c in Path::new(p).components() {
        match c {
            Component::Normal(n) => parts.push(n.to_str()?.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Every place hooks are declared, per client format. A file the plugin
/// tree does not hold (or that is not JSON) gives a source with a `Null`
/// value, so a client's own override is still seen as an override.
fn hook_sources_of(
    dir: &Path,
    folder: &str,
    files: &[String],
    defaults: bool,
    claude: &[(Value, Option<String>)],
) -> Vec<HookSource> {
    let in_tree = |rel: &str| join_rel(folder, rel).is_some_and(|r| files.contains(&r));
    let mut out = Vec::new();
    for (v, file) in claude {
        match file {
            Some(f) if !in_tree(f) => out.push(HookSource {
                origin: HookOrigin::Claude,
                value: Value::Null,
                file: file.clone(),
            }),
            _ => {
                if let Some(value) = event_map(v) {
                    out.push(HookSource {
                        origin: HookOrigin::Claude,
                        value,
                        file: file.clone(),
                    });
                }
            }
        }
    }
    // A client manifest's `hooks`: an inline map, or a path (or paths) to a
    // JSON file, relative to `base`.
    let manifest = |origin: HookOrigin, manifest: &str, base: &[&str]| -> Option<Vec<HookSource>> {
        let path = dir.join(manifest);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            return None;
        }
        let doc = read_json_capped(&path).ok()?;
        let h = doc.get("hooks")?;
        let items: Vec<&Value> = match h {
            Value::Array(a) => a.iter().collect(),
            other => vec![other],
        };
        let mut srcs = Vec::new();
        for it in items {
            match it {
                Value::Object(_) => {
                    if let Some(value) = event_map(it) {
                        srcs.push(HookSource {
                            origin,
                            value,
                            file: None,
                        });
                    }
                }
                Value::String(p) => {
                    let rel = resolve_from(base, p);
                    let value = rel
                        .as_deref()
                        .filter(|r| in_tree(r))
                        .and_then(|r| read_json_capped(&dir.join(r)).ok())
                        .and_then(|v| event_map(&v))
                        .unwrap_or(Value::Null);
                    srcs.push(HookSource {
                        origin,
                        value,
                        file: rel,
                    });
                }
                _ => {}
            }
        }
        Some(srcs)
    };
    if let Some(s) = manifest(
        HookOrigin::Codex,
        ".codex-plugin/plugin.json",
        &[".codex-plugin"],
    ) {
        out.extend(s);
    }
    match manifest(HookOrigin::Cursor, ".cursor-plugin/plugin.json", &[]) {
        Some(s) => out.extend(s),
        None if defaults => {
            // `hooks/hooks.json` is a Cursor file only when every event in it
            // is one Cursor has.
            let found = claude
                .iter()
                .find(|(_, f)| f.as_deref() == Some("hooks/hooks.json"));
            if let Some((v, f)) = found {
                let map = event_map(v);
                let cursor = map.as_ref().and_then(Value::as_object).is_some_and(|m| {
                    !m.is_empty() && m.keys().all(|k| CURSOR_HOOK_EVENTS.contains(&k.as_str()))
                });
                if let (true, Some(value), true) = (cursor, map, in_tree("hooks/hooks.json")) {
                    out.push(HookSource {
                        origin: HookOrigin::Cursor,
                        value,
                        file: f.clone(),
                    });
                }
            }
        }
        None => {}
    }
    out
}

// ------------------------------------------------------------ hash and copy

fn dest_of(folder: &str, repo_rel: &str) -> String {
    relative_to(repo_rel, folder)
}

#[cfg(unix)]
fn owner_exec(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn owner_exec(_: &fs::Metadata) -> bool {
    false
}

/// The JSON with every object's keys in sorted order, compact.
fn canonical_json(v: &Value) -> String {
    // A serde_json map keeps insertion order only with a feature some other
    // crate may switch on; build the text by hand so the order is ours.
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                out.push('{');
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    write(&m[k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn hash_files(
    snapshot: &Path,
    folder: &str,
    files: &[String],
    entry: &Map<String, Value>,
    hooks: &[HookSource],
) -> anyhow::Result<String> {
    use anyhow::Context;
    let mut lines: Vec<(String, String)> = Vec::new();
    for f in files {
        let path = snapshot.join(f);
        let meta = fs::symlink_metadata(&path).with_context(|| format!("reading {f}"))?;
        anyhow::ensure!(meta.is_file(), "{f} is not a regular file");
        let mut file = fs::File::open(&path).with_context(|| format!("reading {f}"))?;
        let mut h = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .with_context(|| format!("reading {f}"))?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        let dest = dest_of(folder, f);
        lines.push((
            dest.clone(),
            format!(
                "{dest}\0{}\0{}\n",
                hex::encode(h.finalize()),
                u8::from(owner_exec(&meta))
            ),
        ));
    }
    lines.sort();
    let mut total = Sha256::new();
    for (_, l) in lines {
        total.update(l.as_bytes());
    }
    // The marketplace entry's component fields are written into the
    // marketplace listing Claude Code loads, so a change there is a change.
    if !entry.is_empty() {
        total.update(b"entry\0");
        total.update(canonical_json(&Value::Object(entry.clone())).as_bytes());
        total.update(b"\n");
    }
    // Every hook source as read: what the clients' hook entries are made of.
    for s in hooks {
        let origin = match s.origin {
            HookOrigin::Claude => "claude",
            HookOrigin::Codex => "codex",
            HookOrigin::Cursor => "cursor",
        };
        let read: Vec<Value> = read_hooks(&s.value, s.origin.shape())
            .iter()
            .map(HookEvent::to_value)
            .collect();
        let v = serde_json::json!({
            "origin": origin,
            "file": s.file,
            "readable": s.value.is_object(),
            "events": read,
        });
        total.update(b"hooks\0");
        total.update(canonical_json(&v).as_bytes());
        total.update(b"\n");
    }
    Ok(hex::encode(total.finalize()))
}

/// SHA-256 over the sorted `<dest>\0<sha256>\0<0|1 owner-exec>\n` lines of
/// exactly the files `materialise` writes, then (when the marketplace entry
/// has component fields) its fields in canonical form. Writes nothing.
pub fn plugin_hash(snapshot: &Path, desc: &PluginDescription) -> anyhow::Result<String> {
    hash_files(
        snapshot,
        &desc.folder,
        &desc.files,
        &desc.entry,
        &desc.hook_sources,
    )
}

/// Copy the plugin's files into `dest` (created), keeping owner-exec.
pub fn materialise(snapshot: &Path, desc: &PluginDescription, dest: &Path) -> anyhow::Result<()> {
    use anyhow::Context;
    scenery_core::name_collision::check_rel_paths(
        desc.files.iter().map(|f| dest_of(&desc.folder, f)),
    )?;
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    for f in &desc.files {
        let rel = dest_of(&desc.folder, f);
        let plain = !rel.is_empty()
            && Path::new(&rel)
                .components()
                .all(|c| matches!(c, Component::Normal(_)));
        anyhow::ensure!(plain, "unsafe path in plugin: {rel}");
        let src = snapshot.join(f);
        let meta = fs::symlink_metadata(&src).with_context(|| format!("reading {f}"))?;
        anyhow::ensure!(meta.is_file(), "{f} is not a regular file");
        let to = dest.join(&rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &to).with_context(|| format!("copying {f}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if owner_exec(&meta) { 0o755 } else { 0o644 };
            fs::set_permissions(&to, fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

/// The basic check over exactly the files a plugin install holds, plus every
/// command the plugin makes Claude Code run, wherever it is declared: each
/// hook, MCP and language server command and each monitor or frontmatter hook
/// command. Locations are relative to the plugin tree. Writes nothing.
pub fn plugin_check(snapshot: &Path, desc: &PluginDescription) -> CheckResult {
    let files: Vec<(String, PathBuf)> = desc
        .files
        .iter()
        .map(|f| (dest_of(&desc.folder, f), snapshot.join(f)))
        .collect();
    let mut r = check_files(&files, &check_commands(desc));
    if !definition_gaps(desc).is_empty() {
        // Something Scenery could not read is not "no known indicators".
        r.files_skipped += 1;
        r.status = scenery_core::basic_check::CheckStatus::Incomplete;
    }
    r
}

/// What of the plugin's definition Scenery could not read, in words: a hook
/// event in a shape it does not understand (in any client's hook source).
/// Empty when everything was read.
pub fn definition_gaps(desc: &PluginDescription) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for g in &desc.unreadable {
        add(g.clone());
    }
    for s in &desc.hook_sources {
        for ev in read_hooks(&s.value, s.origin.shape()) {
            if let HookEvent::Unreadable { event, .. } = ev {
                add(format!("the {event} hooks"));
            }
        }
    }
    out
}

/// `(label, command line)` of everything the plugin makes a client run, the
/// lines `plugin_check` looks at.
pub fn check_commands(desc: &PluginDescription) -> Vec<(String, String)> {
    // Each MCP server's command line and whole url (query included), read
    // from its full config: a server naming both is checked both ways.
    let mut commands: Vec<(String, String)> = desc
        .mcp_defs
        .iter()
        .flat_map(|d| {
            server_check_texts(&d.config)
                .into_iter()
                .map(|t| (d.name.clone(), t))
        })
        .collect();
    commands.extend(
        desc.lsp_servers
            .iter()
            .map(|m| (format!("lsp {}", m.name), m.command.clone())),
    );
    for h in &desc.hooks {
        for c in &h.commands {
            commands.push((format!("hook {}", h.event), c.clone()));
        }
    }
    // The hooks Codex and Cursor run come from their own sources and replace
    // Claude's for that client, so their commands are checked as well.
    for s in &desc.hook_sources {
        let client = match s.origin {
            HookOrigin::Claude => continue,
            HookOrigin::Codex => "codex",
            HookOrigin::Cursor => "cursor",
        };
        for ev in read_hooks(&s.value, s.origin.shape()) {
            for c in ev.texts() {
                commands.push((format!("hook {client} {}", ev.event()), c));
            }
        }
    }
    for a in &desc.also_runs {
        if let Some(c) = &a.check {
            commands.push((format!("{} {}", a.kind, a.detail), c.clone()));
        }
    }
    commands
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
