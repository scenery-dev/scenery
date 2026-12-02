//! Free mode (`scenery local`): manage a user's own skill with no daemon and
//! no backend.
//!
//! Managing a skill leaves exactly this behind:
//!
//! - one real copy at `~/.agents/skills/<slug>` (read natively by Cursor,
//!   Codex and Gemini CLI), byte for byte the winning source plus ONE added
//!   file, the `.scenery-managed.json` sidecar;
//! - a symlink at `~/.claude/skills/<slug>` for Claude Code;
//! - a `managed_path_markers` row (origin `local_managed`) saying Scenery owns
//!   the canonical copy;
//! - a full backup of every original under `restore-backups/` with a
//!   restore-journal entry, taken BEFORE anything is written or moved;
//! - a `local_items` row (`skill:shared:<slug>`, state `managed`).
//!
//! # Order of work (see [`manage_skill`])
//!
//! lock, recover interrupted conversions and interrupted manages, classify
//! and hash the sources, back every source up, write a `pending` `local_items`
//! row that records everything recovery needs, build the new tree in a
//! staging directory beside the canonical path (copy plus sidecar), swap it in
//! under the conversion protocol ([`super::conversion`]), commit, write the
//! marker row, move the other sources aside, link Claude Code, turn the
//! `pending` row into `managed`, delete the aside copies.
//!
//! The marker row is written AFTER the conversion commits, as the pusher does:
//! a crash before the commit rolls the canonical path back, and a row written
//! earlier would then vouch for a directory Scenery never converted.
//!
//! # Crash and failure safety
//!
//! The `pending` row (`prev_value` holds a [`PendingInfo`]) is updated right
//! after each step, and before the aside moves and the link, so it may lag the
//! disk by one step. Both the in-process undo and [`recover_pending`] run the
//! same [`rollback_info`], which decides what to undo by looking at the disk,
//! and never deletes a directory it cannot show this run created. Backups are
//! always left in place and the `Failed` message names where they are. A
//! rollback is only reported as complete when every original path again holds
//! a tree identical to its backup.
//!
//! # Locking
//!
//! `manage_skill` holds the existing `skill-removal.lock` file lock
//! ([`super::marker::try_lock_skill_removal`]) for the whole run, so two
//! `scenery local` processes cannot convert at once. A second one gets
//! `Failed` ("another Scenery command is running") instead of waiting.
//!
//! `SCENERY_DISABLE_FILESYSTEM_RECONCILER` is deliberately ignored: this code
//! never calls the pusher.

use super::{
    conversion::{recover_interrupted, remove_tree, Conversion},
    links::{link_dir, link_is_intact, LinkMode},
    marker::{
        db_ownership, delete_marker_row, insert_db_marker, is_already_marked, marker_provenance,
        set_marker_provenance, try_lock_skill_removal, write_file_marker_with, DbOwnership,
        ManagedPathMarker, Provenance, HASH_VERSION_TREE, ORIGIN_LOCAL_MANAGED,
    },
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{sha256_hex, RestoreJournal},
    safe_copy::{copy_tree, tree_fingerprint, unique_token},
    safe_path::validate_single_component,
    skill_tree::survey,
    state::AppState,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
};
use tracing::warn;

/// What happened to one item. Later free-mode commands use the variants this
/// task does not itself produce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalOutcome {
    Managed,
    Disabled,
    Enabled,
    Removed,
    Off,
    On,
    Restored,
    Changed,
    Conflict,
    Refused,
    Protected,
    PaidOnly,
    Unsupported,
    NotFound,
    Failed,
}

/// One result line per item the caller asked about.
#[derive(Debug, Clone, Serialize)]
pub struct LocalResult {
    pub id: String,
    pub result: LocalOutcome,
    pub message: String,
    /// Source ids to choose between, for `Conflict`.
    pub candidates: Vec<String>,
}

impl LocalResult {
    pub fn new(id: &str, result: LocalOutcome, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            result,
            message: message.into(),
            candidates: Vec::new(),
        }
    }
}

/// One copy of a skill found on this machine.
pub struct SkillSource {
    pub id: String,
    pub path: PathBuf,
    /// The tree hash the scan saw; a mismatch means the skill changed since.
    pub expected_hash: Option<String>,
}

/// Name of the sidecar Scenery writes into a managed skill.
const SIDECAR: &str = ".scenery-managed.json";

/// Manage the copies of skill `slug` in `sources`. See the module docs.
///
/// All `sources` share one slug. `keep` names the source whose content wins
/// when they differ. One result per source, in input order. Never panics and
/// never touches anything outside `home` and the state directory. A source
/// must be a real directory named `slug` directly inside `~/.agents/skills`
/// or a client skills folder; anything else is `Unsupported`.
///
/// What the copy does not preserve: hard links become independent files, and
/// extended attributes are kept on macOS but may be lost on Linux. Symlinks
/// inside the tree stay symlinks, file and directory modes are kept, and
/// nothing is filtered out.
pub fn manage_skill(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
) -> Vec<LocalResult> {
    manage_skill_with(state, home, slug, sources, keep, &Hooks::real())
}

/// Undo every free-mode manage that a crash or failure left `pending`: put
/// the originals back, remove what the interrupted run created, delete the
/// `pending` row. One result per pending row (`Restored`, or `Failed` with
/// the row kept so the next call retries). Takes the same lock as
/// [`manage_skill`], which calls this first.
pub fn recover_pending(state: &AppState, home: &Path) -> Vec<LocalResult> {
    let _lock = match try_lock_skill_removal(state.db_path.as_std_path()) {
        Ok(Some(f)) => f,
        _ => {
            return vec![LocalResult::new(
                "skill:*",
                LocalOutcome::Failed,
                "Another Scenery command is running; try again in a moment.",
            )]
        }
    };
    recover_interrupted(state);
    match Connection::open(&state.db_path) {
        Ok(conn) => recover_pending_locked(state.root_dir.as_std_path(), home, &conn),
        Err(e) => vec![LocalResult::new(
            "skill:*",
            LocalOutcome::Failed,
            format!(
                "Could not open Scenery's state: {}",
                mask(home, &e.to_string())
            ),
        )],
    }
}

// ── Injection points (tests only replace these) ─────────────────────────────────

type RenameFn = fn(&Path, &Path) -> io::Result<()>;
type RemoveFn = fn(&Path) -> io::Result<()>;
type LinkFn = fn(&Path, &Path) -> Result<LinkMode>;
type StepFn = fn() -> Result<()>;
type CrashFn = fn(Stage) -> bool;

/// Points at which a test can simulate the process dying (no undo runs).
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    AfterBackups,
    AfterPendingRow,
    AfterSwap,
    /// Committed on disk (`Marked`), the old directory not yet removed.
    AfterCommitRecorded,
    AfterCommit,
    AfterMarkerRow,
    /// An aside is recorded in the row but not moved yet.
    AfterAsideRecorded,
    AfterAsides,
    /// `link_created` is recorded but no link exists yet.
    AfterLinkRecorded,
    AfterLink,
    /// The row says `managed`; the aside copies are still there.
    AfterManaged,
}

struct Hooks {
    /// Moves a source directory aside.
    rename: RenameFn,
    /// Removes the old directory after a cross-device copy.
    remove_dir: RemoveFn,
    /// Makes the Claude Code link.
    link: LinkFn,
    /// Runs just before the staged tree is swapped in.
    before_swap: StepFn,
    /// Runs where the conversion is committed.
    before_commit: StepFn,
    /// `true` = pretend the process died here.
    crash: CrashFn,
    /// Runs for each source right after all backups exist (tests edit a
    /// source here to simulate a change after the backup).
    after_backups: fn(&Path),
    /// Runs with the canonical path after the staged tree was checked and
    /// before it is swapped in (tests edit the original here).
    after_staging: fn(&Path),
    /// Runs with the source after a cross-device copy and before the copy is
    /// compared with it (tests edit the source here).
    after_copy: fn(&Path),
}

impl Hooks {
    fn real() -> Self {
        Self {
            rename: |from, to| fs::rename(from, to),
            remove_dir: |p| fs::remove_dir_all(p),
            link: |canonical, link| link_dir(canonical, link, false),
            before_swap: || Ok(()),
            before_commit: || Ok(()),
            crash: |_| false,
            after_backups: |_| {},
            after_staging: |_| {},
            after_copy: |_| {},
        }
    }
}

/// A cross-device move found the source different from its fresh copy (it
/// changed while being copied): the copy was removed, the source kept.
#[derive(Debug)]
struct SourceChangedDuringCopy;

impl std::fmt::Display for SourceChangedDuringCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the folder changed while it was being copied across disks")
    }
}

impl std::error::Error for SourceChangedDuringCopy {}

// ── Small helpers ───────────────────────────────────────────────────────────────

type Out = [Option<LocalResult>];

fn set(out: &mut Out, i: usize, sources: &[SkillSource], r: LocalOutcome, msg: impl Into<String>) {
    out[i] = Some(LocalResult::new(&sources[i].id, r, msg));
}

fn fill_unset(out: &mut Out, sources: &[SkillSource], r: LocalOutcome, msg: &str) {
    for i in 0..out.len() {
        if out[i].is_none() {
            set(out, i, sources, r.clone(), msg);
        }
    }
}

fn fill_idx(
    out: &mut Out,
    idx: &[usize],
    sources: &[SkillSource],
    r: LocalOutcome,
    msg: &str,
    candidates: Vec<String>,
) {
    for &i in idx {
        let mut res = LocalResult::new(&sources[i].id, r.clone(), msg);
        res.candidates = candidates.clone();
        out[i] = Some(res);
    }
}

/// Show `p` with the home directory written as `~`.
fn tilde(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Error text with every occurrence of the home path masked.
fn mask(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        return text.to_string();
    }
    text.replace(&h, "~")
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn exists_no_follow(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn remove_any(p: &Path) -> io::Result<()> {
    remove_tree(p)
}

/// Full-fidelity fingerprint of a tree (names, types, bytes, link targets).
fn fp(p: &Path) -> Option<String> {
    tree_fingerprint(p, &[]).ok()
}

/// Roots a source may live directly inside: `~/.agents/skills` and the client
/// skills folders the inventory lists, computed for `home`.
fn managed_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".agents").join("skills"),
        home.join(".claude").join("skills"),
        home.join(".pi").join("agent").join("skills"),
    ];
    if let Ok(extra) = std::env::var("SCENERY_EXTRA_SKILL_ROOTS") {
        roots.extend(
            extra
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        );
    }
    roots
}

/// A source is only managed when it is named `slug` and sits directly inside
/// one of [`managed_roots`] (compared canonicalized).
fn in_managed_folder(home: &Path, slug: &str, path: &Path) -> bool {
    if path.file_name().and_then(|n| n.to_str()) != Some(slug) {
        return false;
    }
    let Some(parent) = path.parent().and_then(|p| fs::canonicalize(p).ok()) else {
        return false;
    };
    managed_roots(home)
        .iter()
        .filter_map(|r| fs::canonicalize(r).ok())
        .any(|r| r == parent)
}

/// Canonicalize the deepest existing ancestor of `p` and append the rest.
fn canon_existing(p: &Path) -> Option<PathBuf> {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = fs::canonicalize(&cur) {
            let mut out = c;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return Some(out);
        }
        rest.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?.to_path_buf();
    }
}

fn plain_absolute(p: &Path) -> bool {
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// [`in_managed_folder`] for a path that may no longer exist (a recorded
/// original): the existing part of the parent is canonicalized.
fn recorded_original_ok(home: &Path, slug: &str, path: &Path) -> bool {
    if !plain_absolute(path) || path.file_name().and_then(|n| n.to_str()) != Some(slug) {
        return false;
    }
    let Some(parent) = path.parent().and_then(canon_existing) else {
        return false;
    };
    managed_roots(home)
        .iter()
        .filter_map(|r| canon_existing(r))
        .any(|r| r == parent)
}

fn inside(root: &Path, p: &Path) -> bool {
    plain_absolute(p)
        && p.starts_with(root)
        && match (canon_existing(root), p.parent().and_then(canon_existing)) {
            (Some(r), Some(pp)) => pp.starts_with(r),
            _ => false,
        }
}

/// Re-check everything a row names before acting on it (rule D).
fn validate_info(info: &PendingInfo, slug: &str, root: &Path, home: &Path) -> Result<(), String> {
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

#[cfg(unix)]
fn mode_bits(m: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o7777
}
#[cfg(not(unix))]
fn mode_bits(_m: &fs::Metadata) -> u32 {
    0
}

/// Entries of `dir` by name (`skip` is left out at the top level only).
fn entry_names(dir: &Path, skip: Option<&str>) -> Option<Vec<String>> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| Some(n.as_str()) != skip)
        .collect();
    v.sort();
    Some(v)
}

/// Caps for the tree comparisons: past any of them the answer is "not
/// equal / not a subset", which is the keep-and-set-aside side.
struct Budget {
    entries: usize,
}

const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 64;
const CHUNK: usize = 64 * 1024;

/// Do the two files hold the same bytes? Streams in fixed-size chunks.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let (mut ba, mut bb) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let (Ok(na), Ok(nb)) = (read_full(&mut fa, &mut ba), read_full(&mut fb, &mut bb)) else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

fn read_full(f: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    use std::io::Read;
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Full comparison of two trees: names, types, file bytes and link targets,
/// plus permission bits when `modes`. `skip_root` is ignored at the top level
/// of both. Never follows links; streams file contents; any error or cap
/// means "not equal".
fn tree_equal(a: &Path, b: &Path, skip_root: Option<&str>, modes: bool) -> bool {
    let mut budget = Budget { entries: 0 };
    tree_equal_in(a, b, skip_root, modes, 0, &mut budget)
}

fn tree_equal_in(
    a: &Path,
    b: &Path,
    skip_root: Option<&str>,
    modes: bool,
    depth: usize,
    budget: &mut Budget,
) -> bool {
    budget.entries += 1;
    if depth > MAX_DEPTH || budget.entries > MAX_ENTRIES {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let (ta, tb) = (ma.file_type(), mb.file_type());
    if ta.is_symlink() || tb.is_symlink() {
        return ta.is_symlink()
            && tb.is_symlink()
            && matches!((fs::read_link(a), fs::read_link(b)), (Ok(x), Ok(y)) if x == y);
    }
    if (modes && mode_bits(&ma) != mode_bits(&mb)) || ta.is_dir() != tb.is_dir() {
        return false;
    }
    if ta.is_dir() {
        let (Some(na), Some(nb)) = (entry_names(a, skip_root), entry_names(b, skip_root)) else {
            return false;
        };
        return na == nb
            && na
                .iter()
                .all(|n| tree_equal_in(&a.join(n), &b.join(n), None, modes, depth + 1, budget));
    }
    ta.is_file() && tb.is_file() && ma.len() == mb.len() && same_bytes(a, b)
}

/// Every entry of `a` exists in `b` with the same type and bytes or target.
/// Same bounds as [`tree_equal`].
fn is_subset(a: &Path, b: &Path) -> bool {
    let mut budget = Budget { entries: 0 };
    is_subset_in(a, b, 0, &mut budget)
}

fn is_subset_in(a: &Path, b: &Path, depth: usize, budget: &mut Budget) -> bool {
    budget.entries += 1;
    if depth > MAX_DEPTH || budget.entries > MAX_ENTRIES {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let (ta, tb) = (ma.file_type(), mb.file_type());
    if ta.is_symlink() {
        return tb.is_symlink()
            && matches!((fs::read_link(a), fs::read_link(b)), (Ok(x), Ok(y)) if x == y);
    }
    if ta.is_dir() {
        let (Some(na), true) = (entry_names(a, None), tb.is_dir()) else {
            return false;
        };
        return na
            .iter()
            .all(|n| is_subset_in(&a.join(n), &b.join(n), depth + 1, budget));
    }
    ta.is_file() && tb.is_file() && ma.len() == mb.len() && same_bytes(a, b)
}

/// Does `dir` carry Scenery's own `local_managed` sidecar?
fn has_our_sidecar(dir: &Path) -> bool {
    fs::read_to_string(dir.join(SIDECAR))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("origin").and_then(|o| o.as_str().map(str::to_owned)))
        .as_deref()
        == Some(ORIGIN_LOCAL_MANAGED)
}

/// Directories that do not exist yet along `p` (outermost first).
fn missing_ancestors(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = p
        .ancestors()
        .take_while(|a| !a.as_os_str().is_empty() && !exists_no_follow(a))
        .map(Path::to_path_buf)
        .collect();
    v.reverse();
    v
}

/// Delete an aside copy (the caller has checked it equals its backup), then
/// its token folder, but only if that folder is empty afterwards.
fn drop_aside(aside: &Path) -> io::Result<()> {
    remove_tree(aside)?;
    if let Some(token) = aside.parent() {
        let _ = fs::remove_dir(token); // fails (and is kept) if anything else is in it
    }
    Ok(())
}

/// Move `from` to `~/Scenery-restored/<slug>` (`-2`, `-3` if taken), never
/// inside a skills folder. The destination name is claimed with an exclusive
/// `create_dir`, so nothing existing is ever replaced. Any Scenery sidecar is
/// removed from the result.
fn set_aside_dir(home: &Path, slug: &str, from: &Path) -> Result<PathBuf> {
    let base = home.join("Scenery-restored");
    match fs::symlink_metadata(&base) {
        // Never followed: the content stays where it is.
        Ok(m) if m.file_type().is_symlink() => anyhow::bail!(
            "~/Scenery-restored is a symlink, so nothing was moved into it; the content was left where it was"
        ),
        Ok(m) if !m.is_dir() => anyhow::bail!(
            "~/Scenery-restored is not a folder, so nothing was moved into it; the content was left where it was"
        ),
        Ok(_) => {} // an existing folder keeps its mode
        Err(_) => {
            fs::create_dir(&base).context("could not create ~/Scenery-restored")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o700));
            }
        }
    }
    let mut n = 1;
    let dest = loop {
        let cand = if n == 1 {
            base.join(slug)
        } else {
            base.join(format!("{slug}-{n}"))
        };
        match fs::create_dir(&cand) {
            Ok(()) => break cand,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).context("could not create the folder for the kept copy"),
        }
    };
    if let Err(e) = move_into_claimed(&Hooks::real(), from, &dest) {
        let _ = fs::remove_dir(&dest); // our own empty placeholder
        return Err(e);
    }
    if has_our_sidecar(&dest) {
        let _ = fs::remove_file(dest.join(SIDECAR));
    }
    Ok(dest)
}

// ── The pending record ──────────────────────────────────────────────────────────

/// The `local_items` row as it was before this run (restored on undo).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PriorItem {
    state: String,
    canonical_path: Option<String>,
    original_paths: Vec<String>,
    prev_value: Option<String>,
    changed_at: String,
}

/// Everything recovery needs, stored as JSON in the `pending` row's
/// `prev_value`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PendingInfo {
    /// Original path -> its backup.
    backups: BTreeMap<String, String>,
    /// Original path -> where it was moved aside.
    asides: BTreeMap<String, String>,
    canonical_existed: bool,
    /// The run replaces or creates the canonical directory and its marker row.
    canonical_touched: bool,
    link_created: bool,
    /// Originals that changed after their backup (in memory only): left as
    /// they are, not compared with the backup.
    #[serde(skip)]
    changed: Vec<String>,
    /// Backup of the source whose content became the canonical copy.
    #[serde(default)]
    winner_backup: Option<String>,
    /// Directories this run creates (outermost first); removed again if empty.
    created_dirs: Vec<String>,
    prior: Option<PriorItem>,
}

fn row_id(slug: &str) -> String {
    format!("skill:shared:{slug}")
}

fn persist(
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

// ── Entry ───────────────────────────────────────────────────────────────────────

fn manage_skill_with(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
) -> Vec<LocalResult> {
    let mut out: Vec<Option<LocalResult>> = vec![None; sources.len()];
    run(state, home, slug, sources, keep, hooks, &mut out);
    out.into_iter()
        .enumerate()
        .map(|(i, r)| {
            r.unwrap_or_else(|| {
                LocalResult::new(
                    &sources[i].id,
                    LocalOutcome::Failed,
                    "Internal error: no result was produced. Nothing was changed.",
                )
            })
        })
        .collect()
}

enum Plan {
    /// The canonical copy is already Scenery's; only the other copies fold in.
    Existing,
    /// The canonical path holds one of the sources (the user's own copy).
    InPlace,
    /// Nothing at the canonical path yet.
    Create,
}

/// Everything `execute` needs.
struct Ctx<'a> {
    state: &'a AppState,
    home: &'a Path,
    slug: &'a str,
    sources: &'a [SkillSource],
    todo: &'a [usize],
    winner: Option<usize>,
    plan: &'a Plan,
    canonical: &'a Path,
    claude_link: &'a Path,
    /// The Claude path already resolves to the canonical directory.
    link_already_ok: bool,
    conn: &'a Connection,
    backups: &'a [(PathBuf, camino::Utf8PathBuf)],
    hooks: &'a Hooks,
}

#[allow(clippy::too_many_arguments, clippy::cognitive_complexity)]
fn run(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
    out: &mut Out,
) {
    if let Err(e) = validate_single_component("skill name", slug) {
        fill_unset(out, sources, LocalOutcome::Unsupported, &format!("{e}"));
        return;
    }
    // One `scenery local` at a time (the existing skill-removal file lock).
    let _lock = match try_lock_skill_removal(state.db_path.as_std_path()) {
        Ok(Some(f)) => f,
        Ok(None) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                "Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.",
            );
            return;
        }
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not take the Scenery lock: {}. Nothing was changed.",
                    mask(home, &format!("{e:#}"))
                ),
            );
            return;
        }
    };
    // Finish or undo anything a crash left half done.
    recover_interrupted(state);

    let canonical = home.join(".agents").join("skills").join(slug);
    let claude_link = home.join(".claude").join("skills").join(slug);

    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not open Scenery's state: {}. Nothing was changed.",
                    mask(home, &e.to_string())
                ),
            );
            return;
        }
    };
    let recovered = recover_pending_locked(state.root_dir.as_std_path(), home, &conn);
    if let Some(bad) = recovered
        .iter()
        .find(|r| r.result == LocalOutcome::Failed && r.id == row_id(slug))
    {
        fill_unset(
            out,
            sources,
            LocalOutcome::Failed,
            &format!(
                "An earlier interrupted attempt on this skill could not be fully undone: {} Nothing new was changed.",
                bad.message
            ),
        );
        return;
    }

    let canon_is_dir = fs::symlink_metadata(&canonical)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let own = if canon_is_dir {
        db_ownership(&conn, "skill", &canonical)
    } else {
        DbOwnership::Untracked
    };
    let ours = matches!(own, DbOwnership::Verified | DbOwnership::EditedOwn);

    // Classify each source. A symlink is checked before anything else (R2).
    let mut live: Vec<usize> = Vec::new();
    for (i, s) in sources.iter().enumerate() {
        match fs::symlink_metadata(&s.path) {
            Err(_) => set(
                out,
                i,
                sources,
                LocalOutcome::NotFound,
                "Not found; nothing was changed.",
            ),
            Ok(m) if m.file_type().is_symlink() => {
                if ours && link_is_intact(&canonical, &s.path).unwrap_or(false) {
                    set(out, i, sources, LocalOutcome::Managed, "already managed");
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "linked from elsewhere; left as it is",
                    );
                }
            }
            Ok(m) if !m.is_dir() => set(
                out,
                i,
                sources,
                LocalOutcome::Unsupported,
                "Not a skill folder; left as it is.",
            ),
            Ok(_) if !in_managed_folder(home, slug, &s.path) => set(
                out,
                i,
                sources,
                LocalOutcome::Unsupported,
                "not in a skills folder Scenery manages; left as it is",
            ),
            Ok(_) => {
                let md = fs::symlink_metadata(s.path.join("SKILL.md"));
                if md.map(|m| m.is_file()).unwrap_or(false) {
                    live.push(i);
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "No SKILL.md in this folder; left as it is.",
                    );
                }
            }
        }
    }
    if live.is_empty() {
        return;
    }

    // Every source must still be what the scan saw.
    let mut hashes: BTreeMap<usize, String> = BTreeMap::new();
    let mut changed: Vec<usize> = Vec::new();
    for &i in &live {
        match survey(&sources[i].path) {
            Ok(sv) => {
                if sources[i]
                    .expected_hash
                    .as_deref()
                    .is_some_and(|h| h != sv.tree_hash)
                {
                    changed.push(i);
                }
                hashes.insert(i, sv.tree_hash);
            }
            Err(e) => {
                fill_unset(
                    out,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read {}: {}. Nothing was changed.",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                );
                return;
            }
        }
    }
    if !changed.is_empty() {
        for &i in &live {
            if changed.contains(&i) {
                set(
                    out,
                    i,
                    sources,
                    LocalOutcome::Changed,
                    "This skill changed after it was scanned. Nothing was touched; scan again.",
                );
            } else {
                set(
                    out,
                    i,
                    sources,
                    LocalOutcome::Refused,
                    "not managed because another copy of this skill changed; scan again",
                );
            }
        }
        fill_unset(
            out,
            sources,
            LocalOutcome::Refused,
            "not managed because another copy of this skill changed; scan again",
        );
        return;
    }

    // Sources that are already the managed canonical copy are a no-op.
    let mut todo: Vec<usize> = Vec::new();
    for &i in &live {
        if ours && same_path(&sources[i].path, &canonical) {
            set(out, i, sources, LocalOutcome::Managed, "already managed");
        } else {
            todo.push(i);
        }
    }
    if todo.is_empty() {
        return;
    }
    let todo_ids: Vec<String> = todo.iter().map(|&i| sources[i].id.clone()).collect();

    if own == DbOwnership::HashMismatch {
        fill_idx(
            out,
            &todo,
            sources,
            LocalOutcome::Unsupported,
            "This skill is tracked by another Scenery mode; left as it is.",
            vec![],
        );
        return;
    }

    // Decide what wins and where it goes.
    let canonical_in_todo = todo
        .iter()
        .any(|&i| same_path(&sources[i].path, &canonical));
    let plan;
    let mut winner: Option<usize> = None;
    if ours {
        let canon_hash = match survey(&canonical) {
            Ok(sv) => sv.tree_hash,
            Err(e) => {
                fill_idx(
                    out,
                    &todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read the managed copy: {}. Nothing was changed.",
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return;
            }
        };
        if todo.iter().any(|i| hashes[i] != canon_hash) {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "{} is already managed and differs from this copy. Nothing was changed.",
                    tilde(home, &canonical)
                ),
                todo_ids,
            );
            return;
        }
        plan = Plan::Existing;
    } else {
        if exists_no_follow(&canonical) && !canonical_in_todo {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "Something else is already at {}. Nothing was changed.",
                    tilde(home, &canonical)
                ),
                vec![],
            );
            return;
        }
        let first = &hashes[&todo[0]];
        let differ = todo.iter().any(|i| &hashes[i] != first);
        winner = if differ {
            match keep.and_then(|k| todo.iter().copied().find(|&i| sources[i].id == k)) {
                Some(i) => Some(i),
                None => {
                    fill_idx(
                        out,
                        &todo,
                        sources,
                        LocalOutcome::Conflict,
                        "These copies differ. Choose which one to keep; nothing was changed.",
                        todo_ids,
                    );
                    return;
                }
            }
        } else {
            todo.iter()
                .copied()
                .find(|&i| same_path(&sources[i].path, &canonical))
                .or(Some(todo[0]))
        };
        plan = if canonical_in_todo {
            Plan::InPlace
        } else {
            Plan::Create
        };
    }

    // The Claude Code path must be free, one of our sources, or already
    // resolve to the canonical directory.
    let parents_same = match (
        claude_link.parent().and_then(|p| fs::canonicalize(p).ok()),
        canonical.parent().and_then(|p| fs::canonicalize(p).ok()),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    let mut link_already_ok = parents_same;
    if let Ok(m) = fs::symlink_metadata(&claude_link) {
        let ok = if m.file_type().is_symlink() {
            let good = link_is_intact(&canonical, &claude_link).unwrap_or(false)
                || fs::read_link(&claude_link)
                    .map(|t| t == canonical)
                    .unwrap_or(false);
            link_already_ok |= good;
            good
        } else {
            parents_same
                || todo
                    .iter()
                    .any(|&i| same_path(&sources[i].path, &claude_link))
        };
        if !ok {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "Something else is already at {}. Nothing was changed.",
                    tilde(home, &claude_link)
                ),
                vec![],
            );
            return;
        }
    }

    // Which copies end up different from the one kept (reported per source).
    let reference = match winner {
        Some(w) => fp(&sources[w].path),
        None => fp(&canonical),
    };
    let replaced: Vec<bool> = todo
        .iter()
        .map(|&i| fp(&sources[i].path) != reference || fp(&sources[i].path).is_none())
        .collect();

    // Back every source up, recording each before the next step.
    let journal = RestoreJournal::for_state(state);
    let mut backups: Vec<(PathBuf, camino::Utf8PathBuf)> = Vec::new();
    for &i in &todo {
        let res = super::takeover::back_up_before_delete(&journal, slug, &sources[i].path);
        match res {
            Ok(dest) => {
                // The backup records directory modes too.
                sync_dir_modes(&sources[i].path, dest.as_std_path());
                backups.push((sources[i].path.clone(), dest));
            }
            Err(e) => {
                let tail = if backups.is_empty() {
                    String::new()
                } else {
                    format!(
                        " Backups already taken are kept at {}.",
                        backup_locations(home, &backups)
                    )
                };
                fill_idx(
                    out,
                    &todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not back up {}: {}. Nothing was changed.{tail}",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return;
            }
        }
    }
    let kept = backup_locations(home, &backups);

    let ctx = Ctx {
        state,
        home,
        slug,
        sources,
        todo: &todo,
        winner,
        plan: &plan,
        canonical: &canonical,
        claude_link: &claude_link,
        link_already_ok,
        conn: &conn,
        backups: &backups,
        hooks,
    };
    let mut info = PendingInfo::default();
    let mut notes: Vec<String> = Vec::new();
    let result = execute(&ctx, &mut info, &mut notes);
    match result {
        Ok(()) => {
            let extra = if notes.is_empty() {
                String::new()
            } else {
                format!(" {}", notes.join(" "))
            };
            for (n, &i) in todo.iter().enumerate() {
                let own_backup = tilde(home, backups[n].1.as_std_path());
                let msg = if replaced[n] && winner != Some(i) {
                    format!(
                        "Replaced by the copy you kept ({}). This copy is backed up at {own_backup}.",
                        tilde(home, &canonical)
                    )
                } else {
                    format!(
                        "Managed. The shared copy is now {}; Claude Code links to it. The original is backed up at {own_backup}.{extra}",
                        tilde(home, &canonical)
                    )
                };
                set(out, i, sources, LocalOutcome::Managed, msg);
            }
        }
        Err(Fail::Crash) => {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Failed,
                "simulated crash",
                vec![],
            );
        }
        Err(Fail::Changed(c)) => {
            info.changed.push(skey(&sources[c].path));
            let undone = undo(&ctx, &info);
            let msg = format!(
                "This skill changed while it was being managed. {}",
                finish_undo(undone, &kept)
            );
            for &i in &todo {
                if i == c {
                    set(out, i, sources, LocalOutcome::Changed, msg.clone());
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Refused,
                        "not managed because another copy of this skill changed; scan again",
                    );
                }
            }
        }
        Err(Fail::Other(reason)) => {
            let undone = undo(&ctx, &info);
            let msg = format!(
                "Could not manage {slug}: {}. {}",
                mask(home, &reason),
                finish_undo(undone, &kept)
            );
            fill_idx(out, &todo, sources, LocalOutcome::Failed, &msg, vec![]);
        }
    }
}

fn backup_locations(home: &Path, backups: &[(PathBuf, camino::Utf8PathBuf)]) -> String {
    backups
        .iter()
        .map(|(_, d)| tilde(home, d.as_std_path()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn finish_undo(rb: Rollback, kept: &str) -> String {
    let notes = if rb.notes.is_empty() {
        String::new()
    } else {
        format!(" {}", rb.notes.join(" "))
    };
    if rb.errs.is_empty() {
        format!("Everything was put back as it was (checked against the backup). Your backup is at {kept}.{notes}")
    } else {
        format!(
            "Putting things back did not fully work ({}). Your originals are safe in the backup at {kept}; the next Scenery command will try again.{notes}",
            rb.errs.join("; ")
        )
    }
}

// ── Execution ───────────────────────────────────────────────────────────────────

enum Fail {
    /// This source (index into `sources`) changed after it was backed up.
    Changed(usize),
    /// A test pretended the process died: no undo.
    Crash,
    Other(String),
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Fail::Other(format!("{e:#}"))
    }
}

fn crash(ctx: &Ctx, st: Stage) -> Result<(), Fail> {
    if (ctx.hooks.crash)(st) {
        Err(Fail::Crash)
    } else {
        Ok(())
    }
}

fn skey(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn execute(ctx: &Ctx, info: &mut PendingInfo, notes: &mut Vec<String>) -> Result<(), Fail> {
    let Ctx {
        state,
        home,
        slug,
        sources,
        todo,
        canonical,
        claude_link,
        conn,
        hooks,
        ..
    } = ctx;
    let touched = !matches!(ctx.plan, Plan::Existing);
    let now = scenery_core::timefmt::now_rfc3339();
    let originals: Vec<String> = todo.iter().map(|&i| skey(&sources[i].path)).collect();

    crash(ctx, Stage::AfterBackups)?;
    for &i in todo.iter() {
        (hooks.after_backups)(&sources[i].path);
    }

    // The pending record, before the first change to any original.
    let prior = local_state::get(conn, &row_id(slug))?.map(|p| PriorItem {
        state: p.state,
        canonical_path: p.canonical_path,
        original_paths: p.original_paths,
        prev_value: p.prev_value,
        changed_at: p.changed_at,
    });
    info.backups = ctx
        .backups
        .iter()
        .map(|(p, d)| (skey(p), d.to_string()))
        .collect();
    info.canonical_existed = exists_no_follow(canonical);
    info.canonical_touched = touched;
    info.prior = prior;
    let mut dirs: Vec<PathBuf> = Vec::new();
    if touched {
        dirs.extend(
            canonical
                .parent()
                .map(missing_ancestors)
                .unwrap_or_default(),
        );
    }
    if !ctx.link_already_ok {
        for d in claude_link
            .parent()
            .map(missing_ancestors)
            .unwrap_or_default()
        {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    info.created_dirs = dirs.iter().map(|d| skey(d)).collect();
    info.winner_backup = ctx
        .winner
        .and_then(|w| info.backups.get(&skey(&sources[w].path)).cloned());
    persist(conn, slug, canonical, &originals, info)?;
    crash(ctx, Stage::AfterPendingRow)?;

    let mut tree_hash: Option<String> = None;
    let mut skill_sha = String::new();

    // Build the new tree beside the canonical path and swap it in.
    if let (Some(w), true) = (ctx.winner, touched) {
        let src = &sources[w].path;
        if let Some(parent) = canonical.parent() {
            fs::create_dir_all(parent).context("could not create ~/.agents/skills")?;
        }
        let mut conv = Conversion::begin_with(state.root_dir.as_std_path(), slug, canonical, true)
            .context("could not start the conversion")?;

        let winner_backup = info.winner_backup.as_ref().map(PathBuf::from);
        let built = (|| -> Result<Option<bool>, Fail> {
            let stats = copy_tree(src, conv.staging())
                .with_context(|| format!("could not copy {}", tilde(home, src)))?;
            if !stats.skipped_special.is_empty() {
                return Err(Fail::Other(
                    "the skill contains a special file (pipe, socket or device) that cannot be copied"
                        .into(),
                ));
            }
            // The staged tree must be exactly what was backed up; if the source
            // changed in between, stop.
            let staged_ok = winner_backup
                .as_deref()
                .is_some_and(|b| tree_equal(conv.staging(), b, None, false));
            if !staged_ok {
                return Ok(None);
            }
            // A sidecar the user's own copy carries is not Scenery's: the
            // backup keeps it, the real sidecar replaces it.
            let theirs = conv.staging().join(SIDECAR);
            let had_sidecar = exists_no_follow(&theirs);
            if had_sidecar {
                remove_any(&theirs).context("could not clear the skill's own marker file")?;
            }
            let sv = survey(conv.staging()).context("could not read the copied skill")?;
            let sha = sha256_hex(
                &fs::read(conv.staging().join("SKILL.md")).context("could not read SKILL.md")?,
            );
            let prov = Provenance {
                origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
                tree_hash: Some(sv.tree_hash.clone()),
                hash_version: Some(HASH_VERSION_TREE),
                ..Default::default()
            };
            write_file_marker_with(conv.staging(), None, &sha, &now, &prov)
                .context("could not write the marker file")?;
            sync_dir_modes(src, conv.staging());
            tree_hash = Some(sv.tree_hash);
            skill_sha = sha;
            Ok(Some(had_sidecar))
        })();
        match built {
            Ok(Some(true)) => notes.push(
                "A file named .scenery-managed.json that was in the skill was replaced by Scenery's own marker; the original file is in the backup."
                    .into(),
            ),
            Ok(Some(false)) => {}
            Ok(None) => {
                conv.rollback();
                return Err(Fail::Changed(w));
            }
            Err(e) => {
                conv.rollback();
                return Err(e);
            }
        }

        (hooks.after_staging)(canonical);
        if let Err(e) = (hooks.before_swap)() {
            conv.rollback();
            return Err(e.into());
        }
        if let Err(e) = conv.swap_prebacked() {
            conv.rollback();
            return Err(e.into());
        }
        if crash(ctx, Stage::AfterSwap).is_err() {
            return Err(Fail::Crash); // `conv` is dropped: the intent stays
        }
        // What the swap moved out of the canonical path (`old`) is removed
        // by `finish`, so it must still equal its backup (rule F). If it
        // changed since, the rollback puts it back verbatim and removes the
        // staged copy.
        if let Some(c) = todo
            .iter()
            .copied()
            .find(|&i| same_path(&sources[i].path, canonical))
        {
            let same = exists_no_follow(conv.old())
                && info
                    .backups
                    .get(&skey(&sources[c].path))
                    .map(Path::new)
                    .is_some_and(|b| tree_equal(conv.old(), b, None, true));
            if !same {
                conv.rollback();
                return Err(Fail::Changed(c));
            }
        }
        if let Err(e) = (hooks.before_commit)().and_then(|()| conv.commit_checked()) {
            // Not recorded as committed: put everything back right now, or a
            // later recovery would remove the live canonical directory.
            conv.rollback();
            return Err(e.into());
        }
        crash(ctx, Stage::AfterCommitRecorded)?; // `conv` is dropped: intent is `Marked`
        conv.finish();
        crash(ctx, Stage::AfterCommit)?;

        // The marker row, after the commit.
        let key = skey(canonical);
        if is_already_marked(conn, &key).unwrap_or(false) {
            // A leftover row without ownership proof (legacy): replace it.
            delete_marker_row(conn, &key)?;
        }
        insert_db_marker(
            conn,
            &ManagedPathMarker {
                path: key.clone(),
                kind: "skill".into(),
                slug: slug.to_string(),
                installation_id: None,
                source_sha256: skill_sha.clone(),
                migrated_at: now.clone(),
            },
        )?;
        set_marker_provenance(
            conn,
            &key,
            &Provenance {
                origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
                tree_hash,
                hash_version: Some(HASH_VERSION_TREE),
                ..Default::default()
            },
        )?;
        crash(ctx, Stage::AfterMarkerRow)?;
    }

    // Move the other sources aside (recorded first), then link Claude Code.
    for &i in todo.iter() {
        let p = &sources[i].path;
        if same_path(p, canonical) {
            continue;
        }
        // Asides live in the data dir, never inside a skills folder.
        let token_dir = state
            .root_dir
            .as_std_path()
            .join("asides")
            .join(unique_token());
        let aside = token_dir.join(slug);
        info.asides.insert(skey(p), skey(&aside));
        persist(conn, slug, canonical, &originals, info)?;
        crash(ctx, Stage::AfterAsideRecorded)?;
        fs::create_dir_all(&token_dir).context("could not create the aside folder")?;
        if let Err(e) = move_dir(hooks, p, &aside) {
            if e.downcast_ref::<SourceChangedDuringCopy>().is_some() {
                return Err(Fail::Changed(i));
            }
            return Err(e
                .context(format!("could not move {} aside", tilde(home, p)))
                .into());
        }
        // Close the window: what was moved must still be what was backed up.
        let same = info
            .backups
            .get(&skey(p))
            .map(Path::new)
            .is_some_and(|b| tree_equal(&aside, b, None, true));
        if !same {
            return Err(Fail::Changed(i));
        }
    }
    crash(ctx, Stage::AfterAsides)?;

    if !ctx.link_already_ok {
        if exists_no_follow(claude_link) {
            return Err(Fail::Other(format!(
                "something appeared at {} while managing",
                tilde(home, claude_link)
            )));
        }
        if let Some(parent) = claude_link.parent() {
            fs::create_dir_all(parent).context("could not create ~/.claude/skills")?;
        }
        // The path is free, so anything link_dir leaves there is its own work.
        info.link_created = true;
        persist(conn, slug, canonical, &originals, info)?;
        crash(ctx, Stage::AfterLinkRecorded)?;
        let mode = (hooks.link)(canonical, claude_link);
        if !matches!(mode, Ok(LinkMode::Symlink)) {
            let _ = remove_any(claude_link);
            info.link_created = false;
        }
        match mode {
            Ok(LinkMode::Symlink) => {}
            Ok(LinkMode::Copy) => {
                return Err(Fail::Other(
                    "a symlink for Claude Code could not be made on this system".into(),
                ))
            }
            Err(e) => return Err(e.into()),
        }
    }
    crash(ctx, Stage::AfterLink)?;

    // Done: the row becomes `managed`. The aside record stays until the
    // aside copies are deleted, so a crash here is cleaned up later.
    let mut original_paths: Vec<String> = info
        .prior
        .as_ref()
        .map(|p| p.original_paths.clone())
        .unwrap_or_default();
    for p in &originals {
        if !original_paths.contains(p) {
            original_paths.push(p.clone());
        }
    }
    let managed = |prev: Option<String>| LocalItem {
        id: row_id(slug),
        kind: "skill".into(),
        slug: slug.to_string(),
        state: "managed".into(),
        canonical_path: Some(skey(canonical)),
        original_paths: original_paths.clone(),
        prev_value: prev,
        changed_at: now.clone(),
    };
    let record = if info.asides.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&*info).context("encode aside record")?)
    };
    local_state::upsert(conn, &managed(record))?;
    crash(ctx, Stage::AfterManaged)?;

    // The aside copies are backed up and replaced; drop them, then the record.
    let mut left = false;
    for (orig, aside) in &info.asides {
        let equal = info
            .backups
            .get(orig)
            .map(Path::new)
            .is_some_and(|b| tree_equal(Path::new(aside), b, None, true));
        if !equal || drop_aside(Path::new(aside)).is_err() {
            warn!(
                "local manage: an aside copy was kept (changed since its backup, or not removable)"
            );
            left = true;
        }
    }
    if !left && !info.asides.is_empty() {
        info.asides.clear();
        local_state::upsert(conn, &managed(None))?;
    }
    Ok(())
}

// ── Undo and recovery ───────────────────────────────────────────────────────────

/// What a rollback did.
#[derive(Default)]
struct Rollback {
    /// What could not be undone.
    errs: Vec<String>,
    /// Things worth telling the user (content kept beside, left as it is).
    notes: Vec<String>,
}

/// In-process undo after a failure: the same code recovery runs.
fn undo(ctx: &Ctx, info: &PendingInfo) -> Rollback {
    rollback_info(
        ctx.state.root_dir.as_std_path(),
        info,
        ctx.slug,
        ctx.canonical,
        ctx.claude_link,
        ctx.conn,
        ctx.home,
    )
}

fn recover_pending_locked(root: &Path, home: &Path, conn: &Connection) -> Vec<LocalResult> {
    let rows = match local_state::list(conn) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let backups_hint = tilde(home, &root.join("restore-backups"));
    let mut results = Vec::new();
    for row in rows.into_iter().filter(|r| r.kind == "skill") {
        let pending = row.state == "pending";
        let leftover = row.state == "managed" && row.prev_value.is_some();
        if !pending && !leftover {
            continue;
        }
        let fail = |msg: String| LocalResult::new(&row.id, LocalOutcome::Failed, msg);
        let info: PendingInfo = match row.prev_value.as_deref().map(serde_json::from_str) {
            Some(Ok(i)) => i,
            None if pending => PendingInfo::default(),
            _ if leftover => continue, // not an aside record
            _ => {
                results.push(fail(format!(
                    "The saved recovery record is not usable, so nothing was changed. Your originals are in the backups under {backups_hint}."
                )));
                continue;
            }
        };
        let unusable = validate_info(&info, &row.slug, root, home)
            .err()
            .or_else(|| {
                validate_single_component("skill name", &row.slug)
                    .err()
                    .map(|e| e.to_string())
            });
        if let Some(why) = unusable {
            results.push(fail(format!(
                "The saved recovery record is not usable ({}), so nothing was changed. Your originals are in the backups under {backups_hint}.",
                mask(home, &why)
            )));
            continue;
        }
        if leftover {
            // Aside copies of a finished manage: delete those that still equal
            // their backup.
            let mut kept: Vec<String> = Vec::new();
            for (orig, aside) in &info.asides {
                let a = Path::new(aside);
                if !exists_no_follow(a) {
                    continue;
                }
                let same = info
                    .backups
                    .get(orig)
                    .map(Path::new)
                    .is_some_and(|b| tree_equal(a, b, None, true));
                if !same || drop_aside(a).is_err() {
                    kept.push(tilde(home, a));
                }
            }
            if kept.is_empty() {
                let mut cleared = LocalItem {
                    prev_value: None,
                    ..row.clone()
                };
                cleared.changed_at = scenery_core::timefmt::now_rfc3339();
                let _ = local_state::upsert(conn, &cleared);
            } else {
                results.push(LocalResult::new(
                    &row.id,
                    LocalOutcome::Managed,
                    format!(
                        "A leftover copy was kept because it could not be removed or differs from its backup: {}.",
                        kept.join(", ")
                    ),
                ));
            }
            continue;
        }
        let canonical = home.join(".agents").join("skills").join(&row.slug);
        let claude_link = home.join(".claude").join("skills").join(&row.slug);
        let rb = rollback_info(root, &info, &row.slug, &canonical, &claude_link, conn, home);
        if rb.errs.is_empty() {
            let extra = if rb.notes.is_empty() {
                String::new()
            } else {
                format!(" {}", rb.notes.join(" "))
            };
            results.push(LocalResult::new(
                &row.id,
                LocalOutcome::Restored,
                format!(
                    "An interrupted attempt to manage this skill was undone; your original is back.{extra}"
                ),
            ));
        } else {
            results.push(fail(format!(
                "Could not fully undo an interrupted attempt ({}). Your originals are in the backups.",
                rb.errs.join("; ")
            )));
        }
    }
    results
}

/// Put a moved-aside original back, looking at the disk: the move may not have
/// started, may be done, or (cross-device) may have stopped half way.
///
/// An aside is only ever MOVED, never deleted, unless it equals its backup (or
/// is a partial copy of it). Content at `orig` that is not provably part of the
/// backup is never deleted or replaced (rule A): it stays, and the aside goes
/// to `~/Scenery-restored/<slug>` (rule G). Returns where the aside went when
/// that was not `orig`.
fn put_back(
    root: &Path,
    home: &Path,
    slug: &str,
    orig: &Path,
    aside: &Path,
    backup: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let real = Hooks::real();
    let aside_equals_backup = backup.is_some_and(|b| tree_equal(aside, b, None, true));
    let orig_is_dir = fs::symlink_metadata(orig)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false);
    match (exists_no_follow(orig), exists_no_follow(aside)) {
        (true, false) => match backup {
            // A move that claimed `orig` and stopped before filling it
            // leaves an empty folder there (it holds nothing to lose).
            Some(b) if orig_is_dir && entry_names(orig, None).is_some_and(|v| v.is_empty()) => {
                fs::remove_dir(orig).map_err(|e| e.to_string())?;
                restore_from_backup(root, b, orig)
                    .map(|()| None)
                    .map_err(|e| format!("{e:#}"))
            }
            _ => Ok(None),
        },
        (false, true) => {
            move_dir(&real, aside, orig).map_err(|e| format!("{e:#}"))?;
            Ok(None)
        }
        (false, false) => match backup {
            Some(b) => restore_from_backup(root, b, orig)
                .map(|()| None)
                .map_err(|e| format!("{e:#}")),
            None => Err("original and its aside copy are both missing".into()),
        },
        (true, true) => {
            let Some(b) = backup else {
                return Err(
                    "both the original and its aside copy exist and no backup is recorded".into(),
                );
            };
            if orig_is_dir && tree_equal(orig, b, None, false) {
                // The move never started, or its copy was not finished: the
                // original is whole. The aside goes only if it is the same or
                // a partial copy; newer content in it is kept.
                if aside_equals_backup || is_subset(aside, b) {
                    drop_aside(aside).map_err(|e| e.to_string())?;
                    Ok(None)
                } else {
                    set_aside_dir(home, slug, aside)
                        .map(Some)
                        .map_err(|e| format!("{e:#}"))
                }
            } else if orig_is_dir && is_subset(orig, b) {
                // A removal that stopped half way: everything left is in the
                // backup, so the complete aside copy replaces it.
                remove_tree(orig).map_err(|e| e.to_string())?;
                move_dir(&real, aside, orig).map_err(|e| format!("{e:#}"))?;
                Ok(None)
            } else {
                // New content nobody backed up: keep it exactly as it is.
                set_aside_dir(home, slug, aside)
                    .map(Some)
                    .map_err(|e| format!("{e:#}"))
            }
        }
    }
}

/// Copy `backup` to a temporary folder in the data dir, then move it to
/// `dest` (which must be absent). Directory modes come from the backup.
fn restore_from_backup(root: &Path, backup: &Path, dest: &Path) -> Result<()> {
    let parent = dest.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).ok();
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let token_dir = root.join("asides").join(unique_token());
    fs::create_dir_all(&token_dir).context("could not create the aside folder")?;
    let tmp = token_dir.join(&name);
    copy_tree(backup, &tmp).context("could not rebuild the original from its backup")?;
    sync_dir_modes(backup, &tmp);
    let r = move_dir(&Hooks::real(), &tmp, dest).context("could not put the original back");
    let _ = remove_tree(&token_dir);
    r
}

/// Undo what `info` says a run did, deciding by what is on disk. Never
/// deletes or replaces a directory it cannot show this run created and that
/// still equals what the run built (rules A and B): anything else is kept and
/// reported. When `errs` is empty the `pending` row is deleted (or the row
/// that was there before is put back).
fn rollback_info(
    root: &Path,
    info: &PendingInfo,
    slug: &str,
    canonical: &Path,
    claude_link: &Path,
    conn: &Connection,
    home: &Path,
) -> Rollback {
    let mut rb = Rollback::default();
    let mut settled: Vec<String> = Vec::new();

    // The link, only if this run made it and it still is that symlink.
    if info.link_created {
        if let Ok(m) = fs::symlink_metadata(claude_link) {
            let ours = m.file_type().is_symlink()
                && (link_is_intact(canonical, claude_link).unwrap_or(false)
                    || fs::read_link(claude_link)
                        .map(|t| t == canonical)
                        .unwrap_or(false));
            if ours {
                if let Err(e) = fs::remove_file(claude_link) {
                    rb.errs.push(format!(
                        "the Claude Code link: {}",
                        mask(home, &e.to_string())
                    ));
                }
            }
        }
    }

    // Asides back to where they were.
    for (orig, aside) in &info.asides {
        let backup = info.backups.get(orig).map(PathBuf::from);
        // An aside that differs from its backup holds edits made since; once
        // moved back verbatim it is user content, not a failed restore.
        let aside_edited = exists_no_follow(Path::new(aside))
            && !backup
                .as_deref()
                .is_some_and(|b| tree_equal(Path::new(aside), b, None, true));
        match put_back(
            root,
            home,
            slug,
            Path::new(orig),
            Path::new(aside),
            backup.as_deref(),
        ) {
            Ok(None) => {
                if let Some(dir) = Path::new(aside).parent() {
                    let _ = fs::remove_dir(dir); // the token folder, if empty
                }
                if aside_edited && exists_no_follow(Path::new(orig)) {
                    settled.push(orig.clone());
                    rb.notes.push(format!(
                        "{} had been edited since it was backed up; it was put back with those edits.",
                        tilde(home, Path::new(orig))
                    ));
                }
            }
            Ok(Some(dest)) => {
                settled.push(orig.clone());
                rb.notes.push(format!(
                    "{} now holds something new, so it was left as it is; your original was kept at {}.",
                    tilde(home, Path::new(orig)),
                    tilde(home, &dest)
                ));
            }
            Err(e) => rb.errs.push(format!(
                "moving {} back: {}",
                tilde(home, Path::new(orig)),
                mask(home, &e)
            )),
        }
    }

    // The canonical directory.
    if info.canonical_touched {
        let canon_key = skey(canonical);
        let canon_backup = info.backups.get(&canon_key).map(PathBuf::from);
        let winner_backup = info.winner_backup.as_ref().map(PathBuf::from);
        let mut need_restore = info.canonical_existed;
        if info.changed.contains(&canon_key) && exists_no_follow(canonical) {
            // The user's own copy changed while it was being managed; the
            // conversion rollback already put it back with its edits.
            need_restore = false;
        } else if exists_no_follow(canonical) {
            let untouched = canon_backup
                .as_deref()
                .is_some_and(|b| fp(canonical).is_some() && fp(canonical) == fp(b));
            if untouched {
                need_restore = false;
            } else if !has_our_sidecar(canonical) {
                // Not something this run wrote (or someone replaced it): keep it.
                need_restore = false;
                settled.push(canon_key.clone());
                rb.notes.push(format!(
                    "{} is not Scenery's new copy, so it was left as it is.",
                    tilde(home, canonical)
                ));
            } else if winner_backup
                .as_deref()
                .is_some_and(|w| tree_equal(canonical, w, Some(SIDECAR), true))
            {
                if let Err(e) = remove_tree(canonical) {
                    rb.errs.push(format!(
                        "restoring {}: {}",
                        tilde(home, canonical),
                        mask(home, &e.to_string())
                    ));
                    need_restore = false;
                }
            } else {
                // Edited since Scenery built it: keep the edits.
                match set_aside_dir(home, slug, canonical) {
                    Ok(dest) => rb.notes.push(format!(
                        "{} was edited after Scenery copied it, so your edited version was kept at {}.",
                        tilde(home, canonical),
                        tilde(home, &dest)
                    )),
                    Err(e) => {
                        need_restore = false;
                        rb.errs.push(format!(
                            "keeping the edited copy of {}: {}",
                            tilde(home, canonical),
                            mask(home, &format!("{e:#}"))
                        ));
                    }
                }
            }
        }
        if need_restore && !exists_no_follow(canonical) {
            match &canon_backup {
                Some(b) => {
                    if let Err(e) = restore_from_backup(root, b, canonical) {
                        rb.errs.push(format!(
                            "restoring {}: {}",
                            tilde(home, canonical),
                            mask(home, &format!("{e:#}"))
                        ));
                    }
                }
                None => rb.errs.push(format!(
                    "restoring {}: no backup of the original copy is recorded",
                    tilde(home, canonical)
                )),
            }
        }
        // The ownership row, only if it is the one this run wrote.
        let key = skey(canonical);
        if marker_provenance(conn, &key).origin.as_deref() == Some(ORIGIN_LOCAL_MANAGED) {
            if let Err(e) = delete_marker_row(conn, &key) {
                rb.errs.push(format!(
                    "the ownership record: {}",
                    mask(home, &format!("{e:#}"))
                ));
            }
        }
    }

    // Directories this run created, if they are empty again.
    for d in info.created_dirs.iter().rev() {
        let _ = fs::remove_dir(d);
    }

    // The honest check: every original holds a tree identical to its backup,
    // unless it was deliberately left alone above.
    for (orig, backup) in &info.backups {
        if settled.contains(orig) || info.changed.contains(orig) {
            continue;
        }
        if fp(Path::new(orig)).is_none() || fp(Path::new(orig)) != fp(Path::new(backup)) {
            rb.errs.push(format!(
                "{} was not confirmed identical to its backup",
                tilde(home, Path::new(orig))
            ));
        }
    }

    if rb.errs.is_empty() {
        let r = match &info.prior {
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
        };
        if let Err(e) = r {
            rb.errs.push(format!(
                "the free-mode record: {}",
                mask(home, &format!("{e:#}"))
            ));
        }
    }
    rb
}

// ── Filesystem helpers ──────────────────────────────────────────────────────────

/// Move `from` to `to`, which must not exist: `to` is first claimed with an
/// exclusive `create_dir` (fails if anything is there), so nothing existing
/// is ever merged into, replaced or removed. See [`move_into_claimed`].
fn move_dir(hooks: &Hooks, from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to).context("the destination already exists or cannot be created")?;
    move_into_claimed(hooks, from, to)
}

/// Move `from` onto `to`, an empty folder the caller created in this call.
/// Rename first (a directory rename replaces only an empty directory); when
/// it crosses filesystems, copy, compare the copy with `from` and remove
/// `from` only if they are equal. On a failed or differing copy `from` is
/// untouched and `to` (ours) is removed; a differing copy gives
/// [`SourceChangedDuringCopy`]. A failed removal of `from` leaves the
/// complete, verified copy at `to` and a partly removed `from`; the caller
/// has already recorded `to`, so undo can finish.
fn move_into_claimed(hooks: &Hooks, from: &Path, to: &Path) -> Result<()> {
    match (hooks.rename)(from, to) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            match copy_tree(from, to) {
                Ok(s) if s.skipped_special.is_empty() => {}
                Ok(_) => {
                    let _ = remove_any(to);
                    anyhow::bail!("a special file in the folder cannot be copied across disks");
                }
                Err(e) => {
                    let _ = remove_any(to);
                    return Err(e);
                }
            }
            sync_dir_modes(from, to);
            (hooks.after_copy)(from);
            if !tree_equal(from, to, None, true) {
                let _ = remove_any(to);
                return Err(SourceChangedDuringCopy.into());
            }
            (hooks.remove_dir)(from)
                .context("copied across disks but could not remove the old folder")
        }
        Err(e) => {
            let _ = fs::remove_dir(to); // our own placeholder, only if still empty
            Err(e.into())
        }
    }
}

fn is_cross_device(e: &io::Error) -> bool {
    #[cfg(windows)]
    const EXDEV: i32 = 17; // ERROR_NOT_SAME_DEVICE
    #[cfg(not(windows))]
    const EXDEV: i32 = 18; // EXDEV on Linux and macOS
    e.raw_os_error() == Some(EXDEV)
}

/// Copy directory permission bits from `src` to the same relative directories
/// in `dst` (`safe_copy` creates directories with default modes). Applied
/// after the contents are written. Best effort; file modes are already
/// preserved by the file copy.
#[cfg(unix)]
fn sync_dir_modes(src: &Path, dst: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(m) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.file_type().is_dir() {
            sync_dir_modes(&e.path(), &dst.join(e.file_name()));
        }
    }
    if let Ok(m) = fs::symlink_metadata(src) {
        if m.file_type().is_dir() {
            let _ = fs::set_permissions(dst, fs::Permissions::from_mode(m.permissions().mode()));
        }
    }
}

#[cfg(not(unix))]
fn sync_dir_modes(_src: &Path, _dst: &Path) {}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
