//! Putting back a file a managed-paths policy moved aside, after IT approves it
//! (the `put_back` drift resolution).
//!
//! When strict mode quarantines a drifted skill or plugin, the copy goes to
//! `~/.claude/.scenery-quarantine/<stamp>/<kind>/<slug>` and its provenance is
//! recorded in `state.db` (table `quarantine_provenance`, keyed by the copy's
//! path): where it came from, the hash the drift report carried, the whole-tree
//! hash of what was moved aside and the marker's provenance (origin, registry
//! id, uuid). `put_back` reads that row, so the right copy is found even when
//! the same file was moved aside more than once.
//!
//! The quarantine folder lives in `~/.claude`, where the user and any agent can
//! write, so nothing in it is trusted: from disk put-back takes only the copy
//! itself (its location and its bytes). The `<slug>.origin.json` written next
//! to the copy is a note for people and is never trusted: it is read only to
//! refuse a put-back when it says something else than `state.db` (someone
//! tampered with the quarantine; a missing note is fine). The copy's whole-tree
//! hash must equal the recorded one (a mismatch, or no recorded hash, refuses).
//! A copy with no row (moved aside by an older runner) is refused.
//!
//! The way back is crash-safe and never destructive:
//! 1. under the skill-removal lock (the one every revoke teardown takes), check
//!    the revocation cache again, so a revoke that lands meanwhile wins;
//! 2. copy the quarantined folder to a hidden temp sibling of the original path
//!    (symlinks are recreated, never followed; file modes are kept);
//! 3. rename it into place, but only if nothing exists at the path any more;
//! 4. write the marker row plus the whole-tree baseline, so the next scan sees
//!    a clean skill and does not move it aside again;
//! 5. only then delete the quarantined copy and its row.
//!
//! Any failure leaves the quarantined copy in place. A repeat of the same event
//! is a no-op: a finished put-back finds no row and an existing marker; a
//! half-finished one finds the row and finishes.

use super::drift::current_hash_for;
use super::marker::{
    insert_db_marker, marker_key, marker_provenance, set_marker_provenance, set_tree_baseline,
    ManagedPathMarker, Provenance,
};
use super::paths;
use anyhow::{bail, Context, Result};
use rusqlite::Connection;
use scenery_core::atomic_file;
use scenery_core::fs_retry;
use scenery_core::path_key;
use scenery_core::state::AppState;
use scenery_mcp::ownership;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use tracing::{info, warn};

const ORIGIN_SUFFIX: &str = ".origin.json";

/// One put-back at a time: the event can arrive twice and run twice at once.
static PUT_BACK_LOCK: Mutex<()> = Mutex::new(());

/// Where a quarantined copy came from. Kept in `state.db` (and, for people,
/// in a note beside the copy that is never trusted); never uploaded.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Origin {
    original_path: String,
    kind: String,
    slug: String,
    /// The hash the drift report carried (what the backend row is keyed on).
    current_hash: String,
    /// Whole-tree hash at quarantine time (the manifest hash covers one file).
    #[serde(default)]
    tree_hash: Option<String>,
    installation_id: Option<String>,
    origin: Option<String>,
    skill_id: Option<String>,
    skill_uuid: Option<String>,
    /// Orders two copies of the same file; the stamp in the folder name only has
    /// one-second resolution.
    quarantined_at_ns: u128,
}

struct Candidate {
    origin: Origin,
    copy: PathBuf,
    record: PathBuf,
    sort_key: (u128, String),
}

// ── Provenance in state.db ───────────────────────────────────────────────────

/// Created on first use (by quarantine or put-back); no migration needed.
const PROVENANCE_SQL: &str = "CREATE TABLE IF NOT EXISTS quarantine_provenance (
    copy_path         TEXT PRIMARY KEY,
    kind              TEXT NOT NULL,
    slug              TEXT NOT NULL,
    original_path     TEXT NOT NULL,
    current_hash      TEXT NOT NULL,
    tree_hash         TEXT,
    installation_id   TEXT,
    origin            TEXT,
    skill_id          TEXT,
    skill_uuid        TEXT,
    quarantined_at_ns TEXT NOT NULL,
    recorded_at       TEXT NOT NULL
)";

fn provenance_conn(state: &AppState) -> Result<Connection> {
    let conn = Connection::open(state.db_path.as_std_path())
        .context("put_back: failed to open state DB")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(PROVENANCE_SQL)
        .context("put_back: failed to create quarantine_provenance")?;
    Ok(conn)
}

fn save_provenance(state: &AppState, copy: &Path, o: &Origin) -> Result<()> {
    let conn = provenance_conn(state)?;
    let key = provenance_key(&conn, copy)?;
    conn.execute(
        "INSERT OR REPLACE INTO quarantine_provenance \
             (copy_path, kind, slug, original_path, current_hash, tree_hash, installation_id, \
              origin, skill_id, skill_uuid, quarantined_at_ns, recorded_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        rusqlite::params![
            key,
            o.kind,
            o.slug,
            path_key::stored(Path::new(&o.original_path)),
            o.current_hash,
            o.tree_hash,
            o.installation_id,
            o.origin,
            o.skill_id,
            o.skill_uuid,
            o.quarantined_at_ns.to_string(),
            scenery_core::timefmt::now_rfc3339(),
        ],
    )
    .context("put_back: failed to record the quarantine provenance")?;
    Ok(())
}

/// Every recorded quarantine of `slug` (`kind`), as `(copy path, origin)`.
fn load_provenance(state: &AppState, kind: &str, slug: &str) -> Result<Vec<(PathBuf, Origin)>> {
    let conn = provenance_conn(state)?;
    let mut stmt = conn.prepare(
        "SELECT copy_path, original_path, current_hash, tree_hash, installation_id, origin, \
                skill_id, skill_uuid, quarantined_at_ns \
         FROM quarantine_provenance WHERE kind = ?1 AND slug = ?2",
    )?;
    let rows = stmt
        .query_map([kind, slug], |r| {
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                Origin {
                    original_path: r.get(1)?,
                    kind: kind.to_string(),
                    slug: slug.to_string(),
                    current_hash: r.get(2)?,
                    tree_hash: r.get(3)?,
                    installation_id: r.get(4)?,
                    origin: r.get(5)?,
                    skill_id: r.get(6)?,
                    skill_uuid: r.get(7)?,
                    quarantined_at_ns: r.get::<_, String>(8)?.parse().unwrap_or(0),
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `quarantine_provenance.copy_path` for `copy` (stored form; on Windows the
/// row naming the same place whatever the case, see `state::path_row_key`).
fn provenance_key(conn: &Connection, copy: &Path) -> rusqlite::Result<String> {
    scenery_core::state::path_row_key(
        conn,
        "quarantine_provenance",
        "copy_path",
        &copy.to_string_lossy(),
    )
}

fn forget_provenance(state: &AppState, copy: &Path) {
    let res = provenance_conn(state).and_then(|c| {
        provenance_key(&c, copy)
            .and_then(|key| {
                c.execute(
                    "DELETE FROM quarantine_provenance WHERE copy_path = ?1",
                    [key],
                )
            })
            .map_err(anyhow::Error::from)
    });
    if let Err(e) = res {
        warn!(error = %e, "put_back: could not drop the quarantine record");
    }
}

pub(super) fn quarantine_root() -> Option<PathBuf> {
    scenery_core::home::home_dir().map(|h| h.join(".claude").join(".scenery-quarantine"))
}

/// Record where a freshly quarantined skill or plugin folder came from, in
/// `state.db` (the record put-back trusts), plus a note beside the copy for
/// people (never trusted). A failure is logged: the copy is still there, but it
/// cannot be put back automatically (no fallback to the file).
pub(super) fn record_origin(
    state: &AppState,
    kind: &str,
    slug: &str,
    original_path: &str,
    current_hash: &str,
    quarantined_to: &Path,
) {
    if !matches!(kind, "skill" | "plugin") || quarantined_to.file_name().map_or(true, |n| n != slug)
    {
        return;
    }
    let prov = Connection::open(state.db_path.as_std_path())
        .map(|c| marker_provenance(&c, original_path))
        .unwrap_or_default();
    let installation_id = installation_id_at(state, original_path);
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let origin = Origin {
        original_path: path_key::stored(Path::new(original_path)),
        kind: kind.to_string(),
        slug: slug.to_string(),
        current_hash: current_hash.to_string(),
        tree_hash: tree_hash_of(quarantined_to),
        installation_id,
        origin: prov.origin,
        skill_id: prov.skill_id,
        skill_uuid: prov.skill_uuid,
        quarantined_at_ns: ns,
    };
    if let Err(e) = save_provenance(state, quarantined_to, &origin) {
        warn!(slug, error = %e, "drift: could not record where the quarantined copy came from; it cannot be put back automatically");
    }
    let record = quarantined_to.with_file_name(format!("{slug}{ORIGIN_SUFFIX}"));
    let write = serde_json::to_vec_pretty(&origin)
        .map_err(anyhow::Error::from)
        .and_then(|b| {
            atomic_file::write_atomic(&record, &b, Some(0o600)).map_err(anyhow::Error::from)
        });
    if let Err(e) = write {
        warn!(slug, error = %e, "drift: could not write the note beside the quarantined copy");
    }
}

fn installation_id_at(state: &AppState, path: &str) -> Option<String> {
    let conn = Connection::open(state.db_path.as_std_path()).ok()?;
    conn.query_row(
        "SELECT installation_id FROM managed_path_markers WHERE path = ?1",
        [marker_key(&conn, path).ok()?],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// Why a put-back was refused, in one plain sentence with no paths: it is what
/// the admin reads on the Review page. Details go to the log only.
#[derive(Debug)]
pub struct PutBackRefused(pub String, pub FailureCode);

/// Why a decision could not be applied, as the typed code the backend accepts
/// on a failed ack (`code`), beside the sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCode {
    EditedAgain,
    NotCheckable,
    EntryMissing,
    NotAllowed,
    DeviceFailed,
}

impl FailureCode {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureCode::EditedAgain => "edited_again",
            FailureCode::NotCheckable => "not_checkable",
            FailureCode::EntryMissing => "entry_missing",
            FailureCode::NotAllowed => "not_allowed",
            FailureCode::DeviceFailed => "device_failed",
        }
    }
}

impl std::fmt::Display for PutBackRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PutBackRefused {}

fn refuse(reason: &str, detail: &str) -> anyhow::Error {
    refuse_code(FailureCode::DeviceFailed, reason, detail)
}

fn refuse_code(code: FailureCode, reason: &str, detail: &str) -> anyhow::Error {
    // The one log line for a decision the computer could not carry out: the
    // handler and the event loop add none. A refusal that is the rule working
    // (a revoked tool, an edit made after the review) is not a fault.
    if code == FailureCode::DeviceFailed {
        warn!(reason, detail, "drift: put_back refused");
    } else {
        info!(
            reason,
            detail,
            code = code.as_str(),
            "drift: decision not carried out; the reason was sent to the portal"
        );
    }
    anyhow::Error::new(PutBackRefused(reason.to_string(), code))
}

/// Was this error a refusal the computer already logged (see [`refuse_code`])?
pub fn is_logged_refusal(e: &anyhow::Error) -> bool {
    e.downcast_ref::<PutBackRefused>().is_some()
}

/// The typed code to send the backend for a failed decision.
pub fn failure_code(e: &anyhow::Error) -> &'static str {
    match e.downcast_ref::<PutBackRefused>() {
        Some(r) => r.1.as_str(),
        None => FailureCode::DeviceFailed.as_str(),
    }
}

/// The sentence to send the backend for a failed put-back.
pub fn failure_reason(e: &anyhow::Error) -> String {
    match e.downcast_ref::<PutBackRefused>() {
        Some(r) => r.0.clone(),
        None => "The file could not be put back on this device.".to_string(),
    }
}

/// The hash a drift report carries for an item (one shared function).
fn manifest_hash(kind: &str, dir: &Path) -> Option<String> {
    super::drift::report_hash(kind, dir)
}

/// SKILL.md / plugin manifest hash recorded in a marker row (not the report's).
fn marker_manifest_hash(kind: &str, dir: &Path) -> Option<String> {
    let marker = ManagedPathMarker {
        path: dir.to_string_lossy().to_string(),
        kind: kind.to_string(),
        slug: String::new(),
        installation_id: None,
        source_sha256: String::new(),
        migrated_at: String::new(),
    };
    current_hash_for(&marker).ok().flatten()
}

fn tree_hash_of(dir: &Path) -> Option<String> {
    scenery_core::skill_tree::survey(dir)
        .ok()
        .map(|s| s.tree_hash)
}

/// Put the quarantined copy of `slug` back. `approved_hash` is the drift row's
/// `current_hash`: IT approved exactly that content, so a copy is restored only
/// if its own bytes hash to it. Without one nothing is moved.
pub fn put_back(
    state: &AppState,
    slug: &str,
    kind: &str,
    approved_hash: Option<&str>,
) -> Result<()> {
    let _one_at_a_time = PUT_BACK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(kind, "skill" | "plugin") {
        return Err(refuse_code(
            FailureCode::NotAllowed,
            "This kind of item cannot be put back by the runner yet.",
            kind,
        ));
    }
    let mut parts = Path::new(slug).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(refuse_code(
            FailureCode::NotAllowed,
            "The name of the item is not valid.",
            slug,
        ));
    }
    let Some(want) = approved_hash.filter(|h| !h.is_empty()) else {
        return Err(refuse_code(
            FailureCode::NotCheckable,
            "The approval did not say which content was approved, so nothing was moved.",
            slug,
        ));
    };
    let (cand, tree) = match pick_candidate(state, slug, kind, want)? {
        Pick::Found(c, t) => (*c, t),
        Pick::None => {
            return finish_if_already_done(state, slug, kind, want).map_err(|e| {
                // A folder holding an online-only file was moved whole into
                // the backups (`reparse-held`), not quarantined: say where it
                // went (the path in the log only).
                let journal = scenery_core::restore_journal::RestoreJournal::for_state(state);
                match super::reparse_hold::held_backup_for(&journal, slug) {
                    Some(b) => refuse_code(
                        FailureCode::NotCheckable,
                        "The folder holds an online-only file, so Scenery moved it whole into its backups on this device instead of setting it aside. It is put back by uninstalling Scenery, or by hand. Nothing was moved.",
                        &b.display().to_string(),
                    ),
                    None => e,
                }
            })
        }
        Pick::Unrecorded => {
            return finish_if_already_done(state, slug, kind, want).map_err(|_| {
                refuse_code(
                    FailureCode::NotCheckable,
                    "This copy was moved aside by an older version of Scenery and has no record on this device, so it was not put back. The copy was kept.",
                    slug,
                )
            })
        }
    };
    refuse_if_revoked(state, kind, slug, &cand.origin)?;
    #[cfg(test)]
    run_before_lock_hook();
    // The check and the copy run under the lock every revoke teardown takes:
    // a revoke that lands now either is seen below or removes what this puts
    // back once the lock is free.
    let _removal_lock =
        super::marker::lock_skill_removal(state.db_path.as_std_path()).map_err(|e| {
            refuse(
                "The file could not be put back on this device.",
                &e.to_string(),
            )
        })?;
    refuse_if_revoked(state, kind, slug, &cand.origin)?;
    let dest = PathBuf::from(&cand.origin.original_path);
    check_destination(&dest, kind, slug).map_err(|e| {
        refuse_code(
            FailureCode::NotAllowed,
            "The original location is not a managed location, so nothing was moved.",
            &e.to_string(),
        )
    })?;
    ownership::ensure_not_native(&dest)?;

    let copy_present = fs::symlink_metadata(&cand.copy).is_ok();
    let mut placed = Placed::AlreadyThere;
    if copy_present {
        placed = place_verified(state, &cand, &dest, kind, slug, want, tree.as_deref())?;
    } else if manifest_hash(kind, &dest).as_deref() != Some(want) {
        return Err(refuse_code(
            FailureCode::EntryMissing,
            "The moved-aside copy is gone and the file at the original location is different.",
            slug,
        ));
    }

    if let Err(e) = record_baselines(state, &dest, &dest, kind, slug, &cand.origin) {
        placed.undo(&dest);
        let _ = drop_marker_row(state, &dest);
        warn!(slug, error = %e, "drift: put_back could not record the baseline");
        return Err(refuse(
            "The file could not be put back on this device.",
            &e.to_string(),
        ));
    }
    placed.finish();
    if let Err(e) = fs_retry::remove_dir_all(&cand.copy) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(slug, error = %e, "put_back: put back, but the old copy could not be removed");
            return Ok(()); // the record stays, so a repeat finishes the clean-up
        }
    }
    forget_provenance(state, &cand.copy);
    let _ = fs::remove_file(&cand.record);
    info!(slug, kind, "drift: put back a moved-aside item");
    Ok(())
}

/// A tool IT revoked since it was moved aside is not put back: the copy stays
/// aside. Skills are checked by registry id (the folder's own id and the one
/// the moved-aside record carries), plugins by slug; any version-scoped
/// revocation counts, and a revocation that cannot be read refuses (fail closed).
/// An MCP entry cannot be mapped to a revocation key, as everywhere else.
fn refuse_if_revoked(state: &AppState, kind: &str, slug: &str, origin: &Origin) -> Result<()> {
    let (artifact_type, mut keys) = match kind {
        "skill" => (
            "skill",
            vec![crate::sync::reconciler::registry_key_for(state, slug)],
        ),
        "plugin" => ("plugin", vec![slug.to_string()]),
        _ => return Ok(()),
    };
    if let Some(id) = &origin.skill_id {
        keys.push(id.clone());
    }
    for key in keys {
        let revoked = scenery_core::revocation::is_any_version_revoked(state, artifact_type, &key)
            .unwrap_or(true);
        if revoked {
            return Err(refuse_code(
                FailureCode::NotAllowed,
                "Your IT team blocked this tool since it was moved aside, so it was not put back. The copy was kept.",
                slug,
            ));
        }
    }
    Ok(())
}

/// What `place_verified` did, so a later failure can undo exactly that.
enum Placed {
    AlreadyThere,
    Fresh,
    Swapped(PathBuf),
}

impl Placed {
    fn undo(&self, dest: &Path) {
        match self {
            Placed::AlreadyThere => {}
            Placed::Fresh => {
                let _ = fs_retry::remove_dir_all(dest);
            }
            Placed::Swapped(aside) => {
                let gone = dest.with_file_name(format!(
                    ".put-back-failed-{}",
                    scenery_core::safe_copy::unique_token()
                ));
                if fs_retry::rename(dest, &gone).is_ok() && fs_retry::rename(aside, dest).is_ok() {
                    let _ = fs_retry::remove_dir_all(&gone);
                }
            }
        }
    }

    fn finish(&self) {
        if let Placed::Swapped(aside) = self {
            if let Err(e) = fs_retry::remove_dir_all(aside) {
                warn!(error = %e, "put_back: could not remove the replaced copy");
            }
        }
    }
}

/// Copy to a hidden sibling, verify the copy, then rename it into place if the
/// path is free (or holds only Scenery's own untouched copy of a skill).
fn place_verified(
    state: &AppState,
    cand: &Candidate,
    dest: &Path,
    kind: &str,
    slug: &str,
    want: &str,
    copy_tree_hash: Option<&str>,
) -> Result<Placed> {
    let parent = dest.parent().context("put_back: path has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let tmp = parent.join(format!(
        ".{slug}.put-back-{}",
        scenery_core::safe_copy::unique_token()
    ));
    let result = (|| {
        scenery_core::safe_copy::copy_tree(&cand.copy, &tmp)
            .map_err(|e| refuse("The file could not be copied back.", &e.to_string()))?;
        // The approved bytes must be exactly what lands at the path: checked on
        // the temp copy, right before the rename.
        if manifest_hash(kind, &tmp).as_deref() != Some(want)
            || tree_hash_of(&tmp).as_deref() != copy_tree_hash
        {
            return Err(refuse_code(
                FailureCode::EditedAgain,
                "The moved-aside copy changed while it was being put back; nothing was moved.",
                slug,
            ));
        }
        match fs::symlink_metadata(dest) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // The marker is written BEFORE the folder appears: a discovery
                // scan that sees the folder must also see the row that makes it
                // Scenery's own, or it reports the put-back skill as suspicious
                // and auto-manage holds it.
                // A row that was already there covers the folder and is
                // rewritten after the rename; a failure never deletes it.
                let had_row = marker_row_exists(state, dest);
                if !had_row {
                    record_baselines(state, &tmp, dest, kind, slug, &cand.origin).map_err(
                        |e| refuse("The file could not be put back on this device.", &e.to_string()),
                    )?;
                }
                #[cfg(test)]
                run_before_rename_hook(dest);
                if let Err(e) = fs_retry::rename(&tmp, dest) {
                    if !had_row {
                        let _ = drop_marker_row(state, dest);
                    }
                    return Err(refuse("The file could not be moved into place.", &e.to_string()));
                }
                #[cfg(test)]
                run_after_visible_hook(dest);
                Ok(Placed::Fresh)
            }
            Err(e) => Err(refuse("The original location could not be checked.", &e.to_string())),
            Ok(_) if same_tree(&cand.copy, dest) => Ok(Placed::AlreadyThere),
            Ok(_) if own_untouched_skill(state, dest, kind, slug) => {
                let aside = parent.join(format!(
                    ".{slug}.replaced-{}",
                    scenery_core::safe_copy::unique_token()
                ));
                fs_retry::rename(dest, &aside)
                    .map_err(|e| refuse("The file could not be moved into place.", &e.to_string()))?;
                if let Err(e) = fs_retry::rename(&tmp, dest) {
                    let _ = fs_retry::rename(&aside, dest);
                    return Err(refuse("The file could not be moved into place.", &e.to_string()));
                }
                Ok(Placed::Swapped(aside))
            }
            Ok(_) => Err(refuse_code(FailureCode::NotAllowed,
                "Something else now exists at the original location; both were kept and nothing was overwritten.",
                slug,
            )),
        }
    })();
    if tmp.exists() {
        let _ = fs_retry::remove_dir_all(&tmp);
    }
    result
}

/// Is the folder at `dest` Scenery's own copy, with no edit on it? A marker row
/// at that exact path whose manifest hash and whole-tree baseline both match
/// the disk. Anything else (edited, unmarked, a link, free mode) is not.
fn own_untouched_skill(state: &AppState, dest: &Path, kind: &str, slug: &str) -> bool {
    if kind != "skill" || !fs::symlink_metadata(dest).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Ok(conn) = Connection::open(state.db_path.as_std_path()) else {
        return false;
    };
    let Ok(path) = marker_key(&conn, &dest.to_string_lossy()) else {
        return false;
    };
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT slug, source_sha256 FROM managed_path_markers WHERE path = ?1 AND kind = 'skill'",
            [&path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((row_slug, source)) = row else {
        return false;
    };
    let prov = marker_provenance(&conn, &path);
    let baseline = match (prov.hash_version, prov.tree_hash.as_deref()) {
        (Some(v), Some(t)) if v >= super::marker::HASH_VERSION_TREE && t != "pending" => t,
        _ => return false,
    };
    row_slug == slug
        && !prov.is_local_managed()
        && !prov.is_builtin()
        && marker_manifest_hash(kind, dest).as_deref() == Some(source.as_str())
        && tree_hash_of(dest).as_deref() == Some(baseline)
}

/// No copy matches: fine only if the approved content is already back and tracked.
fn finish_if_already_done(state: &AppState, slug: &str, kind: &str, want: &str) -> Result<()> {
    let conn = Connection::open(state.db_path.as_std_path())?;
    let paths: Vec<String> = {
        let mut stmt =
            conn.prepare("SELECT path FROM managed_path_markers WHERE slug = ?1 AND kind = ?2")?;
        let rows = stmt.query_map(rusqlite::params![slug, kind], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if paths
        .iter()
        .any(|p| manifest_hash(kind, Path::new(p)).as_deref() == Some(want))
    {
        return Ok(()); // already put back
    }
    Err(refuse_code(FailureCode::EntryMissing,
        "No moved-aside copy on this device matches the content that was approved; nothing was moved.",
        slug,
    ))
}

/// What [`pick_candidate`] found.
enum Pick {
    /// The copy to put back, with its whole-tree hash (`None` when the copy is
    /// already gone: a run that stopped after the move).
    Found(Box<Candidate>, Option<String>),
    /// No recorded copy matches.
    None,
    /// No recorded copy matches, but a copy with no record is there (moved
    /// aside before provenance was kept in `state.db`).
    Unrecorded,
}

/// The newest recorded copy whose own bytes hash to `want` and whose whole
/// tree is still exactly what was quarantined. Provenance comes from
/// `state.db` only; from disk only the copy is read. A matching copy whose
/// tree changed (or that has no recorded tree hash) refuses the put-back;
/// other copies are left alone.
fn pick_candidate(state: &AppState, slug: &str, kind: &str, want: &str) -> Result<Pick> {
    let Some(root) = quarantine_root() else {
        bail!("put_back: HOME is not resolvable");
    };
    let mut found: Vec<Candidate> = Vec::new();
    for (copy, origin) in load_provenance(state, kind, slug)? {
        // The row names `<root>/<stamp>/<kind>/<slug>`; anything else is not
        // a quarantined copy.
        let stamp_dir = copy.parent().and_then(Path::parent);
        let in_place = copy.file_name().is_some_and(|n| n == slug)
            && copy
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == kind)
            && stamp_dir
                .and_then(Path::parent)
                .is_some_and(|p| path_key::same_place(p, &root))
            && !copy.components().any(|c| matches!(c, Component::ParentDir));
        if !in_place {
            continue;
        }
        let stamp_name = stamp_dir
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let record = copy.with_file_name(format!("{slug}{ORIGIN_SUFFIX}"));
        found.push(Candidate {
            sort_key: (origin.quarantined_at_ns, stamp_name),
            origin,
            copy,
            record,
        });
    }
    found.sort_by(|a, b| b.sort_key.cmp(&a.sort_key));
    let mut changed = false;
    let mut unhashed = false;
    for cand in found {
        let present = fs::symlink_metadata(&cand.copy).is_ok();
        if !present {
            // A run that stopped after the move: the record names the content.
            if cand.origin.current_hash == want {
                return Ok(Pick::Found(Box::new(cand), None));
            }
            continue;
        }
        if !fs::symlink_metadata(&cand.copy).is_ok_and(|m| m.is_dir()) {
            continue; // a link or file where a folder should be: never used
        }
        if manifest_hash(kind, &cand.copy).as_deref() != Some(want) {
            // The record says this copy was what IT approved, but its bytes
            // are not that any more.
            if cand.origin.current_hash == want {
                changed = true;
            }
            continue;
        }
        let Some(recorded) = cand.origin.tree_hash.as_deref() else {
            unhashed = true;
            continue;
        };
        let tree = tree_hash_of(&cand.copy);
        if tree.as_deref() != Some(recorded) {
            changed = true;
            continue;
        }
        if note_disagrees(&cand) {
            return Err(refuse_code(
                FailureCode::NotAllowed,
                "The record beside the moved-aside copy was changed, so it was not put back. The copy was kept.",
                slug,
            ));
        }
        return Ok(Pick::Found(Box::new(cand), tree));
    }
    if changed {
        return Err(refuse_code(
            FailureCode::EditedAgain,
            "The moved-aside copy changed after it was moved aside, so it was not put back.",
            slug,
        ));
    }
    if unhashed {
        return Err(refuse_code(
            FailureCode::NotCheckable,
            "The moved-aside copy has no recorded fingerprint, so it could not be checked and was not put back. The copy was kept.",
            slug,
        ));
    }
    if unrecorded_copy_exists(state, &root, kind, slug) {
        return Ok(Pick::Unrecorded);
    }
    Ok(Pick::None)
}

/// The note beside the copy is never trusted, but one that says something
/// else than `state.db` (a changed origin, id, uuid, path or tree hash, or a
/// note that no longer parses) shows someone tampered with the quarantine:
/// refuse rather than put back. A missing note is fine.
fn note_disagrees(cand: &Candidate) -> bool {
    let Ok(bytes) = fs::read(&cand.record) else {
        return false;
    };
    let Ok(note) = serde_json::from_slice::<Origin>(&bytes) else {
        return true;
    };
    let o = &cand.origin;
    note.origin != o.origin
        || note.skill_id != o.skill_id
        || note.skill_uuid != o.skill_uuid
        || note.original_path != o.original_path
        || note.tree_hash != o.tree_hash
        || note.installation_id != o.installation_id
}

/// Is there a `<root>/<stamp>/<kind>/<slug>` with no provenance row?
fn unrecorded_copy_exists(state: &AppState, root: &Path, kind: &str, slug: &str) -> bool {
    let recorded: Vec<PathBuf> = load_provenance(state, kind, slug)
        .map(|v| v.into_iter().map(|(p, _)| p).collect())
        .unwrap_or_default();
    let Ok(stamps) = fs::read_dir(root) else {
        return false;
    };
    stamps.flatten().any(|stamp| {
        let copy = stamp.path().join(kind).join(slug);
        fs::symlink_metadata(&copy).is_ok()
            && !recorded.iter().any(|r| path_key::same_place(r, &copy))
    })
}

fn managed_roots(kind: &str) -> Vec<PathBuf> {
    match kind {
        "skill" => [paths::agents_skills_dir(), paths::claude_skills_link_dir()]
            .into_iter()
            .flatten()
            .collect(),
        "plugin" => paths::plugins_dir().into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The record is only a file on disk: it must still point at `<root>/<slug>`
/// directly under a managed root, with no `..`, or it is refused.
fn check_destination(dest: &Path, kind: &str, slug: &str) -> Result<()> {
    let plain = !dest.components().any(|c| matches!(c, Component::ParentDir));
    let named = dest.file_name().is_some_and(|n| n == slug);
    let inside = dest.parent().is_some_and(|p| {
        managed_roots(kind)
            .iter()
            .any(|r| path_key::same_place(r, p))
    });
    if !(plain && named && inside) {
        bail!(
            "put_back: {} is not a managed {kind} location; nothing moved",
            dest.display()
        );
    }
    Ok(())
}

fn same_tree(copy: &Path, dest: &Path) -> bool {
    if !fs::symlink_metadata(dest).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    match (
        scenery_core::safe_copy::tree_fingerprint(copy, &[]),
        scenery_core::safe_copy::tree_fingerprint(dest, &[]),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Marker row (plus provenance and whole-tree baseline for a skill), so the next
/// scan reads the folder as clean.
/// Record the baseline of the folder at `dest`, reading the files from `src`
/// (`dest` itself, or a verified copy about to be renamed to `dest`).
fn record_baselines(
    state: &AppState,
    src: &Path,
    dest: &Path,
    kind: &str,
    slug: &str,
    origin: &Origin,
) -> Result<()> {
    let mut marker = ManagedPathMarker {
        path: src.to_string_lossy().to_string(),
        kind: kind.to_string(),
        slug: slug.to_string(),
        installation_id: origin.installation_id.clone(),
        source_sha256: String::new(),
        migrated_at: scenery_core::timefmt::now_rfc3339(),
    };
    let Some(hash) = current_hash_for(&marker)? else {
        bail!("put_back: the put-back folder has no manifest to hash");
    };
    marker.source_sha256 = hash.clone();
    let conn = Connection::open(state.db_path.as_std_path())?;
    let path = marker_key(&conn, &dest.to_string_lossy())?;
    marker.path = path.clone();
    insert_db_marker(&conn, &marker)?;
    conn.execute(
        "UPDATE managed_path_markers SET source_sha256 = ?1 WHERE path = ?2",
        rusqlite::params![hash, path],
    )?;
    if kind == "skill" {
        // A row the self-heal re-created keeps what it already knows.
        let have = marker_provenance(&conn, &path);
        let prov = Provenance {
            origin: origin.origin.clone().or(have.origin),
            skill_id: origin.skill_id.clone().or(have.skill_id),
            skill_uuid: origin.skill_uuid.clone().or(have.skill_uuid),
            tree_hash: None,
            hash_version: None,
        };
        set_marker_provenance(&conn, &path, &prov)?;
        let survey = scenery_core::skill_tree::survey(src)?;
        set_tree_baseline(&conn, &path, &survey.tree_hash, &hash)?;
    }
    Ok(())
}

fn marker_row_exists(state: &AppState, dest: &Path) -> bool {
    let Ok(conn) = Connection::open(state.db_path.as_std_path()) else {
        return false;
    };
    marker_key(&conn, &dest.to_string_lossy())
        .and_then(|key| {
            conn.query_row(
                "SELECT 1 FROM managed_path_markers WHERE path = ?1",
                [key],
                |_| Ok(()),
            )
        })
        .is_ok()
}

/// Settle a put-back that was cut short between writing the marker and the
/// rename (a crash): a marker row whose folder is missing while a
/// `.<slug>.put-back-*` sibling is left is a row that must not outlive it.
/// The row and the leftover folders go. A row with no such sibling is the
/// user's own deletion, which drift reports as before.
pub(crate) fn settle_interrupted(state: &AppState) {
    let paths: Vec<String> = {
        let Ok(conn) = Connection::open(state.db_path.as_std_path()) else {
            return;
        };
        let Ok(mut stmt) =
            conn.prepare("SELECT path FROM managed_path_markers WHERE kind = 'skill'")
        else {
            return;
        };
        let rows = stmt.query_map([], |r| r.get::<_, String>(0));
        match rows {
            Ok(rows) => rows.flatten().collect(),
            Err(_) => return,
        }
    };
    for path in paths {
        let dest = PathBuf::from(&path);
        if fs::symlink_metadata(&dest).is_ok() {
            continue;
        }
        let (Some(parent), Some(name)) = (dest.parent(), dest.file_name().and_then(|n| n.to_str()))
        else {
            continue;
        };
        let prefix = format!(".{name}.put-back-");
        let Ok(read) = fs::read_dir(parent) else {
            continue;
        };
        let stale: Vec<PathBuf> = read
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .map(|e| e.path())
            .collect();
        if stale.is_empty() {
            continue;
        }
        let _ = drop_marker_row(state, &dest);
        for s in stale {
            let _ = fs_retry::remove_dir_all(&s);
        }
        info!(path = %dest.display(), "put_back: settled an interrupted put-back");
    }
}

fn drop_marker_row(state: &AppState, dest: &Path) -> Result<()> {
    let conn = Connection::open(state.db_path.as_std_path())?;
    let key = marker_key(&conn, &dest.to_string_lossy())?;
    conn.execute("DELETE FROM managed_path_markers WHERE path = ?1", [key])?;
    Ok(())
}

/// Test seam: runs right after the folder became visible at its path, before
/// anything else is recorded.
#[cfg(test)]
type AfterVisibleHook = Box<dyn Fn(&Path) + Send>;

#[cfg(test)]
fn after_visible_hook() -> &'static std::sync::Mutex<Option<AfterVisibleHook>> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<Option<AfterVisibleHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

/// Test seam: runs after the marker was written and before the rename (the
/// crash window). Called outside the lock so a panic ("crash") cannot poison it.
#[cfg(test)]
type BeforeRenameHook = std::sync::Arc<dyn Fn(&Path) + Send + Sync>;

#[cfg(test)]
fn before_rename_hook() -> &'static std::sync::Mutex<Option<BeforeRenameHook>> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<Option<BeforeRenameHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn run_before_rename_hook(dest: &Path) {
    let hook = before_rename_hook().lock().ok().and_then(|g| g.clone());
    if let Some(h) = hook {
        h(dest);
    }
}

/// Test seam: runs after the first revocation check and before the removal
/// lock is taken (where a revoke can land).
#[cfg(test)]
type BeforeLockHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
fn before_lock_hook() -> &'static std::sync::Mutex<Option<BeforeLockHook>> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<Option<BeforeLockHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
fn run_before_lock_hook() {
    let hook = before_lock_hook().lock().ok().and_then(|g| g.clone());
    if let Some(h) = hook {
        h();
    }
}

#[cfg(test)]
fn run_after_visible_hook(dest: &Path) {
    if let Ok(g) = after_visible_hook().lock() {
        if let Some(h) = g.as_ref() {
            h(dest);
        }
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "put_back_tests.rs"]
mod put_back_tests;

#[cfg(all(test, windows))]
#[path = "put_back_windows_tests.rs"]
mod put_back_windows_tests;
