//! Free-mode (`scenery local`) state: what free mode did to each item.
//!
//! One row per inventory id in the `local_items` table of the runner's own
//! `state.db`. The schema lives in `state::apply_schema`; this module is only
//! the typed accessors.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};

/// `local_items.state` of a free-mode skill a signed-in daemon has handed
/// over to sync: it is now the user's own private skill, owned by the paid
/// paths (marker origin `auto_managed`). The row keeps its original paths and
/// backups, so restore still puts the user's current content back.
pub const STATE_SYNCED: &str = "synced"; // a free-mode skill handed over to sync

/// A free-mode record of one item (skill or plugin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalItem {
    /// Inventory id, e.g. `skill:shared:notes`.
    pub id: String,
    /// `skill` or `plugin`.
    pub kind: String,
    pub slug: String,
    /// `managed`, `disabled`, `removed`, [`STATE_SYNCED`] or `off`.
    pub state: String,
    /// Skills: the absolute `~/.agents/skills/<slug>` path.
    pub canonical_path: Option<String>,
    /// Absolute paths the item had before Scenery touched it.
    pub original_paths: Vec<String>,
    /// Plugins: JSON of the previous `enabledPlugins` value, or `absent`.
    pub prev_value: Option<String>,
    pub changed_at: String,
}

const COLUMNS: &str =
    "id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at";

/// Insert the item, or replace the row with the same id.
pub fn upsert(conn: &Connection, item: &LocalItem) -> Result<()> {
    let paths = serde_json::to_string(&item.original_paths)
        .context("failed to encode local item original_paths")?;
    conn.execute(
        "INSERT INTO local_items \
         (id, kind, slug, state, canonical_path, original_paths, prev_value, changed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(id) DO UPDATE SET \
           kind = excluded.kind, slug = excluded.slug, state = excluded.state, \
           canonical_path = excluded.canonical_path, \
           original_paths = excluded.original_paths, \
           prev_value = excluded.prev_value, changed_at = excluded.changed_at",
        params![
            item.id,
            item.kind,
            item.slug,
            item.state,
            item.canonical_path,
            paths,
            item.prev_value,
            item.changed_at
        ],
    )
    .with_context(|| format!("failed to write local item {}", item.id))?;
    Ok(())
}

/// The row for `id`, if any. A row with unparseable `original_paths` is an
/// error naming the id, never a silent miss.
pub fn get(conn: &Connection, id: &str) -> Result<Option<LocalItem>> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM local_items WHERE id = ?1"),
            [id],
            read_row,
        )
        .optional()
        .with_context(|| format!("failed to read local item {id}"))?;
    raw.map(decode).transpose()
}

/// Every row, ordered by id.
pub fn list(conn: &Connection) -> Result<Vec<LocalItem>> {
    let mut stmt = conn
        .prepare(&format!("SELECT {COLUMNS} FROM local_items ORDER BY id"))
        .context("failed to read local items")?;
    let rows = stmt
        .query_map([], read_row)
        .context("failed to read local items")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read local items")?;
    rows.into_iter().map(decode).collect()
}

/// Remove the row for `id` (no error if absent).
pub fn delete(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM local_items WHERE id = ?1", [id])
        .with_context(|| format!("failed to delete local item {id}"))?;
    Ok(())
}

/// A row as stored: `original_paths` still the JSON text.
type RawRow = (LocalItem, String);

fn read_row(row: &Row<'_>) -> rusqlite::Result<RawRow> {
    Ok((
        LocalItem {
            id: row.get(0)?,
            kind: row.get(1)?,
            slug: row.get(2)?,
            state: row.get(3)?,
            canonical_path: row.get(4)?,
            original_paths: Vec::new(),
            prev_value: row.get(6)?,
            changed_at: row.get(7)?,
        },
        row.get(5)?,
    ))
}

fn decode((mut item, paths): RawRow) -> Result<LocalItem> {
    item.original_paths = serde_json::from_str(&paths)
        .with_context(|| format!("local item {} has invalid original_paths", item.id))?;
    Ok(item)
}

#[cfg(test)]
#[path = "local_state_tests.rs"]
mod tests;
