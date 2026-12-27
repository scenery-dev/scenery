//! `scenery sync choose --use <stray>`: a held stray copy of a skill becomes
//! the content of the copy Scenery already syncs at `~/.agents/skills/<slug>`
//! (the user's own skill or an active catalog install). The CLI picks the two
//! copies from the inventory; this module does the crash-safe swap.
//!
//! # Order
//!
//! Under the skill-removal lock (the free-mode command lock, also taken by
//! IT removals and drift's deletion check):
//!
//! 1. any earlier interrupted swap is settled ([`recover`]);
//! 2. the synced copy's CURRENT tree (sidecar included) is backed up and
//!    journaled: `managed` / `file_delete`, `detail.reason = "sync_use"`,
//!    `detail.role = "replaced"`. Not `adopted`: it is not a pre-Scenery
//!    original, so the uninstall replay never puts it back at the path; the
//!    uninstall saves it to the report's `edited/` area when nothing else keeps
//!    that content (and `skill uninstall` keeps these entries). The backup is
//!    re-hashed and must equal the live tree;
//! 3. the stray is backed up and journaled like a `sync choose` copy
//!    (`adopted` / `file_delete`, `detail.reason = "sync_use"`): Restore
//!    original setup puts it back at its own path. Verified the same way.
//!    Both backups are flushed to the drive ([`super::durable::sync_tree`],
//!    `F_FULLFSYNC` on macOS). A failure in steps 2-3 removes the backups and
//!    entries it made, but only while the trees still equal what was recorded
//!    (the free-mode manage rollback rule);
//! 4. an intent file `<data>/sync-use/<slug>/intent.json` is written and
//!    flushed (with the journal) BEFORE either tree is touched;
//! 5. the new tree is built at `<data>/sync-use/<slug>/new` (the stray's files
//!    plus the synced copy's sidecar) and flushed, the synced tree is renamed
//!    to `old` and `new` into its place, both folders are flushed, and the
//!    intent is marked `committed` and flushed;
//! 6. the stray is renamed into the work folder (only while it still equals
//!    its backup) and deleted there, Claude Code's link is made at
//!    `~/.claude/skills/<slug>` when the stray held that path (one `symlink`
//!    call; anything there is left alone), the stray's hold row is deleted,
//!    `old` is removed (backed up once more first if it no longer equals the
//!    first backup) and the work folder goes.
//!
//! The marker baseline is not touched: drift sees the new tree as a local
//! edit and uploads it (own: a private version; catalog: a branch). While a
//! swap is in flight the pusher does not write that skill ([`in_flight`]).
//!
//! # Recovery
//!
//! [`recover`] runs at daemon start, at the start of each drift cycle and
//! discoveries tick, at the start of every `sync choose`, and in `uninstall`
//! before the free-mode restore. It is decided by the disk: before the commit
//! (no `committed` stage, and not "`old` present, synced path present, `new`
//! gone") it ROLLS BACK (`old` back into place, `new` deleted); after it, it
//! ROLLS FORWARD (step 6; a parked stray is deleted: it was verified before
//! it was parked, and a partial tree there is an interrupted delete). If the
//! synced path was filled again while its tree was set aside, what is there
//! stays, `old` is kept in a verified backup unless the first backup already
//! holds exactly it, and the swap is dropped. A work folder whose intent is
//! missing or unreadable is removed only when it holds no tree (`old`, `new`
//! or a parked `stray`); otherwise everything is kept and reported, and
//! `--use` of that skill refuses. Both backups exist from step 4 on, so
//! nothing is lost either way.

use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use scenery_core::fs_retry;
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::safe_copy::{copy_tree, tree_fingerprint};
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::warn;

use super::durable::{sync_path, sync_tree};

/// `detail.reason` of both backups a swap takes.
pub const REASON: &str = "sync_use";
/// `detail.role` of the backup of the content a swap replaced.
pub const ROLE_REPLACED: &str = "replaced";
const DIR: &str = "sync-use";
const STAGE_PREPARED: &str = "prepared";
const STAGE_COMMITTED: &str = "committed";

/// The points a test can stop the swap at, as a crash would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    AfterBackups,
    AfterIntent,
    AfterStage,
    AfterMoveOld,
    AfterSwap,
    AfterCommit,
    /// The stray is parked in the work folder, not yet deleted.
    InStrayRemoval,
    AfterStrayRemoved,
    AfterRelink,
    /// Recovery: the synced tree was put back, `new` not yet removed.
    RollbackAfterRestore,
}

/// Test hooks; production passes `UseHooks::default()`.
#[derive(Default, Clone, Copy)]
pub struct UseHooks {
    /// Stop right after this step, leaving everything as a crash would.
    pub crash_at: Option<Step>,
    /// Called with Claude Code's link path just before the link is made.
    pub before_relink: Option<fn(&Path)>,
    /// Called with each tree right after it was flushed to the drive.
    pub synced: Option<fn(&Path)>,
    /// Called with each backup right after it was written, before it is
    /// checked (a test corrupts it to make the check fail).
    pub after_backup: Option<fn(&Path)>,
}

/// What to swap. Paths are absolute; the CLI has checked they are the two
/// copies of `slug` in the client skill folders.
pub struct UseRequest<'a> {
    pub root: &'a Path,
    pub home: &'a Path,
    pub slug: &'a str,
    pub canonical: &'a Path,
    pub stray: &'a Path,
}

/// Claude Code's link after the swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relink {
    /// The stray was not at `~/.claude/skills/<slug>`.
    NotNeeded,
    Made,
    /// Something was at the path (or the call failed): left as it is.
    Blocked(String),
}

#[derive(Debug, Clone)]
pub struct UseOutcome {
    pub backup_canonical: Utf8PathBuf,
    pub backup_stray: Utf8PathBuf,
    /// The synced copy differed from its marker baseline (an edit not
    /// uploaded yet); it is in `backup_canonical`.
    pub had_unsynced_edits: bool,
    /// `false`: the stray changed after its backup and was left in place.
    pub stray_removed: bool,
    pub relink: Relink,
}

/// The crash-recovery record of one swap.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Intent {
    slug: String,
    canonical: PathBuf,
    stray: PathBuf,
    claude_link: Option<PathBuf>,
    backup_canonical: String,
    backup_stray: String,
    /// `tree_fingerprint` of the synced tree, everything included.
    canonical_fp: String,
    /// `tree_fingerprint` of the stray, everything included.
    stray_fp: String,
    /// `tree_fingerprint` of the stray without a root sidecar (what the
    /// synced path holds after the swap, sidecar aside).
    stray_content_fp: String,
    stage: String,
}

/// Failed: rolled back (or forward) by [`recover_locked`] before returning.
/// Crashed: a test hook stopped it; nothing was cleaned up.
#[derive(Debug)]
enum Stop {
    Crashed,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        Stop::Failed(e)
    }
}

type Step6 = std::result::Result<(bool, Relink), Stop>;

fn work_dir(root: &Path, slug: &str) -> PathBuf {
    root.join(DIR).join(slug)
}

fn hook(h: &UseHooks, step: Step) -> std::result::Result<(), Stop> {
    if h.crash_at == Some(step) {
        return Err(Stop::Crashed);
    }
    Ok(())
}

fn flush(h: &UseHooks, tree: &Path) -> Result<()> {
    sync_tree(tree)?;
    if let Some(f) = h.synced {
        f(tree);
    }
    Ok(())
}

fn utf8(p: &Path) -> Result<&Utf8Path> {
    Utf8Path::from_path(p)
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", p.display()))
}

fn journal_in(root: &Path) -> Result<RestoreJournal> {
    let r = Utf8PathBuf::from_path_buf(root.to_path_buf()).map_err(|p| {
        anyhow::anyhow!("Scenery's data folder is not valid UTF-8: {}", p.display())
    })?;
    Ok(RestoreJournal::new(r))
}

fn db_path(root: &Path) -> PathBuf {
    root.join("state.db")
}

/// Flush a file and its folder to disk.
fn fsync_file_and_dir(file: &Path) -> Result<()> {
    sync_path(file)?;
    if let Some(dir) = file.parent() {
        sync_path(dir)?;
    }
    Ok(())
}

fn write_intent(root: &Path, intent: &Intent) -> Result<()> {
    let dir = work_dir(root, &intent.slug);
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let tmp = dir.join("intent.json.tmp");
    let body = serde_json::to_vec_pretty(intent).context("could not encode the intent")?;
    fs::write(&tmp, body).with_context(|| format!("could not write {}", tmp.display()))?;
    fsync_file_and_dir(&tmp)?;
    let path = dir.join("intent.json");
    fs_retry::rename(&tmp, &path).with_context(|| format!("could not write {}", path.display()))?;
    fsync_file_and_dir(&path)?;
    if let Some(parent) = dir.parent() {
        let _ = sync_path(parent);
    }
    Ok(())
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn fp(p: &Path) -> Result<String> {
    tree_fingerprint(p, &[]).with_context(|| format!("could not read {}", p.display()))
}

fn content_fp(p: &Path) -> Result<String> {
    tree_fingerprint(p, &[MANAGED_MARKER_FILENAME])
        .with_context(|| format!("could not read {}", p.display()))
}

/// Is there an unfinished swap for `slug`?
pub fn in_flight(root: &Path, slug: &str) -> bool {
    exists(&work_dir(root, slug))
}

/// Make the stray the synced copy's content. See the module docs.
pub fn use_stray(req: &UseRequest, hooks: &UseHooks) -> Result<UseOutcome> {
    let db = db_path(req.root);
    let _lock = match super::marker::try_lock_skill_removal(&db)? {
        Some(l) => l,
        None => anyhow::bail!(
            "another Scenery command or the runner is changing skills right now; try again in \
             a moment"
        ),
    };
    for note in recover_locked(req.root, req.home) {
        warn!(note, "sync use: settled an earlier interrupted swap");
    }
    anyhow::ensure!(
        !in_flight(req.root, req.slug),
        "an earlier change to this skill could not be finished; nothing was changed"
    );
    let journal = journal_in(req.root)?;
    match run(req, hooks, &journal) {
        Ok(o) => Ok(o),
        Err(Stop::Crashed) => anyhow::bail!("stopped by a test hook"),
        Err(Stop::Failed(e)) => {
            for note in recover_locked(req.root, req.home) {
                warn!(note, "sync use: undid the interrupted swap");
            }
            Err(e)
        }
    }
}

/// One verified backup made before the intent: undone on a failure there
/// while the tree it copied still equals `fp`.
struct Taken {
    tree: PathBuf,
    fp: String,
    backup: Utf8PathBuf,
}

/// Steps 2-3 failed before the intent: drop each backup and its journal
/// entry whose tree still equals what was recorded (nothing changed, so the
/// backup holds nothing the tree does not); keep the others.
fn undo_backups(journal: &RestoreJournal, taken: &[Taken]) {
    for t in taken {
        if fp(&t.tree).ok().as_deref() != Some(t.fp.as_str()) {
            continue;
        }
        let b = t.backup.to_string();
        if let Err(e) = journal.remove_where(|e| e.backup_path.as_deref() == Some(b.as_str())) {
            warn!(error = %e, "sync use: could not drop the journal entry of an undone backup");
            continue;
        }
        let _ = fs_retry::remove_dir_all(t.backup.as_std_path());
        // `<ts>/<category>/` were made for this backup alone: gone when empty.
        let mut up = t.backup.as_std_path().parent();
        for _ in 0..2 {
            match up {
                Some(d) if fs::remove_dir(d).is_ok() => up = d.parent(),
                _ => break,
            }
        }
    }
}

/// Back up `tree` and journal it, then flush and verify the backup.
fn back_up(
    journal: &RestoreJournal,
    req: &UseRequest,
    tree: &Path,
    replaced: bool,
    hooks: &UseHooks,
    taken: &mut Vec<Taken>,
) -> Result<Utf8PathBuf> {
    let want = fp(tree)?;
    let backup = if replaced {
        let dest = journal.new_backup_dest("sync-use", req.slug);
        journal.backup_tree_to(utf8(tree)?, &dest)?;
        journal
            .append(
                JournalEntry::new(
                    JournalOp::FileDelete,
                    JournalSource::Managed,
                    tree.to_string_lossy(),
                )
                .with_slug(req.slug)
                .with_backup_path(dest.to_string())
                .with_detail(serde_json::json!({
                    "reason": REASON,
                    "role": ROLE_REPLACED,
                    "stray": req.stray.to_string_lossy(),
                })),
            )
            .context("could not record the backup of the synced copy")?;
        dest
    } else {
        super::takeover::back_up_before_delete_as(journal, req.slug, tree, REASON)?
    };
    taken.push(Taken {
        tree: tree.to_path_buf(),
        fp: want.clone(),
        backup: backup.clone(),
    });
    if let Some(h) = hooks.after_backup {
        h(backup.as_std_path());
    }
    flush(hooks, backup.as_std_path())?;
    anyhow::ensure!(
        fp(backup.as_std_path())? == want && fp(tree)? == want,
        "{} changed while it was being backed up; nothing was changed",
        if replaced {
            "the synced copy"
        } else {
            "this copy"
        }
    );
    Ok(backup)
}

fn run(
    req: &UseRequest,
    hooks: &UseHooks,
    journal: &RestoreJournal,
) -> std::result::Result<UseOutcome, Stop> {
    let (c, s) = (req.canonical, req.stray);
    if !is_real_dir(c) || !is_real_dir(s) {
        return Err(anyhow::anyhow!("one of the copies is not a folder").into());
    }
    let had_unsynced_edits = rusqlite::Connection::open(db_path(req.root))
        .map(|conn| super::local_edits::tree_is_dirty(&conn, &c.to_string_lossy(), c))
        .unwrap_or(false);

    // 2-3. Both trees, verified and flushed; undone on a failure here.
    let mut taken = Vec::new();
    let backups = back_up(journal, req, c, true, hooks, &mut taken).and_then(|bc| {
        let bs = back_up(journal, req, s, false, hooks, &mut taken)?;
        fsync_file_and_dir(journal.journal_path().as_std_path())?;
        Ok((bc, bs))
    });
    let (backup_canonical, backup_stray) = match backups {
        Ok(b) => b,
        Err(e) => {
            undo_backups(journal, &taken);
            return Err(Stop::Failed(e));
        }
    };
    hook(hooks, Step::AfterBackups)?;

    // 4. The intent, flushed with the journal before any tree is touched.
    let claude = req.home.join(".claude").join("skills").join(req.slug);
    let mut intent = Intent {
        slug: req.slug.to_string(),
        canonical: c.to_path_buf(),
        stray: s.to_path_buf(),
        claude_link: (s == claude).then_some(claude),
        backup_canonical: backup_canonical.to_string(),
        backup_stray: backup_stray.to_string(),
        canonical_fp: taken[0].fp.clone(),
        stray_fp: taken[1].fp.clone(),
        stray_content_fp: content_fp(s)?,
        stage: STAGE_PREPARED.into(),
    };
    write_intent(req.root, &intent)?;
    hook(hooks, Step::AfterIntent)?;

    // 5. Build beside and flush, then swap with two renames.
    let wd = work_dir(req.root, req.slug);
    let (new, old) = (wd.join("new"), wd.join("old"));
    copy_tree(s, &new).context("could not copy this copy's files")?;
    let sidecar = c.join(MANAGED_MARKER_FILENAME);
    if exists(&sidecar) {
        let _ = fs::remove_file(new.join(MANAGED_MARKER_FILENAME));
        fs::copy(&sidecar, new.join(MANAGED_MARKER_FILENAME))
            .context("could not copy Scenery's marker file")?;
    }
    if content_fp(&new)? != intent.stray_content_fp {
        return Err(anyhow::anyhow!("the copy of this copy's files did not match").into());
    }
    flush(hooks, &new)?;
    hook(hooks, Step::AfterStage)?;
    fs_retry::rename(c, &old).context("could not move the synced copy aside")?;
    hook(hooks, Step::AfterMoveOld)?;
    fs_retry::rename(&new, c).context("could not put the new content in place")?;
    for dir in [c.parent(), Some(wd.as_path())].into_iter().flatten() {
        sync_path(dir)?;
    }
    hook(hooks, Step::AfterSwap)?;
    intent.stage = STAGE_COMMITTED.into();
    write_intent(req.root, &intent)?;
    hook(hooks, Step::AfterCommit)?;

    // 6. Finish.
    let (stray_removed, relink) = finish_forward(req.root, &intent, hooks)?;
    Ok(UseOutcome {
        backup_canonical,
        backup_stray,
        had_unsynced_edits,
        stray_removed,
        relink,
    })
}

/// Park the stray in the work folder while it still equals its backup, then
/// delete it there. A parked stray from an earlier run is deleted (it was
/// verified before it was parked). Returns whether the stray is gone.
fn remove_stray(intent: &Intent, wd: &Path, hooks: &UseHooks) -> std::result::Result<bool, Stop> {
    let s = intent.stray.as_path();
    let parked = wd.join("stray");
    if !exists(&parked) {
        match fs::symlink_metadata(s) {
            Ok(m) if m.is_dir() && fp(s).ok().as_deref() == Some(intent.stray_fp.as_str()) => {
                fs_retry::rename(s, &parked).context("could not move this copy's folder away")?;
                if fp(&parked).ok().as_deref() != Some(intent.stray_fp.as_str()) {
                    // Edited in the instant before the move: put it back.
                    fs_retry::rename(&parked, s).context("could not put this copy back")?;
                    return Ok(false);
                }
                let _ = sync_path(wd);
            }
            Ok(m) if m.is_dir() => return Ok(false),
            Ok(m) if !m.file_type().is_symlink() => return Ok(false),
            _ => {}
        }
    }
    hook(hooks, Step::InStrayRemoval)?;
    if exists(&parked) {
        fs_retry::remove_dir_all(&parked).context("could not remove this copy's folder")?;
    }
    Ok(true)
}

#[cfg(unix)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink_dir(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Step 6, also the roll-forward of [`recover_locked`].
fn finish_forward(root: &Path, intent: &Intent, hooks: &UseHooks) -> Step6 {
    let wd = work_dir(root, &intent.slug);
    let stray_removed = remove_stray(intent, &wd, hooks)?;
    hook(hooks, Step::AfterStrayRemoved)?;
    let relink = match &intent.claude_link {
        Some(link) if stray_removed && !exists(link) && is_real_dir(&intent.canonical) => {
            if let Some(h) = hooks.before_relink {
                h(link);
            }
            match symlink_dir(&intent.canonical, link) {
                Ok(()) => Relink::Made,
                Err(e) => Relink::Blocked(e.kind().to_string()),
            }
        }
        Some(link) if points_at(link, &intent.canonical) => Relink::Made,
        Some(_) => Relink::Blocked("something is at that path".into()),
        None => Relink::NotNeeded,
    };
    hook(hooks, Step::AfterRelink)?;
    if stray_removed {
        forget_hold(root, &intent.slug, &intent.stray);
    }
    ask_upload_now(root, &intent.canonical);
    let old = wd.join("old");
    if is_real_dir(&old) {
        keep_old(root, intent, &old)?;
        fs_retry::remove_dir_all(&old).context("could not remove the replaced copy")?;
    }
    let _ = fs_retry::remove_dir_all(&wd.join("new"));
    fs_retry::remove_dir_all(&wd).context("could not remove the finished swap record")?;
    let _ = fs::remove_dir(root.join(DIR)); // only when empty
    Ok((stray_removed, relink))
}

fn points_at(link: &Path, target: &Path) -> bool {
    fs::symlink_metadata(link).is_ok_and(|m| m.file_type().is_symlink())
        && matches!((fs::canonicalize(link), fs::canonicalize(target)), (Ok(a), Ok(b)) if a == b)
}

/// `old` is about to go: unless the first backup holds exactly it, keep it
/// in a verified, flushed, journaled (`replaced`) backup first.
fn keep_old(root: &Path, intent: &Intent, old: &Path) -> Result<()> {
    if fp(old).ok().as_deref() == Some(intent.canonical_fp.as_str()) {
        return Ok(());
    }
    let journal = journal_in(root)?;
    let backup = journal.backup_tree_unique("sync-use", &intent.slug, utf8(old)?)?;
    sync_tree(backup.as_std_path())?;
    anyhow::ensure!(
        fp(backup.as_std_path())? == fp(old)?,
        "the extra backup of the replaced copy did not match"
    );
    journal.append(
        JournalEntry::new(
            JournalOp::FileDelete,
            JournalSource::Managed,
            intent.canonical.to_string_lossy(),
        )
        .with_slug(&intent.slug)
        .with_backup_path(backup.to_string())
        .with_detail(serde_json::json!({"reason": REASON, "role": ROLE_REPLACED})),
    )?;
    fsync_file_and_dir(journal.journal_path().as_std_path())
}

/// Drop the stray's own `held` / `slug_collision` row. Best effort: the next
/// discoveries tick releases it anyway.
fn forget_hold(root: &Path, slug: &str, stray: &Path) {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db_path(root),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    ) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    let key = scenery_core::state::path_row_key(
        &conn,
        "auto_manage_attempts",
        "source_path",
        &stray.to_string_lossy(),
    );
    if let Err(e) = key.and_then(|key| {
        conn.execute(
            "DELETE FROM auto_manage_attempts \
             WHERE slug = ?1 AND source_path = ?2 AND status = 'held' AND reason = 'slug_collision'",
            rusqlite::params![slug, key],
        )
    }) {
        warn!(error = %e, "sync use: could not clear the used copy's hold row");
    }
}

/// The user chose this content: the next edit scan uploads it without the
/// "still being typed" wait. Best effort: without it the upload comes one
/// settle window later.
fn ask_upload_now(root: &Path, canonical: &Path) {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db_path(root),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    ) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    if let Err(e) = conn.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, '1') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [super::local_edits::upload_now_key(
            &canonical.to_string_lossy(),
        )],
    ) {
        warn!(error = %e, "sync use: could not ask for an immediate upload");
    }
}

/// Settle every interrupted swap. Takes the skill-removal lock without
/// waiting; a held lock means a swap (or a removal) is running, so nothing is
/// done. Returns one line per swap settled.
pub fn recover(root: &Path, home: &Path) -> Vec<String> {
    recover_with(root, home, &UseHooks::default())
}

/// [`recover`] with test hooks (a crash inside recovery itself).
pub fn recover_with(root: &Path, _home: &Path, hooks: &UseHooks) -> Vec<String> {
    if !exists(&root.join(DIR)) {
        return Vec::new();
    }
    match super::marker::try_lock_skill_removal(&db_path(root)) {
        Ok(Some(_lock)) => recover_locked_with(root, hooks),
        _ => Vec::new(),
    }
}

/// [`recover`] for a caller that holds the skill-removal lock.
pub fn recover_locked(root: &Path, _home: &Path) -> Vec<String> {
    recover_locked_with(root, &UseHooks::default())
}

fn recover_locked_with(root: &Path, hooks: &UseHooks) -> Vec<String> {
    let Ok(rd) = fs::read_dir(root.join(DIR)) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    for e in rd.flatten() {
        let wd = e.path();
        match recover_one(root, &wd, hooks) {
            Ok(Some(n)) => notes.push(n),
            Ok(None) => {}
            Err(err) => {
                warn!(dir = %wd.display(), error = %format!("{err:#}"), "sync use: could not settle an interrupted swap");
                notes.push(format!("could not settle {}: {err:#}", wd.display()));
            }
        }
    }
    let _ = fs::remove_dir(root.join(DIR)); // only when empty
    notes
}

fn holds_a_tree(wd: &Path) -> bool {
    ["old", "new", "stray"].iter().any(|n| exists(&wd.join(n)))
}

fn read_intent(wd: &Path) -> Option<Intent> {
    let body = fs::read(wd.join("intent.json")).ok()?;
    serde_json::from_slice(&body).ok()
}

fn recover_one(root: &Path, wd: &Path, hooks: &UseHooks) -> Result<Option<String>> {
    let Some(intent) = read_intent(wd) else {
        // No readable record. With no tree in the folder (a crash while the
        // first intent was written) nothing was touched; otherwise keep it all.
        anyhow::ensure!(
            !holds_a_tree(wd),
            "the record of an interrupted change is missing or unreadable, so its files were \
             kept as they are"
        );
        fs_retry::remove_dir_all(wd).with_context(|| format!("removing {}", wd.display()))?;
        return Ok(None);
    };
    let c = intent.canonical.as_path();
    let (new, old) = (wd.join("new"), wd.join("old"));
    let committed = intent.stage == STAGE_COMMITTED || (exists(&old) && exists(c) && !exists(&new));
    if committed {
        return match finish_forward(root, &intent, hooks) {
            Ok(_) => Ok(Some(format!(
                "finished using another copy of {}",
                intent.slug
            ))),
            Err(Stop::Failed(e)) => Err(e),
            Err(Stop::Crashed) => anyhow::bail!("stopped by a test hook"),
        };
    }
    // Roll back: the synced copy goes back where it was.
    let mut note = format!("undid an interrupted change to {}", intent.slug);
    if is_real_dir(&old) {
        if exists(c) {
            // Something filled the synced path meanwhile: it stays, `old` is
            // kept in a verified backup, the swap is dropped.
            keep_old(root, &intent, &old)?;
            fs_retry::remove_dir_all(&old).context("could not remove the set-aside copy")?;
            note = format!(
                "undid an interrupted change to {}: its folder was filled again meanwhile and \
                 was left as it is; the earlier content is in the restore backups",
                intent.slug
            );
        } else {
            fs_retry::rename(&old, c).context("could not put the synced copy back")?;
            if let Some(p) = c.parent() {
                let _ = sync_path(p);
            }
        }
    }
    if hooks.crash_at == Some(Step::RollbackAfterRestore) {
        anyhow::bail!("stopped by a test hook");
    }
    let _ = fs_retry::remove_dir_all(&new);
    fs_retry::remove_dir_all(wd).with_context(|| format!("removing {}", wd.display()))?;
    Ok(Some(note))
}

// Unix only: these tests build skill trees with symlinks and Unix modes.
#[cfg(all(test, unix))]
#[path = "sync_use_tests.rs"]
mod tests;
