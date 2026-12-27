//! What the paid paths do to a skill handed over to sync (a `synced`
//! `local_items` row): its tree is the user's own, never the registry's
//! compiled copy, and it holds files no upload carries (`.git`,
//! `node_modules`, secret-named and noise files).
//!
//! - [`retire_synced`]: before any teardown (revoke, purge, archive,
//!   `scenery skill uninstall`) removes the tree, a full backup of the whole
//!   tree (every file, links kept as links) through the restore journal, and
//!   the row becomes `removed`, naming that backup, so free restore (and
//!   `scenery uninstall`) brings back exactly what was removed.
//! - [`project_synced_version`]: what an install of a registry version does to
//!   the user's tree. A version the tree already is (the handed-over one
//!   while the tree is still in place, or an edit this device uploaded) is not
//!   written. A rollback to the handed-over version puts back the source
//!   hand-over registered (not the compiled copy), after a backup of the tree
//!   it replaces. Any other version is not written over the user's tree.

use super::super::marker::{marker_provenance, ORIGIN_AUTO_MANAGED};
use super::super::pusher::ManagedPathsPusher;
use super::compare::tree_equal;
use super::fsops::{back_up_local, drop_backup, sync_dir_modes};
use super::handover::{forget_handover, handover_value, is_handover_version, source_path};
use super::ops::{is_real_dir, validate_row, OpRecord};
use super::paths::{canonical_path, skey};
use super::record::row_id;
use super::HANDOVER_VERSION_KEY_PREFIX;
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::fs_retry;
use scenery_core::{
    local_state::{self, LocalItem, STATE_SYNCED},
    pack::TreeFile,
    restore_journal::RestoreJournal,
    state::AppState,
};
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
};
use tracing::{info, warn};

/// The `synced` row of `slug`, if any. A missing table or a failed query is
/// `None`.
fn synced_row(conn: &Connection, slug: &str) -> Option<LocalItem> {
    local_state::get(conn, &row_id(slug))
        .ok()
        .flatten()
        .filter(|r| r.kind == "skill" && r.state == STATE_SYNCED)
}

/// Skills handed over to sync whose `~/.agents/skills/<slug>` folder is
/// gone. Read-only; any failure gives an empty list.
pub(crate) fn synced_folders_missing(state: &AppState, home: &Path) -> Vec<String> {
    // Creates no journal, `-wal` or `-shm` file (`scenery doctor` calls this).
    let Ok(conn) = scenery_core::state::open_read_only_no_new_files(state.db_path.as_std_path())
    else {
        return Vec::new();
    };
    synced_folders_missing_in(&conn, home)
}

/// [`synced_folders_missing`] on a connection the caller already holds.
pub(crate) fn synced_folders_missing_in(conn: &Connection, home: &Path) -> Vec<String> {
    local_state::list(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.kind == "skill" && r.state == STATE_SYNCED && r.id == row_id(&r.slug))
        .filter(|r| !is_real_dir(&canonical_path(home, &r.slug)))
        .map(|r| r.slug)
        .collect()
}

/// Does `slug` have a `synced` free-mode row?
pub(crate) fn is_synced(conn: &Connection, slug: &str) -> bool {
    synced_row(conn, slug).is_some()
}

/// Before a teardown removes `dir` (`~/.agents/skills/<slug>`) of a skill
/// handed over to sync: back the whole tree up, check the backup, and turn
/// the row `removed` naming it. `Ok` for any skill without a `synced` row
/// (nothing to do). `Err` means the tree must not be removed. The caller
/// holds the skill-removal lock.
pub(crate) fn retire_synced(db_path: &Path, root: &Path, slug: &str, dir: &Path) -> Result<()> {
    let conn = Connection::open(db_path).context("could not open Scenery's state")?;
    let Some(row) = synced_row(&conn, slug) else {
        return Ok(());
    };
    let home = scenery_core::home::home_dir().context("home directory not resolvable")?;
    validate_row(&row, slug, root, &home)
        .map_err(|why| anyhow::anyhow!("the free-mode record is not usable ({why})"))?;
    anyhow::ensure!(
        canonical_path(&home, slug) == dir,
        "not the skill's shared folder"
    );
    if !is_real_dir(dir) {
        return Ok(());
    }
    let backup = back_up_whole_tree(root, slug, dir)?;
    mark_removed(&conn, row, Some(&backup), None)?;
    forget_handover(&conn, root, slug);
    Ok(())
}

/// Back the whole tree at `dir` up (every file, no exclusions) through the
/// restore journal and check the copy against it. `Err` means the tree must
/// not be removed. The caller holds the skill-removal lock.
pub(crate) fn back_up_whole_tree(root: &Path, slug: &str, dir: &Path) -> Result<PathBuf> {
    let utf8_root = camino::Utf8PathBuf::from_path_buf(root.to_path_buf())
        .map_err(|p| anyhow::anyhow!("non-UTF-8 data dir: {}", p.display()))?;
    let journal = RestoreJournal::new(utf8_root);
    let backup = back_up_local(&journal, slug, dir)
        .context("could not back up the skill before removing it")?
        .into_std_path_buf();
    sync_dir_modes(dir, &backup);
    if !tree_equal(dir, &backup, None, true) {
        let _ = drop_backup(&journal, &backup);
        anyhow::bail!("the skill changed while it was being backed up");
    }
    Ok(backup)
}

/// Turn `row` `removed`, naming `backup` (none: the tree was already gone, so
/// restore rebuilds it from the manage backups). `manage_record` replaces the
/// row's own `prev_value` as the record carried along.
pub(crate) fn mark_removed(
    conn: &Connection,
    row: LocalItem,
    backup: Option<&Path>,
    manage_record: Option<String>,
) -> Result<()> {
    let rec = OpRecord {
        schema: 1,
        removed_backup: backup.map(|b| b.to_string_lossy().to_string()),
        manage_record: manage_record.or_else(|| row.prev_value.clone()),
        ..Default::default()
    };
    let slug = row.slug.clone();
    local_state::upsert(
        conn,
        &LocalItem {
            state: "removed".into(),
            prev_value: Some(serde_json::to_string(&rec)?),
            changed_at: scenery_core::timefmt::now_rfc3339(),
            ..row
        },
    )?;
    info!(slug, "free mode: handed-over skill recorded as removed");
    Ok(())
}

/// Drift confirmed (under the skill-removal lock) that the tree of `slug` at
/// `path` is deleted. If it is a skill handed over to sync whose folder is
/// truly absent (not unreadable, and the row settled), its row becomes
/// `removed`, keeping every backup and journal entry (restore rebuilds the
/// original from its manage backups), and the hand-over is forgotten, so a
/// reinstall writes into the empty folder like for any own skill. Anything
/// else: nothing.
///
/// Returns `false` only when the record could not be read or saved (a busy
/// or broken database): the caller must then keep the marker row so the next
/// drift cycle tries again, and never leave the row `synced` with no marker.
#[must_use]
pub(crate) fn note_deleted_synced(conn: &Connection, root: &Path, slug: &str, path: &Path) -> bool {
    let row = match local_state::get(conn, &row_id(slug)) {
        Ok(r) => r.filter(|r| r.kind == "skill" && r.state == STATE_SYNCED),
        Err(e) => {
            warn!(slug, error = %e, "free mode: could not read the record of a deleted skill; retrying later");
            return false;
        }
    };
    let Some(row) = row else {
        return true;
    };
    let Some(home) = scenery_core::home::home_dir() else {
        return true;
    };
    let absent = matches!(
        std::fs::symlink_metadata(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    );
    if !absent
        || canonical_path(&home, slug) != path
        || validate_row(&row, slug, root, &home).is_err()
        || super::ops::parse_record(row.prev_value.as_deref()).is_some_and(|r| r.op.is_some())
    {
        return true;
    }
    let rec = OpRecord {
        schema: 1,
        manage_record: row.prev_value.clone(),
        ..Default::default()
    };
    let Ok(prev) = serde_json::to_string(&rec) else {
        return false;
    };
    let removed = LocalItem {
        state: "removed".into(),
        prev_value: Some(prev),
        changed_at: scenery_core::timefmt::now_rfc3339(),
        ..row
    };
    match local_state::upsert(conn, &removed) {
        Ok(()) => {
            forget_handover(conn, root, slug);
            info!(
                slug,
                "free mode: a handed-over skill was deleted; its record is kept as removed"
            );
            true
        }
        Err(e) => {
            warn!(slug, error = %e, "free mode: could not record the deleted skill; retrying on the next drift cycle");
            false
        }
    }
}

/// After the free restore put a skill handed over to sync back at its
/// original paths (`scenery uninstall`): drop what the paid side kept for it
/// inside the data dir, so no later daemon re-projects the registry copy
/// over the restored tree. Removes the `installed_skills`, `skill_versions`
/// and `skill_local_state` rows of the folder name and of every registry id
/// mapped to it, those name mappings, the hand-over key and kept sources, and
/// each versioned layout `<data>/skills/<id>` that is a real folder (Scenery
/// created it there; a symlink inside is unlinked, never followed). Nothing
/// outside the data dir is touched.
pub fn forget_paid_copy(state: &AppState, slug: &str) -> Result<()> {
    let conn = Connection::open(&state.db_path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    forget_paid_copy_in(&conn, state.root_dir.as_std_path(), slug)
}

/// Skills whose hand-over key is still recorded but which have no `synced`
/// row any more: a restore put them back and was cut short before their
/// paid-side copy was forgotten. Read-only; any failure gives an empty list.
pub fn orphaned_handovers(state: &AppState) -> Vec<String> {
    let Ok(conn) = Connection::open_with_flags(
        &state.db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let Ok(mut st) = conn.prepare("SELECT key FROM sync_state WHERE substr(key, 1, ?1) = ?2")
    else {
        return Vec::new();
    };
    let keys: Vec<String> = st
        .query_map(
            rusqlite::params![
                HANDOVER_VERSION_KEY_PREFIX.len() as i64,
                HANDOVER_VERSION_KEY_PREFIX
            ],
            |r| r.get::<_, String>(0),
        )
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    keys.into_iter()
        .filter_map(|k| {
            k.strip_prefix(HANDOVER_VERSION_KEY_PREFIX)
                .map(str::to_string)
        })
        .filter(|slug| match local_state::get(&conn, &row_id(slug)) {
            Ok(Some(r)) => r.state != STATE_SYNCED,
            Ok(None) => true,
            Err(_) => false,
        })
        .collect()
}

/// [`forget_paid_copy`] on an open connection (the restore's own, under the
/// command lock).
pub(super) fn forget_paid_copy_in(conn: &Connection, root: &Path, slug: &str) -> Result<()> {
    scenery_core::safe_path::validate_single_component("skill name", slug)?;
    let mut ids = vec![slug.to_string()];
    {
        let mut st =
            conn.prepare("SELECT registry_id FROM skill_local_names WHERE local_slug = ?1")?;
        for id in st.query_map([slug], |r| r.get::<_, String>(0))? {
            let id = id?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    for id in &ids {
        if scenery_core::safe_path::validate_single_component("skill id", id).is_ok() {
            let dir = root.join("skills").join(id);
            if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
                fs_retry::remove_dir_all(&dir)
                    .with_context(|| format!("could not remove {}", dir.display()))?;
            }
        }
        for table in ["skill_versions", "installed_skills", "skill_local_state"] {
            conn.execute(&format!("DELETE FROM {table} WHERE skill_id = ?1"), [id])?;
        }
    }
    conn.execute(
        "DELETE FROM skill_local_names WHERE local_slug = ?1",
        [slug],
    )?;
    forget_handover(conn, root, slug);
    Ok(())
}

/// What [`project_synced_version`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncedInstall {
    /// Not a skill handed over to sync whose tree is in place: the ordinary
    /// push applies.
    NotSynced,
    /// The user's tree already is this version: nothing written.
    InPlace,
    /// The handed-over source was put back (rollback), after a backup.
    Written,
    /// No user-content copy of this version is known: the tree is left as it
    /// is.
    Refused(PathBuf),
    /// Free mode's record or lock was busy: nothing written; the install is
    /// retried.
    Retry(PathBuf),
}

/// See the module docs. Blocking. `local` is the local folder name.
pub(crate) fn project_synced_version(
    state: &AppState,
    pusher: Option<&ManagedPathsPusher>,
    local: &str,
    version: &str,
) -> SyncedInstall {
    // Fail closed: once free mode has a `synced` record of this name, any
    // check that cannot be completed refuses (the pusher decides again
    // under the command lock, see `free_mode_gate`).
    let refuse = |p: PathBuf| SyncedInstall::Refused(p);
    let Ok(conn) = Connection::open(&state.db_path) else {
        return refuse(PathBuf::new());
    };
    let row = match local_state::get(&conn, &row_id(local)) {
        Ok(Some(r)) if r.kind == "skill" && r.state == STATE_SYNCED => r,
        Ok(_) => return SyncedInstall::NotSynced,
        Err(_) => return refuse(PathBuf::new()),
    };
    let Some(home) = scenery_core::home::home_dir() else {
        return refuse(PathBuf::new());
    };
    let root = state.root_dir.as_std_path();
    let canonical = canonical_path(&home, local);
    let key = skey(&canonical);
    let prov = marker_provenance(&conn, &key);
    if validate_row(&row, local, root, &home).is_err()
        || !is_real_dir(&canonical)
        || prov.origin.as_deref() != Some(ORIGIN_AUTO_MANAGED)
    {
        warn!(local, version, "free mode: the handed-over skill's record or folder is not as expected; nothing is written");
        return refuse(canonical);
    }
    if is_handover_version(state, local, version) {
        return SyncedInstall::InPlace;
    }
    let clear_key = || {
        let _ = conn.execute(
            "DELETE FROM sync_state WHERE key = ?1",
            [format!("{HANDOVER_VERSION_KEY_PREFIX}{local}")],
        );
    };
    // An edit this device uploaded as an own version, still the tree on disk.
    let uploaded = prov
        .skill_id
        .as_deref()
        .and_then(|id| super::super::local_edits::load(&conn, id))
        .is_some_and(|ls| {
            ls.local_version.as_deref() == Some(version)
                && ls.uploaded_tree.is_some()
                && ls.uploaded_tree == prov.tree_hash
        });
    if uploaded {
        clear_key();
        return SyncedInstall::InPlace;
    }
    // A rollback to the handed-over version: the source hand-over registered
    // for it (kept only for that version).
    let source = source_path(root, local, version).filter(|p| p.is_file());
    if let (Some(src), Some(p)) = (source, pusher) {
        match put_back_source(&conn, p, local, &src, &canonical) {
            Ok(hash) => {
                if let Err(e) = state.set_sync_state(
                    &format!("{HANDOVER_VERSION_KEY_PREFIX}{local}"),
                    &handover_value(version, &hash),
                ) {
                    warn!(local, error = %e, "free mode: could not record the restored version");
                }
                return SyncedInstall::Written;
            }
            Err(e)
                if e.downcast_ref::<super::super::pusher::FreeModeBusy>()
                    .is_some() =>
            {
                warn!(local, version, error = %e, "free mode: busy; the install is retried");
                return SyncedInstall::Retry(canonical);
            }
            Err(e) => {
                warn!(local, version, error = %e, "free mode: could not put the handed-over source back");
                return SyncedInstall::Refused(canonical);
            }
        }
    }
    clear_key();
    warn!(
        local,
        version,
        "free mode: no copy of this version from the user's tree; the tree is left as it is"
    );
    SyncedInstall::Refused(canonical)
}

/// Write the registered source `src` (a `.tar.gz`) over the user's tree
/// through the pusher (which backs the tree up first, writes only the files
/// the source has and re-baselines the marker). Returns the new baseline.
fn put_back_source(
    conn: &Connection,
    pusher: &ManagedPathsPusher,
    local: &str,
    src: &Path,
    canonical: &Path,
) -> Result<String> {
    let (skill_md, files) = read_source(src)?;
    let installation_id: Option<String> =
        crate::managed_paths::marker::marker_key(conn, &skey(canonical))
            .and_then(|key| {
                conn.query_row(
                    "SELECT installation_id FROM managed_path_markers WHERE path = ?1",
                    [key],
                    |r| r.get(0),
                )
            })
            .ok()
            .flatten();
    pusher.push_user_source(local, installation_id.as_deref(), &skill_md, &files)?;
    marker_provenance(conn, &skey(canonical))
        .tree_hash
        .context("no baseline after the write")
}

/// The files of a packed source: `SKILL.md` and every other regular file with
/// its executable bit. Only plain relative paths are accepted.
fn read_source(src: &Path) -> Result<(Vec<u8>, Vec<TreeFile>)> {
    let f = std::fs::File::open(src)?;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    let mut skill_md = None;
    let mut files = Vec::new();
    let mut total = 0u64;
    for e in ar.entries()? {
        let mut e = e?;
        if !e.header().entry_type().is_file() {
            continue;
        }
        let path = e.path()?.into_owned();
        let parts: Vec<String> = path
            .components()
            .filter(|c| !matches!(c, Component::CurDir))
            .map(|c| match c {
                Component::Normal(n) => Ok(n.to_string_lossy().to_string()),
                _ => Err(anyhow::anyhow!("unsafe path in the source")),
            })
            .collect::<Result<_>>()?;
        if parts.is_empty() {
            continue;
        }
        let rel = parts.join("/");
        let mut bytes = Vec::new();
        e.read_to_end(&mut bytes)?;
        total += bytes.len() as u64;
        anyhow::ensure!(
            total <= scenery_core::registry::MAX_ARTIFACT_BYTES,
            "the source is too large"
        );
        if rel == "SKILL.md" {
            skill_md = Some(bytes);
        } else if rel != super::SIDECAR {
            let executable = e.header().mode().is_ok_and(|m| m & 0o100 != 0);
            files.push(TreeFile {
                rel,
                bytes,
                executable,
            });
        }
    }
    Ok((skill_md.context("the source has no SKILL.md")?, files))
}
