//! Plugin marketplace pusher — makes a governed Scenery plugin appear in
//! Claude Code's `/plugin list` as a self-contained bundle.
//!
//! # Why a marketplace?
//!
//! Claude Code does NOT list "loose" plugin directories. A plugin only shows in
//! `/plugin list` (and has its skills/commands loaded) when it comes from a
//! **registered marketplace** and is **enabled**. We therefore maintain a local
//! directory marketplace named `scenery` and register/enable plugins into it
//! by writing the same on-disk state the `claude plugin` CLI produces — verified
//! empirically (see the BUG card). No shell-out to `claude` is required, so this
//! works from the daemon regardless of its PATH.
//!
//! # What we write (all under `~/.claude`)
//!
//! | Path | Purpose |
//! |------|---------|
//! | `plugins/marketplaces/scenery/.claude-plugin/marketplace.json` | catalog listing every VH plugin |
//! | `plugins/marketplaces/scenery/plugins/<slug>/.claude-plugin/plugin.json` | per-plugin manifest |
//! | `plugins/marketplaces/scenery/plugins/<slug>/skills/<id>/SKILL.md` | bundled skill content |
//! | `plugins/cache/scenery/<slug>/<version>/` | install cache (copy of the plugin dir) |
//! | `plugins/known_marketplaces.json` | marketplace registry (merge `scenery`) |
//! | `plugins/installed_plugins.json` | installed-plugin registry v2 (merge `<slug>@scenery`) |
//! | `settings.json` | merge `extraKnownMarketplaces.scenery` + `enabledPlugins["<slug>@scenery"]` |
//! | `plugins/marketplaces/scenery/.scenery/bundled-skills.json` | which registry skills (id → version) Scenery bundled into each plugin |
//!
//! The bundled-skills record is what lets a skill revoke strip that skill
//! from plugins installed earlier ([`plugins_bundling_skill`] +
//! [`remove_bundled_skill`]). It lives outside every plugin tree, so an
//! imported plugin's mirrored files can never forge an entry, and only
//! skills Scenery itself bundled from the registry are ever listed — an
//! imported plugin's own `skills/<name>` folder, or any plugin from another
//! marketplace, is never touched.
//!
//! All writes honour the `SCENERY_DISABLE_FILESYSTEM_RECONCILER` killswitch.

use anyhow::{Context, Result};
use fs2::FileExt;
use scenery_core::fs_retry;
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
};
use tracing::{debug, info};

/// Marketplace name (the `@<marketplace>` suffix Claude Code uses).
pub const MARKETPLACE_NAME: &str = "scenery";

/// A skill to bundle inside a plugin: its id plus the raw SKILL.md and any
/// sibling files (prompts/, etc.).
#[derive(Debug, Clone)]
pub struct BundledSkill {
    pub skill_id: String,
    /// The registry version whose content is in `skill_md`/`files` — the one
    /// that passed the revocation gate. Recorded so a later version-scoped
    /// skill revoke can find the plugins carrying exactly that version.
    pub version: String,
    pub skill_md: Vec<u8>,
    pub files: Vec<(String, Vec<u8>)>,
    /// Entries of `files` that must be written executable (`scripts/`).
    pub executables: Vec<String>,
}

/// Everything needed to materialize a governed plugin into the local
/// marketplace and register/enable it in Claude Code.
#[derive(Debug, Clone)]
pub struct PluginBundle {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    /// Registry-skill bundling: skills referenced by id and downloaded from the
    /// registry (used for Scenery-published plugins).
    pub skills: Vec<BundledSkill>,
    /// Imported-plugin content: the plugin's declarative source tree mirrored
    /// from GitHub (`relative_path -> bytes`), written verbatim into the plugin
    /// dir. When non-empty this takes precedence over `skills` — the files
    /// already include `.claude-plugin/plugin.json`, `commands/`, `agents/`,
    /// `skills/`, etc.
    pub files: Vec<(String, Vec<u8>)>,
    /// Paths in `files` that git marks executable (hook and script entry
    /// points). Written with mode 0755 so the plugin runs as it would natively.
    pub executables: Vec<String>,
}

fn reconciler_disabled() -> bool {
    std::env::var_os("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_some()
}

fn home() -> Result<PathBuf> {
    scenery_core::home::home_dir()
        .ok_or_else(|| anyhow::anyhow!("plugin_marketplace: HOME not resolvable"))
}

fn plugins_dir(home: &Path) -> PathBuf {
    home.join(".claude").join("plugins")
}

/// Source dir of the local `scenery` directory marketplace.
fn marketplace_dir(home: &Path) -> PathBuf {
    plugins_dir(home)
        .join("marketplaces")
        .join(MARKETPLACE_NAME)
}

/// Plugin key as Claude Code addresses it: `<slug>@scenery`.
fn plugin_key(slug: &str) -> String {
    format!("{slug}@{MARKETPLACE_NAME}")
}

/// Refuse a plugin slug or version that is not exactly one plain path
/// component. Both arrive from the backend (the version verbatim from a
/// third-party `plugin.json`) and are joined into marketplace and cache paths
/// that are then `remove_dir_all`'d and refilled, so an empty value, `.`,
/// `..`, a separator, or a root/drive prefix would aim those operations
/// outside the `scenery` dirs.
fn ensure_single_path_component(what: &str, value: &str) -> Result<()> {
    let mut components = Path::new(value).components();
    let single_normal = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(c)), None) if c == OsStr::new(value)
    );
    if !single_normal || value.contains(['/', '\\']) {
        anyhow::bail!(
            "plugin_marketplace: refusing plugin {what} {value:?}: not a single path component"
        );
    }
    Ok(())
}

/// Install (or refresh) a governed plugin so it appears enabled in
/// `/plugin list`, bundling its skills. Idempotent.
pub fn install_plugin_bundle(bundle: &PluginBundle) -> Result<()> {
    // Windows: plugin files are held until the Clients plan.
    scenery_core::platform::require_client_config_ready("plugin install")?;
    if reconciler_disabled() {
        return Ok(());
    }
    ensure_single_path_component("slug", &bundle.slug)?;
    ensure_single_path_component("version", &bundle.version)?;
    let home = home()?;
    let mp = marketplace_dir(&home);
    let plugin_src = mp.join("plugins").join(&bundle.slug);

    // 1. Write the per-plugin dir in the marketplace source (plugin.json + skills).
    write_plugin_source(&plugin_src, bundle)?;

    // 2. Refresh marketplace.json so the catalog lists this plugin.
    upsert_marketplace_manifest(&mp, bundle)?;

    // 3. Copy the plugin dir into the install cache.
    let cache = plugins_dir(&home)
        .join("cache")
        .join(MARKETPLACE_NAME)
        .join(&bundle.slug)
        .join(&bundle.version);
    if cache.exists() {
        fs_retry::remove_dir_all(&cache).ok();
    }
    copy_dir_recursive(&plugin_src, &cache)
        .with_context(|| format!("plugin_marketplace: failed to populate cache {cache:?}"))?;

    // 4. Register the marketplace + record the install + enable the plugin.
    let now = scenery_core::timefmt::now_rfc3339();
    upsert_known_marketplaces(&home, &mp, &now)?;
    upsert_installed_plugins(&home, &bundle.slug, &bundle.version, &cache, &now)?;

    // 4a. Record which registry skills this plugin carries. Imported plugins
    //     (verbatim source tree) get an empty set: their skill folders are the
    //     plugin author's, not registry skills, so a skill revoke never strips
    //     them. Written only once the plugin it
    //     describes is recorded as installed.
    let registry_skills: Map<String, Value> = if bundle.files.is_empty() {
        bundle
            .skills
            .iter()
            .map(|s| (s.skill_id.clone(), json!(s.version)))
            .collect()
    } else {
        Map::new()
    };
    edit_json_create(&bundled_record_path(&mp), |root| {
        ensure_object(root).insert(
            bundle.slug.clone(),
            json!({ "version": bundle.version, "skills": registry_skills }),
        );
    })?;

    upsert_settings(&home, &mp, &bundle.slug)?;

    // 5. Drop the cache of any version this one replaced.
    if let Some(slug_cache) = cache.parent() {
        remove_other_versions(slug_cache, &bundle.version);
    }

    info!(
        slug = %bundle.slug,
        skills = bundle.skills.len(),
        "plugin_marketplace: installed plugin into scenery marketplace"
    );
    Ok(())
}

/// List governed plugins currently recorded in `installed_plugins.json`,
/// scoped to entries registered under the `scenery` marketplace (keys of
/// shape `<slug>@scenery`). Returns `plugin_slug -> version`.
///
/// This is the local-state side of the RB1 snapshot reconcile (see
/// `sync::reconciler::build_derived_plugin_events_blocking`) — the daemon has
/// no separate SQLite table for plugin installs (unlike `mcp_installations`),
/// so `installed_plugins.json` itself is the durable local record.
///
/// Deliberately excludes every other marketplace's entries: a plugin the user
/// installed manually via `claude plugin install` (or from any marketplace
/// other than ours) must never be treated as a governed install — the
/// snapshot reconciler's orphan-removal only ever acts on what this returns,
/// so a non-governed plugin can never be deleted by convergence.
pub fn list_governed_plugins() -> Result<HashMap<String, String>> {
    if reconciler_disabled() {
        return Ok(HashMap::new());
    }
    let home = home()?;
    let path = plugins_dir(&home).join("installed_plugins.json");
    let Some(root) = read_json(&path) else {
        return Ok(HashMap::new());
    };
    let suffix = format!("@{MARKETPLACE_NAME}");
    let mut out = HashMap::new();
    if let Some(plugins) = root.get("plugins").and_then(Value::as_object) {
        for (key, entries) in plugins {
            let Some(slug) = key.strip_suffix(suffix.as_str()) else {
                continue;
            };
            let version = entries
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|e| e.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            out.insert(slug.to_string(), version);
        }
    }
    Ok(out)
}

/// Is anything of governed plugin `slug` still present locally: its source or
/// cache dir, its marketplace entry, bundled-skills record, `installed_plugins`
/// key or `enabledPlugins` key? Read-only, so a redelivered revoke can skip
/// [`uninstall_plugin_bundle`] (and its file rewrites) when this is false,
/// while any partial leftover still reports true and gets cleaned.
pub fn plugin_has_local_state(slug: &str) -> Result<bool> {
    let (content, corrupt) = local_state(slug)?;
    Ok(content || corrupt)
}

/// `(parseable governed content present, a corrupt user-owned file present)`.
fn local_state(slug: &str) -> Result<(bool, bool)> {
    if reconciler_disabled() {
        return Ok((false, false));
    }
    ensure_single_path_component("slug", slug)?;
    let home = home()?;
    let mp = marketplace_dir(&home);
    let key = plugin_key(slug);
    if mp.join("plugins").join(slug).exists()
        || plugins_dir(&home)
            .join("cache")
            .join(MARKETPLACE_NAME)
            .join(slug)
            .exists()
        || read_bundled_record(&mp).contains_key(slug)
    {
        return Ok((true, false));
    }
    let in_manifest = read_json(&mp.join(".claude-plugin").join("marketplace.json"))
        .and_then(|r| {
            r.get("plugins").and_then(Value::as_array).map(|a| {
                a.iter()
                    .any(|p| p.get("name").and_then(Value::as_str) == Some(slug))
            })
        })
        .unwrap_or(false);
    let installed = read_json(&plugins_dir(&home).join("installed_plugins.json"))
        .and_then(|r| r.get("plugins").and_then(|p| p.get(&key)).map(|_| true))
        .unwrap_or(false);
    let enabled = read_json(&home.join(".claude").join("settings.json"))
        .and_then(|r| {
            r.get("enabledPlugins")
                .and_then(|p| p.get(&key))
                .map(|_| true)
        })
        .unwrap_or(false);
    // A corrupt user-owned file is never rewritten, so it can never be
    // cleaned: report it so the revoke keeps WARNing instead of going silent
    // once it is the only leftover.
    let corrupt = [
        plugins_dir(&home).join("installed_plugins.json"),
        home.join(".claude").join("settings.json"),
    ]
    .iter()
    .any(|p| is_unparseable_json(p));
    Ok((in_manifest || installed || enabled, corrupt))
}

/// A plugin teardown that finished every step but reported errors.
/// `removed_any` is true when governed content existed and the steps that
/// could run removed it, so the caller still records a state change.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct PartialTeardown {
    pub removed_any: bool,
    message: String,
}

/// Remove a governed plugin from the marketplace, cache, and Claude Code
/// registries. Idempotent.
///
/// Every step runs even if an earlier one failed (a corrupt user-owned
/// `installed_plugins.json` must not stop the `settings.json` cleanup); the
/// errors are collected and returned together at the end. An existing,
/// unparseable user-owned file is never rewritten (see [`edit_json_create`]).
pub fn uninstall_plugin_bundle(slug: &str) -> Result<()> {
    // Windows: plugin files are held until the Clients plan.
    scenery_core::platform::require_client_config_ready("plugin removal")?;
    if reconciler_disabled() {
        return Ok(());
    }
    ensure_single_path_component("slug", slug)?;
    let home = home()?;
    let mp = marketplace_dir(&home);
    let key = plugin_key(slug);
    let mut errors: Vec<String> = Vec::new();
    // Read before anything is removed (see `PartialTeardown`).
    let had_content = local_state(slug).map(|(c, _)| c).unwrap_or(false);

    fs_retry::remove_dir_all(&mp.join("plugins").join(slug)).ok();
    fs_retry::remove_dir_all(
        &plugins_dir(&home)
            .join("cache")
            .join(MARKETPLACE_NAME)
            .join(slug),
    )
    .ok();
    if let Err(e) = remove_from_marketplace_manifest(&mp, slug) {
        errors.push(format!("{e:#}"));
    }
    let bundled = edit_json(&bundled_record_path(&mp), |root| {
        if let Some(obj) = root.as_object_mut() {
            obj.remove(slug);
        }
    });
    if let Err(e) = bundled {
        errors.push(format!("{e:#}"));
    }

    // installed_plugins.json: drop the key.
    let installed = edit_json(&plugins_dir(&home).join("installed_plugins.json"), |root| {
        if let Some(plugins) = root.get_mut("plugins").and_then(Value::as_object_mut) {
            plugins.remove(&key);
        }
    });
    if let Err(e) = installed {
        errors.push(format!("{e:#}"));
    }
    // settings.json: drop the enabledPlugins entry (leave the marketplace registered).
    let settings = edit_json(&home.join(".claude").join("settings.json"), |root| {
        if let Some(enabled) = root
            .get_mut("enabledPlugins")
            .and_then(Value::as_object_mut)
        {
            enabled.remove(&key);
        }
    });
    if let Err(e) = settings {
        errors.push(format!("{e:#}"));
    }

    if !errors.is_empty() {
        return Err(anyhow::Error::new(PartialTeardown {
            removed_any: had_content,
            message: format!("plugin '{slug}' teardown incomplete: {}", errors.join("; ")),
        }));
    }

    info!(
        slug,
        "plugin_marketplace: uninstalled plugin from scenery marketplace"
    );
    Ok(())
}

/// Remove the whole `scenery` marketplace from `~/.claude`: every
/// `<slug>@scenery` plugin (registry + enabledPlugins entries), the
/// marketplace source dir, the install cache, and our `scenery` keys in
/// `known_marketplaces.json` and `settings.json` (`extraKnownMarketplaces`).
/// Every other key/marketplace (e.g. `claude-plugins-official`) is left
/// intact. Used by full `scenery uninstall`; deliberately ignores the
/// reconciler killswitch since the user asked for removal. Idempotent.
/// Returns the plugin slugs that were registered or present.
pub fn uninstall_marketplace() -> Result<Vec<String>> {
    // Windows: plugin files are held until the Clients plan.
    scenery_core::platform::require_client_config_ready("plugin marketplace removal")?;
    let home = home()?;
    let mp = marketplace_dir(&home);
    let suffix = format!("@{MARKETPLACE_NAME}");
    let mut slugs: std::collections::BTreeSet<String> =
        read_bundled_record(&mp).into_keys().collect();
    let installed = plugins_dir(&home).join("installed_plugins.json");
    if let Some(root) = read_json(&installed) {
        if let Some(plugins) = root.get("plugins").and_then(Value::as_object) {
            slugs.extend(
                plugins
                    .keys()
                    .filter_map(|k| k.strip_suffix(suffix.as_str()))
                    .map(str::to_string),
            );
        }
    }
    if let Ok(rd) = fs::read_dir(mp.join("plugins")) {
        slugs.extend(
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string()),
        );
    }

    edit_json(&installed, |root| {
        if let Some(plugins) = root.get_mut("plugins").and_then(Value::as_object_mut) {
            plugins.retain(|k, _| !k.ends_with(suffix.as_str()));
        }
    })?;
    edit_json(
        &plugins_dir(&home).join("known_marketplaces.json"),
        |root| {
            if let Some(obj) = root.as_object_mut() {
                obj.remove(MARKETPLACE_NAME);
            }
        },
    )?;
    edit_json(&home.join(".claude").join("settings.json"), |root| {
        if let Some(enabled) = root
            .get_mut("enabledPlugins")
            .and_then(Value::as_object_mut)
        {
            enabled.retain(|k, _| !k.ends_with(suffix.as_str()));
        }
        if let Some(extra) = root
            .get_mut("extraKnownMarketplaces")
            .and_then(Value::as_object_mut)
        {
            extra.remove(MARKETPLACE_NAME);
        }
    })?;
    for dir in [
        mp.clone(),
        plugins_dir(&home).join("cache").join(MARKETPLACE_NAME),
    ] {
        if dir.exists() {
            fs_retry::remove_dir_all(&dir)
                .with_context(|| format!("plugin_marketplace: remove {dir:?}"))?;
        }
    }
    info!("plugin_marketplace: removed the scenery marketplace");
    Ok(slugs.into_iter().collect())
}

// ── Bundled registry skills record ──────────────────────────────────────────

fn bundled_record_path(mp: &Path) -> PathBuf {
    mp.join(".scenery").join("bundled-skills.json")
}

/// `slug -> (plugin_version, skill_id -> skill_version)` from the record.
fn read_bundled_record(mp: &Path) -> HashMap<String, (String, HashMap<String, String>)> {
    let Some(root) = read_json(&bundled_record_path(mp)) else {
        return HashMap::new();
    };
    let Some(obj) = root.as_object() else {
        return HashMap::new();
    };
    obj.iter()
        .map(|(slug, entry)| {
            let version = entry
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let skills = entry
                .get("skills")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .map(|(id, v)| (id.clone(), v.as_str().unwrap_or("").to_string()))
                        .collect()
                })
                .unwrap_or_default();
            (slug.clone(), (version, skills))
        })
        .collect()
}

/// Slugs Scenery itself installed into its marketplace under
/// `plugins_dir`, per the bundled-skills record (which lives outside every
/// plugin tree, so a plugin can't forge an entry). The F1 adoption scan
/// skips exactly these; anything else in our marketplace directory is
/// reported like any other plugin.
pub fn recorded_plugin_slugs_in(plugins_dir: &Path) -> std::collections::HashSet<String> {
    read_bundled_record(&plugins_dir.join("marketplaces").join(MARKETPLACE_NAME))
        .into_keys()
        .collect()
}

/// The registry skill ids Scenery bundled into plugin `slug` under
/// `plugins_dir` (`~/.claude/plugins`), sorted. Read only.
pub fn bundled_skills_in(plugins_dir: &Path, slug: &str) -> Vec<String> {
    let mut ids: Vec<String> =
        read_bundled_record(&plugins_dir.join("marketplaces").join(MARKETPLACE_NAME))
            .remove(slug)
            .map(|(_, skills)| skills.into_keys().collect())
            .unwrap_or_default();
    ids.sort();
    ids
}

/// Does the bundled-skills record have an entry for `slug`? A governed
/// plugin without one was written by an older daemon, before the record
/// existed; the snapshot reconcile reinstalls it once so its registry
/// skills become revocable.
pub fn has_bundled_skill_record(slug: &str) -> Result<bool> {
    if reconciler_disabled() {
        return Ok(true);
    }
    let mp = marketplace_dir(&home()?);
    Ok(read_bundled_record(&mp).contains_key(slug))
}

/// Slugs of Scenery-installed plugins that bundle registry skill
/// `skill_id` — at `version` when given, at any version otherwise.
pub fn plugins_bundling_skill(skill_id: &str, version: Option<&str>) -> Result<Vec<String>> {
    if reconciler_disabled() {
        return Ok(Vec::new());
    }
    let mp = marketplace_dir(&home()?);
    let version = version.map(str::trim).filter(|v| !v.is_empty());
    let mut slugs: Vec<String> = read_bundled_record(&mp)
        .into_iter()
        .filter(|(_, (_, skills))| match (skills.get(skill_id), version) {
            (Some(_), None) => true,
            (Some(bundled), Some(v)) => bundled == v,
            (None, _) => false,
        })
        .map(|(slug, _)| slug)
        .collect();
    slugs.sort();
    Ok(slugs)
}

/// Remove registry skill `skill_id` from Scenery-installed plugin `slug`
/// (marketplace source and install cache — the copy Claude Code loads) and
/// drop it from the record. Acts only when the record says Scenery
/// bundled that skill into that plugin, so an imported plugin's own folder
/// of the same name is never touched. Returns whether anything was removed.
/// Idempotent.
///
/// The caller must hold the `"plugin:<slug>"` reconciler lock — this
/// rewrites the same tree `install_plugin_bundle` does.
pub fn remove_bundled_skill(slug: &str, skill_id: &str) -> Result<bool> {
    // Windows: plugin files are held until the Clients plan.
    scenery_core::platform::require_client_config_ready("bundled skill removal from a plugin")?;
    if reconciler_disabled() {
        return Ok(false);
    }
    ensure_single_path_component("slug", slug)?;
    ensure_single_path_component("skill id", skill_id)?;
    let home = home()?;
    let mp = marketplace_dir(&home);
    let Some((plugin_version, skills)) = read_bundled_record(&mp).remove(slug) else {
        return Ok(false);
    };
    if !skills.contains_key(skill_id) {
        return Ok(false);
    }

    let mut dirs = vec![mp.join("plugins").join(slug).join("skills").join(skill_id)];
    if ensure_single_path_component("version", &plugin_version).is_ok() {
        dirs.push(
            plugins_dir(&home)
                .join("cache")
                .join(MARKETPLACE_NAME)
                .join(slug)
                .join(&plugin_version)
                .join("skills")
                .join(skill_id),
        );
    }
    for dir in &dirs {
        if dir.exists() {
            fs_retry::remove_dir_all(dir)
                .with_context(|| format!("plugin_marketplace: remove {dir:?}"))?;
        }
    }

    edit_json(&bundled_record_path(&mp), |root| {
        if let Some(skills) = root
            .get_mut(slug)
            .and_then(|e| e.get_mut("skills"))
            .and_then(Value::as_object_mut)
        {
            skills.remove(skill_id);
        }
    })?;

    info!(
        slug,
        skill_id, "plugin_marketplace: removed revoked skill from governed plugin"
    );
    Ok(true)
}

/// Remove every version dir under a plugin's cache except `keep`.
fn remove_other_versions(slug_cache: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(slug_cache) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name() != OsStr::new(keep) {
            if let Err(e) = fs_retry::remove_dir_all(&entry.path()) {
                debug!(path = ?entry.path(), error = %e, "plugin_marketplace: old cache not removed");
            }
        }
    }
}

// ── Marketplace source dir ──────────────────────────────────────────────────

fn write_plugin_source(plugin_src: &Path, bundle: &PluginBundle) -> Result<()> {
    // Before anything is removed or written: names that are one file on a
    // case-insensitive disk are refused and the current version stays.
    if bundle.files.is_empty() {
        for skill in &bundle.skills {
            let names =
                std::iter::once("SKILL.md").chain(skill.files.iter().map(|(r, _)| r.as_str()));
            scenery_core::name_collision::check_rel_paths(names)?;
        }
    } else {
        scenery_core::name_collision::check_rel_paths(
            bundle.files.iter().map(|(r, _)| r.as_str()),
        )?;
    }
    // Start clean so removed content doesn't linger.
    if plugin_src.exists() {
        fs_retry::remove_dir_all(plugin_src).ok();
    }
    let claude_plugin = plugin_src.join(".claude-plugin");
    fs::create_dir_all(&claude_plugin)
        .with_context(|| format!("plugin_marketplace: mkdir {claude_plugin:?}"))?;

    // Imported plugins: write the mirrored source tree verbatim. It already
    // carries .claude-plugin/plugin.json + commands/agents/skills.
    if !bundle.files.is_empty() {
        let mut wrote_plugin_json = false;
        for (rel, bytes) in &bundle.files {
            // L1: every component must be a plain name; an absolute path or
            // `..` aborts the whole install rather than being skipped.
            let dest = scenery_core::safe_path::safe_join_rel(plugin_src, rel)
                .map_err(|e| anyhow::anyhow!("plugin_marketplace: unsafe file path: {e}"))?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).ok();
            }
            atomic_write(&dest, bytes)?;
            if bundle.executables.iter().any(|e| e == rel) {
                make_executable(&dest)?;
            }
            if rel == ".claude-plugin/plugin.json" {
                wrote_plugin_json = true;
            }
        }
        // Ensure a plugin.json exists even if the mirror somehow lacked one.
        if !wrote_plugin_json {
            let manifest = json!({
                "name": bundle.slug,
                "version": bundle.version,
                "description": bundle.description,
                "author": { "name": bundle.author },
            });
            atomic_write(
                &claude_plugin.join("plugin.json"),
                serde_json::to_vec_pretty(&manifest)?.as_slice(),
            )?;
        }
        return Ok(());
    }

    let manifest = json!({
        "name": bundle.slug,
        "version": bundle.version,
        "description": bundle.description,
        "author": { "name": bundle.author },
    });
    atomic_write(
        &claude_plugin.join("plugin.json"),
        serde_json::to_vec_pretty(&manifest)?.as_slice(),
    )?;

    for skill in &bundle.skills {
        let skill_dir = plugin_src.join("skills").join(&skill.skill_id);
        fs::create_dir_all(&skill_dir)
            .with_context(|| format!("plugin_marketplace: mkdir {skill_dir:?}"))?;
        atomic_write(&skill_dir.join("SKILL.md"), &skill.skill_md)?;
        for (rel, bytes) in &skill.files {
            let dest = scenery_core::safe_path::safe_join_rel(&skill_dir, rel)
                .map_err(|e| anyhow::anyhow!("plugin_marketplace: unsafe file path: {e}"))?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).ok();
            }
            atomic_write(&dest, bytes)?;
            if skill.executables.iter().any(|e| e == rel) {
                make_executable(&dest)?;
            }
        }
    }
    Ok(())
}

fn upsert_marketplace_manifest(mp: &Path, bundle: &PluginBundle) -> Result<()> {
    let claude_plugin = mp.join(".claude-plugin");
    fs::create_dir_all(&claude_plugin)
        .with_context(|| format!("plugin_marketplace: mkdir {claude_plugin:?}"))?;
    let path = claude_plugin.join("marketplace.json");

    let mut root = read_json(&path).unwrap_or_else(|| {
        json!({
            "name": MARKETPLACE_NAME,
            "description": "Scenery governed plugins",
            "owner": { "name": "Scenery" },
            "plugins": [],
        })
    });
    let entry = json!({
        "name": bundle.slug,
        "description": bundle.description,
        "author": { "name": bundle.author },
        "source": format!("./plugins/{}", bundle.slug),
    });
    let arr = root.as_object_mut().and_then(|m| {
        m.entry("plugins")
            .or_insert_with(|| json!([]))
            .as_array_mut()
    });
    if let Some(arr) = arr {
        arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(bundle.slug.as_str()));
        arr.push(entry);
    }
    atomic_write(&path, serde_json::to_vec_pretty(&root)?.as_slice())
}

fn remove_from_marketplace_manifest(mp: &Path, slug: &str) -> Result<()> {
    let path = mp.join(".claude-plugin").join("marketplace.json");
    if !path.exists() {
        return Ok(());
    }
    edit_json(&path, |root| {
        if let Some(arr) = root.get_mut("plugins").and_then(Value::as_array_mut) {
            arr.retain(|p| p.get("name").and_then(Value::as_str) != Some(slug));
        }
    })
}

// ── Claude Code registries ──────────────────────────────────────────────────

/// `known_marketplaces.json` value for a directory marketplace at `dir`.
pub(crate) fn known_marketplace_entry(dir: &str, now: &str) -> Value {
    json!({
        "source": { "source": "directory", "path": dir },
        "installLocation": dir,
        "lastUpdated": now,
    })
}

/// `installed_plugins.json` value for one user-scope install.
pub(crate) fn installed_plugin_entry(install_path: &str, version: &str, now: &str) -> Value {
    json!([{
        "scope": "user",
        "installPath": install_path,
        "version": version,
        "installedAt": now,
        "lastUpdated": now,
    }])
}

/// `settings.json` `extraKnownMarketplaces` value for a directory marketplace.
pub(crate) fn settings_marketplace_entry(dir: &str) -> Value {
    json!({ "source": { "source": "directory", "path": dir } })
}

fn upsert_known_marketplaces(home: &Path, mp: &Path, now: &str) -> Result<()> {
    let path = plugins_dir(home).join("known_marketplaces.json");
    let mp_str = mp.to_string_lossy().to_string();
    edit_json_create(&path, |root| {
        let obj = ensure_object(root);
        obj.insert(
            MARKETPLACE_NAME.to_string(),
            known_marketplace_entry(&mp_str, now),
        );
    })
}

fn upsert_installed_plugins(
    home: &Path,
    slug: &str,
    version: &str,
    cache: &Path,
    now: &str,
) -> Result<()> {
    let path = plugins_dir(home).join("installed_plugins.json");
    let key = plugin_key(slug);
    let install_path = cache.to_string_lossy().to_string();
    edit_json_create(&path, |root| {
        let obj = ensure_object(root);
        obj.entry("version").or_insert_with(|| json!(2));
        let plugins = obj
            .entry("plugins")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(plugins) = plugins {
            plugins.insert(
                key.clone(),
                installed_plugin_entry(&install_path, version, now),
            );
        }
    })
}

fn upsert_settings(home: &Path, mp: &Path, slug: &str) -> Result<()> {
    let path = home.join(".claude").join("settings.json");
    let mp_str = mp.to_string_lossy().to_string();
    let key = plugin_key(slug);
    edit_json_create(&path, |root| {
        let obj = ensure_object(root);
        let mkts = obj
            .entry("extraKnownMarketplaces")
            .or_insert_with(|| json!({}));
        if let Some(mkts) = mkts.as_object_mut() {
            mkts.insert(
                MARKETPLACE_NAME.to_string(),
                settings_marketplace_entry(&mp_str),
            );
        }
        let enabled = obj.entry("enabledPlugins").or_insert_with(|| json!({}));
        if let Some(enabled) = enabled.as_object_mut() {
            // A plugin the user switched off stays off across reinstalls.
            enabled.entry(key.clone()).or_insert(json!(true));
        }
    })
}

// ── JSON helpers (lock + read-modify-write) ─────────────────────────────────

fn ensure_object(root: &mut Value) -> &mut Map<String, Value> {
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    root.as_object_mut().expect("just ensured object")
}

/// Registries that belong to Claude Code / the user, not to Scenery.
fn is_user_owned_json(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("settings.json" | "installed_plugins.json" | "known_marketplaces.json")
    )
}

/// True when `path` exists, is non-blank and is not valid JSON.
fn is_unparseable_json(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|t| !t.trim().is_empty() && serde_json::from_str::<Value>(&t).is_err())
        .unwrap_or(false)
}

fn read_json(path: &Path) -> Option<Value> {
    let s = fs::read_to_string(path).ok()?;
    if s.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&s).ok()
}

/// Edit an existing JSON file in place; no-op if it doesn't exist.
fn edit_json<F: Fn(&mut Value)>(path: &Path, mutate: F) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    // Look before locking: an edit that changes nothing must not leave a
    // `<name>.lock` file behind next to the user's file (`settings.lock`).
    if let Some(original) = read_json(path) {
        let mut probe = original.clone();
        mutate(&mut probe);
        if probe == original {
            return Ok(());
        }
    }
    edit_json_create(path, mutate)
}

/// Edit a JSON file under an exclusive lock, creating it (and parents) if
/// absent. A missing/empty/invalid file starts as `{}`.
fn edit_json_create<F: FnOnce(&mut Value)>(path: &Path, mutate: F) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("plugin_marketplace: no parent for {path:?}"))?;
    fs::create_dir_all(parent).with_context(|| format!("plugin_marketplace: mkdir {parent:?}"))?;

    let lock_path = path.with_extension("lock");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("plugin_marketplace: open lock {lock_path:?}"))?;
    lock.lock_exclusive()
        .with_context(|| format!("plugin_marketplace: lock {lock_path:?}"))?;

    // Files Claude Code or the user own: if one exists but does not parse,
    // refuse and leave it untouched — overwriting would destroy the user's
    // data. Only an absent (or blank) file is created. Scenery's own files
    // (marketplace.json, bundled record) are regenerated if corrupt.
    if is_user_owned_json(path) {
        if let Ok(text) = fs::read_to_string(path) {
            if !text.trim().is_empty() && serde_json::from_str::<Value>(&text).is_err() {
                anyhow::bail!(
                    "plugin_marketplace: {} exists but is not valid JSON; leaving it untouched",
                    path.display()
                );
            }
        }
    }
    let original = read_json(path);
    let mut root = original
        .clone()
        .unwrap_or_else(|| Value::Object(Map::new()));
    mutate(&mut root);
    // A no-op edit must not touch the file: rewriting would reformat the
    // user's JSON and could clobber a concurrent write by Claude Code.
    // (An absent or blank file is still created.)
    if original.as_ref() == Some(&root) {
        drop(lock);
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&root)?;
    atomic_write(path, &bytes)?;

    drop(lock);
    Ok(())
}

fn atomic_write(dest: &Path, content: &[u8]) -> Result<()> {
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, content).with_context(|| format!("plugin_marketplace: write {tmp:?}"))?;
    fs_retry::rename(&tmp, dest)
        .with_context(|| format!("plugin_marketplace: rename -> {dest:?}"))?;
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("plugin_marketplace: chmod {path:?}"))
}

/// Windows has no executable bit; scripts run through their interpreter.
#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

// `fs::copy` carries permissions over, so executables stay executable in the
// cache. Symlink-safe: links are copied as links, never followed.
pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if src.is_dir() {
        scenery_core::name_collision::check_tree(src)?;
    }
    let stats = scenery_core::safe_copy::copy_tree(src, dst)?;
    debug!(
        files = stats.files,
        ?dst,
        "plugin_marketplace: cached plugin tree"
    );
    Ok(())
}

#[cfg(test)]
#[path = "plugin_marketplace_tests.rs"]
mod tests;
