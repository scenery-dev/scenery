//! Directory link management for multi-client skill surfacing.
//!
//! Scenery writes each managed skill exactly once, as a real directory
//! under `~/.agents/skills/<slug>/`. Cursor, Codex, and Gemini CLI all scan
//! that path natively. Claude Code does not, so it gets a directory symlink
//! link at `~/.claude/skills/<slug>` pointing at the canonical directory.
//!
//! # Why links and not copies
//!
//! One copy on disk means one hash to verify, one atomic update (repoint the
//! link), and no N-way divergence between clients.
//!
//! # Why nothing writes through a link
//!
//! A pre-v1.0.51 installer symlinked `~/.claude/skills/<slug>` at a versioned
//! install directory and then wrote *through* it, leaking modifications back
//! into the installer's state. Here the pusher writes only to the canonical
//! directory and links are strictly read-only aliases. Never open a file for
//! writing via a path under a link root.
//!
//! # Platform
//!
//! The link itself is made, read and removed by [`scenery_core::links`]: a
//! symlink on Unix, a junction on Windows (which needs no privilege). When no
//! link can be made (a target on another computer, a file system without
//! junctions, the debug-build test seam) we fall back to a recursive copy and
//! report `LinkMode::Copy` so callers can select the hash-based drift path
//! instead of the link-integrity path. This module keeps ownership and
//! backups.

use anyhow::{bail, Context, Result};
use scenery_core::{fs_retry, links};
use std::fs;
use std::path::Path;

/// How a link target was materialised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// A link (Unix: a symlink; Windows: a junction) — the normal case.
    Link,
    /// A recursive copy, used where no link can be made. Drift for these must
    /// use content hashing.
    Copy,
}

/// Point `link_path` at `canonical`.
///
/// Idempotent, and idempotent *without churn*: an existing correct link is left
/// alone, and so is a real directory left behind by a prior `LinkMode::Copy`
/// fallback whose content already matches `canonical` — that returns
/// [`LinkMode::Copy`] having touched nothing. Only a link pointing elsewhere,
/// or a copy that has actually diverged, is replaced; such a directory is moved
/// into `~/.claude/.scenery-backup/<ts>/links/` before removal, so the
/// replacement is always recoverable — see [`backup_and_remove`].
///
/// Ownership of a real directory is decided by the caller from the state DB
/// (`copy_is_ours`, see `marker::db_owns_link_copy`): the `.scenery-managed.json`
/// sidecar is never trusted, since any skill author can ship one. Refuses to
/// touch a real directory that is not ours — that is user content, and so is
/// one the DB cannot vouch for (a legacy install with no row).
pub fn link_dir(canonical: &Path, link_path: &Path, copy_is_ours: bool) -> Result<LinkMode> {
    link_dir_in(canonical, link_path, copy_is_ours, None)
}

/// [`link_dir`] that also keeps the copy-hash record in `db`'s `sync_state`
/// (key `link_copy_hash:<stored link path>`): when it leaves or writes a
/// copy it records the copy's full-tree hash ([`skill_tree::survey_full`]),
/// and when it makes a link it drops the record. Before a copy is replaced,
/// one whose full-tree hash still equals the record is unedited (it is what
/// Scenery wrote, reproducible from canonical) and is removed without taking
/// a backup slot; anything else is backed up as always. A record that is
/// missing, stale or unreadable can only cost an extra backup, never an
/// edit: the comparison is on the folder's current content, so any edit
/// makes it differ.
///
/// [`skill_tree::survey_full`]: scenery_core::skill_tree::survey_full
pub fn link_dir_recorded(
    canonical: &Path,
    link_path: &Path,
    copy_is_ours: bool,
    db: &Path,
) -> Result<LinkMode> {
    link_dir_in(canonical, link_path, copy_is_ours, Some(db))
}

fn link_dir_in(
    canonical: &Path,
    link_path: &Path,
    copy_is_ours: bool,
    db: Option<&Path>,
) -> Result<LinkMode> {
    if !canonical.is_dir() {
        bail!(
            "links: canonical dir does not exist: {}",
            canonical.display()
        );
    }

    if links::is_link(link_path) {
        if link_is_intact(canonical, link_path)? {
            // Link mode: no tree work, no record (only a stale one dropped).
            if let Some(db) = db {
                forget_copy_hash(db, link_path);
            }
            return Ok(LinkMode::Link);
        }
        links::remove_link(link_path).with_context(|| {
            format!(
                "links: failed to remove stale link: {}",
                link_path.display()
            )
        })?;
    } else if link_path.exists() {
        if !copy_is_ours {
            bail!(
                "links: refusing to replace a real directory at {} — \
                 not Scenery-managed",
                link_path.display()
            );
        }
        // A real directory we materialised ourselves — either a prior
        // `LinkMode::Copy` fallback, or (pre-pivot) a real managed skill dir
        // that lived at the Claude path before `~/.agents/skills` became
        // canonical.
        //
        // If it is already byte-identical to canonical there is nothing to
        // do, and doing something is actively harmful: on a copy-mode host
        // (where no link can be made) the link below always fails, so
        // tearing the directory down and re-copying it would mint a fresh
        // timestamped backup on *every* call — and this function is called on
        // every `push_skill` and every daemon start. That is unbounded disk
        // growth on a recurring trigger. Recognise the settled state and stop.
        //
        // This does not suppress healing where it matters: any divergence
        // (including one introduced by the very next push, which rewrites
        // canonical) falls through to the relink below, so a copy can never
        // persist past a content change. What we skip is converting a copy
        // whose content is already correct — which costs nothing.
        if dirs_identical(canonical, link_path) {
            // Byte-identical to canonical, so reproducible: (re)record it, so
            // a copy made before the record existed, or a stale record,
            // stops costing a backup.
            if let Some(db) = db {
                record_copy_hash(db, link_path);
            }
            return Ok(LinkMode::Copy);
        }
        // Diverged. Back it up, then remove it and re-materialise below so the
        // call stays idempotent and heals into a symlink if possible.
        //
        // The backup is what makes this recoverable: the DB proves
        // Scenery *wrote* the directory, but not that its current content
        // is still reproducible — a restored backup or a hand-customised
        // skill dir carries the marker too. Every other destructive path in
        // this codebase has a ledger behind it (the migrator backs up before
        // each takeover, `push_skill` journals its own push); this one now
        // does as well.
        let unedited = db.and_then(|db| recorded_copy_hash(db, link_path));
        backup_and_remove(link_path, unedited.as_deref())?;
        if let Some(db) = db {
            forget_copy_hash(db, link_path);
        }
    }

    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("links: failed to create link parent: {}", parent.display())
        })?;
    }

    match make_link(canonical, link_path) {
        Ok(()) => Ok(LinkMode::Link),
        Err(e) => {
            tracing::warn!(
                error = %e,
                link = %link_path.display(),
                "links: no link could be made, falling back to copy"
            );
            copy_tree(canonical, link_path)?;
            if let Some(db) = db {
                record_copy_hash(db, link_path);
            }
            Ok(LinkMode::Copy)
        }
    }
}

/// [`links::create_dir_link`], or (tests) a failure on a thread that asked
/// for copy mode.
fn make_link(canonical: &Path, link_path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if NO_LINKS.with(|f| f.get()) {
        return Err(std::io::Error::other("no link can be made (test)"));
    }
    links::create_dir_link(canonical, link_path)
}

// ── Copy-hash record ──────────────────────────────────────────────────────────

/// `sync_state` key of the copy-hash record for one client path.
fn copy_hash_key(link_path: &Path) -> String {
    format!(
        "link_copy_hash:{}",
        scenery_core::path_key::stored(link_path)
    )
}

/// The full-tree hash of the folder at `p`, `None` when it cannot be read.
fn full_tree_hash(p: &Path) -> Option<String> {
    scenery_core::skill_tree::survey_full(p)
        .ok()
        .map(|s| s.tree_hash)
}

/// `state.db` opened read-write, never created.
fn open_db(db: &Path) -> Option<rusqlite::Connection> {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(5)).ok()?;
    Some(conn)
}

/// The recorded hash of the copy Scenery last wrote at `link_path`.
fn recorded_copy_hash(db: &Path, link_path: &Path) -> Option<String> {
    use rusqlite::OptionalExtension;
    open_db(db)?
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            [copy_hash_key(link_path)],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
}

/// Record the full-tree hash of the copy now at `link_path`. A failure only
/// means the next replacement takes a backup.
fn record_copy_hash(db: &Path, link_path: &Path) {
    let Some(hash) = full_tree_hash(link_path) else {
        forget_copy_hash(db, link_path);
        return;
    };
    let done = open_db(db).is_some_and(|c| {
        c.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [copy_hash_key(link_path), hash],
        )
        .is_ok()
    });
    if !done {
        tracing::warn!(
            "links: could not record the hash of a copy; its next replacement is backed up"
        );
    }
}

/// Drop the copy-hash record for `link_path`.
fn forget_copy_hash(db: &Path, link_path: &Path) {
    if let Some(c) = open_db(db) {
        let _ = c.execute(
            "DELETE FROM sync_state WHERE key = ?1",
            [copy_hash_key(link_path)],
        );
    }
}

#[cfg(test)]
thread_local! {
    static NO_LINKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests: on this thread, no link can be made (copy mode).
#[cfg(test)]
pub(crate) fn no_links_on_this_thread(on: bool) {
    NO_LINKS.with(|f| f.set(on));
}

/// Remove `link_path`, whether it is a symlink or a copied directory.
/// Idempotent — absent is success. Never touches the canonical directory.
///
/// This is the exact inverse of [`link_dir`] and applies the **same ownership
/// rule**: a real directory here is removed only when the state DB vouches
/// for it (`copy_is_ours`), never on the strength of a marker file. The two disagreeing is a data-loss bug —
/// `link_dir` refuses to replace an unmarked real directory because it is user
/// content, and drift can legitimately report that same directory as
/// `link_replaced`, after which a policy-driven `remove_skill` calls straight
/// into here. Refusing (with an error the caller logs) leaves the user's
/// directory intact; the canonical copy is still removed by `remove_skill`.
///
/// A marked directory is a `LinkMode::Copy` materialisation of ours, but the
/// marker proves only that Scenery *wrote* it — not that its current
/// content is still reproducible (a restored backup or hand-edited copy
/// carries the marker too). So it goes through [`backup_and_remove`] like
/// every other destructive step on this path, not `remove_dir_all`.
///
/// A symlink is unlinked outright: removing a link destroys no data.
pub fn unlink_dir(link_path: &Path, copy_is_ours: bool) -> Result<()> {
    unlink_dir_in(link_path, copy_is_ours, None)
}

/// [`unlink_dir`] that also drops the copy-hash record ([`link_dir_recorded`])
/// once the path is gone. A copy is still always backed up here: its
/// canonical is usually being removed with it, so nothing could reproduce it.
pub fn unlink_dir_recorded(link_path: &Path, copy_is_ours: bool, db: &Path) -> Result<()> {
    unlink_dir_in(link_path, copy_is_ours, Some(db))
}

fn unlink_dir_in(link_path: &Path, copy_is_ours: bool, db: Option<&Path>) -> Result<()> {
    if links::is_link(link_path) {
        links::remove_link(link_path)
            .with_context(|| format!("links: failed to remove link: {}", link_path.display()))?;
    } else if link_path.is_dir() {
        if !copy_is_ours {
            bail!(
                "links: refusing to remove a real directory at {} — \
                 not Scenery-managed",
                link_path.display()
            );
        }
        backup_and_remove(link_path, None)?;
    }
    if let Some(db) = db {
        forget_copy_hash(db, link_path);
    }
    Ok(())
}

/// True iff `link_path` is a link resolving to `canonical`
/// ([`scenery_core::links::points_at`]).
///
/// Both sides are canonicalized so `/var` vs `/private/var` on macOS and any
/// intermediate links compare equal; on Windows case and the `\\?\` prefix
/// do not matter. A dangling link is `false`.
pub fn link_is_intact(canonical: &Path, link_path: &Path) -> Result<bool> {
    Ok(links::points_at(link_path, canonical))
}

// ── Content comparison ────────────────────────────────────────────────────────

/// Chunk size for the streaming file comparison. Fixed, so comparing a tree
/// costs O(1) memory regardless of how large the files in it are.
const COMPARE_CHUNK: usize = 64 * 1024;

/// True iff `a` and `b` are identical directory trees.
///
/// Bounded by construction: entries are compared pairwise with an early return
/// on the first difference, and file contents stream through a fixed-size
/// buffer rather than being read into memory. A tree that differs in its first
/// entry costs one `read_dir` pair.
///
/// Never follows links — `symlink_metadata` classifies, and a symlink is
/// compared by its *target*, so a link is never confused with the file it
/// points at. Any read error yields `false`: "cannot prove they match" must
/// never be mistaken for "they match", because a false match suppresses the
/// relink.
///
/// Used by `link_dir` alone to decide whether an existing real directory at
/// the link path already matches canonical closely enough to leave in place
/// (the `LinkMode::Copy` steady state). Drift's hot-path check
/// (`drift::check_link_integrity`) does *not* call this: it compares the two
/// trees' whole-tree hashes through the stamp-keyed tree cache, so an
/// unchanged copy costs a metadata walk per scan, not a content read.
fn dirs_identical(a: &Path, b: &Path) -> bool {
    dirs_identical_inner(a, b).unwrap_or(false)
}

fn dirs_identical_inner(a: &Path, b: &Path) -> Result<bool> {
    let mut names_a = read_dir_names(a)?;
    let mut names_b = read_dir_names(b)?;
    if names_a.len() != names_b.len() {
        return Ok(false);
    }
    names_a.sort();
    names_b.sort();
    if names_a != names_b {
        return Ok(false);
    }

    for name in &names_a {
        let pa = a.join(name);
        let pb = b.join(name);
        let ma = fs::symlink_metadata(&pa)
            .with_context(|| format!("links: failed to stat {}", pa.display()))?;
        let mb = fs::symlink_metadata(&pb)
            .with_context(|| format!("links: failed to stat {}", pb.display()))?;

        if ma.is_symlink() || mb.is_symlink() {
            // Compare nested links by target; never traverse them.
            if !(ma.is_symlink() && mb.is_symlink()) {
                return Ok(false);
            }
            let ta = fs::read_link(&pa)
                .with_context(|| format!("links: failed to read link {}", pa.display()))?;
            let tb = fs::read_link(&pb)
                .with_context(|| format!("links: failed to read link {}", pb.display()))?;
            if ta != tb {
                return Ok(false);
            }
        } else if ma.is_dir() || mb.is_dir() {
            if !(ma.is_dir() && mb.is_dir()) {
                return Ok(false);
            }
            if !dirs_identical_inner(&pa, &pb)? {
                return Ok(false);
            }
        } else {
            if ma.len() != mb.len() {
                return Ok(false);
            }
            if !files_identical(&pa, &pb)? {
                return Ok(false);
            }
        }
    }

    Ok(true)
}

fn read_dir_names(dir: &Path) -> Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for entry in
        fs::read_dir(dir).with_context(|| format!("links: failed to read {}", dir.display()))?
    {
        let entry = entry.context("links: failed to read dir entry")?;
        names.push(entry.file_name());
    }
    Ok(names)
}

/// Stream two same-sized files through fixed buffers, returning on the first
/// differing chunk. Never holds more than `2 * COMPARE_CHUNK` bytes.
fn files_identical(a: &Path, b: &Path) -> Result<bool> {
    let mut fa =
        fs::File::open(a).with_context(|| format!("links: failed to open {}", a.display()))?;
    let mut fb =
        fs::File::open(b).with_context(|| format!("links: failed to open {}", b.display()))?;

    let mut buf_a = vec![0u8; COMPARE_CHUNK];
    let mut buf_b = vec![0u8; COMPARE_CHUNK];

    loop {
        let n = read_full(&mut fa, &mut buf_a)
            .with_context(|| format!("links: failed to read {}", a.display()))?;
        let m = read_full(&mut fb, &mut buf_b)
            .with_context(|| format!("links: failed to read {}", b.display()))?;
        if n != m {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

/// Fill `buf` as far as EOF allows, so the two sides stay chunk-aligned even
/// when a single `read` returns short.
fn read_full(f: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    let mut filled = 0;
    while filled < buf.len() {
        match f.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Move `dir` into a timestamped run directory under
/// `~/.claude/.scenery-backup/<ts>/links/<name>`, then ensure `dir` is gone.
///
/// Uses the same backup root and `%Y-%m-%dT%H%M%SZ` run-directory convention as
/// the F1 migrator (`managed_paths::migrate_existing`), so recovered content
/// sits alongside every other Scenery backup rather than in a new location
/// of its own. No `manifest.json` is written, so `rollback::list_backups`
/// deliberately skips these runs — `migrate rollback` restores *takeovers* of
/// user content, and re-materialising a link's stale copy over the canonical
/// directory is not that. The copy is here to be recoverable by hand.
///
/// After each new backup the backups of this name are pruned to three
/// ([`prune_link_backups`]), always keeping the one just written; a failure
/// to prune is only logged.
///
/// `unedited`: the full-tree hash Scenery recorded for the copy it wrote here
/// ([`link_dir_recorded`]). When the folder still hashes to it, it holds
/// nothing of the user's, so no backup is kept: on the rename path the moved
/// folder is hashed (so nothing can change between the check and the
/// removal) and then removed; on the copy path the folder is hashed and
/// removed in place. Removal goes through `fs_retry::remove_dir_all`; a tree
/// it refuses stays a backup (rename path) or fails the call (copy path).
///
/// Prefers a rename (cheap, atomic within a filesystem) and falls back to a
/// recursive copy on **any** rename error — not only `EXDEV`. Crossing a
/// device is the expected reason (`$HOME` on a different volume than the skill
/// root), but the fallback is deliberately not conditioned on the errno: a
/// permission or busy-file failure must reach the copy path too, because the
/// alternative is refusing to back up and therefore refusing to remove. If neither
/// succeeds the error propagates and the caller must NOT delete: an
/// unrecoverable removal is worse than a failed relink, which leaves Claude
/// Code pointed at the pre-existing directory.
fn backup_and_remove(dir: &Path, unedited: Option<&str>) -> Result<()> {
    let name = dir
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("links: path has no final component: {}", dir.display()))?;

    let home = scenery_core::home::home_dir()
        .ok_or_else(|| anyhow::anyhow!("links: HOME directory not resolvable for backup"))?;
    // Unique per call: a bare 1-second stamp let two backups in one second
    // merge into the same directory.
    let ts = format!(
        "{}-{}",
        scenery_core::timefmt::stamp_compact(scenery_core::timefmt::now()),
        scenery_core::safe_copy::unique_token()
    );
    let backup_root = home
        .join(".claude")
        .join(".scenery-backup")
        .join(&ts)
        .join("links");

    fs::create_dir_all(&backup_root).with_context(|| {
        format!(
            "links: failed to create backup dir: {}",
            backup_root.display()
        )
    })?;

    let dest = backup_root.join(name);

    let is_unedited = |p: &Path| unedited.is_some_and(|h| full_tree_hash(p).as_deref() == Some(h));

    match fs_retry::rename(dir, &dest) {
        Ok(()) => {
            if is_unedited(&dest) {
                match fs_retry::remove_dir_all(&dest) {
                    Ok(()) => {
                        drop_empty_run(&backup_root);
                        tracing::debug!(
                            path = %dir.display(),
                            "links: removed an unedited copy without a backup"
                        );
                        return Ok(());
                    }
                    Err(e) => tracing::debug!(
                        error = %e,
                        "links: an unedited copy could not be removed; kept as a backup"
                    ),
                }
            }
            tracing::info!(
                from = %dir.display(),
                to = %dest.display(),
                "links: backed up pre-existing managed dir before relinking"
            );
            prune_after_backup(&home, name, &ts);
            return Ok(());
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "links: rename into backup failed, falling back to copy"
            );
        }
    }

    if is_unedited(dir) {
        drop_empty_run(&backup_root);
        fs_retry::remove_dir_all(dir).with_context(|| {
            format!(
                "links: failed to remove an unedited copy: {}",
                dir.display()
            )
        })?;
        return Ok(());
    }

    copy_tree(dir, &dest).with_context(|| {
        format!(
            "links: refusing to remove {} — could not back it up to {}",
            dir.display(),
            dest.display()
        )
    })?;
    tracing::info!(
        from = %dir.display(),
        to = %dest.display(),
        "links: backed up pre-existing managed dir before relinking"
    );
    // Pruned before the removal: a removal that fails (a file held open)
    // is retried on every push, and each retry takes a new backup.
    prune_after_backup(&home, name, &ts);

    fs_retry::remove_dir_all(dir)
        .with_context(|| format!("links: failed to remove stale copy: {}", dir.display()))?;
    Ok(())
}

/// Remove `<ts>/links` and `<ts>` of a run that kept nothing (each only when
/// empty).
fn drop_empty_run(backup_root: &Path) {
    if fs_retry::remove_dir(backup_root).is_ok() {
        if let Some(run) = backup_root.parent() {
            let _ = fs_retry::remove_dir(run);
        }
    }
}

/// How many link backups of one name [`backup_and_remove`] keeps (owner
/// answer 3, 2026-12-26, every platform).
const LINK_BACKUPS_KEPT: usize = 3;

/// Prune after a new backup in run folder `ts`, which is always kept (see
/// [`prune_link_backups_keeping`]). A failure never fails the backup or the
/// relink: it is logged with relative names only.
fn prune_after_backup(home: &Path, name: &std::ffi::OsStr, ts: &str) {
    let Some(name) = name.to_str() else {
        tracing::warn!("links: a backup name that is not Unicode is not pruned");
        return;
    };
    if let Err(e) = prune_link_backups_keeping(home, name, LINK_BACKUPS_KEPT, Some(ts)) {
        tracing::warn!(skill = name, error = %e, "links: could not prune old link backups");
    }
}

/// Keep the newest `keep` of the `~/.claude/.scenery-backup/<ts>/links/<name>`
/// folders [`backup_and_remove`] wrote and remove the others, then remove
/// `<ts>/links` and `<ts>` when that left them empty. Returns how many
/// backups it removed.
///
/// Only folders of exactly that shape are touched:
/// - `name` must be one plain path component (not empty, no separator, not
///   `.` or `..`), and it is matched byte for byte against the entries of
///   `links`, on every platform: `foo` never matches `foo-bar`, and never
///   `Foo` either (on a case-insensitive file system that means a backup
///   written under another spelling is kept, never one of another skill
///   removed). `backup_and_remove` always writes the slug as given.
/// - `<ts>` must parse as the run-folder name the backup code writes:
///   `YYYY-MM-DDTHHMMSSZ` (the migrator's form, and link backups before the
///   unique token) optionally followed by `-<hex nanos>-<pid>-<seq>`. Any
///   other name is never counted and never touched. Order is by the parsed
///   time, then the nanosecond token, then the sequence number, then the
///   whole name, so it is deterministic.
/// - `.scenery-backup`, `<ts>`, `links` and `<name>` are classified without
///   following anything ([`scenery_core::reparse::classify`]); a link or any
///   other reparse point is skipped (never counted, never removed).
///
/// Removal goes through [`fs_retry::remove_dir_all`]. A tree it refuses (one
/// holding an online-only file on Windows) is kept and not counted in the
/// return value; no other backup is removed in its place. `<ts>/links` and
/// `<ts>` are only ever removed with [`fs_retry::remove_dir`], which fails
/// on a folder that holds anything: a run folder also holds other skills'
/// and other kinds' backups (the migrator's `manifest.json` and its trees).
///
/// No record points at a link backup (`rollback::list_backups` reads only
/// run folders with a `manifest.json`, whose entries never name `links/`; the
/// restore journal covers `restore-backups/` under the data dir, which this
/// never touches), so nothing is left pointing at a removed folder.
pub fn prune_link_backups(home: &Path, name: &str, keep: usize) -> Result<usize> {
    prune_link_backups_keeping(home, name, keep, None)
}

/// [`prune_link_backups`] that never removes the backup in run folder
/// `protect` (the one `backup_and_remove` just wrote) and counts it as one of
/// the `keep`: with `keep = 3` it stays with the two newest others, wherever
/// its stamp ranks (a clock stepped back makes a new backup look old).
fn prune_link_backups_keeping(
    home: &Path,
    name: &str,
    keep: usize,
    protect: Option<&str>,
) -> Result<usize> {
    use scenery_core::reparse::{classify, Entry};
    use std::path::Component;

    let mut parts = Path::new(name).components();
    let single = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(c)), None) if c == std::ffi::OsStr::new(name)
    );
    if !single || name.contains(['/', '\\']) {
        bail!("links: not a single folder name: {name:?}");
    }

    let base = home.join(".claude").join(".scenery-backup");
    match classify(&base)? {
        Entry::Dir => {}
        Entry::Missing => return Ok(0),
        _ => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    "links: .scenery-backup is a link or special folder; old link backups are not pruned"
                );
            });
            return Ok(0);
        }
    }

    let mut found: Vec<(RunKey, std::ffi::OsString)> = Vec::new();
    for entry in fs::read_dir(&base).context("links: failed to read the backup folder")? {
        let Ok(entry) = entry else { continue };
        let ts = entry.file_name();
        let Some(key) = ts.to_str().and_then(parse_run_name) else {
            continue;
        };
        let run = base.join(&ts);
        let links = run.join("links");
        if !matches!(classify(&run), Ok(Entry::Dir)) || !matches!(classify(&links), Ok(Entry::Dir))
        {
            continue;
        }
        let Ok(names) = fs::read_dir(&links) else {
            continue;
        };
        let here = names
            .flatten()
            .any(|e| e.file_name() == std::ffi::OsStr::new(name));
        if here && matches!(classify(&links.join(name)), Ok(Entry::Dir)) {
            found.push((key, ts));
        }
    }

    // Newest first; the protected backup holds one of the `keep` places.
    found.sort_by(|a, b| b.cmp(a));
    let before = found.len();
    found.retain(|(_, ts)| !protect.is_some_and(|p| ts == std::ffi::OsStr::new(p)));
    let slots = keep.saturating_sub(before - found.len());
    let mut removed = 0;
    for (_, ts) in found.into_iter().skip(slots) {
        let run = base.join(&ts);
        let links = run.join("links");
        let rel = format!("{}/links/{name}", ts.to_string_lossy());
        match fs_retry::remove_dir_all(&links.join(name)) {
            Ok(()) => removed += 1,
            Err(e) if fs_retry::is_reparse_refusal(&e) => {
                tracing::debug!(backup = %rel, "links: an old backup holds an online-only file; kept");
                continue;
            }
            Err(e) => {
                tracing::warn!(backup = %rel, error = %e, "links: could not remove an old backup");
                continue;
            }
        }
        // Each succeeds only when the folder is empty.
        if fs_retry::remove_dir(&links).is_ok() {
            let _ = fs_retry::remove_dir(&run);
        }
    }
    Ok(removed)
}

/// Sort key of a run folder name: (date and time, nanosecond token,
/// sequence number, whole name).
type RunKey = ((i32, u8, u8, u8, u8, u8), u128, u64, String);

/// Parse `YYYY-MM-DDTHHMMSSZ` with an optional `-<hex>-<decimal>-<decimal>`
/// tail (`timefmt::stamp_compact` plus `safe_copy::unique_token`).
fn parse_run_name(s: &str) -> Option<RunKey> {
    let b = s.as_bytes();
    if b.len() < 18 || !s.is_char_boundary(18) {
        return None;
    }
    let (stamp, tail) = s.split_at(18);
    let sb = stamp.as_bytes();
    let shape_ok = sb.iter().enumerate().all(|(i, c)| match i {
        4 | 7 => *c == b'-',
        10 => *c == b'T',
        17 => *c == b'Z',
        _ => c.is_ascii_digit(),
    });
    if !shape_ok {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp[r].parse::<u32>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(13..15)?, num(15..17)?);
    let month_t = time::Month::try_from(u8::try_from(month).ok()?).ok()?;
    time::Date::from_calendar_date(i32::try_from(year).ok()?, month_t, u8::try_from(day).ok()?)
        .ok()?;
    time::Time::from_hms(
        u8::try_from(hour).ok()?,
        u8::try_from(minute).ok()?,
        u8::try_from(second).ok()?,
    )
    .ok()?;
    let (nanos, seq) = if tail.is_empty() {
        (0, 0)
    } else {
        let mut t = tail.strip_prefix('-')?.split('-');
        let (hex, pid, seq) = (t.next()?, t.next()?, t.next()?);
        if t.next().is_some()
            || [hex, pid, seq].iter().any(|p| p.is_empty())
            || !hex.bytes().all(|c| c.is_ascii_hexdigit())
            || !pid.bytes().all(|c| c.is_ascii_digit())
            || !seq.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        pid.parse::<u32>().ok()?;
        (
            u128::from_str_radix(hex, 16).ok()?,
            seq.parse::<u64>().ok()?,
        )
    };
    let as_u8 = |v: u32| u8::try_from(v).ok();
    Some((
        (
            i32::try_from(year).ok()?,
            as_u8(month)?,
            as_u8(day)?,
            as_u8(hour)?,
            as_u8(minute)?,
            as_u8(second)?,
        ),
        nanos,
        seq,
        s.to_string(),
    ))
}

/// Recursive directory copy used by the backup fallback. Symlink-safe.
fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    scenery_core::safe_copy::copy_tree(src, dst)
        .map(|_| ())
        .with_context(|| format!("links: failed to copy {}", src.display()))
}
