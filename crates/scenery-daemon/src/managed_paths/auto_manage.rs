//! Auto-manage: upload first, convert last.
//!
//! The discovery scan classifies every skill on the machine
//! ([`super::foreign`]), reports the batch, and the backend answers with a
//! per-item directive (`manage`, `track`, `hold`, `skip`). This module acts on
//! the directives:
//!
//! 1. **Re-check locally, right now.** The skill is re-classified and
//!    re-hashed. A changed tree (the user is editing it) aborts; a tree
//!    modified in the last 10 minutes is deferred. The runner never trusts a
//!    directive over its own classification: the effective treatment is the
//!    most conservative of the two (hold, then track, then manage).
//! 2. **Pack safely.** No symlink may be in an upload at all (the skill is
//!    held), secret patterns hold it, and `.git`, other dot-directories and
//!    secret-named files never travel ([`scenery_core::pack`]).
//! 3. **Upload** (`POST /runner/skills/auto-manage`, user bearer). Nothing on
//!    disk has changed yet, so offline or a backend error just means the next
//!    tick retries, with backoff.
//! 4. **Convert last.** On `managed` + mode `manage`, the registry copy is
//!    installed with the existing transactional conversion (stage, back up
//!    the original, rename-swap, marker): see [`super::conversion`]. On mode
//!    `track` nothing is installed and nothing is written into the skill;
//!    `tracked_skills` records it.
//!
//! Conversion replaces the directory with the registry copy. Editor litter
//! (`*~`, `*.swp`, `.#*`, `.DS_Store`) and compiled-Python caches
//! (`__pycache__`) are never uploaded, so they are NOT in the converted
//! directory; they remain in the original's backup under
//! `restore-backups/<ts>/adopted/<slug>` (and come back on uninstall).
//!
//! The local folder name and the frontmatter `name` are never changed. A
//! private skill's registry id is `<owner_namespace>~<slug>`; the runner
//! records that id against the local folder (`skill_local_names`) so the sync
//! stream, revocations and artifact URLs reach the right folder.
//!
//! Bounded work per tick: at most [`MAX_CONVERSIONS_PER_TICK`] conversions and
//! [`MAX_TRACKED_UPLOADS_PER_TICK`] tracked uploads, so the first scan after
//! an upgrade does not rewrite a whole machine at once.
//!
//! The access token is loaded ONCE per scan tick by the caller and passed in:
//! reading it per skill would hit the OS keychain once per skill.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::{
    registry::{
        AutoManageOutcomeKind, AutoManageReply, AutoManageRequest, AutoManageResponse,
        RegistryClient,
    },
    state::{AppState, AutoManagePolicy},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use super::discoveries::DiscoveryItem;
use super::foreign::{classify_skill, ClassifyContext, Treatment};
use super::pusher::ManagedPathsPusher;
use super::tracked;

/// `sync_state` key: the owner namespace the backend assigned this user
/// (`<owner_namespace>~<slug>` private ids). Learned from the first response.
pub const OWNER_NAMESPACE_KEY: &str = "auto_manage_owner_namespace";

pub const MAX_CONVERSIONS_PER_TICK: usize = 5;
pub const MAX_TRACKED_UPLOADS_PER_TICK: usize = 10;

/// A terminal answer for an unchanged skill is not retried for this long; a
/// changed tree is always retried. Keeps an admin policy change or a fix on
/// the backend from being masked forever.
const TERMINAL_RETRY_AFTER_SECS: i64 = 24 * 3600;

/// Tracked foreign-installer skills are re-uploaded at most this often.
const FOREIGN_REUPLOAD_MIN_SECS: i64 = 3600;

// ── Wire types ──────────────────────────────────────────────────────────────

/// One per-item instruction from the backend (skills only, runner >= 2.3.0).
#[derive(Debug, Clone, Deserialize)]
pub struct Directive {
    pub discovery_id: String,
    pub source_path: String,
    /// `manage` | `track` | `hold` | `skip`; anything else is ignored.
    pub action: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub tracked_reason: Option<String>,
}

/// The parts of a discovery upload response this module reads. Everything is
/// optional: an older backend sends neither, and the runner then does nothing.
#[derive(Debug, Default, Deserialize)]
pub struct DiscoveryResponse {
    #[serde(default)]
    pub directives: Option<Vec<Directive>>,
    #[serde(default)]
    pub policy: Option<AutoManagePolicy>,
}

// ── Attempts (backoff and "unchanged since the last answer") ─────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptStatus {
    Managed,
    Tracked,
    Held,
    Blocked,
    Revoked,
    Skipped,
    Failed,
}

impl AttemptStatus {
    fn as_str(self) -> &'static str {
        match self {
            AttemptStatus::Managed => "managed",
            AttemptStatus::Tracked => "tracked",
            AttemptStatus::Held => "held",
            AttemptStatus::Blocked => "blocked",
            AttemptStatus::Revoked => "revoked",
            AttemptStatus::Skipped => "skipped",
            AttemptStatus::Failed => "failed",
        }
    }
}

/// One `auto_manage_attempts` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub slug: String,
    pub source_path: String,
    pub last_hash: Option<String>,
    pub status: String,
    pub reason: Option<String>,
    pub fail_count: i64,
    pub last_try: String,
    pub next_try_at: i64,
}

fn open(state: &AppState) -> Result<Connection> {
    Connection::open(&state.db_path).context("auto-manage: failed to open state DB")
}

/// `auto_manage_attempts.source_path` for `source_path`: the stored form, or
/// on Windows the row naming the same place whatever the case
/// (`state::path_row_key`).
fn attempt_key(conn: &Connection, source_path: &str) -> rusqlite::Result<String> {
    scenery_core::state::path_row_key(conn, "auto_manage_attempts", "source_path", source_path)
}

/// Is the recorded `row` path the same place as the scanned `path`? Exact
/// stored text, or on Windows `path_key::same_place`.
fn attempt_path_is(row: &str, path: &str) -> bool {
    row == scenery_core::path_key::stored(Path::new(path))
        || (cfg!(windows) && scenery_core::path_key::same_place(Path::new(row), Path::new(path)))
}

pub fn get_attempt(state: &AppState, slug: &str, source_path: &str) -> Option<Attempt> {
    let conn = open(state).ok()?;
    let key = attempt_key(&conn, source_path).ok()?;
    conn.query_row(
        "SELECT slug, source_path, last_hash, status, reason, fail_count, last_try, next_try_at \
         FROM auto_manage_attempts WHERE slug = ?1 AND source_path = ?2",
        [slug, &key],
        |r| {
            Ok(Attempt {
                slug: r.get(0)?,
                source_path: r.get(1)?,
                last_hash: r.get(2)?,
                status: r.get(3)?,
                reason: r.get(4)?,
                fail_count: r.get(5)?,
                last_try: r.get(6)?,
                next_try_at: r.get(7)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// Skills the runner has held back or that the backend refused, for the user
/// (`scenery doctor`). Newest first.
pub fn attention_list(state: &AppState) -> Vec<Attempt> {
    let Ok(conn) = open(state) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT slug, source_path, last_hash, status, reason, fail_count, last_try, next_try_at \
         FROM auto_manage_attempts WHERE status IN ('held','blocked','failed') \
         ORDER BY last_try DESC",
    ) else {
        return Vec::new();
    };
    let rows = stmt.query_map([], |r| {
        Ok(Attempt {
            slug: r.get(0)?,
            source_path: r.get(1)?,
            last_hash: r.get(2)?,
            status: r.get(3)?,
            reason: r.get(4)?,
            fail_count: r.get(5)?,
            last_try: r.get(6)?,
            next_try_at: r.get(7)?,
        })
    });
    match rows {
        Ok(it) => it.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

fn now_unix() -> i64 {
    scenery_core::timefmt::now_unix()
}

/// Record the outcome of acting on a skill. A `Failed` status bumps the
/// failure count and schedules an exponential backoff (5 min doubling, capped
/// at 6 h); every other status resets the count.
pub fn record_attempt(
    state: &AppState,
    slug: &str,
    source_path: &str,
    hash: &str,
    status: AttemptStatus,
    reason: Option<&str>,
) {
    let Ok(conn) = open(state) else { return };
    let prior = get_attempt(state, slug, source_path)
        .map(|a| a.fail_count)
        .unwrap_or(0);
    let (fails, next) = if status == AttemptStatus::Failed {
        let fails = prior + 1;
        let delay = (300i64 << fails.min(7)).min(6 * 3600);
        (fails, now_unix() + delay)
    } else {
        (0, 0)
    };
    if let Err(e) = attempt_key(&conn, source_path).and_then(|key| {
        conn.execute(
            "INSERT INTO auto_manage_attempts \
             (slug, source_path, last_hash, status, reason, fail_count, last_try, next_try_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(slug, source_path) DO UPDATE SET last_hash = excluded.last_hash, \
             status = excluded.status, reason = excluded.reason, \
             fail_count = excluded.fail_count, last_try = excluded.last_try, \
             next_try_at = excluded.next_try_at",
            rusqlite::params![
                slug,
                key,
                hash,
                status.as_str(),
                reason,
                fails,
                scenery_core::timefmt::now_rfc3339(),
                next
            ],
        )
    }) {
        warn!(slug, error = %e, "auto-manage: could not record attempt");
    }
}

/// Should the runner act on `slug` at `source_path` now? `false` while a
/// failure is backing off, or while the last answer was terminal for this
/// exact tree (and fresh).
pub fn should_attempt(state: &AppState, slug: &str, source_path: &str, tree_hash: &str) -> bool {
    let Some(a) = get_attempt(state, slug, source_path) else {
        return true;
    };
    if a.last_hash.as_deref() != Some(tree_hash) {
        return true;
    }
    if a.status == "failed" {
        return now_unix() >= a.next_try_at;
    }
    // Terminal for this tree: retry only after it has gone stale.
    let age = scenery_core::timefmt::parse_rfc3339(&a.last_try)
        .map(|t| (scenery_core::timefmt::now() - t).whole_seconds())
        .unwrap_or(i64::MAX);
    age >= TERMINAL_RETRY_AFTER_SECS
}

// ── Policy ──────────────────────────────────────────────────────────────────

/// The policy in force: the response's when it carried one (and it is cached),
/// else the last cached one, else `None` (never told).
pub fn effective_policy(
    state: &AppState,
    from_response: Option<AutoManagePolicy>,
) -> Option<AutoManagePolicy> {
    if let Some(p) = from_response {
        if let Err(e) = state.cache_auto_manage_policy(&p) {
            warn!(error = %e, "auto-manage: could not cache policy");
        }
        return Some(p);
    }
    state.cached_auto_manage_policy()
}

/// Skills are auto-managed only when the backend has told us it is on. A
/// backend that never sent a policy (older) means "do nothing".
pub fn skills_enabled(policy: Option<AutoManagePolicy>) -> bool {
    policy.is_some_and(|p| p.auto_manage_skills)
}

// ── Processing ──────────────────────────────────────────────────────────────

/// What one tick's directive processing did, for logging and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickSummary {
    pub managed: usize,
    pub tracked: usize,
    pub held: usize,
    pub blocked: usize,
    pub deferred: usize,
    pub skipped: usize,
    pub failed: usize,
    /// `manage`/`track` directives left for a later tick by the per-tick caps.
    pub capped: usize,
    pub unauthorized: bool,
}

impl TickSummary {
    /// Nothing is left for a later tick: no action was taken (which changes
    /// local or server state the next upload should reflect), nothing was
    /// deferred, failed, capped or refused. Only then may an unchanged
    /// discovery set skip its next upload.
    pub fn settled(&self) -> bool {
        self.managed == 0
            && self.tracked == 0
            && self.blocked == 0
            && self.deferred == 0
            && self.failed == 0
            && self.capped == 0
            && !self.unauthorized
    }
}

/// The earliest `next_try_at` of a failed attempt still backing off, if any:
/// the moment an unchanged discovery set must be uploaded again so the backend
/// re-sends the directive that retries it.
pub fn earliest_failed_retry(state: &AppState) -> Option<i64> {
    let conn = open(state).ok()?;
    conn.query_row(
        "SELECT MIN(next_try_at) FROM auto_manage_attempts WHERE status = 'failed'",
        [],
        |r| r.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
}

/// Everything directive processing needs. `token` is the already-loaded
/// access token (one keychain read per tick, not per skill).
pub struct TickCtx {
    pub state: Arc<AppState>,
    pub registry_url: String,
    pub token: String,
    pub device_id: String,
    pub classify: ClassifyContext,
}

/// Act on a discovery response's directives. A no-op unless the backend's
/// policy (or the cached one) has `auto_manage_skills = true`; absent
/// `directives` (older backend) also does nothing.
pub async fn process_response(
    ctx: &TickCtx,
    resp: DiscoveryResponse,
    items: &[DiscoveryItem],
) -> TickSummary {
    let policy = effective_policy(&ctx.state, resp.policy);
    let mut summary = TickSummary::default();
    let Some(directives) = resp.directives else {
        debug!("auto-manage: backend sent no directives — doing nothing");
        return summary;
    };
    if !skills_enabled(policy) {
        debug!("auto-manage: auto_manage_skills is off (or unknown) — doing nothing");
        return summary;
    }
    process_directives(ctx, directives, items, &mut summary).await;
    if summary != TickSummary::default() {
        info!(?summary, "auto-manage: tick complete");
    }
    summary
}

async fn process_directives(
    ctx: &TickCtx,
    directives: Vec<Directive>,
    items: &[DiscoveryItem],
    summary: &mut TickSummary,
) {
    // The backend echoes the `~`-masked path it was sent; accept the raw
    // path too (an older echo). Either way the item must be in this scan.
    let mut by_path: HashMap<String, &DiscoveryItem> = HashMap::new();
    for i in items.iter().filter(|i| i.kind == "skill") {
        by_path.insert(scenery_core::path_mask::mask_user_paths(&i.source_path), i);
        by_path.insert(i.source_path.clone(), i);
    }
    let mut conversions = 0usize;
    let mut tracked_uploads = 0usize;

    for d in directives {
        // Only ever act on a path this very scan found. A directive cannot
        // aim the runner at an arbitrary location.
        let Some(item) = by_path.get(d.source_path.as_str()).copied() else {
            debug!(path = %d.source_path, "auto-manage: directive for a path not in this scan — ignored");
            continue;
        };
        let reported_hash = item
            .local
            .as_ref()
            .map(|l| l.tree_hash.clone())
            .unwrap_or_default();
        // A free-mode skill reported only as seen (linked repo, turned off) is
        // never uploaded, recorded, held or noted, whatever the answer.
        if item
            .local
            .as_ref()
            .is_some_and(|l| l.treatment.is_report_only())
        {
            summary.skipped += 1;
            continue;
        }
        match d.action.as_str() {
            "skip" => {
                summary.skipped += 1;
                // A skip never downgrades a LOCAL hold: the skill stays held
                // (and visible in `scenery doctor`), noted once per hold.
                if let Some(reason) = local_hold(item) {
                    note_held(&ctx.state, item, &reported_hash, &reason);
                } else {
                    record_skip(&ctx.state, item, &reported_hash, d.reason.as_deref());
                }
            }
            "hold" => {
                let local = local_hold(item);
                if local.is_none()
                    && d.reason
                        .as_deref()
                        .is_some_and(|r| super::foreign::LOCAL_HOLD_REASONS.contains(&r))
                {
                    // The backend echoes a hold the runner reported earlier and
                    // has since released: this device decides its own holds.
                    if first_stale_echo(&item.source_path, d.reason.as_deref()) {
                        info!(
                            slug = %item.slug,
                            reason = d.reason.as_deref().unwrap_or_default(),
                            "auto-manage: backend repeats a local hold this device no longer has — ignored"
                        );
                    }
                    summary.skipped += 1;
                    continue;
                }
                summary.held += 1;
                let reason = local
                    .or_else(|| d.reason.clone())
                    .unwrap_or_else(|| "held_by_backend".into());
                note_held(&ctx.state, item, &reported_hash, &reason);
            }
            "manage" | "track" => {
                let wants_track = d.action == "track";
                if !wants_track && conversions >= MAX_CONVERSIONS_PER_TICK
                    || wants_track && tracked_uploads >= MAX_TRACKED_UPLOADS_PER_TICK
                {
                    debug!(slug = %item.slug, "auto-manage: per-tick cap reached — next tick");
                    summary.capped += 1;
                    continue;
                }
                match act_on(ctx, item, &d, wants_track).await {
                    // The caps count ATTEMPTS that reached the backend, not just
                    // successes: a failing backend must not turn one tick into
                    // an upload storm.
                    Acted::Managed => {
                        conversions += 1;
                        summary.managed += 1;
                    }
                    Acted::Tracked => {
                        tracked_uploads += 1;
                        summary.tracked += 1;
                    }
                    Acted::Held => summary.held += 1,
                    Acted::Blocked => {
                        if wants_track {
                            tracked_uploads += 1;
                        } else {
                            conversions += 1;
                        }
                        summary.blocked += 1;
                    }
                    Acted::Deferred => summary.deferred += 1,
                    Acted::Skipped => summary.skipped += 1,
                    Acted::Failed => {
                        if wants_track {
                            tracked_uploads += 1;
                        } else {
                            conversions += 1;
                        }
                        summary.failed += 1;
                    }
                    Acted::Unauthorized => {
                        summary.unauthorized = true;
                        warn!(
                            "auto-manage: backend rejected the session (401) — stopping this tick"
                        );
                        return;
                    }
                }
            }
            other => debug!(
                action = other,
                "auto-manage: unknown directive action — ignored"
            ),
        }
    }
}

/// Is `source_path` the Scenery-owned built-in skill (DB row, never the file
/// marker)? Also true for the reserved slug on an unmarked directory: the
/// backend would refuse that name anyway, so it is not offered at all.
fn is_builtin_source(state: &AppState, source_path: &str) -> bool {
    let Ok(conn) = open(state) else {
        return false;
    };
    super::marker::is_builtin_path(&conn, Path::new(source_path))
}

/// Paths (with the echoed reason) whose stale-echo line was already logged.
fn stale_echoes() -> &'static std::sync::Mutex<std::collections::HashSet<(String, String)>> {
    static SEEN: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    > = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// `true` the first time this process sees the backend echo a released local
/// hold for this path and reason, so the log line is written once.
pub(super) fn first_stale_echo(source_path: &str, reason: Option<&str>) -> bool {
    let key = (
        source_path.to_string(),
        reason.unwrap_or_default().to_string(),
    );
    stale_echoes()
        .lock()
        .map(|mut s| s.insert(key))
        .unwrap_or(false)
}

/// Keeps the stale-echo set bounded: an item held locally again, or gone from
/// the scan, is forgotten (a later stale echo for it logs again).
fn forget_stale_echoes(items: &[DiscoveryItem]) {
    let live: std::collections::HashSet<&str> = items
        .iter()
        .filter(|i| i.kind == "skill" && local_hold(i).is_none())
        .map(|i| i.source_path.as_str())
        .collect();
    if let Ok(mut s) = stale_echoes().lock() {
        s.retain(|(path, _)| live.contains(path.as_str()));
    }
}

/// The hold reason the LOCAL classifier gave this item, if it holds it.
fn local_hold(item: &DiscoveryItem) -> Option<String> {
    match item.local.as_ref().map(|l| &l.treatment) {
        Some(Treatment::Hold(r)) => Some(r.clone()),
        _ => None,
    }
}

/// Skip reasons that must not stick: they say "not now", not "not this tree".
fn skip_is_sticky(reason: Option<&str>) -> bool {
    match reason {
        Some("auto_manage_disabled") => false,
        Some(r) if r.starts_with("status_") => false,
        _ => true,
    }
}

fn record_skip(state: &AppState, item: &DiscoveryItem, hash: &str, reason: Option<&str>) {
    if skip_is_sticky(reason) {
        let status = if reason == Some("revoked") {
            AttemptStatus::Revoked
        } else {
            AttemptStatus::Skipped
        };
        // The same answer for the same tree is already recorded: rewriting it
        // every tick was one SQLite write per skipped skill per scan.
        let same = get_attempt(state, &item.slug, &item.source_path).is_some_and(|a| {
            a.status == status.as_str()
                && a.last_hash.as_deref() == Some(hash)
                && a.reason.as_deref() == reason
        });
        if same {
            return;
        }
        record_attempt(state, &item.slug, &item.source_path, hash, status, reason);
    }
}

/// Drop `held`/`slug_collision` rows whose item is in THIS scan and is no
/// longer held for it. One connection and one SELECT per tick; a single DELETE
/// only when something is actually released.
fn release_ended_collisions(state: &AppState, items: &[DiscoveryItem]) {
    let Ok(conn) = open(state) else {
        return;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT slug, source_path FROM auto_manage_attempts \
         WHERE status = 'held' AND reason = 'slug_collision'",
    ) else {
        return;
    };
    let held: std::collections::HashSet<(String, String)> =
        match stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))) {
            Ok(it) => it.flatten().collect(),
            Err(_) => return,
        };
    drop(stmt);
    if held.is_empty() {
        return;
    }
    let mut release: Vec<&(String, String)> = Vec::new();
    for item in items.iter().filter(|i| i.kind == "skill") {
        let still_colliding = item
            .local
            .as_ref()
            .is_some_and(|l| l.treatment == Treatment::Hold("slug_collision".into()));
        if still_colliding {
            continue;
        }
        if let Some(row) = held
            .iter()
            .find(|(slug, path)| *slug == item.slug && attempt_path_is(path, &item.source_path))
        {
            release.push(row);
        }
    }
    if release.is_empty() {
        return;
    }
    let values = vec!["(?,?)"; release.len()].join(",");
    let sql = format!(
        "DELETE FROM auto_manage_attempts \
         WHERE status = 'held' AND reason = 'slug_collision' \
           AND (slug, source_path) IN (VALUES {values})"
    );
    let params: Vec<&str> = release
        .iter()
        .flat_map(|(slug, path)| [slug.as_str(), path.as_str()])
        .collect();
    let _ = conn.execute(&sql, rusqlite::params_from_iter(params));
}

/// Tell the user about every skill the LOCAL classifier holds, whatever the
/// backend answers (an older backend sends no directives at all), and forget
/// held/blocked/failed rows whose skill is gone from disk. A held skill must
/// never be silent.
pub fn note_local_holds(state: &AppState, items: &[DiscoveryItem]) {
    // A `slug_collision` hold ends when the scan no longer holds the item for
    // it (the user deleted a copy or made the two identical): drop the row now,
    // so the skill is acted on this tick instead of waiting out the terminal
    // retry window. Other hold reasons are left to their own rules.
    release_ended_collisions(state, items);
    forget_stale_echoes(items);
    for item in items.iter().filter(|i| i.kind == "skill") {
        if let Some(local) = &item.local {
            if let Treatment::Hold(reason) = &local.treatment {
                note_held(state, item, &local.tree_hash, reason);
            }
        }
    }
    for a in attention_list(state) {
        if !Path::new(&a.source_path).exists() {
            if let Ok(conn) = open(state) {
                let _ = conn.execute(
                    "DELETE FROM auto_manage_attempts WHERE slug = ?1 AND source_path = ?2",
                    [&a.slug, &a.source_path],
                );
            }
        }
    }
}

/// Remember a held skill (once per tree hash) so the user is told: a warning in
/// the log, an audit event for IT, and a row `scenery doctor` lists.
pub fn note_held(state: &AppState, item: &DiscoveryItem, hash: &str, reason: &str) {
    let already = get_attempt(state, &item.slug, &item.source_path).is_some_and(|a| {
        a.status == "held"
            && a.last_hash.as_deref() == Some(hash)
            && a.reason.as_deref() == Some(reason)
    });
    if already {
        return;
    }
    warn!(
        slug = %item.slug,
        path = %item.source_path,
        reason,
        "auto-manage: skill HELD — not uploaded and not converted; run `scenery doctor` for details"
    );
    record_attempt(
        state,
        &item.slug,
        &item.source_path,
        hash,
        AttemptStatus::Held,
        Some(reason),
    );
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_held".into(),
            payload: serde_json::json!({
                "slug": item.slug,
                "reason": reason,
            }),
        },
    );
}

enum Acted {
    Managed,
    Tracked,
    Held,
    Blocked,
    Deferred,
    Skipped,
    Failed,
    Unauthorized,
}

/// Most conservative of the local classification and the directive.
fn effective_mode(local: &Treatment, wants_track: bool) -> Result<&'static str, Treatment> {
    match local {
        Treatment::Hold(_) => Err(local.clone()),
        Treatment::Track(_) => Ok("track"),
        Treatment::Convert if wants_track => Ok("track"),
        Treatment::Convert => Ok("manage"),
    }
}

async fn act_on(ctx: &TickCtx, item: &DiscoveryItem, d: &Directive, wants_track: bool) -> Acted {
    let state = &ctx.state;
    let slug = item.slug.clone();
    let source_path = item.source_path.clone();
    let reported_hash = item
        .local
        .as_ref()
        .map(|l| l.tree_hash.clone())
        .unwrap_or_default();

    if let Err(e) = scenery_core::safe_path::validate_single_component("skill slug", &slug) {
        warn!(slug, error = %e, "auto-manage: refusing a slug that is not one path component");
        return Acted::Failed;
    }

    // The built-in skill is Scenery's own: never classified, uploaded or
    // converted, whatever directive names it.
    if is_builtin_source(state, &source_path) {
        debug!(slug, "auto-manage: built-in skill — never uploaded");
        return Acted::Skipped;
    }

    // ── 1. Re-check locally, right now (blocking I/O off the executor). ──
    let (cs, sp, cc) = (slug.clone(), source_path.clone(), ctx.classify.clone());
    let cls =
        match tokio::task::spawn_blocking(move || classify_skill(Path::new(&sp), &cs, &cc)).await {
            Ok(c) => c,
            Err(e) => {
                warn!(error = %e, "auto-manage: classification task panicked");
                return Acted::Failed;
            }
        };
    if !Path::new(&source_path).exists() {
        debug!(slug, "auto-manage: source is gone — nothing to do");
        return Acted::Skipped;
    }
    // The scan held this copy because a different skill of the same name sits
    // elsewhere and the user must choose. The per-skill classifier above cannot
    // see the other copy from the canonical folder, so the scan's hold stands.
    if !matches!(cls.treatment, Treatment::Hold(_))
        && local_hold(item).as_deref() == Some("slug_collision")
    {
        note_held(state, item, &cls.tree_hash, "slug_collision");
        return Acted::Held;
    }
    // The tree changed since it was reported: the user is working on it.
    if !reported_hash.is_empty() && cls.tree_hash != reported_hash {
        debug!(
            slug,
            "auto-manage: tree changed since it was reported — next tick"
        );
        return Acted::Deferred;
    }
    if cls.recently_modified {
        debug!(
            slug,
            "auto-manage: modified in the last 10 minutes — deferred one tick"
        );
        return Acted::Deferred;
    }
    let mode = match effective_mode(&cls.treatment, wants_track) {
        Ok(m) => m,
        Err(Treatment::Hold(reason)) => {
            note_held(state, item, &cls.tree_hash, &reason);
            return Acted::Held;
        }
        Err(_) => unreachable!("effective_mode only errs with a hold"),
    };
    let tracked_reason = match &cls.treatment {
        Treatment::Track(r) => r.clone(),
        _ => d
            .tracked_reason
            .clone()
            .unwrap_or_else(|| "tracked_by_backend".into()),
    };

    if !should_attempt(state, &slug, &source_path, &cls.tree_hash) {
        debug!(
            slug,
            "auto-manage: unchanged since the last answer / backing off — skipped"
        );
        return Acted::Skipped;
    }
    if mode == "track" && !track_upload_due(state, &source_path, &tracked_reason, &cls.tree_hash) {
        record_attempt(
            state,
            &slug,
            &source_path,
            &cls.tree_hash,
            AttemptStatus::Tracked,
            Some(&tracked_reason),
        );
        return Acted::Skipped;
    }

    // Revocation, local cache, fail closed: a folder that is a revoked skill
    // (by the identity rules of `tracked::reappear`: its private id
    // `<owner_namespace>~<slug>`, its recorded registry id, or the catalog id
    // of that name when nothing else holds the folder) is never uploaded, and
    // it is taken out of every client folder, with a backup.
    let (st, sl) = (Arc::clone(state), slug.clone());
    let revoked = tokio::task::spawn_blocking(move || {
        tracked::reappear::revoked_id_for_slug(&st, &sl).map(|id| {
            let moved = id
                .as_deref()
                .map(|id| tracked::reappear::sweep_one(&st, id));
            (id, moved)
        })
    })
    .await;
    let revoked = match revoked {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            warn!(slug, error = %e, "auto-manage: revocation check failed; refusing");
            record_attempt(
                state,
                &slug,
                &source_path,
                &cls.tree_hash,
                AttemptStatus::Failed,
                Some("revocation_unreadable"),
            );
            return Acted::Failed;
        }
        Err(e) => {
            warn!(error = %e, "auto-manage: revocation task panicked");
            return Acted::Failed;
        }
    };
    if let (Some(id), moved) = revoked {
        warn!(slug, skill_id = %id, "auto-manage: skill is revoked — nothing uploaded");
        // A folder taken out carries its own `revoked_skill_reappeared` row;
        // one still there (backup failed, lock busy) is recorded here.
        if Path::new(&source_path).exists() {
            record_attempt(
                state,
                &slug,
                &source_path,
                &cls.tree_hash,
                AttemptStatus::Revoked,
                Some("revoked"),
            );
        }
        scenery_core::audit::write_audit_event_direct(
            &state.db_path,
            &scenery_core::audit::AuditEvent {
                event_type: "auto_manage_blocked".into(),
                payload: serde_json::json!({
                    "slug": slug,
                    "reason": "revoked",
                    "moved_out": moved.map(|m| m.moved.len()).unwrap_or(0),
                }),
            },
        );
        return Acted::Skipped;
    }

    // ── 2. Pack (a link anywhere, or a secret, holds the skill). ──
    let sp = source_path.clone();
    let packed = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        scenery_core::pack::pack_dir_to_tar_gz_no_links(Path::new(&sp))
    })
    .await;
    let gz = match packed {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            if let Some(held) = e.downcast_ref::<scenery_core::pack::PackRefused>() {
                let reason = if held.reason.contains("symbolic link") {
                    "contains_symlink"
                } else {
                    "pack_refused"
                };
                warn!(slug, error = %e, "auto-manage: skill held, not uploaded");
                note_held(state, item, &cls.tree_hash, reason);
                return Acted::Held;
            }
            warn!(slug, error = %e, "auto-manage: could not pack the skill");
            record_attempt(
                state,
                &slug,
                &source_path,
                &cls.tree_hash,
                AttemptStatus::Failed,
                Some("pack_failed"),
            );
            return Acted::Failed;
        }
        Err(e) => {
            warn!(error = %e, "auto-manage: pack task panicked");
            return Acted::Failed;
        }
    };

    // ── 3. Upload. ──
    let (url, token, device_id) = (
        ctx.registry_url.clone(),
        ctx.token.clone(),
        ctx.device_id.clone(),
    );
    let (up_slug, up_hash, up_path, up_mode, up_disc) = (
        slug.clone(),
        cls.tree_hash.clone(),
        source_path.clone(),
        mode.to_string(),
        d.discovery_id.clone(),
    );
    // The blocking client must be built AND dropped on the blocking thread.
    let reply = tokio::task::spawn_blocking(move || {
        RegistryClient::new(url)
            .with_auth(token)
            .auto_manage(AutoManageRequest {
                tar_gz: gz,
                slug: &up_slug,
                tree_hash: &up_hash,
                device_id: &device_id,
                source_path: &up_path,
                mode: &up_mode,
                discovery_id: Some(&up_disc),
            })
    })
    .await;
    let reply = match reply {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            warn!(slug, error = %e, "auto-manage: upload failed — will retry with backoff");
            record_attempt(
                state,
                &slug,
                &source_path,
                &cls.tree_hash,
                AttemptStatus::Failed,
                Some("upload_failed"),
            );
            return Acted::Failed;
        }
        Err(e) => {
            warn!(error = %e, "auto-manage: upload task panicked");
            return Acted::Failed;
        }
    };

    let resp = match reply {
        AutoManageReply::Done(r) => r,
        AutoManageReply::Refused(r) => {
            return refused(state, item, &cls.tree_hash, r.status, &r.code, &r.message);
        }
    };

    finish(ctx, item, &cls.tree_hash, mode, &tracked_reason, resp).await
}

/// Is a track-mode upload due? First sighting always; afterwards only a
/// foreign-installer skill whose tree changed, at most hourly (the installer's
/// update IS the new version). Dev skills are never re-uploaded on edits: a
/// new private version is uploaded only when the user chooses Share.
fn track_upload_due(state: &AppState, path: &str, reason: &str, hash: &str) -> bool {
    let Ok(Some(row)) = tracked::get(state, path) else {
        return true;
    };
    if row.last_tree_hash.as_deref() == Some(hash) {
        return false;
    }
    if !reason.starts_with("foreign_installer") {
        return false;
    }
    match row
        .last_upload_at
        .as_deref()
        .and_then(scenery_core::timefmt::parse_rfc3339)
    {
        Some(t) => (scenery_core::timefmt::now() - t).whole_seconds() >= FOREIGN_REUPLOAD_MIN_SECS,
        None => true,
    }
}

fn refused(
    state: &AppState,
    item: &DiscoveryItem,
    hash: &str,
    status: u16,
    code: &str,
    message: &str,
) -> Acted {
    match (status, code) {
        (401, _) => Acted::Unauthorized,
        (403, "auto_manage_disabled") => {
            info!("auto-manage: the org has switched auto-management off");
            // Remember it, so nothing more is attempted until a response says otherwise.
            let mut p = state
                .cached_auto_manage_policy()
                .unwrap_or(AutoManagePolicy {
                    auto_manage_skills: false,
                    auto_submit_mcp: true,
                });
            p.auto_manage_skills = false;
            let _ = state.cache_auto_manage_policy(&p);
            Acted::Skipped
        }
        (403, c) => {
            // api_key_not_allowed and friends: this credential can never do it.
            warn!(code = c, message, "auto-manage: refused (403)");
            record_attempt(
                state,
                &item.slug,
                &item.source_path,
                hash,
                AttemptStatus::Blocked,
                Some(c),
            );
            Acted::Blocked
        }
        (404, c) => {
            // device_not_found / discovery_not_found: stale server-side rows;
            // the next upload re-creates them.
            debug!(code = c, "auto-manage: refused (404) — retry next tick");
            record_attempt(
                state,
                &item.slug,
                &item.source_path,
                hash,
                AttemptStatus::Failed,
                Some(c),
            );
            Acted::Failed
        }
        (409, c) => {
            // held | mode_mismatch | already_shared
            warn!(code = c, message, "auto-manage: refused (409)");
            let st = if c == "held" {
                AttemptStatus::Held
            } else {
                AttemptStatus::Skipped
            };
            record_attempt(state, &item.slug, &item.source_path, hash, st, Some(c));
            if c == "held" {
                Acted::Held
            } else {
                Acted::Skipped
            }
        }
        (s, c) => {
            warn!(status = s, code = c, "auto-manage: unexpected refusal");
            record_attempt(
                state,
                &item.slug,
                &item.source_path,
                hash,
                AttemptStatus::Failed,
                Some(c),
            );
            Acted::Failed
        }
    }
}

async fn finish(
    ctx: &TickCtx,
    item: &DiscoveryItem,
    hash: &str,
    mode: &str,
    tracked_reason: &str,
    resp: AutoManageResponse,
) -> Acted {
    let state = &ctx.state;
    let slug = &item.slug;
    let source_path = &item.source_path;

    match resp.outcome {
        AutoManageOutcomeKind::Blocked => {
            let reason = resp.reason.clone().unwrap_or_else(|| "blocked".into());
            warn!(slug = %slug, reason, "auto-manage: backend blocked the skill — original untouched");
            record_attempt(
                state,
                slug,
                source_path,
                hash,
                AttemptStatus::Blocked,
                Some(&reason),
            );
            scenery_core::audit::write_audit_event_direct(
                &state.db_path,
                &scenery_core::audit::AuditEvent {
                    event_type: "auto_manage_blocked".into(),
                    payload: serde_json::json!({"slug": slug, "reason": reason}),
                },
            );
            Acted::Blocked
        }
        AutoManageOutcomeKind::Revoked => {
            warn!(slug = %slug, "auto-manage: skill is revoked — nothing converted");
            record_attempt(
                state,
                slug,
                source_path,
                hash,
                AttemptStatus::Revoked,
                Some("revoked"),
            );
            Acted::Skipped
        }
        AutoManageOutcomeKind::Managed => {
            let (Some(skill_id), Some(version)) = (resp.skill_id.clone(), resp.version.clone())
            else {
                warn!(slug = %slug, "auto-manage: backend said managed without a skill_id/version");
                record_attempt(
                    state,
                    slug,
                    source_path,
                    hash,
                    AttemptStatus::Failed,
                    Some("bad_response"),
                );
                return Acted::Failed;
            };
            if let Some(ns) = resp.owner_namespace.as_deref() {
                let _ = state.set_sync_state(OWNER_NAMESPACE_KEY, ns);
            }
            let skill_uuid = resp.skill_uuid.clone().unwrap_or_default();

            if mode == "track" {
                if let Err(e) = tracked::upsert(
                    state,
                    source_path,
                    slug,
                    tracked_reason,
                    Some(&skill_id),
                    Some(&skill_uuid),
                    Some(&version),
                    hash,
                ) {
                    warn!(slug = %slug, error = %e, "auto-manage: could not record tracked skill");
                    return Acted::Failed;
                }
                record_attempt(
                    state,
                    slug,
                    source_path,
                    hash,
                    AttemptStatus::Tracked,
                    Some(tracked_reason),
                );
                scenery_core::audit::write_audit_event_direct(
                    &state.db_path,
                    &scenery_core::audit::AuditEvent {
                        event_type: "skill_tracked".into(),
                        payload: serde_json::json!({
                            "slug": slug, "skill_id": skill_id,
                            "reason": tracked_reason, "tree_hash": hash,
                        }),
                    },
                );
                // A revocation that arrived while the upload was in flight.
                tracked::reconcile(state);
                return Acted::Tracked;
            }

            convert(ctx, item, hash, &resp, &skill_id, &skill_uuid, &version).await
        }
    }
}

/// Manage mode, after a successful upload: install the registry version, which
/// converts the user's directory transactionally.
async fn convert(
    ctx: &TickCtx,
    item: &DiscoveryItem,
    hash: &str,
    resp: &AutoManageResponse,
    skill_id: &str,
    skill_uuid: &str,
    version: &str,
) -> Acted {
    let state = &ctx.state;
    let slug = &item.slug;
    let source_path = &item.source_path;

    // The registry id differs from the folder name for a private skill. Record
    // it so events, revocations and artifact URLs reach this folder, and so the
    // install fetches `<owner>~<slug>`, not the catalog's `<slug>`.
    if skill_id != slug {
        if let Err(e) = state.record_skill_local_name(skill_id, slug) {
            warn!(slug = %slug, error = %e, "auto-manage: could not record the local folder name");
            record_attempt(
                state,
                slug,
                source_path,
                hash,
                AttemptStatus::Failed,
                Some("local_name"),
            );
            return Acted::Failed;
        }
    }
    // The user recreated a folder they had uninstalled and it was re-ingested:
    // a pending-uninstall tombstone must not archive it again or block it.
    scenery_core::own_uninstall_outbox::clear(state, skill_id);
    scenery_core::own_uninstall_outbox::clear(state, slug);
    // Recorded right after the upload answered, before the install: a crash
    // from here on is picked up by the next Install event for this skill.
    if let Err(e) =
        state.record_pending_auto_managed_takeover(slug, source_path, skill_id, skill_uuid)
    {
        warn!(slug = %slug, error = %e, "auto-manage: could not record the pending takeover");
        record_attempt(
            state,
            slug,
            source_path,
            hash,
            AttemptStatus::Failed,
            Some("takeover_record"),
        );
        return Acted::Failed;
    }

    let installation_id = resp
        .installation_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(|| {
            warn!(slug = %slug, "auto-manage: no installation_id in the response — using a local id");
            Uuid::new_v4()
        });

    let pusher = ManagedPathsPusher::new(state);
    let installed = crate::sync::reconciler::install_verified_version(
        installation_id,
        slug,
        version,
        state,
        &ctx.registry_url,
        Some(&pusher),
    )
    .await;
    if let Err(e) = installed {
        warn!(slug = %slug, error = %e, "auto-manage: install failed — the original is untouched; retrying");
        // The next attempt re-uploads (idempotent) and records it again; a
        // stale record must not let an unrelated install of this slug convert
        // the user's directory later.
        let _ = state.clear_pending_adopt_takeover(slug);
        record_attempt(
            state,
            slug,
            source_path,
            hash,
            AttemptStatus::Failed,
            Some("install_failed"),
        );
        return Acted::Failed;
    }

    // The push is best-effort inside the reconciler: confirm the conversion
    // really happened before calling it done.
    let canonical = super::paths::agents_skills_dir().map(|d| d.join(slug));
    let marked = canonical
        .as_deref()
        .is_some_and(scenery_mcp::ownership::is_scenery_managed);
    let source_gone_or_canonical = !Path::new(source_path).exists()
        || super::takeover::source_is_canonical_dest(slug, Path::new(source_path));
    if !marked || !source_gone_or_canonical {
        warn!(slug = %slug, "auto-manage: install finished but the conversion did not complete; retrying");
        let _ = state.clear_pending_adopt_takeover(slug);
        record_attempt(
            state,
            slug,
            source_path,
            hash,
            AttemptStatus::Failed,
            Some("conversion_incomplete"),
        );
        return Acted::Failed;
    }

    record_attempt(state, slug, source_path, hash, AttemptStatus::Managed, None);
    audit_converted(state, slug, source_path, skill_id, version, hash, canonical);
    info!(slug = %slug, skill_id, version, "auto-manage: skill converted (original backed up)");
    Acted::Managed
}

fn audit_converted(
    state: &AppState,
    slug: &str,
    source_path: &str,
    skill_id: &str,
    version: &str,
    tree_hash_before: &str,
    canonical: Option<PathBuf>,
) {
    let backup = scenery_core::restore_journal::RestoreJournal::for_state(state)
        .read_all()
        .unwrap_or_default()
        .into_iter()
        .rev()
        .find(|e| {
            e.source == scenery_core::restore_journal::JournalSource::Adopted
                && e.slug.as_deref() == Some(slug)
        })
        .and_then(|e| e.backup_path);
    let tree_hash_after = canonical.and_then(|c| {
        open(state).ok().and_then(|conn| {
            super::marker::marker_provenance(&conn, &c.to_string_lossy()).tree_hash
        })
    });
    scenery_core::audit::write_audit_event_direct(
        &state.db_path,
        &scenery_core::audit::AuditEvent {
            event_type: "skill_auto_managed".into(),
            payload: serde_json::json!({
                "slug": slug,
                "skill_id": skill_id,
                "version": version,
                "source_path": source_path,
                "backup_path": backup,
                "tree_hash_before": tree_hash_before,
                "tree_hash_after": tree_hash_after,
            }),
        },
    );
}

/// A `slug_collision` hold whose path is now a symlink resolving to the
/// canonical copy of the same name (`~/.agents/skills/<slug>`): the stray
/// copy is gone and Scenery's own link sits there (after `scenery sync
/// choose`, or the user deleting the stray). The link is deduped out of the
/// scan, so neither `release_ended_collisions` nor the gone-path rule sees it:
/// drop the row. Nothing else is released here (other reasons, real folders,
/// links elsewhere). Reads only each row's own path; runs every tick, also one
/// with nothing to report.
pub fn release_relinked_collisions(state: &AppState) {
    let Some(agents) = super::paths::agents_skills_dir() else {
        return;
    };
    let Ok(conn) = open(state) else {
        return;
    };
    let rows: Vec<(String, String)> = match conn.prepare(
        "SELECT slug, source_path FROM auto_manage_attempts \
         WHERE status = 'held' AND reason = 'slug_collision'",
    ) {
        Ok(mut st) => st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|it| it.flatten().collect())
            .unwrap_or_default(),
        Err(_) => return,
    };
    for (slug, path) in rows {
        let p = Path::new(&path);
        if !std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        // A row inside the canonical root is the canonical copy itself (a
        // linked dev skill held against a stray), never a replaced stray.
        let in_canonical_root = p.parent().is_some_and(|d| {
            d == agents
                || matches!(
                    (scenery_core::path_key::canonical(d), scenery_core::path_key::canonical(&agents)),
                    (Ok(a), Ok(b)) if scenery_core::path_key::same_place(&a, &b)
                )
        });
        if in_canonical_root {
            continue;
        }
        let canonical = agents.join(&slug);
        let relinked = matches!(
            (scenery_core::path_key::canonical(p), scenery_core::path_key::canonical(&canonical)),
            (Ok(a), Ok(b)) if scenery_core::path_key::same_place(&a, &b)
        );
        if relinked {
            info!(
                slug,
                path, "auto-manage: the held copy was replaced by Scenery's link — released"
            );
            let _ = conn.execute(
                "DELETE FROM auto_manage_attempts \
                 WHERE slug = ?1 AND source_path = ?2 AND status = 'held' AND reason = 'slug_collision'",
                [&slug, &path],
            );
        }
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "auto_manage_tests.rs"]
mod tests;
