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
//!    that content. The backup is re-hashed and must equal the live tree;
//! 3. the stray is backed up and journaled like a `sync choose` copy
//!    (`adopted` / `file_delete`, `detail.reason = "sync_use"`): Restore
//!    original setup puts it back at its own path. Verified the same way;
//! 4. an intent file `<data>/sync-use/<slug>/intent.json` is written and
//!    flushed (with the journal) BEFORE either tree is touched;
//! 5. the new tree is built at `<data>/sync-use/<slug>/new` (the stray's files
//!    plus the synced copy's sidecar), the synced tree is renamed to `old`
//!    and `new` is renamed into its place; the intent is then marked
//!    `committed` and flushed;
//! 6. the stray is removed (only while it still equals its backup), Claude
//!    Code's link is made at `~/.claude/skills/<slug>` when the stray held that
//!    path (one `symlink` call; anything there is left alone), the stray's hold
//!    row is deleted, `old` is removed (backed up once more first if it no
//!    longer equals the first backup) and the intent folder goes.
//!
//! The marker baseline is not touched: drift sees the new tree as a local
//! edit and uploads it (own: a private version; catalog: a branch).
//!
//! # Recovery
//!
//! [`recover`] runs at daemon start, at the start of each drift cycle and
//! discoveries tick, at the start of every `sync choose`, and before the
//! uninstall replay. It is decided by the disk: before the commit (no
//! `committed` stage, and not "`old` present, synced path present, `new`
//! gone") it ROLLS BACK (`old` back into place, `new` deleted); after it, it
//! ROLLS FORWARD (step 6). Both backups exist from step 4 on, so nothing is
//! lost either way.

use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::safe_copy::{copy_tree, tree_fingerprint};
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::warn;

/// `detail.reason` of both backups a swap takes.
pub const REASON: &str = "sync_use";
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
    AfterStrayRemoved,
    AfterRelink,
}

/// Test hooks; production passes `UseHooks::default()`.
#[derive(Default, Clone, Copy)]
pub struct UseHooks {
    /// Stop right after this step, leaving everything as a crash would.
    pub crash_at: Option<Step>,
    /// Called with Claude Code's link path just before the link is made.
    pub before_relink: Option<fn(&Path)>,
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

fn work_dir(root: &Path, slug: &str) -> PathBuf {
    root.join(DIR).join(slug)
}

fn hook(h: &UseHooks, step: Step) -> std::result::Result<(), Stop> {
    if h.crash_at == Some(step) {
        return Err(Stop::Crashed);
    }
    Ok(())
}

fn utf8(p: &Path) -> Result<&Utf8Path> {
    Utf8Path::from_path(p)
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", p.display()))
}

fn db_path(root: &Path) -> PathBuf {
    root.join("state.db")
}

/// Flush a file and its folder to disk.
fn fsync_file_and_dir(file: &Path) -> Result<()> {
    fs::File::open(file)
        .and_then(|f| f.sync_all())
        .with_context(|| format!("could not flush {}", file.display()))?;
    if let Some(dir) = file.parent() {
        fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .with_context(|| format!("could not flush {}", dir.display()))?;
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
    fs::rename(&tmp, &path).with_context(|| format!("could not write {}", path.display()))?;
    fsync_file_and_dir(&path)?;
    if let Some(parent) = dir.parent() {
        let _ = fs::File::open(parent).and_then(|d| d.sync_all());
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
    let journal = RestoreJournal::new(Utf8PathBuf::from_path_buf(req.root.to_path_buf()).map_err(
        |p| anyhow::anyhow!("Scenery's data folder is not valid UTF-8: {}", p.display()),
    )?);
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

    // 2. The synced copy's current tree, verified after writing.
    let canonical_fp = fp(c)?;
    let backup_canonical = journal.new_backup_dest("sync-use", req.slug);
    journal.backup_tree_to(utf8(c)?, &backup_canonical)?;
    journal
        .append(
            JournalEntry::new(
                JournalOp::FileDelete,
                JournalSource::Managed,
                c.to_string_lossy(),
            )
            .with_slug(req.slug)
            .with_backup_path(backup_canonical.to_string())
            .with_detail(serde_json::json!({
                "reason": REASON,
                "role": "replaced",
                "stray": s.to_string_lossy(),
            })),
        )
        .context("could not record the backup of the synced copy")?;
    if fp(backup_canonical.as_std_path())? != canonical_fp || fp(c)? != canonical_fp {
        return Err(anyhow::anyhow!(
            "the synced copy changed while it was being backed up; nothing was changed"
        )
        .into());
    }

    // 3. The stray, the same way.
    let stray_fp = fp(s)?;
    let stray_content_fp = content_fp(s)?;
    let backup_stray = super::takeover::back_up_before_delete_as(journal, req.slug, s, REASON)?;
    if fp(backup_stray.as_std_path())? != stray_fp || fp(s)? != stray_fp {
        return Err(anyhow::anyhow!(
            "this copy changed while it was being backed up; nothing was changed"
        )
        .into());
    }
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
        canonical_fp,
        stray_fp,
        stray_content_fp,
        stage: STAGE_PREPARED.into(),
    };
    fsync_file_and_dir(journal.journal_path().as_std_path())?;
    write_intent(req.root, &intent)?;
    hook(hooks, Step::AfterIntent)?;

    // 5. Build beside, then swap with two renames.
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
    hook(hooks, Step::AfterStage)?;
    fs::rename(c, &old).context("could not move the synced copy aside")?;
    hook(hooks, Step::AfterMoveOld)?;
    fs::rename(&new, c).context("could not put the new content in place")?;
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

/// Step 6, also the roll-forward of [`recover_locked`].
fn finish_forward(
    root: &Path,
    intent: &Intent,
    hooks: &UseHooks,
) -> std::result::Result<(bool, Relink), Stop> {
    let s = intent.stray.as_path();
    // The stray goes only while it still equals its verified backup.
    let stray_removed = match fs::symlink_metadata(s) {
        Err(_) => true,
        Ok(m) if m.file_type().is_symlink() => true,
        Ok(m) if m.is_dir() && fp(s).ok().as_deref() == Some(intent.stray_fp.as_str()) => {
            fs::remove_dir_all(s).context("could not remove this copy's folder")?;
            true
        }
        Ok(_) => false,
    };
    hook(hooks, Step::AfterStrayRemoved)?;
    let relink = match &intent.claude_link {
        Some(link) if stray_removed && !exists(link) && is_real_dir(&intent.canonical) => {
            if let Some(h) = hooks.before_relink {
                h(link);
            }
            match std::os::unix::fs::symlink(&intent.canonical, link) {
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
        forget_hold(root, &intent.slug, s);
    }
    let wd = work_dir(root, &intent.slug);
    let old = wd.join("old");
    if is_real_dir(&old) {
        if fp(&old).ok().as_deref() != Some(intent.canonical_fp.as_str()) {
            // Changed after the first backup: keep that content too.
            back_up_extra(root, intent, &old)?;
        }
        fs::remove_dir_all(&old).context("could not remove the replaced copy")?;
    }
    let _ = fs::remove_dir_all(wd.join("new"));
    fs::remove_dir_all(&wd).context("could not remove the finished swap record")?;
    let _ = fs::remove_dir(root.join(DIR)); // only when empty
    Ok((stray_removed, relink))
}

fn points_at(link: &Path, target: &Path) -> bool {
    fs::symlink_metadata(link).is_ok_and(|m| m.file_type().is_symlink())
        && matches!((fs::canonicalize(link), fs::canonicalize(target)), (Ok(a), Ok(b)) if a == b)
}

fn back_up_extra(root: &Path, intent: &Intent, tree: &Path) -> Result<()> {
    let journal = RestoreJournal::new(
        Utf8PathBuf::from_path_buf(root.to_path_buf())
            .map_err(|p| anyhow::anyhow!("not UTF-8: {}", p.display()))?,
    );
    let backup = journal.backup_tree_unique("sync-use", &intent.slug, utf8(tree)?)?;
    anyhow::ensure!(
        fp(backup.as_std_path())? == fp(tree)?,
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
        .with_detail(serde_json::json!({"reason": REASON, "role": "replaced"})),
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
    if let Err(e) = conn.execute(
        "DELETE FROM auto_manage_attempts \
         WHERE slug = ?1 AND source_path = ?2 AND status = 'held' AND reason = 'slug_collision'",
        rusqlite::params![slug, stray.to_string_lossy()],
    ) {
        warn!(error = %e, "sync use: could not clear the used copy's hold row");
    }
}

/// Settle every interrupted swap. Takes the skill-removal lock without
/// waiting; a held lock means a swap (or a removal) is running, so nothing is
/// done. Returns one line per swap settled.
pub fn recover(root: &Path, home: &Path) -> Vec<String> {
    if !exists(&root.join(DIR)) {
        return Vec::new();
    }
    match super::marker::try_lock_skill_removal(&db_path(root)) {
        Ok(Some(_lock)) => recover_locked(root, home),
        _ => Vec::new(),
    }
}

/// [`recover`] for a caller that holds the skill-removal lock.
pub fn recover_locked(root: &Path, _home: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(root.join(DIR)) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    for e in rd.flatten() {
        let wd = e.path();
        match recover_one(root, &wd) {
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

fn recover_one(root: &Path, wd: &Path) -> Result<Option<String>> {
    let intent_path = wd.join("intent.json");
    let Ok(body) = fs::read(&intent_path) else {
        // Crashed before the intent landed: only a partial `intent.json.tmp`
        // can be here; no tree was touched.
        fs::remove_dir_all(wd).with_context(|| format!("removing {}", wd.display()))?;
        return Ok(None);
    };
    let intent: Intent = serde_json::from_slice(&body).context("unreadable swap record")?;
    let c = intent.canonical.as_path();
    let (new, old) = (wd.join("new"), wd.join("old"));
    let committed = intent.stage == STAGE_COMMITTED || (exists(&old) && exists(c) && !exists(&new));
    if committed {
        match finish_forward(root, &intent, &UseHooks::default()) {
            Ok(_) => {
                return Ok(Some(format!(
                    "finished using another copy of {}",
                    intent.slug
                )))
            }
            Err(Stop::Failed(e)) => return Err(e),
            Err(Stop::Crashed) => anyhow::bail!("unreachable test stop"),
        }
    }
    // Roll back: the synced copy goes back where it was.
    if !exists(c) && is_real_dir(&old) {
        fs::rename(&old, c).context("could not put the synced copy back")?;
    }
    anyhow::ensure!(
        !exists(&old),
        "the synced copy could not be put back: something else is at {}",
        c.display()
    );
    let _ = fs::remove_dir_all(&new);
    fs::remove_dir_all(wd).with_context(|| format!("removing {}", wd.display()))?;
    Ok(Some(format!(
        "undid an interrupted change to {}",
        intent.slug
    )))
}

#[cfg(test)]
#[path = "sync_use_tests.rs"]
mod tests;
