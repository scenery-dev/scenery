//! On-disk store of linked repositories: `<data>/market/sources.json`, the
//! snapshots (`market/snapshots/<owner>/<repo>/<commit>`) and a lock file.
//! Everything here is local; the network is only reached through the
//! [`RepoFetcher`] passed to [`add_or_refresh`].

use scenery_core::fs_retry;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use fs2::FileExt;
use scenery_core::safe_copy::unique_token;
use scenery_core::safe_unpack::{unpack_github_tarball, RepoUnpackError};
use serde::{Deserialize, Serialize};

use super::catalog::{build_catalog, CatalogItem, InstalledInfo};
use super::fetch::{FetchError, RepoFetcher};
use super::input::RepoRef;

const SCHEMA: u32 = 1;

/// `<root>/market`
pub fn market_dir(root: &Path) -> PathBuf {
    root.join("market")
}

fn sources_path(root: &Path) -> PathBuf {
    market_dir(root).join("sources.json")
}

fn tmp_dir(root: &Path) -> PathBuf {
    market_dir(root).join("tmp")
}

/// Exclusive lock on `<root>/market/market.lock`, released on drop.
pub struct MarketLock(fs::File);

impl Drop for MarketLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

/// Take the market lock without waiting; `Ok(None)` when another process
/// holds it. Creates `market/`: only `add` and `refresh` may call it before
/// `market/` exists.
pub fn try_lock(root: &Path) -> anyhow::Result<Option<MarketLock>> {
    let dir = market_dir(root);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("market.lock"))?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(MarketLock(file))),
        Err(e) if e.kind() == fs2::lock_contended_error().kind() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSource {
    pub id: String,
    pub url: String,
    pub commit: String,
    pub fetched_at: String,
    pub truncated: bool,
    pub skills_found: usize,
    pub plugins_found: usize,
    pub warnings: Vec<String>,
    pub items: Vec<CatalogItem>,
}

#[derive(Serialize, Deserialize)]
struct SourcesFile {
    schema: u32,
    sources: Vec<StoredSource>,
}

/// Every linked source. A missing file is an empty list; nothing is created.
pub fn load_sources(root: &Path) -> anyhow::Result<Vec<StoredSource>> {
    let path = sources_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let file: SourcesFile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    anyhow::ensure!(file.schema == SCHEMA, "unknown sources.json schema");
    Ok(file.sources)
}

fn save_sources(root: &Path, mut sources: Vec<StoredSource>) -> anyhow::Result<()> {
    sources.sort_by(|a, b| a.id.cmp(&b.id));
    let body = serde_json::to_vec_pretty(&SourcesFile {
        schema: SCHEMA,
        sources,
    })?;
    scenery_core::atomic_file::write_atomic(&sources_path(root), &body, Some(0o600))
        .context("writing sources.json")
}

fn source_folder(root: &Path, source_id: &str) -> PathBuf {
    let mut p = market_dir(root).join("snapshots");
    for part in source_id.split('/') {
        p.push(part);
    }
    p
}

/// `<root>/market/snapshots/<owner>/<repo>/<commit>`
pub fn snapshot_dir(root: &Path, source_id: &str, commit: &str) -> PathBuf {
    source_folder(root, source_id).join(commit)
}

#[derive(Debug, Clone)]
pub enum AddOutcome {
    Added(StoredSource),
    Refreshed(StoredSource),
    UpToDate(StoredSource),
}

fn local(e: impl std::fmt::Display) -> FetchError {
    FetchError::Local(e.to_string())
}

fn clear_tmp(root: &Path) {
    let tmp = tmp_dir(root);
    let _ = crate::managed_paths::conversion::remove_tree(&tmp);
}

fn map_unpack(e: RepoUnpackError) -> FetchError {
    match e {
        RepoUnpackError::TooManyFiles | RepoUnpackError::TooManyDirs | RepoUnpackError::TooBig => {
            FetchError::TooLarge
        }
        RepoUnpackError::Unsafe(m) => FetchError::Unsafe(m),
        RepoUnpackError::Io(m) => FetchError::Local(m),
    }
}

/// Pin the default branch, and when it moved (or the repo is new) download,
/// unpack and catalog it. Any failure leaves `sources.json` and the old
/// snapshot as they were. The caller holds the [`MarketLock`].
pub fn add_or_refresh(
    root: &Path,
    repo: &RepoRef,
    fetcher: &dyn RepoFetcher,
    now: &str,
) -> Result<AddOutcome, FetchError> {
    let id = repo.id();
    clear_tmp(root);
    let result = add_or_refresh_inner(root, repo, &id, fetcher, now);
    clear_tmp(root);
    result
}

fn add_or_refresh_inner(
    root: &Path,
    repo: &RepoRef,
    id: &str,
    fetcher: &dyn RepoFetcher,
    now: &str,
) -> Result<AddOutcome, FetchError> {
    let commit = fetcher.pin(repo)?;
    let mut sources = load_sources(root).map_err(local)?;
    let existing = sources.iter().position(|s| s.id == id);
    if let Some(i) = existing {
        if sources[i].commit == commit && snapshot_dir(root, id, &commit).is_dir() {
            return Ok(AddOutcome::UpToDate(sources[i].clone()));
        }
    }

    let token = unique_token();
    let tmp = tmp_dir(root);
    fs::create_dir_all(&tmp).map_err(local)?;
    let tarball = tmp.join(format!("{token}.tar.gz"));
    fetcher.download(repo, &commit, &tarball)?;
    let unpacked = tmp.join(&token);
    let unpack = unpack_github_tarball(&tarball, &unpacked).map_err(map_unpack)?;
    let catalog = build_catalog(repo, &unpacked, &unpack.skipped_links);

    let dest = snapshot_dir(root, id, &commit);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(local)?;
    }
    if dest.exists() {
        // A snapshot of this commit without a sources.json entry: stale.
        crate::managed_paths::conversion::remove_tree(&dest).map_err(local)?;
    }
    fs_retry::rename(&unpacked, &dest).map_err(local)?;

    let stored = StoredSource {
        id: id.to_string(),
        url: repo.url(),
        commit: commit.clone(),
        fetched_at: now.to_string(),
        truncated: catalog.truncated,
        skills_found: catalog.skills_found,
        plugins_found: catalog.plugins_found,
        warnings: catalog.warnings,
        items: catalog.items,
    };
    match existing {
        Some(i) => sources[i] = stored.clone(),
        None => sources.push(stored.clone()),
    }
    if let Err(e) = save_sources(root, sources) {
        let _ = crate::managed_paths::conversion::remove_tree(&dest);
        return Err(local(format!("{e:#}")));
    }

    // Older snapshots of this source are no longer referenced.
    if let Ok(rd) = fs::read_dir(source_folder(root, id)) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy() != commit {
                let _ = crate::managed_paths::conversion::remove_tree(&e.path());
            }
        }
    }
    Ok(if existing.is_some() {
        AddOutcome::Refreshed(stored)
    } else {
        AddOutcome::Added(stored)
    })
}

/// Forget a linked repo and delete its snapshots. `false`: it was not linked.
/// Skills installed from it stay.
pub fn remove_source(root: &Path, source_id: &str) -> anyhow::Result<bool> {
    let mut sources = load_sources(root)?;
    let before = sources.len();
    sources.retain(|s| s.id != source_id);
    if sources.len() == before {
        return Ok(false);
    }
    save_sources(root, sources)?;
    let folder = source_folder(root, source_id);
    let _ = crate::managed_paths::conversion::remove_tree(&folder);
    if let Some(owner) = folder.parent() {
        let _ = fs::remove_dir(owner); // only when empty
    }
    Ok(true)
}

/// Fill each skill's and plugin's `state` and `installed` from what is on
/// this Mac. A plugin turned off is still `installed`; `installed.state` says
/// `disabled`. `installs` pairs an item id with what was installed from it. Reads only
/// the two skill folders `~/.agents/skills/<name>` and
/// `~/.claude/skills/<name>`.
pub fn overlay_states(
    sources: &mut [StoredSource],
    home: &Path,
    installs: &[(String, InstalledInfo)],
) {
    for src in sources {
        for item in &mut src.items {
            let plugin = item.kind == "plugin";
            if (item.kind != "skill" && !plugin) || item.state != "available" {
                continue;
            }
            if let Some((_, info)) = installs.iter().find(|(id, _)| *id == item.id) {
                // A skill installed with a plugin follows the plugin: it has no
                // update of its own.
                item.state = if info.part_of.is_some()
                    || item.content_hash.as_deref() == Some(info.content_hash.as_str())
                {
                    "installed"
                } else {
                    "update_available"
                }
                .into();
                item.installed = Some(info.clone());
                continue;
            }
            let Some(name) = item.install_name.as_deref().filter(|_| !plugin) else {
                continue;
            };
            let taken = [
                home.join(".agents").join("skills").join(name),
                home.join(".claude").join("skills").join(name),
            ]
            .iter()
            .any(|p| fs::symlink_metadata(p).is_ok());
            if taken {
                item.state = "name_taken".into();
            }
        }
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
