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
    if let Some(w) = &info.winner_backup {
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
