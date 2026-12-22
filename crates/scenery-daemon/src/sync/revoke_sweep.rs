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
//! a handle opened for no access (`stat_text`). A restored mtime does not hide
//! a change: the change time moves with it, and a file renamed over another
//! has a new inode or file id. Where that does not hold the walk counts as
//! changed on every pass (a filesystem other than NTFS or ReFS on Windows,
//! whose change time cannot be trusted; an entry that cannot be opened). The
//! first snapshot after the daemon starts always sweeps. Entries new to the
//! cache are always torn down. No file content is read.

use scenery_core::revocation::RevocationEntry;
use scenery_core::state::AppState;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
mod win;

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
    let world = world_digests(state.root_dir.as_std_path());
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
                tracing::warn!(
                    skill_id = key,
                    left = left.len(),
                    "revocation sweep: the revoked skill is still in a client folder; not applied"
                );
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
    if !test_home::is_set() {
        for r in crate::managed_paths::discoveries::extra_roots() {
            out.push((r, true));
        }
    }
    out
}

/// The home folder the fingerprint watches.
fn watch_home() -> Option<PathBuf> {
    test_home::get().or_else(dirs::home_dir)
}

/// Windows tests: `dirs::home_dir` reads the profile folder whatever `HOME`
/// says, so a test points the walk at a temp folder here instead (this
/// thread only; `plan` runs on the caller's thread). Off Windows and outside
/// tests this is always unset.
#[cfg(all(test, windows))]
pub(super) mod test_home {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static HOME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub(in crate::sync) fn set(p: Option<PathBuf>) {
        HOME.with(|h| *h.borrow_mut() = p);
    }

    pub(super) fn get() -> Option<PathBuf> {
        HOME.with(|h| h.borrow().clone())
    }

    pub(super) fn is_set() -> bool {
        HOME.with(|h| h.borrow().is_some())
    }
}

#[cfg(not(all(test, windows)))]
mod test_home {
    pub(super) fn get() -> Option<std::path::PathBuf> {
        None
    }

    pub(super) fn is_set() -> bool {
        false
    }
}

/// One `(path, digest)` per watched root. When the walk hit its entry or
/// time limit, a final `("walk limit", <unique>)` item is added: the result
/// never equals an earlier one, so the caller sweeps everything (a root
/// checked after the limit could hide an edit).
pub(super) fn world_digests(root_dir: &Path) -> Vec<(String, String)> {
    world_digests_with(root_dir, MAX_ENTRIES, MAX_WALK)
}

pub(super) fn world_digests_with(
    root_dir: &Path,
    max_entries: usize,
    max_time: Duration,
) -> Vec<(String, String)> {
    let roots = watched(root_dir);
    let mut walk = Walk {
        visited: HashSet::new(),
        budget: max_entries,
        deadline: Instant::now() + max_time,
        capped: false,
        homes: watch_home()
            .map(|h| {
                let real = std::fs::canonicalize(&h).unwrap_or_else(|_| h.clone());
                vec![h, real]
            })
            .unwrap_or_default(),
        base_dev: None,
    };
    let mut out = Vec::new();
    for (p, deep) in &roots {
        let mut h = Sha256::new();
        walk.base_dev = device_of(p);
        if !fs_sees_rewrites(p) {
            // Its change time cannot be trusted: unseen, so changed.
            walk.capped = true;
            h.update(b"\0no-change-time\0");
        }
        walk.visit(&mut h, p, *deep, 0);
        out.push((p.display().to_string(), hex::encode(h.finalize())));
    }
    if walk.capped {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "revocation sweep: the fingerprint walk hit its limit; sweeping every pass"
            );
        }
        out.push((
            "walk limit".to_string(),
            GENERATION.fetch_add(1, Ordering::Relaxed).to_string(),
        ));
    }
    out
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
fn fs_sees_rewrites(_p: &Path) -> bool {
    true
}

#[cfg(windows)]
fn fs_sees_rewrites(p: &Path) -> bool {
    win::fs_sees_rewrites(p)
}

struct Walk {
    /// Real paths of folders already listed (loop and duplicate guard).
    visited: HashSet<PathBuf>,
    budget: usize,
    deadline: Instant,
    /// A limit (entries or time) was hit: the digests are incomplete.
    capped: bool,
    /// The home folder, raw and canonical.
    homes: Vec<PathBuf>,
    /// Device of the current root: a folder on another one (a network mount)
    /// is not listed.
    base_dev: Option<u64>,
}

impl Walk {
    /// Folds `p` into `h`: its own stat, and when it is a link also its
    /// target's; a folder (or a link to one) is listed, to every level when
    /// `deep`. Stat only.
    fn visit(&mut self, h: &mut Sha256, p: &Path, deep: bool, depth: usize) {
        h.update(p.as_os_str().as_encoded_bytes());
        let Ok(own) = std::fs::symlink_metadata(p) else {
            h.update(b"\0absent\0");
            return;
        };
        self.fold_stat(h, p, &own);
        let linked = own.file_type().is_symlink();
        let mut is_dir = own.is_dir();
        // Resolved only for a link or a folder (a plain file needs none: one
        // syscall less per entry, the walk's main cost on Windows).
        let resolve = || std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if linked {
            let real = resolve();
            // Never follow a link up to `/`, the home folder or another
            // ancestor of a watched root (it would drag in the machine), nor
            // onto another filesystem (a network mount).
            if self.refuses_link(&real) {
                // Unseen content: count as changed on every pass.
                self.capped = true;
                h.update(b"\0refused\0");
                return;
            }
            match std::fs::metadata(p) {
                Ok(target) => {
                    h.update(b"\0->");
                    self.fold_stat(h, p, &target);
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
            self.capped = true;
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
                self.capped = true;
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

    /// Folds one stat of `p` (`m` is its own metadata or, for a link, its
    /// target's). One that could not be read is unseen: counted as changed.
    fn fold_stat(&mut self, h: &mut Sha256, p: &Path, m: &std::fs::Metadata) {
        let text = stat_text(p, m);
        if text == UNREADABLE {
            self.capped = true;
        }
        h.update(text.as_bytes());
    }

    /// A link is not followed onto `/`, the home folder or an ancestor of it
    /// (it would drag in the machine), nor onto another filesystem (a second
    /// volume or a network mount). The caller counts a refusal as "changed".
    fn refuses_link(&self, real: &Path) -> bool {
        self.homes.iter().any(|h| h.starts_with(real))
            || (self.base_dev.is_some() && device_of(real) != self.base_dev)
    }

    /// One entry of a one-level folder: its stat, and its target's when a link.
    fn stat_only(&mut self, h: &mut Sha256, k: &Path) {
        h.update(k.as_os_str().as_encoded_bytes());
        match std::fs::symlink_metadata(k) {
            Err(_) => h.update(b"\0absent\0"),
            Ok(m) => {
                self.fold_stat(h, k, &m);
                if m.file_type().is_symlink() {
                    let real = std::fs::canonicalize(k).unwrap_or_else(|_| k.to_path_buf());
                    if self.refuses_link(&real) {
                        // Unseen content: count as changed on every pass.
                        self.capped = true;
                        h.update(b"\0refused");
                    } else {
                        match std::fs::metadata(k) {
                            Ok(t) => self.fold_stat(h, k, &t),
                            Err(_) => h.update(b"\0dangling"),
                        }
                    }
                }
            }
        }
        h.update([0]);
    }
}

/// What `stat_text` gives for an entry it could not open.
const UNREADABLE: &str = "|unreadable";

#[cfg(unix)]
fn stat_text(_p: &Path, m: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "|{:o}|{}|{}.{}|{}.{}|{}",
        m.mode(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
        m.ino()
    )
}

/// Attributes, size, last write and change time (100 ns ticks), volume serial
/// and 128-bit file id, from a handle opened for no access: `p` itself when
/// `m` is a reparse point's own metadata (a link is never followed here),
/// else what `p` resolves to. `UNREADABLE` when it cannot be opened.
#[cfg(windows)]
fn stat_text(p: &Path, m: &std::fs::Metadata) -> String {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let own_link = m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    match win::query(p, own_link) {
        Some(i) => format!(
            "|{:x}|{}|{}|{}|{:x}:{:032x}",
            i.attributes,
            m.len(),
            i.last_write,
            i.change_time,
            i.volume,
            i.file_id
        ),
        None => UNREADABLE.to_string(),
    }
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

/// Test hook: the stat text the fingerprint folds in for `p`.
#[cfg(all(test, windows))]
pub(super) fn stat_text_for_test(p: &Path) -> String {
    let m = std::fs::symlink_metadata(p).expect("stat");
    stat_text(p, &m)
}

/// Test hook: take the walk slot, as a walk stuck on a dead mount would.
#[cfg(all(test, unix))]
pub(super) fn hold_walk_for_test(state: &AppState) -> WalkSlot {
    try_begin_walk(state.db_path.as_std_path()).expect("walk slot is free")
}
