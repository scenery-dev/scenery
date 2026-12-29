//! Managed-path marker: read/write `.scenery-managed.json` for skills and
//! plugins, and read/write `managed_path_markers` SQLite rows for MCP entries.
//!
//! For skills and plugins the marker lives next to the skill/plugin directory
//! as a sidecar file.  For MCP servers (which are entries inside a JSON file)
//! we can't write a sidecar — the marker lives exclusively in SQLite.

use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use serde::{Deserialize, Serialize};
use std::path::Path;
#[cfg(windows)]
use tracing::debug;
use tracing::warn;

/// Current schema version for `.scenery-managed.json`.
pub const MARKER_FILE_VERSION: u32 = 1;

/// Contents of `.scenery-managed.json` written next to each managed
/// skill/plugin directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedMarkerFile {
    pub marker_version: u32,
    pub installation_id: Option<String>,
    pub source_sha256: String,
    pub migrated_at: String,
    /// `"auto_managed"` for a skill Scenery converted from the user's own
    /// copy; absent for catalog installs and markers older than 2.3.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Registry text id (`<owner_namespace>~<slug>` for a private skill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    /// Stable registry identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_uuid: Option<String>,
    /// Whole-tree hash of what Scenery wrote (see `scenery_core::skill_tree`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_version: Option<u32>,
}

/// Origin value for a skill Scenery converted from the user's own copy.
pub const ORIGIN_AUTO_MANAGED: &str = "auto_managed";

/// Origin value for a skill managed by free mode (`scenery local manage`).
/// The daemon treats its owner's edits exactly like an `auto_managed` skill's
/// (`DbOwnership::EditedOwn`) and nothing else about it differs.
pub const ORIGIN_LOCAL_MANAGED: &str = "local_managed";

/// Origin value for a skill Scenery itself ships inside the runner binary
/// (`authoring-with-scenery`). Scenery-owned, never uploaded, shared, drifted
/// or branched, and it has no registry row. Ownership is this DB value, never
/// the file marker (F13).
pub const ORIGIN_BUILTIN: &str = "builtin";

/// Provenance carried beside a marker: where the skill came from and what
/// Scenery last wrote. All-`None` is a legacy/catalog marker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    pub origin: Option<String>,
    pub skill_id: Option<String>,
    pub skill_uuid: Option<String>,
    pub tree_hash: Option<String>,
    pub hash_version: Option<u32>,
}

impl Provenance {
    pub fn is_auto_managed(&self) -> bool {
        self.origin.as_deref() == Some(ORIGIN_AUTO_MANAGED)
    }

    pub fn is_builtin(&self) -> bool {
        self.origin.as_deref() == Some(ORIGIN_BUILTIN)
    }

    pub fn is_local_managed(&self) -> bool {
        self.origin.as_deref() == Some(ORIGIN_LOCAL_MANAGED)
    }
}

/// Row in the `managed_path_markers` SQLite table.
#[derive(Debug, Clone)]
pub struct ManagedPathMarker {
    /// Absolute path of the managed resource (or virtual `<path>:<key>` for MCP).
    pub path: String,
    /// `"skill"`, `"plugin"`, or `"mcp"`.
    pub kind: String,
    pub slug: String,
    /// Backend's row ID — nullable until backend confirms.
    pub installation_id: Option<String>,
    pub source_sha256: String,
    pub migrated_at: String,
}

// ── File marker (skill / plugin) ──────────────────────────────────────────────

/// Write `.scenery-managed.json` into `dir_path`.
pub fn write_file_marker(
    dir_path: &Path,
    installation_id: Option<&str>,
    source_sha256: &str,
    migrated_at: &str,
) -> Result<()> {
    write_file_marker_with(
        dir_path,
        installation_id,
        source_sha256,
        migrated_at,
        &Provenance::default(),
    )
}

/// [`write_file_marker`] with provenance (`origin`, ids, `tree_hash`).
pub fn write_file_marker_with(
    dir_path: &Path,
    installation_id: Option<&str>,
    source_sha256: &str,
    migrated_at: &str,
    prov: &Provenance,
) -> Result<()> {
    let marker = ManagedMarkerFile {
        marker_version: MARKER_FILE_VERSION,
        installation_id: installation_id.map(str::to_string),
        source_sha256: source_sha256.to_string(),
        migrated_at: migrated_at.to_string(),
        origin: prov.origin.clone(),
        skill_id: prov.skill_id.clone(),
        skill_uuid: prov.skill_uuid.clone(),
        tree_hash: prov.tree_hash.clone(),
        hash_version: prov.hash_version,
    };

    let json = serde_json::to_string_pretty(&marker)
        .context("failed to serialise .scenery-managed.json")?;

    let marker_path = dir_path.join(MANAGED_MARKER_FILENAME);
    std::fs::write(&marker_path, json)
        .with_context(|| format!("failed to write marker file: {}", marker_path.display()))?;

    Ok(())
}

/// Read `.scenery-managed.json` from `dir_path`.
///
/// Returns `None` if the file does not exist (not yet managed).
/// Returns `Err` only for I/O or JSON parse errors; a version mismatch is
/// tolerated and returned as `Ok(Some(...))` with the raw struct so the caller
/// can decide.
///
/// Windows: the sidecar is read only when it is a plain file. A link or any
/// other reparse point (an online-only file) is never followed or opened
/// and reads as no sidecar, so it proves nothing.
pub fn read_file_marker(dir_path: &Path) -> Result<Option<ManagedMarkerFile>> {
    let marker_path = dir_path.join(MANAGED_MARKER_FILENAME);
    #[cfg(windows)]
    match scenery_core::reparse::classify(&marker_path)
        .with_context(|| format!("failed to read marker file: {}", marker_path.display()))?
    {
        scenery_core::reparse::Entry::Missing => return Ok(None),
        scenery_core::reparse::Entry::File => {}
        _ => {
            debug!(
                path = %marker_path.display(),
                "managed_paths/marker: .scenery-managed.json is not a plain file; not read"
            );
            return Ok(None);
        }
    }
    #[cfg(unix)]
    if !marker_path.exists() {
        return Ok(None);
    }

    let content = std::fs::read(&marker_path)
        .with_context(|| format!("failed to read marker file: {}", marker_path.display()))?;

    match serde_json::from_slice::<ManagedMarkerFile>(&content) {
        Ok(m) => Ok(Some(m)),
        Err(e) => {
            warn!(
                path = %marker_path.display(),
                error = %e,
                "managed_paths/marker: malformed .scenery-managed.json — treating as absent"
            );
            Ok(None)
        }
    }
}

// ── SQLite marker ─────────────────────────────────────────────────────────────

/// Exclusive lock serialising the teardown of a skill (directory, then its
/// `managed_path_markers` row) against drift deciding the skill was deleted.
/// Held for the duration of `ManagedPathsPusher::remove_skill`; released on drop.
/// Blocking: call from a blocking context (never an async task).
pub fn lock_skill_removal(db_path: &Path) -> Result<std::fs::File> {
    use fs2::FileExt;
    let file = open_removal_lock(db_path)?;
    file.lock_exclusive()
        .context("failed to lock skill-removal.lock")?;
    Ok(file)
}

/// Non-blocking variant: `Ok(None)` when a removal holds the lock.
pub fn try_lock_skill_removal(db_path: &Path) -> Result<Option<std::fs::File>> {
    use fs2::FileExt;
    let file = open_removal_lock(db_path)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(file)),
        Err(e) if e.kind() == fs2::lock_contended_error().kind() => Ok(None),
        Err(e) => Err(e).context("failed to lock skill-removal.lock"),
    }
}

fn open_removal_lock(db_path: &Path) -> Result<std::fs::File> {
    let lock_path = db_path.with_file_name("skill-removal.lock");
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("failed to open {}", lock_path.display()))
}

/// The text bound for `path` in `managed_path_markers.path`: the stored text
/// of the row naming the same place, else `path_key::stored(path)` (see
/// [`scenery_core::state::path_row_key`]; Unix: `path` as given). A query
/// that fails is an error, never "no row".
pub fn marker_key(conn: &Connection, path: &str) -> rusqlite::Result<String> {
    scenery_core::state::path_row_key(conn, "managed_path_markers", "path", path)
}

/// Insert or ignore a `managed_path_markers` row.
///
/// Uses `INSERT OR IGNORE` so this is idempotent on the primary key (`path`).
/// The path is bound in its stored form ([`marker_key`]).
pub fn insert_db_marker(conn: &Connection, marker: &ManagedPathMarker) -> Result<()> {
    let key = marker_key(conn, &marker.path).context("failed to look up managed_path_markers")?;
    conn.execute(
        "INSERT OR IGNORE INTO managed_path_markers \
         (path, kind, slug, installation_id, source_sha256, migrated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            key,
            marker.kind,
            marker.slug,
            marker.installation_id,
            marker.source_sha256,
            marker.migrated_at,
        ],
    )
    .context("failed to insert managed_path_markers row")?;
    Ok(())
}

/// Delete the `managed_path_markers` row at exactly `path`. Returns whether a
/// row was removed. Free mode uses it to undo a row it created.
pub(crate) fn delete_marker_row(conn: &Connection, path: &str) -> Result<bool> {
    let key = marker_key(conn, path).context("failed to look up managed_path_markers")?;
    let n = conn
        .execute(
            "DELETE FROM managed_path_markers WHERE path = ?1",
            rusqlite::params![key],
        )
        .context("failed to delete managed_path_markers row")?;
    Ok(n > 0)
}

/// Read the provenance columns of the marker row at exactly `path`.
/// Missing row, or a row written before 2.3.0, yields the default (legacy).
///
/// A failed lookup also yields the default, as a failed query always has here.
pub fn marker_provenance(conn: &Connection, path: &str) -> Provenance {
    use rusqlite::OptionalExtension;
    let Ok(key) = marker_key(conn, path) else {
        return Provenance::default();
    };
    conn.query_row(
        "SELECT origin, skill_id, skill_uuid, tree_hash, hash_version \
         FROM managed_path_markers WHERE path = ?1",
        [key],
        |row| {
            Ok(Provenance {
                origin: row.get(0)?,
                skill_id: row.get(1)?,
                skill_uuid: row.get(2)?,
                tree_hash: row.get(3)?,
                hash_version: row.get::<_, Option<i64>>(4)?.map(|v| v as u32),
            })
        },
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Write the provenance columns of the marker row at `path` (the row must
/// exist; insert it first).
pub fn set_marker_provenance(conn: &Connection, path: &str, prov: &Provenance) -> Result<()> {
    let key = marker_key(conn, path).context("failed to look up managed_path_markers")?;
    conn.execute(
        "UPDATE managed_path_markers \
         SET origin = ?1, skill_id = ?2, skill_uuid = ?3, tree_hash = ?4, hash_version = ?5 \
         WHERE path = ?6",
        rusqlite::params![
            prov.origin,
            prov.skill_id,
            prov.skill_uuid,
            prov.tree_hash,
            prov.hash_version.map(i64::from),
            key
        ],
    )
    .context("failed to write managed_path_markers provenance")?;
    Ok(())
}

/// The hash version of a skill marker that carries the whole-tree hash as its
/// drift baseline (`provenance.tree_hash`). Markers without it (written by a
/// runner older than 2.3.0, or with the hash unavailable) are version 1: only
/// `SKILL.md` was compared.
pub const HASH_VERSION_TREE: u32 = 2;

/// Make `tree_hash` the drift baseline of the skill marker row at `path`
/// (`hash_version = 2`), and `skill_md_sha256` the `SKILL.md` hash the link
/// integrity check and ownership check compare. Used to re-baseline a v1
/// marker once, and after an edit was uploaded as a version.
pub fn set_tree_baseline(
    conn: &Connection,
    path: &str,
    tree_hash: &str,
    skill_md_sha256: &str,
) -> Result<()> {
    let key = marker_key(conn, path).context("failed to look up managed_path_markers")?;
    conn.execute(
        "UPDATE managed_path_markers \
         SET tree_hash = ?1, hash_version = ?2, source_sha256 = ?3 \
         WHERE path = ?4",
        rusqlite::params![
            tree_hash,
            i64::from(HASH_VERSION_TREE),
            skill_md_sha256,
            key
        ],
    )
    .context("failed to write the tree baseline")?;
    Ok(())
}

/// Is the skill directory `dir` an auto-managed one according to the
/// authoritative DB row (never the marker file)? Compares canonicalised
/// paths like [`tracked_marker_for_path`].
pub fn is_auto_managed_path(conn: &Connection, dir: &Path) -> bool {
    match tracked_marker_for_path(conn, "skill", dir) {
        Ok(Some(row)) => marker_provenance(conn, &row.path).is_auto_managed(),
        _ => false,
    }
}

/// Is the skill directory `dir` the Scenery-owned built-in skill according to
/// the authoritative DB row (`origin = 'builtin'`, never the marker file)?
pub fn is_builtin_path(conn: &Connection, dir: &Path) -> bool {
    match tracked_marker_for_path(conn, "skill", dir) {
        Ok(Some(row)) => marker_provenance(conn, &row.path).is_builtin(),
        _ => false,
    }
}

/// Is the skill directory `dir` managed by free mode (`origin =
/// 'local_managed'`) according to the DB row (never the marker file)?
/// Canonicalised lookup like [`tracked_marker_for_path`]; a DB error answers
/// `false`.
pub fn is_local_managed_path(conn: &Connection, dir: &Path) -> bool {
    match tracked_marker_for_path(conn, "skill", dir) {
        Ok(Some(row)) => marker_provenance(conn, &row.path).is_local_managed(),
        _ => false,
    }
}

/// Does free mode hold the skill named `slug`: a `local_items` row of kind
/// `skill` for it in any state but `removed` and `synced` (handed over to
/// sync, so the paid paths own it)? A missing table or a failed query
/// answers `false`.
pub fn free_mode_owns_slug(conn: &Connection, slug: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM local_items WHERE kind = 'skill' AND slug = ?1 \
         AND state NOT IN ('removed', 'synced') LIMIT 1",
        [slug],
        |_| Ok(()),
    )
    .is_ok()
}

/// Update `installation_id` for an existing marker row.
pub fn update_db_marker_installation_id(
    conn: &Connection,
    path: &str,
    installation_id: &str,
) -> Result<()> {
    let key = marker_key(conn, path).context("failed to look up managed_path_markers")?;
    conn.execute(
        "UPDATE managed_path_markers SET installation_id = ?1 WHERE path = ?2",
        rusqlite::params![installation_id, key],
    )
    .context("failed to update managed_path_markers installation_id")?;
    Ok(())
}

/// Return `true` if `path` already has a row in `managed_path_markers`.
pub fn is_already_marked(conn: &Connection, path: &str) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let key = marker_key(conn, path).context("failed to query managed_path_markers")?;
    let result = conn
        .query_row(
            "SELECT 1 FROM managed_path_markers WHERE path = ?1",
            [key],
            |_row| Ok(()),
        )
        .optional()
        .context("failed to query managed_path_markers")?;
    Ok(result.is_some())
}

// ── DB-backed ownership (F13) ─────────────────────────────────────────────────

/// Whether a skill/plugin directory is Scenery-managed according to the
/// authoritative `managed_path_markers` table.
///
/// The `.scenery-managed.json` sidecar is deliberately NOT consulted: any
/// skill author can ship one. Only a row Scenery itself wrote, at this
/// exact canonical path, counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbOwnership {
    /// A row exists at this canonical path and the on-disk content hash
    /// matches it.
    Verified,
    /// A row exists at this canonical path but the content no longer matches
    /// its hash (edited, replaced, or half-written).
    HashMismatch,
    /// A row with `origin = 'auto_managed'` or `'local_managed'` whose content differs from what
    /// Scenery wrote: the user kept editing their own skill. A normal edit,
    /// never `managed_hash_mismatch` and never held (plan 4.5.4); drift
    /// reports it.
    EditedOwn,
    /// A row Scenery installed from the catalog (a real row with an
    /// installation id or provenance, origin blank or `catalog`) whose content
    /// differs from what Scenery wrote: a plain local edit. Not suspicious and
    /// never held; drift reports it as `EditedCatalog` until it is published.
    /// Callers must still refuse to overwrite it.
    EditedCatalog,
    /// A row with no provenance at all (`origin`, `skill_id`, `tree_hash` all
    /// empty): written by an older runner's adopt/migrate pass for a skill
    /// another installer owns. It proves neither that Scenery manages the
    /// skill nor that anyone tampered with it, so it is ignored (and cleaned
    /// up by [`drop_legacy_row`]). Scenery's own writes always carry a tree
    /// hash.
    Legacy { row_path: String },
    /// No row at this path — not ours, whatever marker file it carries.
    Untracked,
}

fn is_blank(v: &Option<String>) -> bool {
    v.as_deref().map_or(true, |s| s.trim().is_empty())
}

/// True for a pre-provenance row: no origin, no skill id, no tree hash.
pub fn is_legacy_provenance(prov: &Provenance) -> bool {
    is_blank(&prov.origin) && is_blank(&prov.skill_id) && is_blank(&prov.tree_hash)
}

/// True for a row Scenery itself wrote for a catalog install: origin blank or
/// `catalog` (never builtin or any unknown value), and evidence in the DB row
/// itself (installation id, or provenance). The sidecar file is not consulted.
fn is_catalog_provenance(row: &ManagedPathMarker, prov: &Provenance) -> bool {
    let origin_ok = match prov.origin.as_deref().map(str::trim) {
        None | Some("") | Some("catalog") => true,
        Some(_) => false,
    };
    origin_ok && (!is_blank(&row.installation_id) || !is_legacy_provenance(prov))
}

/// A pre-provenance row is "legacy" (written by an older adopt/migrate pass
/// for a skill another installer owns) only if it also has no
/// `installation_id`: catalog installs made by runners before 2.3.0 carry an
/// installation id but no provenance, and are Scenery-managed. A sidecar with
/// an installation id counts the same way.
pub fn is_legacy_row(conn: &Connection, row: &ManagedPathMarker, skill_dir: &Path) -> bool {
    if !is_blank(&row.installation_id) {
        return false;
    }
    if !is_legacy_provenance(&marker_provenance(conn, &row.path)) {
        return false;
    }
    match read_file_marker(skill_dir) {
        Ok(Some(f)) => is_blank(&f.installation_id),
        _ => true,
    }
}

/// Delete a legacy marker row. The `.scenery-managed.json` sidecar beside the
/// skill is removed too, but only if it carries no provenance and the skill
/// dir is a real directory inside `scanned_root` (a symlinked or outside-root
/// skill is the user's own tree: leave it alone). Best effort.
pub fn drop_legacy_row(conn: &Connection, row_path: &str, skill_dir: &Path, scanned_root: &Path) {
    if let Err(e) = marker_key(conn, row_path).and_then(|key| {
        conn.execute(
            "DELETE FROM managed_path_markers WHERE path = ?1 AND kind = 'skill'",
            [key],
        )
    }) {
        warn!(path = row_path, error = %e, "managed_paths/marker: could not drop legacy row");
        return;
    }
    let is_symlink = std::fs::symlink_metadata(skill_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true);
    let inside_root = match (
        scenery_core::path_key::canonical(skill_dir),
        scenery_core::path_key::canonical(scanned_root),
    ) {
        (Ok(d), Ok(r)) => scenery_core::path_key::starts_with(&d, &r),
        _ => false,
    };
    if is_symlink || !inside_root {
        return;
    }
    if let Ok(Some(f)) = read_file_marker(skill_dir) {
        if is_blank(&f.origin)
            && is_blank(&f.skill_id)
            && is_blank(&f.tree_hash)
            && is_blank(&f.installation_id)
        {
            let _ = std::fs::remove_file(skill_dir.join(MANAGED_MARKER_FILENAME));
        }
    }
}

/// Return the `kind` row whose path is `dir`, comparing canonicalised paths so
/// a symlink (e.g. `~/.claude/skills/<slug>` -> `~/.agents/skills/<slug>`) or
/// a `/var` vs `/private/var` spelling resolves to the same row. Slug is never
/// used as the key.
///
/// One call reads every row and canonicalises each one: a scan that looks up
/// many directories builds a [`MarkerIndex`] once instead.
pub fn tracked_marker_for_path(
    conn: &Connection,
    kind: &str,
    dir: &Path,
) -> Result<Option<ManagedPathMarker>> {
    Ok(MarkerIndex::load(conn, kind)?.lookup(dir))
}

/// Every `kind` row with its canonical path, resolved once. A periodic scan
/// asks "which row is this directory?" for every skill on the machine; with
/// [`tracked_marker_for_path`] that canonicalised every row per question
/// (O(skills x rows) `realpath` calls, ~3.6 s per tick at 1000 skills). The
/// answers are identical: exact path first, then the first row whose
/// canonical path equals the directory's.
pub struct MarkerIndex {
    rows: Vec<ManagedPathMarker>,
    by_raw: std::collections::HashMap<String, usize>,
    by_canonical: std::collections::HashMap<std::path::PathBuf, usize>,
    /// Canonical form of each parent folder looked up so far: the skills of
    /// one root share it, so a non-symlink directory needs no `realpath`.
    /// Only for [`MarkerIndex::for_scan`], whose directories come straight
    /// from a directory listing (on-disk spelling of the last component).
    memo_parents: bool,
    parents:
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Option<std::path::PathBuf>>>,
    /// Canonical form of each linked directory looked up so far, for the
    /// same scan (a listed folder is looked up more than once).
    dirs: scenery_core::path_key::PassCanonical,
}

impl MarkerIndex {
    pub fn load(conn: &Connection, kind: &str) -> Result<Self> {
        // Windows reads the rows in a fixed order, so the case-tolerant
        // fallback in `lookup` always answers the same (lowest rowid) row.
        // Unix keeps its query as it was.
        #[cfg(windows)]
        const SQL: &str = "SELECT path, kind, slug, installation_id, source_sha256, migrated_at \
                           FROM managed_path_markers WHERE kind = ?1 ORDER BY rowid";
        #[cfg(not(windows))]
        const SQL: &str = "SELECT path, kind, slug, installation_id, source_sha256, migrated_at \
                           FROM managed_path_markers WHERE kind = ?1";
        let mut stmt = conn
            .prepare(SQL)
            .context("failed to prepare managed_path_markers lookup")?;
        let rows = stmt
            .query_map([kind], |row| {
                Ok(ManagedPathMarker {
                    path: row.get(0)?,
                    kind: row.get(1)?,
                    slug: row.get(2)?,
                    installation_id: row.get(3)?,
                    source_sha256: row.get(4)?,
                    migrated_at: row.get(5)?,
                })
            })
            .context("failed to query managed_path_markers")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read managed_path_markers rows")?;
        let mut by_raw = std::collections::HashMap::new();
        let mut by_canonical = std::collections::HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            by_raw.entry(r.path.clone()).or_insert(i);
            if let Ok(c) = scenery_core::path_key::canonical(Path::new(&r.path)) {
                by_canonical.entry(c).or_insert(i);
            }
        }
        Ok(Self {
            rows,
            by_raw,
            by_canonical,
            memo_parents: false,
            parents: std::sync::Mutex::new(std::collections::HashMap::new()),
            dirs: scenery_core::path_key::PassCanonical::new(),
        })
    }

    /// [`MarkerIndex::load`] for a scan over listed directories: parents are
    /// resolved once each instead of one `realpath` per directory.
    pub fn for_scan(conn: &Connection, kind: &str) -> Result<Self> {
        let mut idx = Self::load(conn, kind)?;
        idx.memo_parents = true;
        Ok(idx)
    }

    /// An index with no rows.
    pub fn empty() -> Self {
        Self {
            rows: Vec::new(),
            by_raw: std::collections::HashMap::new(),
            by_canonical: std::collections::HashMap::new(),
            memo_parents: false,
            parents: std::sync::Mutex::new(std::collections::HashMap::new()),
            dirs: scenery_core::path_key::PassCanonical::new(),
        }
    }

    /// The row for `dir`: see [`tracked_marker_for_path`].
    ///
    /// The exact stored text first (`path_key::stored(dir)`, as rows are
    /// stored). On Windows then the first row (lowest rowid) that is
    /// `state::same_stored_entry` as `dir` (a spelling that differs only in
    /// name case; an MCP row's `:<key>` compared exactly), and the canonical
    /// comparison is case-tolerant the same way.
    pub fn lookup(&self, dir: &Path) -> Option<ManagedPathMarker> {
        let raw = scenery_core::path_key::stored(dir);
        if let Some(&i) = self.by_raw.get(raw.as_str()) {
            return self.rows.get(i).cloned();
        }
        #[cfg(windows)]
        if let Some(r) = self
            .rows
            .iter()
            .find(|r| scenery_core::state::same_stored_entry(&r.path, &raw))
        {
            return Some(r.clone());
        }
        if self.by_canonical.is_empty() {
            return None;
        }
        let canonical = self.canonical(dir)?;
        if let Some(&i) = self.by_canonical.get(&canonical) {
            return self.rows.get(i).cloned();
        }
        #[cfg(windows)]
        {
            let mut hits: Vec<usize> = self
                .by_canonical
                .iter()
                .filter(|(c, _)| scenery_core::path_key::same_place(c, &canonical))
                .map(|(_, &i)| i)
                .collect();
            hits.sort_unstable();
            if let Some(&i) = hits.first() {
                return self.rows.get(i).cloned();
            }
        }
        None
    }

    /// `canonicalize(dir)`: for a directory that is not itself a symlink,
    /// its canonical parent (memoised) joined with its name.
    fn canonical(&self, dir: &Path) -> Option<std::path::PathBuf> {
        let plain_dir = self.memo_parents
            && std::fs::symlink_metadata(dir)
                .map(|m| m.file_type().is_dir())
                .unwrap_or(false);
        let (Some(parent), Some(name), true) = (dir.parent(), dir.file_name(), plain_dir) else {
            if self.memo_parents {
                return self.dirs.canonical(dir);
            }
            return scenery_core::path_key::canonical(dir).ok();
        };
        let mut memo = self.parents.lock().unwrap_or_else(|e| e.into_inner());
        let canon_parent = memo
            .entry(parent.to_path_buf())
            .or_insert_with(|| scenery_core::path_key::canonical(parent).ok())
            .clone()?;
        Some(canon_parent.join(name))
    }
}

/// [`is_builtin_path`] against a prebuilt [`MarkerIndex`] of skill rows.
pub fn is_builtin_path_in(conn: &Connection, idx: &MarkerIndex, dir: &Path) -> bool {
    match idx.lookup(dir) {
        Some(row) => marker_provenance(conn, &row.path).is_builtin(),
        None => false,
    }
}

/// Classify `dir` against `managed_path_markers` — see [`DbOwnership`].
/// A DB error is treated as [`DbOwnership::Untracked`] (fail-open towards
/// reporting/adopting, never towards hiding).
pub fn db_ownership(conn: &Connection, kind: &str, dir: &Path) -> DbOwnership {
    match MarkerIndex::load(conn, kind) {
        Ok(idx) => db_ownership_in(conn, &idx, dir),
        Err(e) => {
            warn!(path = %dir.display(), error = %e, "managed_paths/marker: ownership lookup failed");
            DbOwnership::Untracked
        }
    }
}

/// [`db_ownership`] against a prebuilt [`MarkerIndex`] (rows of one kind).
pub fn db_ownership_in(conn: &Connection, idx: &MarkerIndex, dir: &Path) -> DbOwnership {
    let Some(row) = idx.lookup(dir) else {
        return DbOwnership::Untracked;
    };
    if is_legacy_row(conn, &row, dir) {
        return DbOwnership::Legacy { row_path: row.path };
    }
    match super::drift::current_hash_for(&row) {
        Ok(Some(h)) if h == row.source_sha256 => DbOwnership::Verified,
        _ => {
            let origin = marker_provenance(conn, &row.path).origin;
            if matches!(
                origin.as_deref(),
                Some(ORIGIN_AUTO_MANAGED) | Some(ORIGIN_LOCAL_MANAGED)
            ) {
                DbOwnership::EditedOwn
            } else if is_catalog_provenance(&row, &marker_provenance(conn, &row.path)) {
                DbOwnership::EditedCatalog
            } else {
                DbOwnership::HashMismatch
            }
        }
    }
}

/// True iff `managed_path_markers` holds a non-legacy row at exactly `dir`'s
/// canonical path, i.e. Scenery itself wrote and tracks this directory.
///
/// This is the ownership gate for writes and deletes (SEC1 follow-up). The
/// `.scenery-managed.json` sidecar is never consulted, not even to lift a
/// legacy row: any skill author can ship one. A content-hash mismatch still
/// counts as owned (the user edited a skill Scenery put there; callers back
/// up and check for unsynced edits before they overwrite or delete). A
/// legacy row (no installation id, no provenance), no row, or a DB error all
/// answer `false`, so callers refuse rather than touch the directory.
pub fn db_owns_path(conn: &Connection, kind: &str, dir: &Path) -> bool {
    let row = match tracked_marker_for_path(conn, kind, dir) {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return false,
    };
    !(is_blank(&row.installation_id) && is_legacy_provenance(&marker_provenance(conn, &row.path)))
}

/// True iff the folder at `dir` is, as it is NOW, provably the one Scenery put
/// there. The gate for deleting it (never for a scan: it hashes the tree).
///
/// [`db_owns_path`] is necessary but says only that Scenery once wrote this
/// path: the user may have replaced the folder since. So the content must agree
/// with the row too, in one of three ways:
///
/// - its `.scenery-managed.json` names the row's install (an edit in place
///   keeps the sidecar). The sidecar only ever confirms a row, never replaces
///   one: any skill author can ship the file;
/// - without that, the tree is exactly what the row records, with nothing
///   beside it that the recorded hash does not cover;
/// - it is empty: there is nothing to lose.
///
/// A symlink is never Scenery's (it writes real folders). Whatever cannot be
/// read is not proven, and the caller leaves it alone.
pub fn proves_own_dir(conn: &Connection, dir: &Path) -> bool {
    if dir.is_symlink() || !db_owns_path(conn, "skill", dir) {
        return false;
    }
    let Ok(Some(row)) = tracked_marker_for_path(conn, "skill", dir) else {
        return false;
    };
    let prov = marker_provenance(conn, &row.path);
    if let Ok(Some(file)) = read_file_marker(dir) {
        if sidecar_names_row(&file, &row, &prov) {
            return true;
        }
    }
    if std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
        return true;
    }
    tree_is_exactly_recorded(dir, &row, &prov)
}

/// Does the sidecar carry the row's identity? An id both sides have decides
/// (one that differs came from another install); with none to compare, the
/// recorded `SKILL.md` hash must be the same.
fn sidecar_names_row(file: &ManagedMarkerFile, row: &ManagedPathMarker, prov: &Provenance) -> bool {
    let ids = [
        (&file.installation_id, &row.installation_id),
        (&file.skill_uuid, &prov.skill_uuid),
        (&file.skill_id, &prov.skill_id),
    ];
    let mut compared = false;
    for (theirs, ours) in ids {
        if is_blank(theirs) || is_blank(ours) {
            continue;
        }
        if theirs != ours {
            return false;
        }
        compared = true;
    }
    compared || file.source_sha256 == row.source_sha256
}

/// Is the tree what the row records, and nothing more? A row with no tree hash
/// vouches for `SKILL.md` alone, so any other file is unaccounted for.
fn tree_is_exactly_recorded(dir: &Path, row: &ManagedPathMarker, prov: &Provenance) -> bool {
    let Ok(survey) = scenery_core::skill_tree::survey(dir) else {
        return false;
    };
    if !survey.dropped.is_empty() {
        return false;
    }
    if prov.tree_hash.as_deref() == Some(survey.tree_hash.as_str()) {
        return true;
    }
    let skill_md = dir.join("SKILL.md");
    // Windows: never read through a link or open an online-only file.
    #[cfg(windows)]
    if !matches!(
        scenery_core::reparse::classify(&skill_md),
        Ok(scenery_core::reparse::Entry::File)
    ) {
        return false;
    }
    survey.files == 1
        && std::fs::read(&skill_md).is_ok_and(|b| super::drift::hex_sha256(&b) == row.source_sha256)
}

/// Remember that `link` is a copy Scenery materialised from `canonical`.
pub fn record_link_copy(conn: &Connection, link: &Path, canonical: &Path) {
    if let Err(e) = link_copy_key(conn, link).and_then(|key| {
        conn.execute(
            "INSERT OR REPLACE INTO skill_link_copies (path, canonical) VALUES (?1, ?2)",
            [key, scenery_core::path_key::stored(canonical)],
        )
    }) {
        warn!(path = %link.display(), error = %e, "managed_paths/marker: could not record link copy");
    }
}

/// Forget a recorded link copy (it was removed or became a symlink).
pub fn forget_link_copy(conn: &Connection, link: &Path) {
    let _ = link_copy_key(conn, link)
        .and_then(|key| conn.execute("DELETE FROM skill_link_copies WHERE path = ?1", [key]));
}

/// `skill_link_copies.path` for `link` (see [`marker_key`]).
fn link_copy_key(conn: &Connection, link: &Path) -> rusqlite::Result<String> {
    scenery_core::state::path_row_key(conn, "skill_link_copies", "path", &link.to_string_lossy())
}

/// True iff `link` (a real directory under a client's skills folder) is a
/// copy Scenery materialised from the DB-owned `canonical`: either recorded
/// in `skill_link_copies` (edits by the user are fine, callers back it up),
/// or, for copies made before that table existed, its `SKILL.md` hashes to
/// the canonical row's recorded hash or the canonical file's current hash.
/// Anything else there is user content.
pub fn db_owns_link_copy(conn: &Connection, canonical: &Path, link: &Path) -> bool {
    if !db_owns_path(conn, "skill", canonical) {
        return false;
    }
    if db_records_link_copy(conn, canonical, link) {
        return true;
    }
    db_owns_link_copy_by_hash(conn, canonical, link)
}

/// The `skill_link_copies` half of [`db_owns_link_copy`]: reads no file.
pub(crate) fn db_records_link_copy(conn: &Connection, canonical: &Path, link: &Path) -> bool {
    // Unix: the recorded canonical byte for byte, as before. Windows: also
    // the same place spelled in another case.
    link_copy_key(conn, link)
        .and_then(|key| {
            conn.query_row(
                "SELECT canonical FROM skill_link_copies WHERE path = ?1",
                [key],
                |r| r.get::<_, String>(0),
            )
        })
        .is_ok_and(|c| {
            c == scenery_core::path_key::stored(canonical)
                || (cfg!(windows) && scenery_core::path_key::same_place(Path::new(&c), canonical))
        })
}

/// The pre-table half of [`db_owns_link_copy`]: the copy's `SKILL.md` hashes
/// to the canonical row's recorded hash or the canonical file's current one.
fn db_owns_link_copy_by_hash(conn: &Connection, canonical: &Path, link: &Path) -> bool {
    let Ok(copy_bytes) = std::fs::read(link.join("SKILL.md")) else {
        return false;
    };
    let copy_hash = super::drift::hex_sha256(&copy_bytes);
    if let Ok(Some(row)) = tracked_marker_for_path(conn, "skill", canonical) {
        if row.source_sha256 == copy_hash {
            return true;
        }
    }
    std::fs::read(canonical.join("SKILL.md"))
        .map(|b| super::drift::hex_sha256(&b) == copy_hash)
        .unwrap_or(false)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "marker_tests.rs"]
mod marker_tests;
