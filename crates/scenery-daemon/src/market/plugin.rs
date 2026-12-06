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
    pub hooks: Vec<HookPart>,
    pub mcp_servers: Vec<McpPart>,
    pub lsp_servers: Vec<String>,
    /// Which of "claude", "codex", "cursor", "gemini" the plugin ships.
    pub manifests: Vec<String>,
    /// The marketplace entry's component fields, verbatim. Never serialised:
    /// inline server definitions can hold secrets. Re-read from the snapshot.
    #[serde(skip)]
    pub entry: Map<String, Value>,
    /// Repo-relative files the materialised tree holds, sorted.
    pub files: Vec<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HookPart {
    pub event: String,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpPart {
    pub name: String,
    /// `cmd arg1 arg2`, or the url. The environment is never included.
    pub command: String,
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

/// `scn-<owner>-<repo>`, lowercase.
pub fn marketplace_name(repo_id: &str) -> String {
    format!("scn-{}", repo_id.replace('/', "-")).to_lowercase()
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
    let commands = md_names(snapshot, &folder, defaults, "commands", &named["commands"])?;
    let agents = md_names(snapshot, &folder, defaults, "agents", &named["agents"])?;

    let mut hook_values = Vec::new();
    if defaults {
        push_json_file(&in_dir("hooks/hooks.json"), &mut hook_values)?;
    }
    for src in [
        Some(&entry),
        plugin_json.as_ref().and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(v) = src.get("hooks") {
            resolve_value(&dir, v, &mut hook_values)?;
        }
    }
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
            resolve_value(&dir, v, &mut mcp_values)?;
        }
    }
    let mcp_servers = mcp_of(&mcp_values);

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
            resolve_value(&dir, v, &mut lsp_values)?;
        }
    }
    let mut lsp_servers: Vec<String> = lsp_values
        .iter()
        .filter_map(|v| {
            v.get("lspServers")
                .and_then(Value::as_object)
                .or(v.as_object())
        })
        .flat_map(|m| m.keys().cloned())
        .collect();
    lsp_servers.sort();
    lsp_servers.dedup();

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

    let hash = hash_files(snapshot, &folder, &files).map_err(|e| unreadable(format!("{e:#}")))?;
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
        hooks,
        mcp_servers,
        lsp_servers,
        manifests,
        entry,
        files,
    })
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
/// plugin folder (a missing or unparsable file adds nothing).
fn resolve_value(dir: &Path, v: &Value, out: &mut Vec<Value>) -> Result<(), DescribeError> {
    if v.is_object() {
        out.push(v.clone());
        return Ok(());
    }
    for p in path_values(v)? {
        push_json_file(&dir.join(p), out)?;
    }
    Ok(())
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

/// File stems of the `.md` files of a plugin's `commands`/`agents`.
fn md_names(
    snapshot: &Path,
    folder: &str,
    defaults: bool,
    default_dir: &str,
    named: &[String],
) -> Result<Vec<String>, DescribeError> {
    let mut roots: Vec<String> = named
        .iter()
        .map(|p| join_path(folder, p))
        .collect::<Result<_, _>>()?;
    if defaults {
        roots.push(join_path(folder, default_dir)?);
    }
    let mut found = BTreeSet::new();
    for r in roots {
        let mut files = BTreeSet::new();
        if add_tree(snapshot, &r, &mut files).is_err() {
            continue;
        }
        for f in files {
            if let Some(stem) = f.strip_suffix(".md") {
                if let Some(n) = stem.rsplit('/').next().filter(|n| !n.is_empty()) {
                    found.insert(n.to_string());
                }
            }
        }
    }
    Ok(found.into_iter().collect())
}

fn hooks_of(values: &[Value]) -> Vec<HookPart> {
    let mut by_event: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for v in values {
        let map = v
            .get("hooks")
            .and_then(Value::as_object)
            .or_else(|| v.as_object());
        let Some(map) = map else { continue };
        for (event, groups) in map {
            let Some(groups) = groups.as_array() else {
                continue;
            };
            for g in groups {
                let inner = g.get("hooks").and_then(Value::as_array);
                let cmds: Vec<&Value> = match inner {
                    Some(a) => a.iter().collect(),
                    None => vec![g],
                };
                for c in cmds {
                    let text = hook_text(c);
                    let list = by_event.entry(event.clone()).or_default();
                    if !list.contains(&text) {
                        list.push(text);
                    }
                }
            }
        }
    }
    by_event
        .into_iter()
        .map(|(event, commands)| HookPart { event, commands })
        .collect()
}

/// What a hook runs, for disclosure: its command line, or for any other kind
/// its type and, for a url, where it goes (`scheme://host/path` only).
fn hook_text(h: &Value) -> String {
    if let Some(c) = h.get("command").and_then(Value::as_str) {
        return c.to_string();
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

fn mcp_of(values: &[Value]) -> Vec<McpPart> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for v in values {
        let map = v
            .get("mcpServers")
            .and_then(Value::as_object)
            .or_else(|| v.as_object());
        let Some(map) = map else { continue };
        for (name, srv) in map {
            let command = if let Some(c) = srv.get("command").and_then(Value::as_str) {
                let mut text = c.to_string();
                if let Some(args) = srv.get("args").and_then(Value::as_array) {
                    for a in args.iter().filter_map(Value::as_str) {
                        text.push(' ');
                        text.push_str(a);
                    }
                }
                text
            } else if let Some(u) = srv.get("url").and_then(Value::as_str) {
                safe_url(u)
            } else {
                continue;
            };
            out.entry(name.clone()).or_insert(command);
        }
    }
    out.into_iter()
        .map(|(name, command)| McpPart { name, command })
        .collect()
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

fn hash_files(snapshot: &Path, folder: &str, files: &[String]) -> anyhow::Result<String> {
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
    Ok(hex::encode(total.finalize()))
}

/// SHA-256 over the sorted `<dest>\0<sha256>\0<0|1 owner-exec>\n` lines of
/// exactly the files `materialise` writes. Writes nothing.
pub fn plugin_hash(snapshot: &Path, desc: &PluginDescription) -> anyhow::Result<String> {
    hash_files(snapshot, &desc.folder, &desc.files)
}

/// Copy the plugin's files into `dest` (created), keeping owner-exec.
pub fn materialise(snapshot: &Path, desc: &PluginDescription, dest: &Path) -> anyhow::Result<()> {
    use anyhow::Context;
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

/// The basic check over exactly the files a plugin install holds, plus each
/// MCP server's command. Locations are relative to the plugin tree. Writes
/// nothing.
pub fn plugin_check(snapshot: &Path, desc: &PluginDescription) -> CheckResult {
    let files: Vec<(String, PathBuf)> = desc
        .files
        .iter()
        .map(|f| (dest_of(&desc.folder, f), snapshot.join(f)))
        .collect();
    let commands: Vec<(String, String)> = desc
        .mcp_servers
        .iter()
        .map(|m| (m.name.clone(), m.command.clone()))
        .collect();
    check_files(&files, &commands)
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
