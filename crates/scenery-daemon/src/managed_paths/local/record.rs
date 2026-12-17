//! The `local_items` row of a skill being managed: the [`PendingInfo`]
//! recovery record kept in a `pending` row's `prev_value`, its validation
//! (rule D), and reading / writing the row.

use super::paths::{inside, plain_absolute, recorded_original_ok, tilde};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::local_state::{self, LocalItem};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path},
};

/// Where a skill installed from a linked GitHub repo came from. Rides in the
/// `local_items` row's record (see [`market_of`]); the marker row stays
/// `local_managed`, so every free-mode skip applies to it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketProvenance {
    /// Always `local_market`.
    pub origin: String,
    pub item_id: String,
    /// `owner/repo`.
    pub repo: String,
    pub commit: String,
    /// Tree hash of what was installed (the sidecar is not part of it).
    pub content_hash: String,
    pub accepted_findings: bool,
    pub installed_at: String,
    /// Backups taken by updates; named so restore's purge knows them.
    #[serde(default)]
    pub update_backups: Vec<String>,
    /// The subset of `update_backups` taken while the tree held the user's
    /// own edits (restore keeps those, it never purges them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edited_backups: Vec<String>,
    /// Set while an update is swapping the tree in, so a crash between the
    /// swap and the record leaves a row the next command can settle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating_to: Option<PendingUpdate>,
    /// The `market_plugin` row id when this skill is one part of a whole
    /// plugin install. Such a skill has no Claude Code link and cannot be
    /// turned off or removed on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
}

/// The version an update is moving a market skill to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdate {
    pub commit: String,
    pub content_hash: String,
}

/// The `local_items` row as it was before this run (restored on undo).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PriorItem {
    pub(super) state: String,
    pub(super) canonical_path: Option<String>,
    pub(super) original_paths: Vec<String>,
    pub(super) prev_value: Option<String>,
    pub(super) changed_at: String,
}

/// Everything recovery needs, stored as JSON in the `pending` row's
/// `prev_value`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct PendingInfo {
    /// Original path -> its backup.
    pub(super) backups: BTreeMap<String, String>,
    /// Original path -> where it was moved aside.
    pub(super) asides: BTreeMap<String, String>,
    pub(super) canonical_existed: bool,
    /// The run replaces or creates the canonical directory and its marker row.
    pub(super) canonical_touched: bool,
    pub(super) link_created: bool,
    /// Originals that changed after their backup (in memory only): left as
    /// they are, not compared with the backup.
    #[serde(skip)]
    pub(super) changed: Vec<String>,
    /// Backup of the source whose content became the canonical copy.
    #[serde(default)]
    pub(super) winner_backup: Option<String>,
    /// Directories this run creates (outermost first); removed again if empty.
    pub(super) created_dirs: Vec<String>,
    pub(super) prior: Option<PriorItem>,
    /// Set on a skill installed from a linked repo (pending and managed rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) market: Option<MarketProvenance>,
    /// Original path -> the backup restore puts back there instead of the
    /// shared copy: the path held a copy that differed from the one the user
    /// kept, so its own content is what it held before Scenery (managed
    /// rows). Every value is also in `backups`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) replaced: BTreeMap<String, String>,
    /// Backups of content a choice replaced that has no original path of its
    /// own to go back to (the shared copy replaced by another copy, or a
    /// later copy at a path whose pre-Scenery original is already recorded).
    /// Restore keeps each under `~/Scenery-restored` (managed rows).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) kept: Vec<String>,
    /// The marker row of the shared copy before a run that replaces it with
    /// another copy: an undo writes it back (pending rows only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) prior_marker: Option<PriorMarker>,
}

/// The `managed_path_markers` row of a managed copy, kept while a run
/// replaces that copy's content so an undo can put the row back as it was.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PriorMarker {
    pub(super) source_sha256: String,
    pub(super) migrated_at: String,
    pub(super) origin: Option<String>,
    pub(super) tree_hash: Option<String>,
    pub(super) hash_version: Option<u32>,
    #[serde(default)]
    pub(super) installation_id: Option<String>,
    #[serde(default)]
    pub(super) skill_id: Option<String>,
    #[serde(default)]
    pub(super) skill_uuid: Option<String>,
}

/// The `local_items` id of a skill (`skill:shared:<slug>`, the inventory id). Pure.
pub(super) fn row_id(slug: &str) -> String {
    format!("skill:shared:{slug}")
}

/// Write the `pending` row with `info` as its recovery record. Touches only
/// the `local_items` row.
pub(super) fn persist(
    conn: &Connection,
    slug: &str,
    canonical: &Path,
    originals: &[String],
    info: &PendingInfo,
) -> Result<()> {
    local_state::upsert(
        conn,
        &LocalItem {
            id: row_id(slug),
            kind: "skill".into(),
            slug: slug.to_string(),
            state: "pending".into(),
            canonical_path: Some(canonical.to_string_lossy().to_string()),
            original_paths: originals.to_vec(),
            prev_value: Some(serde_json::to_string(info).context("encode pending record")?),
            changed_at: scenery_core::timefmt::now_rfc3339(),
        },
    )
}

/// The row for `slug` as it is now, kept so an undo can put it back.
pub(super) fn prior_item(conn: &Connection, slug: &str) -> Result<Option<PriorItem>> {
    Ok(local_state::get(conn, &row_id(slug))?.map(|p| PriorItem {
        state: p.state,
        canonical_path: p.canonical_path,
        original_paths: p.original_paths,
        prev_value: p.prev_value,
        changed_at: p.changed_at,
    }))
}

/// Put the row that was there before a run back (`prior`), or delete the
/// run's row when there was none. Touches only the `local_items` row.
pub(super) fn restore_prior_row(
    conn: &Connection,
    slug: &str,
    prior: Option<&PriorItem>,
) -> Result<()> {
    match prior {
        Some(p) => local_state::upsert(
            conn,
            &LocalItem {
                id: row_id(slug),
                kind: "skill".into(),
                slug: slug.to_string(),
                state: p.state.clone(),
                canonical_path: p.canonical_path.clone(),
                original_paths: p.original_paths.clone(),
                prev_value: p.prev_value.clone(),
                changed_at: p.changed_at.clone(),
            },
        ),
        None => local_state::delete(conn, &row_id(slug)),
    }
}

/// Re-check everything a row names before acting on it (rule D).
/// Read-only: an `Err` means nothing may be done from this row.
pub(super) fn validate_info(
    info: &PendingInfo,
    slug: &str,
    root: &Path,
    home: &Path,
) -> Result<(), String> {
    let backups_root = root.join("restore-backups");
    let asides_root = root.join("asides");
    for d in [&backups_root, &asides_root] {
        if fs::symlink_metadata(d)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err("a Scenery data folder is a symlink".into());
        }
    }
    for (orig, backup) in &info.backups {
        let (o, b) = (Path::new(orig), Path::new(backup));
        if !recorded_original_ok(home, slug, o) {
            return Err(format!(
                "{} is not a skill folder Scenery manages",
                tilde(home, o)
            ));
        }
        if !inside(&backups_root, b) || b == o {
            return Err("a backup path is outside the backup folder".into());
        }
    }
    for (orig, aside) in &info.asides {
        if !recorded_original_ok(home, slug, Path::new(orig)) {
            return Err("an original path is not a skill folder Scenery manages".into());
        }
        let a = Path::new(aside);
        let shape_ok = a.strip_prefix(&asides_root).is_ok_and(|rel| {
            let c: Vec<_> = rel.components().collect();
            c.len() == 2
                && c.iter().all(|x| matches!(x, Component::Normal(_)))
                && rel.file_name().and_then(|n| n.to_str()) == Some(slug)
        });
        if !shape_ok || !inside(&asides_root, a) {
            return Err("an aside path is not <data>/asides/<token>/<name>".into());
        }
    }
    for (orig, backup) in &info.replaced {
        if !recorded_original_ok(home, slug, Path::new(orig)) {
            return Err("an original path is not a skill folder Scenery manages".into());
        }
        if !inside(&backups_root, Path::new(backup)) {
            return Err("a backup path is outside the backup folder".into());
        }
    }
    for w in info.winner_backup.iter().chain(&info.kept) {
        if !inside(&backups_root, Path::new(w)) {
            return Err("a backup path is outside the backup folder".into());
        }
    }
    for d in &info.created_dirs {
        if !plain_absolute(Path::new(d)) || !Path::new(d).starts_with(home) {
            return Err("a recorded folder is outside the home folder".into());
        }
    }
    Ok(())
}

/// See [`super::backups_named_by`]. Pure.
pub(super) fn backups_named_by(row: &LocalItem) -> Option<Vec<String>> {
    if row.kind == super::REMOVED_PLUGIN_KIND {
        return super::claude_plugin_remove::backups_named(row);
    }
    if row.kind != "skill" && row.kind != super::REMOVED_STASH_KIND {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    if let Some(prev) = row.prev_value.as_deref() {
        named_in(prev, &mut out, 0)?;
    }
    // A backup a choice put back at its path is named twice; list it once.
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|b| seen.insert(b.clone()));
    Some(out)
}

/// The backups a row's `prev_value` names: an operation record (its removed
/// tree's backup, then the manage record it carries) or a manage record (its
/// backups, and those of the row it replaces while pending).
fn named_in(prev: &str, out: &mut Vec<String>, depth: usize) -> Option<()> {
    if depth > 8 {
        return None;
    }
    if let Some(rec) = super::ops::parse_record(Some(prev)) {
        out.extend(rec.removed_backup);
        if let Some(m) = rec.manage_record.as_deref() {
            named_in(m, out, depth + 1)?;
        }
        return Some(());
    }
    let info: PendingInfo = serde_json::from_str(prev).ok()?;
    out.extend(info.backups.into_values());
    out.extend(info.replaced.into_values());
    out.extend(info.kept);
    if let Some(m) = info.market {
        out.extend(m.update_backups);
    }
    if let Some(p) = info.prior.and_then(|p| p.prev_value) {
        named_in(&p, out, depth + 1)?;
    }
    Some(())
}

/// The record a `managed` row keeps: the backups of every original (so
/// restore and the purge know exactly which backups are this skill's) and
/// any aside copies not yet deleted. A choice between differing copies adds
/// `replaced` and `kept` to it. Pure.
pub(super) fn managed_record(
    backups: BTreeMap<String, String>,
    asides: BTreeMap<String, String>,
) -> PendingInfo {
    PendingInfo {
        backups,
        asides,
        ..Default::default()
    }
}

/// The market provenance a skill row carries: in its manage record, or kept
/// inside the operation record of a turned-off or removed skill. `None` for
/// anything installed any other way. Pure.
pub(super) fn market_of(row: &LocalItem) -> Option<MarketProvenance> {
    if row.kind != "skill" && row.kind != super::REMOVED_STASH_KIND {
        return None;
    }
    market_in(row.prev_value.as_deref()?, 0)
}

fn market_in(prev: &str, depth: usize) -> Option<MarketProvenance> {
    info_in(prev, depth)?.market
}

/// The manage record of a skill row (see [`market_of`] for where it hides).
/// Pure.
pub(super) fn info_of(row: &LocalItem) -> Option<PendingInfo> {
    if row.kind != "skill" && row.kind != super::REMOVED_STASH_KIND {
        return None;
    }
    info_in(row.prev_value.as_deref()?, 0)
}

fn info_in(prev: &str, depth: usize) -> Option<PendingInfo> {
    if depth > 8 {
        return None;
    }
    if let Some(rec) = super::ops::parse_record(Some(prev)) {
        return info_in(rec.manage_record.as_deref()?, depth + 1);
    }
    serde_json::from_str::<PendingInfo>(prev).ok()
}
