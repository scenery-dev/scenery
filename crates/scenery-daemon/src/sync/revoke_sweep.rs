//! Decides which redelivered revocations need their local teardown run again.
//!
//! The snapshot repeats the whole revocation list every 5 minutes. Tearing
//! each entry down is idempotent but not free (state.db opens, client config
//! and marketplace reads, one task per entry; 92 entries cost about 1600
//! database opens and 31 MB of reads per pass on a real device), and over an
//! unchanged home it finds nothing. So an entry is skipped only when BOTH hold:
//!
//! 1. its teardown finished without an error under the current sweep
//!    ([`applied`] is called per entry, after success; a failure leaves it due
//!    on every snapshot until it succeeds; a skill revoke also needs every
//!    folder of the revoked skill gone from the client skills roots, see
//!    `managed_paths::tracked::reappear`), and
//! 2. nothing it could be hiding in has changed since that sweep began: the
//!    stat fingerprint of the client skill roots (every level, links
//!    followed), the client configs, the plugin files, Scenery's skills dir
//!    and `managed-mcp.json` is the same, the revocation list is the same,
//!    and the sweep is under 6 hours old by the monotonic AND the wall clock
//!    (a sleeping machine stops the first, a clock set back or a long sleep
//!    shows in the second).
//!
//! The fingerprint of one entry is, on unix, path, mode, size, mtime ns,
//! ctime ns and inode; on Windows, path, attributes, size, last write and
//! change time (100 ns) and the volume serial plus 128-bit file id, read from
//! a handle opened for no access (`stat_text`); the Windows walk reads an
//! entry's own stat, its stat text, its drive and a plain folder's real path
//! through that one handle (`win::entry`), and falls back to the separate
//! calls whenever one step fails. A restored mtime does not hide
//! a change: the change time moves with it, and a file renamed over another
//! has a new inode or file id. Where that does not hold the walk counts as
//! changed on every pass (a filesystem other than NTFS or ReFS on Windows,
//! whose change time cannot be trusted; an entry that cannot be opened). The
//! first snapshot after the daemon starts always sweeps. Entries new to the
//! cache are always torn down. No file content is read.
//!
//! What the walk could not see is logged once per cause and root (`~`-masked)
//! and recorded in `sync_state` (`REVOKE_SWEEP_MODE_KEY`) for `scenery doctor`.
//!
//! One gap Unix does not have: on Windows a file's owner can set its change
//! time (`SetFileInformationByHandle`), so a deliberate same-size rewrite in
//! place that restores both the write time and the change time is not seen
//! until the sweep is older than [`MAX_SWEEP_AGE`] (6 hours). On Unix the
//! kernel sets ctime and no user can put it back.

use scenery_core::revocation::RevocationEntry;
use scenery_core::state::AppState;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// A sweep older than this runs again whatever the fingerprint says.
pub(super) const MAX_SWEEP_AGE: Duration = Duration::from_secs(6 * 60 * 60);

/// Wall clock running this far ahead of the monotonic clock means the machine
/// slept (the monotonic clock stops in sleep): sweep again on wake.
const SLEEP_JUMP: Duration = Duration::from_secs(10 * 60);

/// Deepest folder level and most entries the fingerprint will visit.
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 100_000;
/// The walk gives up after this long and counts as "changed".
pub(super) const MAX_WALK: Duration = Duration::from_secs(2);

#[cfg(windows)]
#[path = "revoke_sweep_win.rs"]
pub(crate) mod win;

struct Sweep {
    generation: u64,
    /// One digest per watched root: a difference names where it changed.
    world: Vec<(String, String)>,
    mono: Instant,
    wall: SystemTime,
    applied: HashSet<String>,
}

fn last_sweeps() -> &'static Mutex<HashMap<PathBuf, Sweep>> {
    static LAST: OnceLock<Mutex<HashMap<PathBuf, Sweep>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Only one fingerprint walk per state at a time. A walk stuck on a dead
/// mount keeps its thread (a blocking syscall cannot be cancelled); without
/// this every pass would start another thread. The slot is released when the
/// walk really ends, however late.
fn walking() -> &'static Mutex<HashSet<PathBuf>> {
    static W: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(super) struct WalkSlot(PathBuf);

impl Drop for WalkSlot {
    fn drop(&mut self) {
        if let Ok(mut w) = walking().lock() {
            w.remove(&self.0);
        }
    }
}

fn try_begin_walk(key: &Path) -> Option<WalkSlot> {
    let mut w = walking().lock().ok()?;
    if w.insert(key.to_path_buf()) {
        Some(WalkSlot(key.to_path_buf()))
    } else {
        None
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// What one snapshot must tear down.
pub(super) struct Plan {
    /// Per entry, in order: run its teardown now.
    pub due: Vec<bool>,
    /// Pass to [`applied`] so a result is filed under this sweep only.
    pub generation: u64,
    /// Why every entry is due (a new sweep began), or `None` when only the
    /// entries not yet applied are. For the per-pass log line.
    pub new_sweep: Option<String>,
}

impl Plan {
    /// Every entry due, filed under no sweep (nothing is recorded as applied).
    pub(super) fn all_due(n: usize, why: &str) -> Plan {
        Plan {
            due: vec![true; n],
            generation: 0,
            new_sweep: Some(why.to_string()),
        }
    }
}

fn entry_id(artifact_type: &str, key: &str, version: Option<&str>) -> String {
    format!(
        "{artifact_type}\u{1f}{key}\u{1f}{}",
        version.unwrap_or("").trim()
    )
}

/// Which of `entries` need a teardown. `seen[i]` is "already in the local
/// cache"; an entry that is not is always due. Call once per snapshot, before
/// the teardown starts (a change the teardown itself makes then shows as a
/// difference next time and costs one more sweep, never a missed one).
pub(super) fn plan(state: &AppState, entries: &[RevocationEntry], seen: &[bool]) -> Plan {
    plan_at(
        state,
        entries,
        seen,
        Instant::now(),
        SystemTime::now(),
        MAX_SWEEP_AGE,
    )
}

pub(super) fn plan_at(
    state: &AppState,
    entries: &[RevocationEntry],
    seen: &[bool],
    mono: Instant,
    wall: SystemTime,
    max_age: Duration,
) -> Plan {
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let slot = try_begin_walk(state.db_path.as_std_path());
    if slot.is_none() {
        // The last walk is still running (a stuck mount): count as changed.
        return Plan::all_due(entries.len(), "previous fingerprint walk still running");
    }
    let (world, unseen) = walk_world(state.root_dir.as_std_path(), MAX_ENTRIES, MAX_WALK);
    record_unseen(state, &unseen);
    let all_due = |why: String| Plan {
        due: vec![true; entries.len()],
        generation,
        new_sweep: Some(why),
    };
    let Ok(mut map) = last_sweeps().lock() else {
        return all_due("lock poisoned".into());
    };
    let key = state.db_path.as_std_path().to_path_buf();
    if let Some(prev) = map.get_mut(&key) {
        let verdict = still_valid(prev, &world, mono, wall, max_age);
        if verdict.is_none() {
            let ids: Vec<String> = entries
                .iter()
                .map(|e| entry_id(&e.artifact_type, &e.artifact_key, e.version.as_deref()))
                .collect();
            // An entry that left the list (lifted) is forgotten: if it comes
            // back it may have been reinstalled meanwhile, so it runs again.
            let listed: HashSet<&String> = ids.iter().collect();
            prev.applied.retain(|id| listed.contains(id));
            let due = ids
                .iter()
                .enumerate()
                .map(|(i, id)| !seen.get(i).copied().unwrap_or(false) || !prev.applied.contains(id))
                .collect();
            return Plan {
                due,
                generation: prev.generation,
                new_sweep: None,
            };
        }
        let why = verdict.unwrap_or_default();
        map.insert(
            key,
            Sweep {
                generation,
                world,
                mono,
                wall,
                applied: HashSet::new(),
            },
        );
        return all_due(why);
    }
    map.insert(
        key,
        Sweep {
            generation,
            world,
            mono,
            wall,
            applied: HashSet::new(),
        },
    );
    all_due("first sweep since start".into())
}

/// `None` while the sweep still holds; otherwise why it does not.
fn still_valid(
    prev: &Sweep,
    world: &[(String, String)],
    mono: Instant,
    wall: SystemTime,
    max_age: Duration,
) -> Option<String> {
    if prev.world != world {
        let first = prev
            .world
            .iter()
            .zip(world)
            .find(|(a, b)| a != b)
            .map(|(_, b)| b.0.clone())
            .unwrap_or_else(|| "list of watched folders".into());
        return Some(format!("changed: {first}"));
    }
    let mono_el = mono.saturating_duration_since(prev.mono);
    // A wall clock set back is an error: treat it as a change.
    let Ok(wall_el) = wall.duration_since(prev.wall) else {
        return Some("wall clock went back".into());
    };
    if mono_el >= max_age || wall_el >= max_age {
        return Some("6 hours".into());
    }
    if wall_el > mono_el + SLEEP_JUMP {
        return Some("woke from sleep".into());
    }
    None
}

/// File `entry` as applied under sweep `generation`, once its teardown has
/// finished without an error. A result for an older sweep, or generation 0
/// (a live event, which has no plan), is dropped: the next snapshot decides.
pub(super) fn applied(
    state: &AppState,
    generation: u64,
    artifact_type: &str,
    key: &str,
    version: Option<&str>,
) {
    // A skill revoke is applied only once no folder of the revoked skill is
    // left in any client skills root (a copy put back after the teardown
    // keeps it due on every snapshot until it is gone). Stat and a few
    // queries, only after a teardown ran.
    if artifact_type == "skill" {
        match crate::managed_paths::tracked::reappear::present(state, key) {
            Ok(left) if left.is_empty() => {}
            Ok(left) => {
                // A folder already reported as held (it holds an online-only
                // file and cannot be moved) stays due, quietly.
                let db = state.db_path.as_std_path();
                if left
                    .iter()
                    .all(|p| crate::managed_paths::reparse_hold::recorded(db, p).is_some())
                {
                    tracing::debug!(skill_id = key, left = left.len(), "revocation sweep: the revoked skill's held folder is still there; not applied");
                } else {
                    tracing::warn!(
                        skill_id = key,
                        left = left.len(),
                        "revocation sweep: the revoked skill is still in a client folder; not applied"
                    );
                }
                return;
            }
            Err(e) => {
                tracing::warn!(skill_id = key, error = %e, "revocation sweep: cannot check the client folders; not applied");
                return;
            }
        }
    }
    let Ok(mut map) = last_sweeps().lock() else {
        return;
    };
    if let Some(s) = map.get_mut(state.db_path.as_std_path()) {
        if s.generation == generation && generation != 0 {
            s.applied.insert(entry_id(artifact_type, key, version));
        }
    }
}

/// Where a revoked artifact can still be: `(path, every level)`. Skill roots
/// and the plugin store are walked whole; the other client folders list one
/// level (their configs sit at the top).
fn watched(root_dir: &Path) -> Vec<(PathBuf, bool)> {
    let mut out: Vec<(PathBuf, bool)> = vec![
        (root_dir.join("skills"), true),
        (root_dir.join("managed-mcp.json"), false),
    ];
    let Some(home) = watch_home() else {
        return out;
    };
    out.push((home.join(".claude.json"), false));
    for (d, deep) in [
        (".claude", false),
        (".claude/skills", true),
        // The plugin store holds tens of thousands of files of other
        // marketplaces (never Scenery's to remove): list its top level and
        // walk only the folders Scenery writes into.
        (".claude/plugins", false),
        (".claude/plugins/marketplaces/scenery", true),
        (".claude/plugins/cache/scenery", true),
        (".claude/plugins/synced", true),
        (".claude/plugins/store", true),
        (".agents", false),
        (".agents/skills", true),
        (".pi/agent/skills", true),
        (".cursor", false),
        (".codeium/windsurf", false),
        (".gemini", false),
        (".gemini/config", false),
        (".gemini/antigravity", false),
        (".codex", false),
        (".config/Claude", false),
        (".config/Code/User", false),
        ("Library/Application Support/Claude", false),
        ("Library/Application Support/Code/User", false),
    ] {
        out.push((home.join(d), deep));
    }
    for r in crate::managed_paths::discoveries::extra_roots() {
        out.push((r, true));
    }
    out
}

/// The home folder the fingerprint watches.
fn watch_home() -> Option<PathBuf> {
    scenery_core::home::home_dir()
}

/// One `(path, digest)` per watched root. When the walk could not see
/// everything (see [`Unseen`]), a final `("walk limit", <unique>)` item is
/// added: the result never equals an earlier one, so the caller sweeps
/// everything (a root checked after the limit could hide an edit).
#[cfg(all(test, unix))]
pub(super) fn world_digests(root_dir: &Path) -> Vec<(String, String)> {
    world_digests_with(root_dir, MAX_ENTRIES, MAX_WALK)
}

#[cfg(test)]
pub(super) fn world_digests_with(
    root_dir: &Path,
    max_entries: usize,
    max_time: Duration,
) -> Vec<(String, String)> {
    walk_world(root_dir, max_entries, max_time).0
}

/// Why the walk could not see a part of a root. Any of them makes every
/// pass a full sweep (a false "changed" costs work, never a missed revoke).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Unseen {
    WalkLimit,
    RefusedLink,
    OtherDrive,
    NoChangeTime,
    Unreadable,
}

impl Unseen {
    /// Plain words for the log and for `scenery doctor`.
    pub(super) fn words(self) -> &'static str {
        match self {
            Unseen::WalkLimit => "too many files to check in time",
            Unseen::RefusedLink => "a link points outside the checked folders",
            Unseen::OtherDrive => "a folder is on another drive",
            Unseen::NoChangeTime => "the drive keeps no change time",
            Unseen::Unreadable => "a file or folder could not be read",
        }
    }
}

/// What the walk could not see, by cause and root.
type UnseenSet = BTreeSet<(Unseen, PathBuf)>;

/// How one watched root is folded in (`Walk::visit`).
type Visit = fn(&mut Walk, &mut Sha256, &Path, bool, usize);

/// The digests, and what could not be seen in which root.
fn walk_world(
    root_dir: &Path,
    max_entries: usize,
    max_time: Duration,
) -> (Vec<(String, String)>, UnseenSet) {
    #[cfg(unix)]
    let visit: Visit = Walk::visit;
    #[cfg(windows)]
    let visit: Visit = Walk::visit_one_handle;
    walk_world_by(root_dir, max_entries, max_time, visit)
}

fn walk_world_by(
    root_dir: &Path,
    max_entries: usize,
    max_time: Duration,
    visit: Visit,
) -> (Vec<(String, String)>, UnseenSet) {
    let roots = watched(root_dir);
    let mut walk = Walk {
        visited: HashSet::new(),
        budget: max_entries,
        deadline: Instant::now() + max_time,
        unseen: BTreeSet::new(),
        root: PathBuf::new(),
        error_logged: false,
        homes: watch_home()
            .map(|h| {
                let real = scenery_core::path_key::canonical(&h).unwrap_or_else(|_| h.clone());
                vec![h, real]
            })
            .unwrap_or_default(),
        base_dev: None,
    };
    let mut out = Vec::new();
    for (p, deep) in &roots {
        let mut h = Sha256::new();
        walk.root = p.clone();
        walk.error_logged = false;
        walk.base_dev = device_of(p);
        match fs_sees_rewrites(p) {
            Ok(true) => {}
            Ok(false) => {
                // Its change time cannot be trusted: unseen, so changed.
                walk.miss(Unseen::NoChangeTime);
                h.update(b"\0no-change-time\0");
            }
            Err(e) => {
                // It exists but its drive cannot be asked: unseen.
                walk.log_error(&e);
                walk.miss(Unseen::Unreadable);
                h.update(b"\0unreadable-root\0");
            }
        }
        visit(&mut walk, &mut h, p, *deep, 0);
        out.push((p.display().to_string(), hex::encode(h.finalize())));
    }
    if !walk.unseen.is_empty() {
        log_unseen(&walk.unseen);
        out.push((
            "walk limit".to_string(),
            GENERATION.fetch_add(1, Ordering::Relaxed).to_string(),
        ));
    }
    (out, walk.unseen)
}

/// Warns once per process for each cause and root, path `~`-masked.
fn log_unseen(unseen: &UnseenSet) {
    static LOGGED: OnceLock<Mutex<HashSet<(Unseen, PathBuf)>>> = OnceLock::new();
    let Ok(mut logged) = LOGGED.get_or_init(|| Mutex::new(HashSet::new())).lock() else {
        return;
    };
    for (why, root) in unseen {
        if logged.insert((*why, root.clone())) {
            tracing::warn!(
                cause = why.words(),
                root = %crate::managed_paths::mcp_discovery::mask_home_dir(&root.display().to_string()),
                "revocation sweep: part of a watched folder cannot be checked for changes, so every revocation is torn down again on each pass"
            );
        }
    }
}

/// Records in `sync_state` how the sweep's change check runs, for
/// `scenery doctor`: `{"causes": [], "roots": 0}` when every watched folder
/// was seen, else the causes and how many roots. Written only when it
/// changes (no time in it, so an unchanged state writes nothing).
fn record_unseen(state: &AppState, unseen: &UnseenSet) {
    let causes: BTreeSet<&str> = unseen.iter().map(|(w, _)| w.words()).collect();
    let roots: HashSet<&PathBuf> = unseen.iter().map(|(_, r)| r).collect();
    let value = serde_json::json!({"causes": causes, "roots": roots.len()}).to_string();
    store_mode(state, Some(value));
}

fn store_mode(state: &AppState, value: Option<String>) {
    static LAST: OnceLock<Mutex<HashMap<PathBuf, Option<String>>>> = OnceLock::new();
    let Ok(mut last) = LAST.get_or_init(|| Mutex::new(HashMap::new())).lock() else {
        return;
    };
    let key = state.db_path.as_std_path().to_path_buf();
    if last.get(&key) == Some(&value) {
        return;
    }
    let done = match &value {
        Some(v) => state.set_sync_state(super::REVOKE_SWEEP_MODE_KEY, v),
        None => state.delete_sync_state(super::REVOKE_SWEEP_MODE_KEY),
    };
    match done {
        Ok(()) => {
            last.insert(key, value);
        }
        Err(e) => tracing::debug!(error = %e, "revocation sweep: could not record its mode"),
    }
}

#[cfg(unix)]
fn device_of(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(p).ok().map(|m| m.dev())
}

/// The volume serial number of `p` itself (a link is not followed).
#[cfg(windows)]
fn device_of(p: &Path) -> Option<u64> {
    win::volume_of(p)
}

/// Whether the filesystem holding `p` keeps a change time a rewrite cannot
/// put back (always on unix: ctime is set by the kernel).
#[cfg(unix)]
fn fs_sees_rewrites(_p: &Path) -> Result<bool, String> {
    Ok(true)
}

#[cfg(windows)]
fn fs_sees_rewrites(p: &Path) -> Result<bool, String> {
    win::fs_sees_rewrites(p)
}

/// The Windows walk's file system calls that open a handle (each is one
/// `CreateFileW` through every file system filter), counted in tests.
#[cfg(windows)]
fn lstat(p: &Path) -> std::io::Result<std::fs::Metadata> {
    count_open();
    std::fs::symlink_metadata(p)
}

#[cfg(windows)]
fn stat(p: &Path) -> std::io::Result<std::fs::Metadata> {
    count_open();
    std::fs::metadata(p)
}

#[cfg(windows)]
fn canon(p: &Path) -> std::io::Result<PathBuf> {
    count_open();
    scenery_core::path_key::canonical(p)
}

#[cfg(windows)]
fn list(p: &Path) -> std::io::Result<std::fs::ReadDir> {
    count_list();
    std::fs::read_dir(p)
}

#[cfg(all(test, windows))]
thread_local! {
    /// Handle opens and folder listings of the walk on this thread.
    static OPENS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(windows)]
#[inline]
fn count_open() {
    #[cfg(all(test, windows))]
    OPENS.with(|c| c.set((c.get().0 + 1, c.get().1)));
}

#[cfg(windows)]
#[inline]
fn count_list() {
    #[cfg(all(test, windows))]
    OPENS.with(|c| c.set((c.get().0, c.get().1 + 1)));
}

/// Test hook: `(handle opens, folder listings)` of the walk on this thread
/// since the last call, then reset.
#[cfg(all(test, windows))]
pub(super) fn take_opens_for_test() -> (u64, u64) {
    OPENS.with(|c| c.replace((0, 0)))
}

struct Walk {
    /// Real paths of folders already listed (loop and duplicate guard).
    visited: HashSet<PathBuf>,
    budget: usize,
    deadline: Instant,
    /// What could not be seen, per root: the digests are incomplete.
    unseen: UnseenSet,
    /// The watched root being walked.
    root: PathBuf,
    /// The first query error of this root was logged.
    error_logged: bool,
    /// The home folder, raw and canonical.
    homes: Vec<PathBuf>,
    /// Device of the current root: a folder on another one (a network mount)
    /// is not listed.
    base_dev: Option<u64>,
}

impl Walk {
    /// Counts part of the current root as unseen (changed on every pass).
    fn miss(&mut self, why: Unseen) {
        self.unseen.insert((why, self.root.clone()));
    }

    /// The first failed query of a root, at debug, with the system's code.
    fn log_error(&mut self, e: &str) {
        if !self.error_logged {
            self.error_logged = true;
            tracing::debug!(
                root = %crate::managed_paths::mcp_discovery::mask_home_dir(&self.root.display().to_string()),
                error = e,
                "revocation sweep: a stat failed"
            );
        }
    }

    /// Folds `p` into `h`: its own stat, and when it is a link also its
    /// target's; a folder (or a link to one) is listed, to every level when
    /// `deep`. Stat only. On Windows this is the reference the one-handle
    /// walk ([`Walk::visit_one_handle`]) is tested against.
    #[cfg(any(unix, test))]
    fn visit(&mut self, h: &mut Sha256, p: &Path, deep: bool, depth: usize) {
        h.update(p.as_os_str().as_encoded_bytes());
        let Ok(own) = std::fs::symlink_metadata(p) else {
            h.update(b"\0absent\0");
            return;
        };
        self.fold_stat(h, p, &own, true);
        let linked = own.file_type().is_symlink();
        let mut is_dir = own.is_dir();
        // Resolved only for a link or a folder (a plain file needs none: one
        // syscall less per entry, the walk's main cost on Windows), and at
        // most once per entry.
        let mut real: Option<PathBuf> = None;
        let mut resolve = || {
            real.get_or_insert_with(|| {
                scenery_core::path_key::canonical(p).unwrap_or_else(|_| p.to_path_buf())
            })
            .clone()
        };
        if linked {
            // Never follow a link up to `/`, the home folder or another
            // ancestor of a watched root (it would drag in the machine), nor
            // onto another filesystem (a network mount).
            if self.refuses_link(&resolve()) {
                // Unseen content: count as changed on every pass.
                self.miss(Unseen::RefusedLink);
                h.update(b"\0refused\0");
                return;
            }
            match std::fs::metadata(p) {
                Ok(target) => {
                    h.update(b"\0->");
                    self.fold_stat(h, p, &target, false);
                    is_dir = target.is_dir();
                }
                Err(_) => {
                    h.update(b"\0dangling\0");
                    return;
                }
            }
        }
        h.update([0]);
        if !is_dir {
            return;
        }
        // A real folder that is a mount point of another filesystem.
        if depth > 0 && self.base_dev.is_some() && device_of(p) != self.base_dev {
            self.miss(Unseen::OtherDrive);
            h.update(b"\0other-fs\0");
            return;
        }
        if !self.visited.insert(resolve()) {
            return;
        }
        if depth >= MAX_DEPTH {
            h.update(b"\0depth\0");
            return;
        }
        let Ok(rd) = std::fs::read_dir(p) else {
            return;
        };
        let mut kids: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        kids.sort();
        for k in kids {
            if self.budget == 0 || Instant::now() >= self.deadline {
                self.miss(Unseen::WalkLimit);
                h.update(b"\0cap\0");
                return;
            }
            self.budget -= 1;
            if deep {
                self.visit(h, &k, true, depth + 1);
            } else {
                self.stat_only(h, &k);
            }
        }
    }

    /// Folds one stat of `p`: its own (`own`, `m` from `symlink_metadata`)
    /// or, for a link, its target's (`m` from `metadata`). One that could
    /// not be read is unseen: counted as changed.
    #[cfg(any(unix, test))]
    fn fold_stat(&mut self, h: &mut Sha256, p: &Path, m: &std::fs::Metadata, own: bool) {
        match stat_text(p, m, own) {
            Ok(text) => h.update(text.as_bytes()),
            Err(e) => {
                self.log_error(&e);
                self.miss(Unseen::Unreadable);
                h.update(UNREADABLE.as_bytes());
            }
        }
    }

    /// A link is not followed onto `/`, the home folder or an ancestor of it
    /// (it would drag in the machine), nor onto another filesystem (a second
    /// volume or a network mount). The caller counts a refusal as "changed".
    fn refuses_link(&self, real: &Path) -> bool {
        // `Path::starts_with` kept beside the path_key form: `real` may be the
        // raw path when it could not be resolved, and path_key answers false
        // for a `..` there, which must never let a link through.
        self.homes
            .iter()
            .any(|h| h.starts_with(real) || scenery_core::path_key::starts_with(h, real))
            || (self.base_dev.is_some() && device_of(real) != self.base_dev)
    }

    /// One entry of a one-level folder: its stat, and its target's when a link.
    #[cfg(any(unix, test))]
    fn stat_only(&mut self, h: &mut Sha256, k: &Path) {
        h.update(k.as_os_str().as_encoded_bytes());
        match std::fs::symlink_metadata(k) {
            Err(_) => h.update(b"\0absent\0"),
            Ok(m) => {
                self.fold_stat(h, k, &m, true);
                if m.file_type().is_symlink() {
                    let real =
                        scenery_core::path_key::canonical(k).unwrap_or_else(|_| k.to_path_buf());
                    if self.refuses_link(&real) {
                        // Unseen content: count as changed on every pass.
                        self.miss(Unseen::RefusedLink);
                        h.update(b"\0refused");
                    } else {
                        match std::fs::metadata(k) {
                            Ok(t) => self.fold_stat(h, k, &t, false),
                            Err(_) => h.update(b"\0dangling"),
                        }
                    }
                }
            }
        }
        h.update([0]);
    }
}

/// One entry as the Windows walk folds it.
#[cfg(windows)]
struct Facts {
    is_symlink: bool,
    is_dir: bool,
    /// The stat text, or why it could not be read.
    text: Result<String, String>,
    /// `device_of(p)` when it was read from the same handle (the entry's own,
    /// opened as `win::volume_of` opens it); `None`: ask `device_of`.
    volume: Option<Option<u64>>,
    /// `canonical(p)` when it was read from the same handle (a plain folder);
    /// `None`: ask `canonical`.
    real: Option<PathBuf>,
}

/// `p`'s own entry: from one handle (`win::entry`), else exactly as the
/// reference reads it (`symlink_metadata`, then `stat_text`). `None`: absent.
#[cfg(windows)]
fn own_facts(p: &Path, want_real: bool) -> Option<Facts> {
    if let Some(e) = win::entry(p, true, want_real) {
        return Some(Facts {
            is_symlink: e.is_symlink,
            is_dir: e.is_dir,
            text: Ok(text_of(&e.info, e.len)),
            volume: Some(Some(e.info.volume)),
            real: e.final_path.map(|f| scenery_core::path_key::normalize(&f)),
        });
    }
    let m = lstat(p).ok()?;
    Some(Facts {
        is_symlink: m.file_type().is_symlink(),
        is_dir: m.is_dir(),
        text: stat_text(p, &m, true),
        volume: None,
        real: None,
    })
}

/// A link's followed target: `(is_dir, stat text)` from one handle, else as
/// the reference reads it (`metadata`, then `stat_text`). `None`: dangling.
#[cfg(windows)]
fn target_facts(p: &Path) -> Option<(bool, Result<String, String>)> {
    if let Some(e) = win::entry(p, false, false) {
        return Some((e.is_dir, Ok(text_of(&e.info, e.len))));
    }
    let t = stat(p).ok()?;
    Some((t.is_dir(), stat_text(p, &t, false)))
}

/// The Windows walk: [`Walk::visit`] and [`Walk::stat_only`] step for step,
/// with each entry's own stat, its stat text, its drive and (for a plain
/// folder) its real path read through one handle, and a link's target
/// through one more. A link's real path and the drive checks of its target
/// are still made with their own calls, at the same points.
#[cfg(windows)]
impl Walk {
    fn fold_text(&mut self, h: &mut Sha256, text: Result<String, String>) {
        match text {
            Ok(text) => h.update(text.as_bytes()),
            Err(e) => {
                self.log_error(&e);
                self.miss(Unseen::Unreadable);
                h.update(UNREADABLE.as_bytes());
            }
        }
    }

    fn visit_one_handle(&mut self, h: &mut Sha256, p: &Path, deep: bool, depth: usize) {
        h.update(p.as_os_str().as_encoded_bytes());
        let Some(own) = own_facts(p, true) else {
            h.update(b"\0absent\0");
            return;
        };
        let Facts {
            is_symlink: linked,
            is_dir: own_dir,
            text,
            volume,
            real,
        } = own;
        self.fold_text(h, text);
        let mut is_dir = own_dir;
        let mut real: Option<PathBuf> = real;
        let mut resolve = || {
            real.get_or_insert_with(|| canon(p).unwrap_or_else(|_| p.to_path_buf()))
                .clone()
        };
        if linked {
            if self.refuses_link(&resolve()) {
                self.miss(Unseen::RefusedLink);
                h.update(b"\0refused\0");
                return;
            }
            match target_facts(p) {
                Some((dir, text)) => {
                    h.update(b"\0->");
                    self.fold_text(h, text);
                    is_dir = dir;
                }
                None => {
                    h.update(b"\0dangling\0");
                    return;
                }
            }
        }
        h.update([0]);
        if !is_dir {
            return;
        }
        if depth > 0
            && self.base_dev.is_some()
            && volume.unwrap_or_else(|| device_of(p)) != self.base_dev
        {
            self.miss(Unseen::OtherDrive);
            h.update(b"\0other-fs\0");
            return;
        }
        if !self.visited.insert(resolve()) {
            return;
        }
        if depth >= MAX_DEPTH {
            h.update(b"\0depth\0");
            return;
        }
        let Ok(rd) = list(p) else {
            return;
        };
        let mut kids: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        kids.sort();
        for k in kids {
            if self.budget == 0 || Instant::now() >= self.deadline {
                self.miss(Unseen::WalkLimit);
                h.update(b"\0cap\0");
                return;
            }
            self.budget -= 1;
            if deep {
                self.visit_one_handle(h, &k, true, depth + 1);
            } else {
                self.stat_only_one_handle(h, &k);
            }
        }
    }

    fn stat_only_one_handle(&mut self, h: &mut Sha256, k: &Path) {
        h.update(k.as_os_str().as_encoded_bytes());
        match own_facts(k, false) {
            None => h.update(b"\0absent\0"),
            Some(own) => {
                self.fold_text(h, own.text);
                if own.is_symlink {
                    let real = canon(k).unwrap_or_else(|_| k.to_path_buf());
                    if self.refuses_link(&real) {
                        self.miss(Unseen::RefusedLink);
                        h.update(b"\0refused");
                    } else {
                        match target_facts(k) {
                            Some((_, text)) => self.fold_text(h, text),
                            None => h.update(b"\0dangling"),
                        }
                    }
                }
            }
        }
        h.update([0]);
    }
}

/// The stat text of `p` itself (`m` its own metadata): mode or attributes,
/// size, mtime, change time and inode or file id, read without opening any
/// content or following a reparse point. `None` when it cannot be read.
/// Also the change stamp of `reparse_hold`'s `copied` fingerprint.
pub(crate) fn change_stamp(p: &Path, m: &std::fs::Metadata) -> Option<String> {
    stat_text(p, m, true).ok()
}

/// What the fingerprint folds in for an entry it could not open.
const UNREADABLE: &str = "|unreadable";

#[cfg(unix)]
fn stat_text(_p: &Path, m: &std::fs::Metadata, _own: bool) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    Ok(format!(
        "|{:o}|{}|{}.{}|{}.{}|{}",
        m.mode(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
        m.ino()
    ))
}

/// Attributes, size, last write and change time (100 ns ticks), volume serial
/// and 128-bit file id, from a handle opened for no access.
///
/// `own` (`m` is `p`'s own metadata): `p` itself is opened, never what it
/// points to, whenever it is a reparse point (a link, a junction, or a cloud
/// or compressed placeholder, which is then not followed either). Not `own`
/// (`m` is a link's followed target): the open always follows `p` to the
/// final target, even when that target is itself a non-link reparse point
/// whose metadata carries the reparse bit, so the target's own times and id
/// are read, never the link's again. Opening with no access reads no data.
#[cfg(windows)]
fn stat_text(p: &Path, m: &std::fs::Metadata, own: bool) -> Result<String, String> {
    use std::os::windows::fs::MetadataExt;
    let i = win::query(p, opens_itself(m.file_attributes(), own))?;
    Ok(text_of(&i, m.len()))
}

/// The stat text of one entry: `|attributes|len|last write|change time|volume:file id`.
#[cfg(windows)]
fn text_of(i: &win::Info, len: u64) -> String {
    format!(
        "|{:x}|{}|{}|{}|{:x}:{:032x}",
        i.attributes, len, i.last_write, i.change_time, i.volume, i.file_id
    )
}

/// Whether the stat opens `p` itself (`FILE_FLAG_OPEN_REPARSE_POINT`): only
/// for `p`'s own metadata (`own`) when it is a reparse point. A link's
/// followed target is always opened as the target, even when the target's
/// attributes carry the reparse bit (a cloud or compressed placeholder).
#[cfg(windows)]
pub(super) fn opens_itself(attributes: u32, own: bool) -> bool {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    own && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Test hook: has this entry been filed as applied under the current sweep?
#[cfg(test)]
pub(super) fn is_applied(
    state: &AppState,
    key: &str,
    artifact_type: &str,
    version: Option<&str>,
) -> bool {
    last_sweeps()
        .lock()
        .map(|m| {
            m.get(state.db_path.as_std_path())
                .is_some_and(|s| s.applied.contains(&entry_id(artifact_type, key, version)))
        })
        .unwrap_or(false)
}

/// Test hook: does this state have a sweep on record (a plan was made)?
#[cfg(all(test, windows))]
pub(super) fn has_sweep(state: &AppState) -> bool {
    last_sweeps()
        .lock()
        .map(|m| m.contains_key(state.db_path.as_std_path()))
        .unwrap_or(false)
}

/// Test hook: the stat text the fingerprint folds in for `p` itself.
#[cfg(all(test, windows))]
pub(super) fn stat_text_for_test(p: &Path) -> String {
    let m = std::fs::symlink_metadata(p).expect("stat");
    stat_text(p, &m, true).expect("stat text")
}

/// Test hook: the walk's digests and what it could not see.
#[cfg(all(test, windows))]
pub(super) fn walk_world_for_test(
    root_dir: &Path,
) -> (Vec<(String, String)>, Vec<(Unseen, PathBuf)>) {
    let (d, u) = walk_world(root_dir, MAX_ENTRIES, MAX_WALK);
    (d, u.into_iter().collect())
}

/// Test hook: the walk as it was before the Windows one-handle stat
/// (`Walk::visit`), kept as the reference the Windows walk must equal.
#[cfg(all(test, windows))]
pub(super) fn walk_world_reference_for_test(
    root_dir: &Path,
) -> (Vec<(String, String)>, Vec<(Unseen, PathBuf)>) {
    let (d, u) = walk_world_by(root_dir, MAX_ENTRIES, MAX_WALK, Walk::visit);
    (d, u.into_iter().collect())
}

/// Test hook: take the walk slot, as a walk stuck on a dead mount would.
#[cfg(test)]
pub(super) fn hold_walk_for_test(state: &AppState) -> WalkSlot {
    try_begin_walk(state.db_path.as_std_path()).expect("walk slot is free")
}
