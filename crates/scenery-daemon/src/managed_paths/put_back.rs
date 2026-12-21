//! Putting back a file a managed-paths policy moved aside, after IT approves it
//! (the `put_back` drift resolution).
//!
//! When strict mode quarantines a drifted skill or plugin, the copy goes to
//! `~/.claude/.scenery-quarantine/<stamp>/<kind>/<slug>` and, next to it, a
//! small `<slug>.origin.json` records where it came from (the folder, the hash
//! the drift report carried, the marker's provenance). `put_back` reads that
//! record, so the right copy is found even when the same file was moved aside
//! more than once.
//!
//! The way back is crash-safe and never destructive:
//! 1. copy the quarantined folder to a hidden temp sibling of the original path
//!    (symlinks are recreated, never followed; file modes are kept);
//! 2. rename it into place, but only if nothing exists at the path any more;
//! 3. write the marker row plus the whole-tree baseline, so the next scan sees
//!    a clean skill and does not move it aside again;
//! 4. only then delete the quarantined copy and its record.
//!
//! Any failure leaves the quarantined copy in place. A repeat of the same event
//! is a no-op: a finished put-back finds no record and an existing marker; a
//! half-finished one finds the record and finishes.

use super::drift::current_hash_for;
use super::marker::{
    insert_db_marker, marker_provenance, set_marker_provenance, set_tree_baseline,
    ManagedPathMarker, Provenance,
};
use super::paths;
use anyhow::{bail, Context, Result};
use rusqlite::Connection;
use scenery_core::atomic_file;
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

/// Where a quarantined copy came from. Local file only; never uploaded.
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

pub(super) fn quarantine_root() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join(".scenery-quarantine"))
}

/// Write the origin record next to a freshly quarantined skill or plugin
/// folder. A failure is logged: the copy is still there, but a later put-back
/// then falls back to the default location.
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
        original_path: original_path.to_string(),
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
    let record = quarantined_to.with_file_name(format!("{slug}{ORIGIN_SUFFIX}"));
    let write = serde_json::to_vec_pretty(&origin)
        .map_err(anyhow::Error::from)
        .and_then(|b| {
            atomic_file::write_atomic(&record, &b, Some(0o600)).map_err(anyhow::Error::from)
        });
    if let Err(e) = write {
        warn!(slug, error = %e, "drift: could not record where the quarantined copy came from");
    }
}

fn installation_id_at(state: &AppState, path: &str) -> Option<String> {
    let conn = Connection::open(state.db_path.as_std_path()).ok()?;
    conn.query_row(
        "SELECT installation_id FROM managed_path_markers WHERE path = ?1",
        [path],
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
    let picked = pick_candidate(slug, kind, want)?;
    let Some((cand, tree)) = picked else {
        return finish_if_already_done(state, slug, kind, want);
    };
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
    if let Err(e) = fs::remove_dir_all(&cand.copy) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(slug, error = %e, "put_back: put back, but the old copy could not be removed");
            return Ok(()); // the record stays, so a repeat finishes the clean-up
        }
    }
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
                let _ = fs::remove_dir_all(dest);
            }
            Placed::Swapped(aside) => {
                let gone = dest.with_file_name(format!(
                    ".put-back-failed-{}",
                    scenery_core::safe_copy::unique_token()
                ));
                if fs::rename(dest, &gone).is_ok() && fs::rename(aside, dest).is_ok() {
                    let _ = fs::remove_dir_all(&gone);
                }
            }
        }
    }

    fn finish(&self) {
        if let Placed::Swapped(aside) = self {
            if let Err(e) = fs::remove_dir_all(aside) {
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
                if let Err(e) = fs::rename(&tmp, dest) {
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
                fs::rename(dest, &aside)
                    .map_err(|e| refuse("The file could not be moved into place.", &e.to_string()))?;
                if let Err(e) = fs::rename(&tmp, dest) {
                    let _ = fs::rename(&aside, dest);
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
        let _ = fs::remove_dir_all(&tmp);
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
    let path = dest.to_string_lossy().to_string();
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

/// The newest copy whose own bytes hash to `want` (with its whole-tree hash).
/// A copy that matches but changed in quarantine fails; others are left alone.
fn pick_candidate(
    slug: &str,
    kind: &str,
    want: &str,
) -> Result<Option<(Candidate, Option<String>)>> {
    let Some(root) = quarantine_root() else {
        bail!("put_back: HOME is not resolvable");
    };
    let Ok(stamps) = fs::read_dir(&root) else {
        return Ok(None);
    };
    let mut found: Vec<Candidate> = Vec::new();
    for stamp in stamps.flatten() {
        if !stamp.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let kind_dir = stamp.path().join(kind);
        let copy = kind_dir.join(slug);
        let record = kind_dir.join(format!("{slug}{ORIGIN_SUFFIX}"));
        let stamp_name = stamp.file_name().to_string_lossy().to_string();
        if let Some(origin) = read_origin(&record, &copy, slug, kind) {
            if origin.slug == slug && origin.kind == kind {
                let key = (origin.quarantined_at_ns, stamp_name);
                found.push(Candidate {
                    origin,
                    copy,
                    record,
                    sort_key: key,
                });
            }
        }
    }
    found.sort_by(|a, b| b.sort_key.cmp(&a.sort_key));
    let mut changed = false;
    for cand in found {
        let present = fs::symlink_metadata(&cand.copy).is_ok();
        if !present {
            // A run that stopped after the move: the record names the content.
            if cand.origin.current_hash == want {
                return Ok(Some((cand, None)));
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
        let tree = tree_hash_of(&cand.copy);
        if tree.is_none()
            || cand
                .origin
                .tree_hash
                .as_ref()
                .is_some_and(|t| Some(t) != tree.as_ref())
        {
            changed = true;
            continue;
        }
        return Ok(Some((cand, tree)));
    }
    if changed {
        return Err(refuse_code(
            FailureCode::EditedAgain,
            "The moved-aside copy changed after it was moved aside, so it was not put back.",
            slug,
        ));
    }
    Ok(None)
}

/// The record, or (a copy from before records existed) the default location.
fn read_origin(record: &Path, copy: &Path, slug: &str, kind: &str) -> Option<Origin> {
    if let Ok(bytes) = fs::read(record) {
        return serde_json::from_slice(&bytes).ok();
    }
    fs::symlink_metadata(copy).ok()?;
    let root = managed_roots(kind).into_iter().next()?;
    Some(Origin {
        original_path: root.join(slug).to_string_lossy().to_string(),
        kind: kind.to_string(),
        slug: slug.to_string(),
        current_hash: String::new(),
        tree_hash: None,
        installation_id: None,
        origin: None,
        skill_id: None,
        skill_uuid: None,
        quarantined_at_ns: 0,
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
    let inside = dest
        .parent()
        .is_some_and(|p| managed_roots(kind).iter().any(|r| r == p));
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
    let path = dest.to_string_lossy().to_string();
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
    marker.path = path.clone();
    let conn = Connection::open(state.db_path.as_std_path())?;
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
    conn.query_row(
        "SELECT 1 FROM managed_path_markers WHERE path = ?1",
        [dest.to_string_lossy()],
        |_| Ok(()),
    )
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
            let _ = fs::remove_dir_all(&s);
        }
        info!(path = %dest.display(), "put_back: settled an interrupted put-back");
    }
}

fn drop_marker_row(state: &AppState, dest: &Path) -> Result<()> {
    let conn = Connection::open(state.db_path.as_std_path())?;
    conn.execute(
        "DELETE FROM managed_path_markers WHERE path = ?1",
        [dest.to_string_lossy()],
    )?;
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
