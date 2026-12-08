//! Catalog of a linked repo's skills and plugins, built from an unpacked
//! snapshot. Pure: reads the snapshot folder only, no network, no state.
//!
//! Rules are ported from the backend's `repo_connect_service.discover_repo`
//! and `plugin_import_service.resolve_plugin`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use scenery_core::basic_check::{check_tree_full, not_checked, CheckResult};
use scenery_core::safe_path::validate_single_component;
use scenery_core::skill_tree::survey_full;
use scenery_manifest::skill_md::frontmatter_name_description;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::input::{parse_repo_input, RepoRef};
use super::plugin::{describe_in, mcp_of, plugin_check, plugin_hash, DescribeError};

pub const MAX_CATALOG_SKILLS: usize = 1000;
pub const MAX_CATALOG_PLUGINS: usize = 500;
/// Largest `marketplace.json`, `plugin.json` or `SKILL.md` the catalog parses.
pub const MAX_CATALOG_JSON_BYTES: u64 = 1024 * 1024;

const MARKETPLACE_FILE: &str = ".claude-plugin/marketplace.json";
const PLUGIN_FILE: &str = ".claude-plugin/plugin.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub items: Vec<CatalogItem>,
    pub skills_found: usize,
    pub plugins_found: usize,
    pub truncated: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogItem {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub description: Option<String>,
    pub path: String,
    pub install_name: Option<String>,
    pub plugins: Vec<String>,
    pub content_hash: Option<String>,
    pub check: CheckResult,
    pub state: String,
    pub reason: Option<String>,
    pub source_kind: Option<String>,
    pub external: Option<ExternalSource>,
    pub contents: Option<PluginContents>,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub installed: Option<InstalledInfo>,
    /// Position of this plugin's entry in `marketplace.json`. The entry itself
    /// is re-read from the snapshot when needed: it can hold secrets (inline
    /// server environments), so it is never copied into the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalSource {
    pub repo: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginContents {
    pub commands: usize,
    pub agents: usize,
    pub skills: usize,
    pub hooks: usize,
    pub mcp_servers: usize,
    /// Language servers; omitted when there are none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lsp_servers: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledInfo {
    pub inventory_id: String,
    pub commit: String,
    pub content_hash: String,
    pub accepted_findings: bool,
    /// "managed" | "disabled"
    pub state: String,
    /// Present clients that hold no record of this plugin (plugins only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_clients: Vec<String>,
    /// Skills only: the catalog id of the plugin this copy was installed with
    /// (`market:<owner/repo>:plugin:<name>`). Such a skill is installed with the
    /// plugin, not alone. Omitted for a skill installed alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
}

struct SkillDir {
    /// Repo-relative, `/`-joined; "" for the repo root.
    path: String,
}

struct PluginDef {
    folder: Option<String>,
    explicit_skills: Option<Vec<String>>,
    item: CatalogItem,
}

/// Build the catalog of `snapshot` (the unpacked repo root).
pub fn build_catalog(repo: &RepoRef, snapshot: &Path, skipped_links: &[String]) -> Catalog {
    let id = repo.id();
    let mut warnings = Vec::new();
    let mut truncated = false;

    // Skills.
    let mut dirs = Vec::new();
    find_skill_dirs(snapshot, "", &mut dirs);
    dirs.sort_by(|a, b| a.path.cmp(&b.path));
    let skills_found = dirs.len();
    if dirs.len() > MAX_CATALOG_SKILLS {
        dirs.truncate(MAX_CATALOG_SKILLS);
        truncated = true;
    }
    let mut skills: Vec<CatalogItem> = dirs
        .iter()
        .map(|d| skill_item(repo, &id, snapshot, d, skipped_links))
        .collect();

    // Plugins.
    let (mut plugins, plugins_found, plugins_truncated) =
        plugin_defs(repo, &id, snapshot, &mut warnings);
    truncated |= plugins_truncated;

    // Membership.
    let skill_paths: Vec<String> = dirs.iter().map(|d| d.path.clone()).collect();
    let mut member_of: Vec<Vec<usize>> = vec![Vec::new(); skills.len()];
    for (pi, p) in plugins.iter().enumerate() {
        let Some(folder) = &p.folder else { continue };
        let Some(list) = &p.explicit_skills else {
            continue;
        };
        let wanted: Vec<String> = list.iter().filter_map(|s| join_rel(folder, s)).collect();
        for (si, sp) in skill_paths.iter().enumerate() {
            if wanted.iter().any(|w| within(sp, w)) {
                member_of[si].push(pi);
            }
        }
    }
    for (si, sp) in skill_paths.iter().enumerate() {
        let candidates: Vec<usize> = plugins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.explicit_skills.is_none())
            .filter(|(_, p)| p.folder.as_deref().is_some_and(|f| within(sp, f)))
            .map(|(i, _)| i)
            .collect();
        let longest = candidates
            .iter()
            .filter_map(|i| plugins[*i].folder.as_ref().map(|f| f.len()))
            .max();
        for i in candidates {
            if plugins[i].folder.as_ref().map(|f| f.len()) == longest {
                member_of[si].push(i);
            }
        }
        member_of[si].sort_unstable();
        member_of[si].dedup();
    }
    for (si, members) in member_of.iter().enumerate() {
        for &pi in members {
            skills[si].plugins.push(plugins[pi].item.id.clone());
            plugins[pi].item.skills.push(skills[si].id.clone());
        }
    }
    for p in &mut plugins {
        let folder = p.folder.clone();
        let mut contents = match &folder {
            Some(f) => plugin_contents(snapshot, f),
            None => (0, 0, 0, Vec::new()),
        };
        // Server names from the plugin folder, in file order.
        contents.3.sort();
        contents.3.dedup();
        let skills_n = p.item.skills.len();
        if folder.is_some() {
            p.item.contents = Some(PluginContents {
                commands: contents.0,
                agents: contents.1,
                skills: skills_n,
                hooks: contents.2,
                mcp_servers: contents.3.len(),
                lsp_servers: 0,
            });
            p.item.mcp_servers = contents.3;
        }
    }

    // A skill at the repo root would copy the whole snapshot: only a small
    // single-skill repo qualifies.
    for sk in skills.iter_mut().filter(|s| s.path.is_empty()) {
        if sk.state == "available" && plugins_found > 0 {
            sk.state = "not_supported".into();
            sk.reason = Some("root_skill_in_plugin_repo".into());
        }
    }

    let mut items = skills;
    items.extend(plugins.into_iter().map(|p| p.item));
    resolve_folder_plugins(&id, snapshot, &mut items);
    Catalog {
        items,
        skills_found,
        plugins_found,
        truncated,
        warnings,
    }
}

/// Decide each folder plugin: describable ones are `available` with their
/// plugin hash and check, the rest `not_supported` with a reason.
fn resolve_folder_plugins(id: &str, snapshot: &Path, items: &mut [CatalogItem]) {
    for i in 0..items.len() {
        if items[i].kind != "plugin" || items[i].state != "contents_only" {
            continue;
        }
        let item = items[i].clone();
        let reason = if item.id != format!("market:{id}:plugin:{}", item.name) {
            Some("duplicate_name")
        } else {
            match describe_in(snapshot, id, "", &item, items) {
                Ok(desc) => match plugin_hash(snapshot, &desc) {
                    Ok(hash) => {
                        let it = &mut items[i];
                        if let Some(c) = it.contents.as_mut() {
                            c.lsp_servers = desc.lsp_servers.len();
                        }
                        it.check = plugin_check(snapshot, &desc);
                        it.content_hash = Some(hash);
                        it.state = "available".into();
                        it.reason = None;
                        None
                    }
                    Err(_) => Some("source_unreadable"),
                },
                Err(DescribeError::InvalidName) => Some("invalid_name"),
                Err(DescribeError::NotAPlugin) => Some("source_missing"),
                Err(DescribeError::External) => Some("external_source"),
                Err(DescribeError::Unreadable(_)) => Some("source_unreadable"),
            }
        };
        if let Some(r) = reason {
            items[i].state = "not_supported".into();
            items[i].reason = Some(r.into());
        }
    }
}

// ---------------------------------------------------------------- skills

/// A skill at the repo root is installable only as a small single-skill repo.
const ROOT_SKILL_MAX_FILES: usize = 200;
const ROOT_SKILL_MAX_BYTES: u64 = 20 * 1024 * 1024;

fn find_skill_dirs(root: &Path, rel: &str, out: &mut Vec<SkillDir>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if fs::symlink_metadata(dir.join("SKILL.md")).is_ok_and(|m| m.is_file()) {
        out.push(SkillDir {
            path: rel.to_string(),
        });
        return;
    }
    let Ok(rd) = fs::read_dir(&dir) else { return };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !matches!(n.as_str(), ".git" | ".github" | "node_modules"))
        .collect();
    names.sort();
    for n in names {
        let child = if rel.is_empty() {
            n
        } else {
            format!("{rel}/{n}")
        };
        find_skill_dirs(root, &child, out);
    }
}

fn valid_install_name(name: &str) -> bool {
    validate_single_component("skill folder", name).is_ok()
        && name.len() <= 100
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn skill_item(
    repo: &RepoRef,
    id: &str,
    snapshot: &Path,
    d: &SkillDir,
    skipped_links: &[String],
) -> CatalogItem {
    let folder = if d.path.is_empty() {
        snapshot.to_path_buf()
    } else {
        snapshot.join(&d.path)
    };
    let folder_name = if d.path.is_empty() {
        repo.repo.clone()
    } else {
        d.path.rsplit('/').next().unwrap_or("").to_string()
    };
    let skill_md = read_capped(&folder.join("SKILL.md"));
    let (fm_name, description) = match &skill_md {
        Capped::Text(c) => frontmatter_name_description(c),
        _ => (None, None),
    };
    // One walk of everything a copy installs: the hash, the root skill's size
    // limits and (below) the check all see the same files.
    let surveyed = survey_full(&folder).ok();
    let root_too_large = d.path.is_empty()
        && surveyed
            .as_ref()
            .map(|sv| sv.files > ROOT_SKILL_MAX_FILES || sv.bytes > ROOT_SKILL_MAX_BYTES)
            .unwrap_or(true);
    let (state, reason) = if !valid_install_name(&folder_name) {
        ("not_supported", Some("invalid_name"))
    } else if matches!(skill_md, Capped::TooBig) {
        ("not_supported", Some("skill_md_too_large"))
    } else if root_too_large {
        ("not_supported", Some("root_skill_too_large"))
    } else if skipped_links.iter().any(|l| within(l, &d.path)) {
        ("not_supported", Some("has_symlink"))
    } else if surveyed.is_none() {
        // Over the walking caps: it cannot be hashed, so it cannot be installed.
        ("not_supported", Some("too_large"))
    } else {
        ("available", None)
    };
    CatalogItem {
        id: format!(
            "market:{id}:skill:{}",
            if d.path.is_empty() { "." } else { &d.path }
        ),
        kind: "skill".into(),
        name: fm_name.unwrap_or_else(|| folder_name.clone()),
        description,
        path: d.path.clone(),
        install_name: Some(folder_name),
        plugins: Vec::new(),
        content_hash: surveyed.map(|s| s.tree_hash),
        check: check_tree_full(&folder),
        state: state.into(),
        reason: reason.map(String::from),
        source_kind: None,
        external: None,
        contents: None,
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        installed: None,
        entry_index: None,
    }
}

// --------------------------------------------------------------- plugins

/// A file read with an upper bound: never more than the cap is held.
enum Capped {
    Text(String),
    TooBig,
    Unreadable,
}

fn read_capped(path: &Path) -> Capped {
    use std::io::Read;
    let Ok(file) = fs::File::open(path) else {
        return Capped::Unreadable;
    };
    let mut buf = Vec::new();
    if file
        .take(MAX_CATALOG_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        return Capped::Unreadable;
    }
    if buf.len() as u64 > MAX_CATALOG_JSON_BYTES {
        return Capped::TooBig;
    }
    match String::from_utf8(buf) {
        Ok(t) => Capped::Text(t),
        Err(_) => Capped::Unreadable,
    }
}

/// `Err(true)`: over the size cap; `Err(false)`: missing or not JSON.
pub(super) fn read_json_capped(path: &Path) -> Result<Value, bool> {
    match read_capped(path) {
        Capped::Text(t) => serde_json::from_str(&t).map_err(|_| false),
        Capped::TooBig => Err(true),
        Capped::Unreadable => Err(false),
    }
}

fn read_json(path: &Path) -> Result<Value, ()> {
    read_json_capped(path).map_err(|_| ())
}

fn plugin_defs(
    repo: &RepoRef,
    id: &str,
    snapshot: &Path,
    warnings: &mut Vec<String>,
) -> (Vec<PluginDef>, usize, bool) {
    let market_path = snapshot.join(MARKETPLACE_FILE);
    let mut defs: Vec<PluginDef> = Vec::new();
    let mut found = 0;
    let mut truncated = false;
    if market_path.exists() {
        match read_json_capped(&market_path) {
            Err(true) => warnings.push(format!("{MARKETPLACE_FILE} is too large to read")),
            Err(false) => warnings.push(format!("{MARKETPLACE_FILE} could not be read")),
            Ok(v) => {
                let entries: &[Value] = v
                    .get("plugins")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                found = entries.len();
                if entries.len() > MAX_CATALOG_PLUGINS {
                    truncated = true;
                }
                for (i, e) in entries.iter().take(MAX_CATALOG_PLUGINS).enumerate() {
                    if let Some(d) = marketplace_entry(id, snapshot, e, i, &defs) {
                        defs.push(d);
                    }
                }
            }
        }
    } else if snapshot.join(PLUGIN_FILE).exists() {
        match read_json_capped(&snapshot.join(PLUGIN_FILE)) {
            Err(true) => {
                found = 1;
                let mut def =
                    folder_plugin(id, repo.repo.clone(), None, String::new(), None, &defs);
                def.item.state = "not_supported".into();
                def.item.reason = Some("plugin_json_too_large".into());
                defs.push(def);
            }
            Err(false) => warnings.push(format!("{PLUGIN_FILE} could not be read")),
            Ok(v) => {
                found = 1;
                let name = v
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| repo.repo.clone());
                let description = v
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                defs.push(folder_plugin(
                    id,
                    name,
                    description,
                    String::new(),
                    None,
                    &defs,
                ));
            }
        }
    }
    (defs, found, truncated)
}

fn unique_plugin_id(id: &str, name: &str, defs: &[PluginDef]) -> String {
    let base = format!("market:{id}:plugin:{name}");
    let mut candidate = base.clone();
    let mut n = 2;
    while defs.iter().any(|d| d.item.id == candidate) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    candidate
}

fn plugin_item(item_id: String, name: String, description: Option<String>) -> CatalogItem {
    CatalogItem {
        id: item_id,
        kind: "plugin".into(),
        name,
        description,
        path: String::new(),
        install_name: None,
        plugins: Vec::new(),
        content_hash: None,
        check: not_checked(),
        state: "not_supported".into(),
        reason: None,
        source_kind: None,
        external: None,
        contents: None,
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        installed: None,
        entry_index: None,
    }
}

fn folder_plugin(
    id: &str,
    name: String,
    description: Option<String>,
    folder: String,
    explicit_skills: Option<Vec<String>>,
    defs: &[PluginDef],
) -> PluginDef {
    let mut item = plugin_item(
        unique_plugin_id(id, &name, defs),
        name.clone(),
        description.clone(),
    );
    item.path = folder.clone();
    item.source_kind = Some("folder".into());
    item.state = "contents_only".into();
    item.reason = Some("plugin_install_later".into());
    PluginDef {
        folder: Some(folder),
        explicit_skills,
        item,
    }
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn marketplace_entry(
    id: &str,
    snapshot: &Path,
    e: &Value,
    index: usize,
    defs: &[PluginDef],
) -> Option<PluginDef> {
    let name = str_field(e, "name").unwrap_or_else(|| format!("plugin-{}", index + 1));
    let description = str_field(e, "description");
    let explicit = e.get("skills").and_then(Value::as_array).map(|a| {
        a.iter()
            .filter_map(|s| s.as_str().map(str::to_string))
            .collect::<Vec<_>>()
    });
    match e.get("source") {
        Some(Value::String(s)) => {
            let mut def = match normalise_folder(s) {
                Some(folder) if snapshot.join(&folder).is_dir() || folder.is_empty() => {
                    folder_plugin(id, name, description, folder, explicit, defs)
                }
                _ => {
                    let mut item = plugin_item(
                        unique_plugin_id(id, &name, defs),
                        name.clone(),
                        description.clone(),
                    );
                    item.source_kind = Some("folder".into());
                    item.reason = Some("source_missing".into());
                    PluginDef {
                        folder: None,
                        explicit_skills: explicit,
                        item,
                    }
                }
            };
            def.item.entry_index = Some(index);
            // A folder plugin's own plugin.json can supply a description.
            if def.item.description.is_none() {
                if let Some(folder) = &def.folder {
                    let pj = snapshot.join(folder).join(PLUGIN_FILE);
                    if let Ok(v) = read_json(&pj) {
                        def.item.description = str_field(&v, "description");
                    }
                }
            }
            Some(def)
        }
        Some(obj @ Value::Object(_)) => {
            let kind = str_field(obj, "source").unwrap_or_default();
            let mut item = plugin_item(
                unique_plugin_id(id, &name, defs),
                name.clone(),
                description.clone(),
            );
            let url = str_field(obj, "url");
            let (source_kind, external) = match kind.as_str() {
                "github" => (
                    "github",
                    Some(ExternalSource {
                        repo: str_field(obj, "repo"),
                        url: None,
                        path: str_field(obj, "path"),
                        sha: str_field(obj, "sha"),
                    }),
                ),
                "url" => (
                    "url",
                    Some(ExternalSource {
                        repo: url.as_deref().and_then(github_repo_of),
                        url: url.clone(),
                        path: None,
                        sha: str_field(obj, "sha"),
                    }),
                ),
                "git-subdir" => (
                    "git_subdir",
                    Some(ExternalSource {
                        repo: url.as_deref().and_then(github_repo_of),
                        url: url.clone(),
                        path: str_field(obj, "path"),
                        sha: str_field(obj, "sha"),
                    }),
                ),
                _ => ("other", None),
            };
            let github = external.as_ref().is_some_and(|x| x.repo.is_some());
            item.source_kind = Some(source_kind.into());
            item.reason = Some(
                if github {
                    "external_source"
                } else {
                    "unsupported_source"
                }
                .into(),
            );
            item.external = external;
            Some(PluginDef {
                folder: None,
                explicit_skills: None,
                item,
            })
        }
        _ => {
            let mut item = plugin_item(
                unique_plugin_id(id, &name, defs),
                name.clone(),
                description.clone(),
            );
            item.source_kind = Some("other".into());
            item.reason = Some("unsupported_source".into());
            Some(PluginDef {
                folder: None,
                explicit_skills: None,
                item,
            })
        }
    }
}

fn github_repo_of(url: &str) -> Option<String> {
    let lower = url.to_lowercase();
    if !lower.contains("github.com") {
        return None;
    }
    parse_repo_input(url).ok().map(|r| r.id())
}

/// A marketplace folder source to a clean repo-relative path ("" is the
/// root). `None` when it would leave the snapshot.
pub(super) fn normalise_folder(s: &str) -> Option<String> {
    let mut parts = Vec::new();
    for c in Path::new(s).components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?.to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Join an explicit-skills entry (`./skills/x`) onto a plugin folder.
pub(super) fn join_rel(folder: &str, entry: &str) -> Option<String> {
    let rel = normalise_folder(entry)?;
    Some(match (folder.is_empty(), rel.is_empty()) {
        (true, _) => rel,
        (false, true) => folder.to_string(),
        (false, false) => format!("{folder}/{rel}"),
    })
}

/// Is `path` equal to or under `folder` ("" is everything)?
pub(super) fn within(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// (commands, agents, hook events, mcp server names) of a plugin folder.
fn plugin_contents(snapshot: &Path, folder: &str) -> (usize, usize, usize, Vec<String>) {
    let dir: PathBuf = if folder.is_empty() {
        snapshot.to_path_buf()
    } else {
        snapshot.join(folder)
    };
    let commands = count_md(&dir.join("commands"));
    let agents = count_md(&dir.join("agents"));
    let plugin_json = read_json(&dir.join(PLUGIN_FILE)).ok();
    let mut hooks: BTreeSet<String> = BTreeSet::new();
    if let Ok(v) = read_json(&dir.join("hooks/hooks.json")) {
        let map = v.get("hooks").and_then(Value::as_object).or(v.as_object());
        if let Some(m) = map {
            hooks.extend(m.keys().cloned());
        }
    }
    if let Some(m) = plugin_json
        .as_ref()
        .and_then(|v| v.get("hooks"))
        .and_then(Value::as_object)
    {
        hooks.extend(m.keys().cloned());
    }
    // The same reading as the plugin description: `.mcp.json` with or without
    // the `mcpServers` wrapper, and the manifest's inline `mcpServers`.
    let mut values: Vec<Value> = Vec::new();
    if let Ok(v) = read_json(&dir.join(".mcp.json")) {
        values.push(v);
    }
    if let Some(m) = plugin_json
        .as_ref()
        .and_then(|v| v.get("mcpServers"))
        .filter(|m| m.is_object())
    {
        values.push(serde_json::json!({ "mcpServers": m }));
    }
    let servers: Vec<String> = mcp_of(&values).into_iter().map(|m| m.name).collect();
    (commands, agents, hooks.len(), servers)
}

fn count_md(dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            n += count_md(&e.path());
        } else if t.is_file() && e.path().extension().is_some_and(|x| x == "md") {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
