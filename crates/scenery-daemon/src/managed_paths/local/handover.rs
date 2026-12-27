//! Hand-over: a signed-in daemon takes over each free-mode skill as the
//! user's own private skill, without converting it again, without a second
//! backup and without writing a file in it but Scenery's sidecar.
//!
//! Free mode already did what a conversion does: one real copy at
//! `~/.agents/skills/<slug>` (the user's files, byte for byte), a Claude Code
//! link, backups of every original and a `local_managed` marker row. Hand-over
//! registers that tree with the backend (`POST /runner/skills/register`, mode
//! `manage`, the tree hash being the idempotency key), installs the
//! registry's versioned layout under the data dir only, then flips the marker
//! row to `auto_managed`, the `local_items` row to [`STATE_SYNCED`] and
//! records the registered version ([`HANDOVER_VERSION_KEY_PREFIX`]) in ONE
//! SQLite transaction. The registry's `SKILL.md` is the compiled one, so the
//! reconciler never pushes that version over the user's tree
//! ([`is_handover_version`]).
//!
//! # When a skill stops being free mode's
//!
//! Every free-mode guard of the paid paths (pusher, drift, discoveries,
//! skill merge, rollback, share) keys on the marker row's origin
//! (`local_managed`) or on a `local_items` row that is not `removed` or
//! `synced`. Both change in the step-11 transaction and nowhere else, so a
//! skill is either fully free mode's (refused by every paid path) or fully the
//! paid paths' (an ordinary private skill); there is no step in between. Only
//! the sidecar, which no guard reads, is rewritten after the commit; a crash
//! there is finished by the next tick (step 3).
//!
//! # Crash safety
//!
//! Before the commit nothing outside the data dir changed (the local folder
//! name, the owner namespace and the versioned layout are all data-dir
//! state), and a retry re-registers the same tree hash (the backend answers
//! `idempotent: true` with the same ids). No journal entry and no backup is
//! ever created: free mode's backups of the originals stay the restore
//! source.
//!
//! # Locking
//!
//! The free-mode command lock (`skill-removal.lock`, which the pusher's
//! removals also take, blocking) is never held across a network call. The
//! tick holds it to finish what a `scenery local` command cut short (free
//! mode's conversions only, never the daemon's, then pending manages and
//! interrupted turn off / turn on / remove, as the next free-mode command
//! would), to pick the candidates, and per skill to survey and pack it; it
//! releases it to register and install, and takes it again (without
//! waiting) for the commit, which surveys again: a changed tree, or a busy
//! lock, writes nothing and waits for the next tick.
//!
//! # Names, sources and the version key
//!
//! Right after the backend registered (before anything can defer), the
//! registry id is mapped to the local folder (`skill_local_names`), so an
//! Install of that id never makes a second folder, and the packed source is
//! kept under `<data>/handover-sources/<slug>/<version>.tar.gz`: a rollback to
//! that version puts it back instead of the compiled copy (see `synced.rs`).
//! The version key holds `version` and the registered tree hash; it counts
//! only while that tree is still in place ([`is_handover_version`]).
//!
//! # Per-tick cost
//!
//! Without the lock and without hashing, the tick first decides whether
//! anything is to do (a command cut short, an unfinished sidecar, a `managed`
//! skill that is due); a Mac whose skills are all handed over, held and
//! unchanged, backing off or turned off does nothing more.

use super::super::auto_manage::{
    get_attempt, record_attempt, should_attempt, skills_enabled, AttemptStatus,
    MAX_CONVERSIONS_PER_TICK, OWNER_NAMESPACE_KEY,
};
use super::super::conversion::recover_free_mode_conversions;
use super::super::marker::{
    marker_provenance, read_file_marker, set_marker_provenance, set_tree_baseline,
    update_db_marker_installation_id, write_file_marker_with, Provenance, HASH_VERSION_TREE,
    ORIGIN_AUTO_MANAGED,
};
use super::lock::try_lock_commands;
use super::ops::{is_real_dir, parse_record, recover_ops, validate_row, OpHooks};
use super::paths::{canonical_path, skey};
use super::recover::recover_pending_locked;
use super::SIDECAR;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use scenery_core::fs_retry;
use scenery_core::{
    local_state::{self, LocalItem, STATE_SYNCED},
    registry::{AuthoringReply, AutoManageOutcomeKind, RegisterSkillRequest, RegistryClient},
    restore_journal::sha256_hex,
    skill_tree::survey,
    state::{AppState, AutoManagePolicy},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// `sync_state` key (prefix + slug): the version hand-over registered from
/// the user's live tree.
pub const HANDOVER_VERSION_KEY_PREFIX: &str = "local_handover_version:"; // sync_state key = prefix + slug

/// A tree with a file modified this recently is being worked on: wait.
const QUIET: Duration = Duration::from_secs(600);

/// What one tick did, for logging and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HandoverSummary {
    /// Registered and committed (`synced`).
    pub handed_over: usize,
    /// `synced` rows whose sidecar was rewritten (a tick cut short after the
    /// commit).
    pub finished: usize,
    /// Cannot be packed (a symlink in the tree, a secret): stays free mode's.
    pub held: usize,
    /// The backend refused it (blocked, revoked, not allowed).
    pub blocked: usize,
    /// Recently edited, edited while registering, or the lock was busy.
    pub deferred: usize,
    /// Offline, a backend error, an install error or an unusable record.
    pub failed: usize,
    /// The backend answered 401: the tick stopped.
    pub unauthorized: bool,
}

/// Points at which a test can simulate the process dying.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandoverStage {
    /// The backend registered the tree; nothing local written yet.
    AfterRegister,
    /// The owner namespace and local folder name are recorded.
    AfterLocalName,
    /// The versioned layout is installed.
    AfterInstall,
    /// The rows say `synced`; the sidecar is still free mode's.
    AfterCommit,
    /// The sidecar is rewritten.
    AfterSidecar,
}

/// Injection points (tests only replace these).
#[derive(Clone, Copy)]
struct HandoverHooks {
    /// `true` = pretend the process died here (the tick stops).
    crash: fn(HandoverStage) -> bool,
    /// Runs with the canonical path right after the backend answered.
    after_register: fn(&Path),
    /// Runs inside the registration task (tests make it panic).
    in_register: fn(),
}

impl HandoverHooks {
    fn real() -> Self {
        Self {
            crash: |_| false,
            after_register: |_| {},
            in_register: || {},
        }
    }
}

/// Hand over this machine's free-mode skills (see the module docs). A cheap
/// no-op, with no backend call and no lock, on a Mac with no free-mode skill.
pub async fn run_handover_tick(state: &Arc<AppState>, registry_url: &str) -> HandoverSummary {
    run_handover_tick_with(state, registry_url, &HandoverHooks::real()).await
}

/// Was `version` of local skill `local_name` registered by hand-over from the
/// live tree, and is that tree still the one in place? The key records the
/// version and the registered tree hash; it counts only while the skill's
/// `local_items` row is `synced`, `~/.agents/skills/<local_name>` is a real
/// folder and its `auto_managed` marker row still has that tree hash as its
/// baseline (an uploaded edit or a teardown ends it).
pub fn is_handover_version(state: &AppState, local_name: &str, version: &str) -> bool {
    let Some((v, hash)) = handover_key(state, local_name) else {
        return false;
    };
    if v != version {
        return false;
    }
    let Some(home) = scenery_core::home::home_dir() else {
        return false;
    };
    let canonical = canonical_path(&home, local_name);
    let Ok(conn) = Connection::open(&state.db_path) else {
        return false;
    };
    let prov = marker_provenance(&conn, &skey(&canonical));
    let synced = local_state::get(&conn, &format!("skill:shared:{local_name}"))
        .ok()
        .flatten()
        .is_some_and(|r| r.state == STATE_SYNCED);
    synced
        && is_real_dir(&canonical)
        && prov.is_auto_managed()
        && prov.tree_hash.as_deref() == Some(hash.as_str())
}

/// The recorded hand-over `(version, tree hash)` of `local_name`.
pub(super) fn handover_key(state: &AppState, local_name: &str) -> Option<(String, String)> {
    let raw = state
        .get_sync_state(&format!("{HANDOVER_VERSION_KEY_PREFIX}{local_name}"))
        .ok()
        .flatten()?;
    let (v, h) = raw.split_once('\t')?;
    Some((v.to_string(), h.to_string()))
}

/// The value stored under the hand-over key.
pub(super) fn handover_value(version: &str, tree_hash: &str) -> String {
    format!("{version}\t{tree_hash}")
}

/// Where hand-over keeps the exact source it registered for `version` (the
/// packed tree, `<data>/handover-sources/<slug>/<version>.tar.gz`): what a
/// rollback to that version puts back instead of the registry's compiled
/// copy.
pub(super) fn source_path(root: &Path, slug: &str, version: &str) -> Option<PathBuf> {
    scenery_core::safe_path::validate_single_component("skill name", slug).ok()?;
    scenery_core::safe_path::validate_single_component("version", version).ok()?;
    Some(
        root.join("handover-sources")
            .join(slug)
            .join(format!("{version}.tar.gz")),
    )
}

/// Forget a skill's hand-over: the version key and the kept sources.
pub(super) fn forget_handover(conn: &Connection, root: &Path, slug: &str) {
    let _ = conn.execute(
        "DELETE FROM sync_state WHERE key = ?1",
        [format!("{HANDOVER_VERSION_KEY_PREFIX}{slug}")],
    );
    if scenery_core::safe_path::validate_single_component("skill name", slug).is_ok() {
        let dir = root.join("handover-sources").join(slug);
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            let _ = fs_retry::remove_dir_all(&dir);
        }
    }
}

/// What the tick works from, once it holds the lock.
struct Ready {
    home: PathBuf,
    token: String,
    device_id: String,
    rows: Vec<LocalItem>,
}

enum Prep {
    Nothing,
    Busy,
    Ready(Box<Ready>, usize),
}

async fn run_handover_tick_with(
    state: &Arc<AppState>,
    registry_url: &str,
    hooks: &HandoverHooks,
) -> HandoverSummary {
    let mut sum = HandoverSummary::default();
    let (st, url) = (Arc::clone(state), registry_url.to_string());
    let prep = tokio::task::spawn_blocking(move || prepare(&st, &url))
        .await
        .unwrap_or(Prep::Nothing);
    let ready = match prep {
        Prep::Nothing => return sum,
        Prep::Busy => {
            sum.deferred += 1;
            return sum;
        }
        Prep::Ready(r, finished) => {
            sum.finished = finished;
            r
        }
    };
    let mut registered = 0usize;
    for row in &ready.rows {
        if registered >= MAX_CONVERSIONS_PER_TICK {
            break;
        }
        let r = hand_over_one(state, registry_url, &ready, row, hooks, &mut registered).await;
        match r {
            Step::HandedOver => sum.handed_over += 1,
            Step::Skipped => {}
            Step::Held => sum.held += 1,
            Step::Blocked => sum.blocked += 1,
            Step::Deferred => sum.deferred += 1,
            Step::Failed => sum.failed += 1,
            Step::Unauthorized => {
                sum.unauthorized = true;
                break;
            }
            Step::PolicyOff | Step::Crash => break,
        }
    }
    if sum != HandoverSummary::default() {
        info!(?sum, "hand-over: tick done");
    }
    sum
}

/// Is a hand-over waiting (a free-mode skill, or work a command left)? Cheap;
/// the discoveries tick asks it to decide whether to fetch the policy.
pub fn has_handover_work(state: &AppState) -> bool {
    scenery_core::home::home_dir().is_some_and(|home| has_work(state, &home))
}

/// Steps 1 to 3 and the candidate list (blocking).
fn prepare(state: &Arc<AppState>, registry_url: &str) -> Prep {
    // Cheap first: no free-mode skill means nothing to do and nothing to
    // lock (a Mac with no free-mode data is unaffected).
    let Some(home) = scenery_core::home::home_dir() else {
        return Prep::Nothing;
    };
    if !has_work(state, &home) {
        return Prep::Nothing;
    }
    // 1. Signed in, paired, and the org has auto-management on.
    if !has_token_row(state, registry_url)
        || state.get_sync_state("device_id").ok().flatten().is_none()
        || !skills_enabled(state.cached_auto_manage_policy())
    {
        return Prep::Nothing;
    }
    // 2. The command lock, held for the local work only (never across a
    // network call: `pusher.remove_skill` takes it too, blocking).
    let lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => {
            debug!("hand-over: a free-mode command is running; next tick");
            return Prep::Busy;
        }
        Err(e) => {
            warn!(error = %e, "hand-over: could not take the command lock");
            return Prep::Busy;
        }
    };
    // Finish what a `scenery local` command cut short, as the next one would.
    recover_free_mode_conversions(state);
    let root = state.root_dir.as_std_path();
    let Ok(conn) = Connection::open(&state.db_path) else {
        return Prep::Nothing;
    };
    for r in recover_pending_locked(root, &home, &conn)
        .into_iter()
        .chain(recover_ops(state, &home, &conn, &OpHooks::real()))
    {
        debug!(id = %r.id, result = ?r.result, message = %r.message, "hand-over: free-mode recovery");
    }
    let Ok(rows) = local_state::list(&conn) else {
        return Prep::Nothing;
    };
    // 3. Finish: a `synced` row whose sidecar is still free mode's.
    let mut finished = 0;
    for row in rows.iter().filter(|r| is_skill_row(r, STATE_SYNCED)) {
        if finish_sidecar(&conn, root, &home, row) {
            finished += 1;
        }
    }
    // 4. Candidates: settled `managed` skill rows that are due, by id.
    let rows: Vec<LocalItem> = rows
        .into_iter()
        .filter(|r| is_skill_row(r, "managed"))
        // A skill from a linked repo stays free-mode: it is not the user's own.
        // Discoveries reports it as tracked (`linked_repo`), never converted.
        .filter(|r| super::record::market_of(r).is_none())
        .filter(|r| parse_record(r.prev_value.as_deref()).map_or(true, |rec| rec.op.is_none()))
        .filter(|r| due(state, &r.slug, &canonical_path(&home, &r.slug)))
        .collect();
    drop(lock);
    if rows.is_empty() {
        return Prep::Ready(
            Box::new(Ready {
                home,
                token: String::new(),
                device_id: String::new(),
                rows,
            }),
            finished,
        );
    }
    let token = scenery_core::auth::load_tokens(state, registry_url)
        .ok()
        .flatten()
        .map(|t| t.access_token)
        .unwrap_or_default();
    let device_id = state
        .get_sync_state("device_id")
        .ok()
        .flatten()
        .unwrap_or_default();
    if token.is_empty() {
        return Prep::Nothing;
    }
    Prep::Ready(
        Box::new(Ready {
            home,
            token,
            device_id,
            rows,
        }),
        finished,
    )
}

fn is_skill_row(r: &LocalItem, state: &str) -> bool {
    r.kind == "skill" && r.state == state && r.id == format!("skill:shared:{}", r.slug)
}

/// Is there anything for the tick to do, judged without the lock and
/// without hashing: a free-mode command cut short (a conversion intent, a
/// `pending` row, an operation in flight, leftover asides), a `synced` row
/// whose sidecar is not finished, or a `managed` skill that is [`due`].
/// Read-only; a missing table or a failed query answers `false`. A Mac with
/// no free-mode skill, or whose skills are all handed over, held and
/// unchanged, backing off or turned off, has nothing to do.
fn has_work(state: &AppState, home: &Path) -> bool {
    let root = state.root_dir.as_std_path();
    let intents = root.join("conversions-in-progress");
    if fs::read_dir(&intents).is_ok_and(|mut rd| rd.next().is_some()) {
        return true;
    }
    let Ok(conn) = Connection::open_with_flags(
        &state.db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let Ok(rows) = local_state::list(&conn) else {
        return false;
    };
    rows.iter().filter(|r| r.kind == "skill").any(|r| {
        if r.state == "pending" {
            return true;
        }
        if parse_record(r.prev_value.as_deref()).is_some_and(|rec| rec.op.is_some()) {
            return true;
        }
        let asides = r
            .prev_value
            .as_deref()
            .and_then(|p| serde_json::from_str::<super::record::PendingInfo>(p).ok())
            .is_some_and(|i| !i.asides.is_empty());
        match r.state.as_str() {
            // A skill from a linked repo is never handed over: nothing to do.
            "managed" if super::record::market_of(r).is_some() => false,
            "managed" => asides || due(state, &r.slug, &canonical_path(home, &r.slug)),
            STATE_SYNCED => {
                // Only a sidecar the finish step can actually write: a folder
                // the user deleted or replaced is nothing to do (doctor lists
                // a deleted one).
                let canonical = canonical_path(home, &r.slug);
                let unfinished = is_real_dir(&canonical)
                    && marker_provenance(&conn, &skey(&canonical)).is_auto_managed()
                    && !read_file_marker(&canonical)
                        .ok()
                        .flatten()
                        .is_some_and(|m| m.origin.as_deref() == Some(ORIGIN_AUTO_MANAGED));
                asides || unfinished
            }
            _ => false,
        }
    })
}

/// Should `slug` be looked at (hashed) this tick? Decided from its last
/// attempt without hashing: never tried, a failure whose backoff is over, an
/// answer that has gone stale, or a tree with an entry changed since the
/// last try. A precise `should_attempt` follows the hash.
fn due(state: &AppState, slug: &str, canonical: &Path) -> bool {
    let Some(a) = get_attempt(state, slug, &skey(canonical)) else {
        return true;
    };
    let now = scenery_core::timefmt::now_unix();
    if a.status == "failed" && now >= a.next_try_at {
        return true;
    }
    let Some(tried) = scenery_core::timefmt::parse_rfc3339(&a.last_try) else {
        return true;
    };
    if a.status != "failed" && (scenery_core::timefmt::now() - tried).whole_seconds() >= STALE_SECS
    {
        return true;
    }
    // A second of slack: `last_try` has whole seconds.
    let since = SystemTime::UNIX_EPOCH
        + Duration::from_secs(u64::try_from(tried.unix_timestamp() - 1).unwrap_or(0));
    changed_since(canonical, since, 0)
}

/// An answer for an unchanged tree is looked at again after this long (as
/// `auto_manage::should_attempt`).
const STALE_SECS: i64 = 24 * 3600;

/// Any entry under `dir` (the folder itself included, links not followed,
/// entries the hash ignores not entered) modified at or after `since`? An
/// unreadable entry counts as changed.
fn changed_since(dir: &Path, since: SystemTime, depth: usize) -> bool {
    let Ok(m) = fs::symlink_metadata(dir) else {
        return true;
    };
    if m.modified().map_or(true, |t| t >= since) {
        return true;
    }
    if !m.is_dir() || depth > 64 {
        return false;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return true;
    };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else {
            return true;
        };
        let name = e.file_name().to_string_lossy().to_string();
        if scenery_core::skill_tree::survey_drops(&name, &ft) {
            continue;
        }
        if ft.is_dir() {
            if changed_since(&e.path(), since, depth + 1) {
                return true;
            }
        } else if fs::symlink_metadata(e.path())
            .and_then(|m| m.modified())
            .map_or(true, |t| t >= since)
        {
            return true;
        }
    }
    false
}

/// An `auth_tokens` row for `registry_url`? Reads no secret.
fn has_token_row(state: &AppState, registry_url: &str) -> bool {
    Connection::open(&state.db_path)
        .and_then(|c| {
            c.query_row(
                "SELECT EXISTS (SELECT 1 FROM auth_tokens WHERE registry_url = ?1)",
                [registry_url],
                |r| r.get::<_, bool>(0),
            )
        })
        .unwrap_or(false)
}

/// Step 3 for one `synced` row: rewrite the sidecar from the marker row when
/// it is not `auto_managed` yet. `true` when it was rewritten.
fn finish_sidecar(conn: &Connection, root: &Path, home: &Path, row: &LocalItem) -> bool {
    if validate_row(row, &row.slug, root, home).is_err() {
        return false;
    }
    let canonical = canonical_path(home, &row.slug);
    if !is_real_dir(&canonical) || !marker_provenance(conn, &skey(&canonical)).is_auto_managed() {
        return false;
    }
    let done = read_file_marker(&canonical)
        .ok()
        .flatten()
        .is_some_and(|m| m.origin.as_deref() == Some(ORIGIN_AUTO_MANAGED));
    if done {
        return false;
    }
    match write_sidecar_from_row(conn, &canonical) {
        Ok(()) => true,
        Err(e) => {
            warn!(slug = %row.slug, error = %e, "hand-over: could not finish the marker file");
            false
        }
    }
}

/// Rewrite `<canonical>/.scenery-managed.json` from its marker row (same
/// provenance, `migrated_at` kept). Refuses a sidecar that is a symlink or a
/// folder: only Scenery's own file is ever written.
fn write_sidecar_from_row(conn: &Connection, canonical: &Path) -> anyhow::Result<()> {
    let key = skey(canonical);
    let row_key = crate::managed_paths::marker::marker_key(conn, &key)?;
    let (installation_id, sha, migrated_at): (Option<String>, String, String) = conn
        .query_row(
            "SELECT installation_id, source_sha256, migrated_at FROM managed_path_markers \
             WHERE path = ?1",
            [row_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("no marker row"))?;
    let side = canonical.join(SIDECAR);
    if fs::symlink_metadata(&side).is_ok_and(|m| !m.file_type().is_file()) {
        anyhow::bail!("the marker file is not a plain file");
    }
    let prov = marker_provenance(conn, &key);
    write_file_marker_with(
        canonical,
        installation_id.as_deref(),
        &sha,
        &migrated_at,
        &prov,
    )
}

/// Keep the packed source registered for `version` (atomic write under the
/// data dir).
fn keep_source(root: &Path, slug: &str, version: &str, gz: &[u8]) -> anyhow::Result<()> {
    let dest = source_path(root, slug, version)
        .ok_or_else(|| anyhow::anyhow!("not a usable skill name or version"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    scenery_core::atomic_file::write_atomic(&dest, gz, Some(0o600))?;
    Ok(())
}

/// What became of one candidate.
enum Step {
    HandedOver,
    Skipped,
    Held,
    Blocked,
    Deferred,
    Failed,
    Unauthorized,
    PolicyOff,
    Crash,
}

/// Steps 4 to 6 (blocking): a skill ready to register, or why not.
enum Pre {
    Ready { gz: Vec<u8>, hash: String },
    Done(Step),
}

fn precheck(state: &AppState, home: &Path, row: &LocalItem) -> Pre {
    // Survey under the command lock; it is released before the network call.
    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        _ => return Pre::Done(Step::Deferred),
    };
    let slug = row.slug.as_str();
    let root = state.root_dir.as_std_path();
    if let Err(why) = validate_row(row, slug, root, home) {
        warn!(slug, why, "hand-over: the free-mode record is not usable");
        return Pre::Done(Step::Failed);
    }
    let canonical = canonical_path(home, slug);
    let path = skey(&canonical);
    let ours = Connection::open(&state.db_path)
        .is_ok_and(|c| marker_provenance(&c, &path).is_local_managed());
    if !is_real_dir(&canonical) || !ours {
        warn!(
            slug,
            "hand-over: the shared folder is missing or not free mode's"
        );
        return Pre::Done(Step::Failed);
    }
    // 5. Survey.
    let sv = match survey(&canonical) {
        Ok(s) => s,
        Err(e) => {
            warn!(slug, error = %e, "hand-over: could not read the skill");
            return Pre::Done(Step::Failed);
        }
    };
    if sv.modified_within(SystemTime::now(), QUIET) {
        debug!(slug, "hand-over: edited in the last 10 minutes; next tick");
        return Pre::Done(Step::Deferred);
    }
    if !should_attempt(state, slug, &path, &sv.tree_hash) {
        return Pre::Done(Step::Skipped);
    }
    if let Some(ns) = state.get_sync_state(OWNER_NAMESPACE_KEY).ok().flatten() {
        let id = format!("{ns}~{slug}");
        let revoked = scenery_core::revocation::is_revoked(state, "skill", &id, None)
            .unwrap_or_else(|e| {
                warn!(slug, error = %e, "hand-over: revocation check failed; refusing");
                true
            });
        if revoked {
            record_attempt(
                state,
                slug,
                &path,
                &sv.tree_hash,
                AttemptStatus::Revoked,
                Some("revoked"),
            );
            return Pre::Done(Step::Skipped);
        }
    }
    // No secret leaves the Mac: the same hold as every other upload path.
    let secrets = scenery_core::skill_tree::scan_secrets(&canonical);
    if !secrets.as_ref().is_ok_and(|h| h.is_empty()) {
        warn!(
            slug,
            "hand-over: a secret pattern was found; the skill stays in free mode"
        );
        record_attempt(
            state,
            slug,
            &path,
            &sv.tree_hash,
            AttemptStatus::Held,
            Some("secrets_detected"),
        );
        return Pre::Done(Step::Held);
    }
    // 6. Pack (no symlink anywhere, no secret-named file).
    match scenery_core::pack::pack_dir_to_tar_gz_no_links(&canonical) {
        Ok(gz) => Pre::Ready {
            gz,
            hash: sv.tree_hash,
        },
        Err(e) => {
            if let Some(held) = e.downcast_ref::<scenery_core::pack::PackRefused>() {
                let reason = if held.reason.contains("symbolic link") {
                    "contains_symlink"
                } else {
                    "pack_refused"
                };
                warn!(slug, error = %e, "hand-over: skill held; it stays in free mode");
                record_attempt(
                    state,
                    slug,
                    &path,
                    &sv.tree_hash,
                    AttemptStatus::Held,
                    Some(reason),
                );
                Pre::Done(Step::Held)
            } else {
                warn!(slug, error = %e, "hand-over: could not pack the skill");
                record_attempt(
                    state,
                    slug,
                    &path,
                    &sv.tree_hash,
                    AttemptStatus::Failed,
                    Some("pack_failed"),
                );
                Pre::Done(Step::Failed)
            }
        }
    }
}

/// Run a blocking closure off the runtime thread; a panic is `fallback`.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static, fallback: T) -> T {
    tokio::task::spawn_blocking(f).await.unwrap_or(fallback)
}

/// Steps 4 to 12 for one skill.
async fn hand_over_one(
    state: &Arc<AppState>,
    registry_url: &str,
    ready: &Ready,
    row: &LocalItem,
    hooks: &HandoverHooks,
    registered: &mut usize,
) -> Step {
    let slug = row.slug.clone();
    let canonical = canonical_path(&ready.home, &slug);
    let path = skey(&canonical);
    let fail = |status, reason: &str, hash: &str| {
        record_attempt(state, &slug, &path, hash, status, Some(reason));
    };

    let (st, home, r) = (Arc::clone(state), ready.home.clone(), row.clone());
    let (gz, hash) = match blocking(move || precheck(&st, &home, &r), Pre::Done(Step::Failed)).await
    {
        Pre::Ready { gz, hash } => (gz, hash),
        Pre::Done(step) => return step,
    };
    let source = gz.clone();

    // 7. Register (the blocking client is built and dropped off the runtime).
    *registered += 1;
    let (url, token, dev, up_slug, up_hash) = (
        registry_url.to_string(),
        ready.token.clone(),
        ready.device_id.clone(),
        slug.clone(),
        hash.clone(),
    );
    let in_register = hooks.in_register;
    let reply = tokio::task::spawn_blocking(move || {
        in_register();
        RegistryClient::new(url)
            .with_auth(token)
            .register_skill(RegisterSkillRequest {
                tar_gz: gz,
                slug: &up_slug,
                tree_hash: &up_hash,
                device_id: &dev,
                mode: "manage",
            })
    })
    .await;
    let reply = match reply {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            warn!(slug, error = %e, "hand-over: registration failed; retrying with backoff");
            fail(AttemptStatus::Failed, "upload_failed", &hash);
            return Step::Failed;
        }
        Err(e) => {
            warn!(error = %e, "hand-over: registration task panicked");
            fail(AttemptStatus::Failed, "upload_failed", &hash);
            return Step::Failed;
        }
    };
    let resp = match reply {
        AuthoringReply::Done(r) => r,
        AuthoringReply::Refused(r) => {
            return refused(state, &slug, &path, &hash, r.status, &r.code, &r.message)
        }
    };
    match resp.outcome {
        AutoManageOutcomeKind::Managed => {}
        AutoManageOutcomeKind::Blocked => {
            let reason = resp.reason.clone().unwrap_or_else(|| "blocked".into());
            warn!(slug, reason, "hand-over: the backend blocked the skill");
            fail(AttemptStatus::Blocked, &reason, &hash);
            return Step::Blocked;
        }
        AutoManageOutcomeKind::Revoked => {
            fail(AttemptStatus::Revoked, "revoked", &hash);
            return Step::Blocked;
        }
    }
    let (Some(skill_id), Some(version)) = (resp.skill_id.clone(), resp.version.clone()) else {
        warn!(slug, "hand-over: the backend said managed without an id");
        fail(AttemptStatus::Failed, "bad_response", &hash);
        return Step::Failed;
    };
    let skill_uuid = resp.skill_uuid.clone().unwrap_or_default();
    let installation_id = resp
        .installation_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(Uuid::new_v4);

    if (hooks.crash)(HandoverStage::AfterRegister) {
        return Step::Crash;
    }

    // 9. Names, right after the backend registered (data-dir state only), so
    // an Install of the registry id reaches this folder whatever happens
    // next: a deferral, a timeout, a crash. Also the exact source registered
    // for this version, which a rollback to it puts back.
    if let Some(ns) = resp.owner_namespace.as_deref() {
        let _ = state.set_sync_state(OWNER_NAMESPACE_KEY, ns);
    }
    if skill_id != slug {
        if let Err(e) = state.record_skill_local_name(&skill_id, &slug) {
            warn!(slug, error = %e, "hand-over: could not record the local folder name");
            fail(AttemptStatus::Failed, "local_name", &hash);
            return Step::Failed;
        }
    }
    scenery_core::own_uninstall_outbox::clear(state, &skill_id);
    scenery_core::own_uninstall_outbox::clear(state, &slug);
    let (root, s_slug, s_version) = (
        state.root_dir.as_std_path().to_path_buf(),
        slug.clone(),
        version.clone(),
    );
    let kept = blocking(
        move || keep_source(&root, &s_slug, &s_version, &source),
        Err(anyhow::anyhow!("source task panicked")),
    )
    .await;
    if let Err(e) = kept {
        warn!(slug, error = %e, "hand-over: could not keep the registered source");
        fail(AttemptStatus::Failed, "source_kept", &hash);
        return Step::Failed;
    }
    if (hooks.crash)(HandoverStage::AfterLocalName) {
        return Step::Crash;
    }

    // 8. The tree must still be the one registered.
    let (after, c2) = (hooks.after_register, canonical.clone());
    let now = blocking(
        move || {
            after(&c2);
            survey(&c2).map(|s| s.tree_hash).ok()
        },
        None,
    )
    .await;
    if now.as_deref() != Some(hash.as_str()) {
        debug!(
            slug,
            "hand-over: edited while registering; the next tick registers the new tree"
        );
        return Step::Deferred;
    }

    // 10. The registry's versioned layout, under the data dir only.
    if let Err(e) = crate::sync::reconciler::install_layout_only(
        installation_id,
        &slug,
        &version,
        state,
        registry_url,
    )
    .await
    {
        warn!(slug, error = %e, "hand-over: install failed; the skill stays in free mode");
        fail(AttemptStatus::Failed, "install_failed", &hash);
        return Step::Failed;
    }
    if (hooks.crash)(HandoverStage::AfterInstall) {
        return Step::Crash;
    }

    // 11. One transaction.
    let commit = Commit {
        slug: slug.clone(),
        id: row.id.clone(),
        canonical: canonical.clone(),
        hash: hash.clone(),
        skill_id: skill_id.clone(),
        skill_uuid,
        version: version.clone(),
        installation_id: installation_id.to_string(),
    };
    let st = Arc::clone(state);
    let committed = blocking(
        move || commit.run(&st),
        Err(anyhow::anyhow!("commit task panicked")),
    )
    .await;
    match committed {
        Ok(true) => {}
        Ok(false) => {
            debug!(
                slug,
                "hand-over: edited before the commit (or the lock was busy); next tick"
            );
            return Step::Deferred;
        }
        Err(e) => {
            warn!(slug, error = %e, "hand-over: could not record the hand-over; the skill stays in free mode");
            fail(AttemptStatus::Failed, "commit_failed", &hash);
            return Step::Failed;
        }
    }
    if (hooks.crash)(HandoverStage::AfterCommit) {
        return Step::Crash;
    }

    // 12. The sidecar, then the bookkeeping.
    let (st, c3) = (Arc::clone(state), canonical.clone());
    let side = blocking(
        move || {
            let Some(_lock) = try_lock_commands(&st)? else {
                anyhow::bail!("a free-mode command holds the lock");
            };
            Connection::open(&st.db_path)
                .map_err(anyhow::Error::from)
                .and_then(|c| write_sidecar_from_row(&c, &c3))
        },
        Err(anyhow::anyhow!("sidecar task panicked")),
    )
    .await;
    if let Err(e) = side {
        warn!(slug, error = %e, "hand-over: marker file not rewritten yet; the next tick finishes it");
    }
    if (hooks.crash)(HandoverStage::AfterSidecar) {
        return Step::Crash;
    }
    record_attempt(state, &slug, &path, &hash, AttemptStatus::Managed, None);
    if let Err(e) = super::super::projection_outcome::record(
        state,
        &slug,
        &super::super::projection_outcome::ProjectionOutcome::Ok,
    ) {
        warn!(slug, error = %e, "hand-over: could not record the projection outcome");
    }
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_handed_over".into(),
            payload: serde_json::json!({
                "slug": slug, "skill_id": skill_id, "version": version, "tree_hash": hash,
            }),
        },
    );
    info!(
        slug,
        skill_id, version, "hand-over: free-mode skill now syncs"
    );
    Step::HandedOver
}

/// A refusal of the registration, mapped as `auto_manage::refused` does. The
/// skill stays free mode's in every case.
fn refused(
    state: &AppState,
    slug: &str,
    path: &str,
    hash: &str,
    status: u16,
    code: &str,
    message: &str,
) -> Step {
    let rec = |st, reason: &str| record_attempt(state, slug, path, hash, st, Some(reason));
    match (status, code) {
        (401, _) => Step::Unauthorized,
        (403, "auto_manage_disabled") => {
            info!("hand-over: the org has switched auto-management off");
            let mut p = state
                .cached_auto_manage_policy()
                .unwrap_or(AutoManagePolicy {
                    auto_manage_skills: false,
                    auto_submit_mcp: true,
                });
            p.auto_manage_skills = false;
            let _ = state.cache_auto_manage_policy(&p);
            Step::PolicyOff
        }
        (403, c) => {
            warn!(code = c, message, "hand-over: refused (403)");
            rec(AttemptStatus::Blocked, c);
            Step::Blocked
        }
        (409, "held") => {
            rec(AttemptStatus::Held, "held");
            Step::Held
        }
        (409, c) => {
            warn!(code = c, message, "hand-over: refused (409)");
            rec(AttemptStatus::Skipped, c);
            Step::Blocked
        }
        (s, c) => {
            warn!(status = s, code = c, "hand-over: refused");
            rec(AttemptStatus::Failed, c);
            Step::Failed
        }
    }
}

/// Step 11: everything that says "this skill syncs now", in one transaction.
struct Commit {
    slug: String,
    id: String,
    canonical: PathBuf,
    hash: String,
    skill_id: String,
    skill_uuid: String,
    version: String,
    installation_id: String,
}

impl Commit {
    /// `Ok(false)`: the tree changed since it was registered, or a free-mode
    /// command holds the lock (nothing written; the next tick retries).
    /// `Err`: nothing written either.
    fn run(&self, state: &AppState) -> anyhow::Result<bool> {
        let Some(_lock) = try_lock_commands(state)? else {
            return Ok(false);
        };
        // The baseline must name the tree that is on disk.
        if survey(&self.canonical)?.tree_hash != self.hash {
            return Ok(false);
        }
        let sha = sha256_hex(&fs::read(self.canonical.join("SKILL.md"))?);
        let key = skey(&self.canonical);
        let mut conn = Connection::open(&state.db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !marker_provenance(&tx, &key).is_local_managed() {
            anyhow::bail!("the marker row is no longer free mode's");
        }
        let row = local_state::get(&tx, &self.id)?
            .filter(|r| r.state == "managed")
            .ok_or_else(|| anyhow::anyhow!("the free-mode record is no longer managed"))?;
        set_marker_provenance(
            &tx,
            &key,
            &Provenance {
                origin: Some(ORIGIN_AUTO_MANAGED.to_string()),
                skill_id: Some(self.skill_id.clone()),
                skill_uuid: Some(self.skill_uuid.clone()).filter(|u| !u.is_empty()),
                tree_hash: Some(self.hash.clone()),
                hash_version: Some(HASH_VERSION_TREE),
            },
        )?;
        set_tree_baseline(&tx, &key, &self.hash, &sha)?;
        update_db_marker_installation_id(&tx, &key, &self.installation_id)?;
        local_state::upsert(
            &tx,
            &LocalItem {
                state: STATE_SYNCED.to_string(),
                changed_at: scenery_core::timefmt::now_rfc3339(),
                ..row
            },
        )?;
        tx.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![
                format!("{HANDOVER_VERSION_KEY_PREFIX}{}", self.slug),
                handover_value(&self.version, &self.hash)
            ],
        )?;
        super::super::local_edits::note_snapshot(
            &tx,
            &self.skill_id,
            Some("own"),
            None,
            Some(&self.version),
        );
        tx.commit()?;
        Ok(true)
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "handover_tests.rs"]
mod tests;
