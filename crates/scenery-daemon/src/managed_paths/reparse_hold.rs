//! A tool folder that holds an online-only file is moved whole, never copied
//! or deleted.
//!
//! On Windows a skill folder can hold a reparse point that is not a link: an
//! online-only OneDrive file, a mounted drive, a deduplicated file. Opening
//! such a file downloads it (or worse), and deleting a cloud placeholder
//! deletes the user's file in the cloud too, so Scenery never copies, reads
//! or deletes one (`fs_retry::remove_dir_all` refuses such a tree before it
//! deletes anything). A removal, a revoke or a move aside that meets one
//! moves the whole folder instead, with one rename of its top folder (links
//! inside move as links, nothing is followed):
//!
//! - [`move_whole_into_backups`] renames it to
//!   `restore-backups/<ts>/reparse-held/<slug>` with a restore journal entry
//!   (`file_delete`, `detail.reason = "held_reparse_point"`, written first),
//!   which `scenery uninstall` puts back with a rename.
//! - A rename that cannot be made (another drive: a rename across volumes is
//!   never attempted as a copy, or the folder is in use) leaves the folder
//!   where it is, untouched, and the error names it. Once such a folder no
//!   longer holds the special entry, an IT removal of it finishes by the
//!   pusher's normal removal when it still cannot be moved ([`revisit_all`]). The state is recorded
//!   in `sync_state` ([`note`]), so the next tick does not copy it, does not
//!   make another backup, and does not log the same failure again: a warning
//!   is written once per change of state ([`note`] answers whether it
//!   changed).
//! - A folder whose content could not be read when its `copied` hold was
//!   recorded stays in place for good (state `unreadable`; ruled, 20.11: an
//!   unknown content is never taken for unchanged, so it is never deleted).
//!   The tool is off and the user sees its folder still there, with the
//!   kept backup; deleting the folder by hand ends the hold.
//!
//! On macOS and Linux nothing here ever finds a held entry (a FIFO or socket
//! is no reason to hold a tree there), so nothing changes for them; tests
//! stand in an online-only file through a test-only classifier seam.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use scenery_core::fs_retry;
use scenery_core::reparse::Entry;
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use std::io;
use std::path::{Path, PathBuf};
use tracing::{debug, warn};

/// `detail.reason` of the journal entry for a folder moved whole.
pub const REASON_HELD: &str = "held_reparse_point";

/// Backup category under `restore-backups/<ts>/`.
pub const BACKUP_KIND: &str = "reparse-held";

/// `sync_state` key prefix of a recorded hold (followed by the stored path).
const KEY_PREFIX: &str = "reparse_held:";

type Classifier = fn(&Path) -> io::Result<Entry>;

/// Test stand-ins: a classifier that reports an online-only file no test can
/// make, and a rename that fails as one across drives does.
#[cfg(test)]
pub(crate) mod seam {
    use super::Classifier;
    use std::cell::Cell;

    thread_local! {
        static CLASSIFY: Cell<Option<Classifier>> = const { Cell::new(None) };
        static FAIL_RENAME: Cell<bool> = const { Cell::new(false) };
        static RENAMES: Cell<usize> = const { Cell::new(0) };
    }

    /// Until the guard drops, `classify` decides what every entry is, and
    /// with `fail_rename` every whole-folder rename here fails.
    pub(crate) fn set(classify: Classifier, fail_rename: bool) -> Guard {
        CLASSIFY.with(|c| c.set(Some(classify)));
        FAIL_RENAME.with(|c| c.set(fail_rename));
        RENAMES.with(|c| c.set(0));
        Guard
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            CLASSIFY.with(|c| c.set(None));
            FAIL_RENAME.with(|c| c.set(false));
        }
    }

    pub(super) fn classifier() -> Option<Classifier> {
        CLASSIFY.with(|c| c.get())
    }

    /// The classifier alone, for `Carry::enter` on a blocking thread.
    pub(super) fn set_classifier(classify: Option<Classifier>) {
        CLASSIFY.with(|c| c.set(classify));
    }

    thread_local! {
        static FAIL_IDENTITY: Cell<bool> = const { Cell::new(false) };
    }

    /// Until the guard drops, reading a folder's identity in
    /// `same_folder` fails (as an access-denied folder does).
    pub(crate) fn fail_identity() -> IdentityGuard {
        FAIL_IDENTITY.with(|c| c.set(true));
        IdentityGuard
    }

    pub(crate) struct IdentityGuard;

    impl Drop for IdentityGuard {
        fn drop(&mut self) {
            FAIL_IDENTITY.with(|c| c.set(false));
        }
    }

    pub(super) fn identity_fails() -> bool {
        FAIL_IDENTITY.with(|c| c.get())
    }

    thread_local! {
        static FAIL_AUDIT: Cell<usize> = const { Cell::new(0) };
    }

    /// The next `n` audit queue writes here fail.
    pub(crate) fn fail_audit(n: usize) {
        FAIL_AUDIT.with(|c| c.set(n));
    }

    pub(super) fn audit_fails() -> bool {
        FAIL_AUDIT.with(|c| {
            let n = c.get();
            if n > 0 {
                c.set(n - 1);
            }
            n > 0
        })
    }

    thread_local! {
        static FAIL_JOURNAL: Cell<usize> = const { Cell::new(0) };
    }

    /// The next `n` journal writes of a whole move fail.
    pub(crate) fn fail_journal(n: usize) {
        FAIL_JOURNAL.with(|c| c.set(n));
    }

    pub(super) fn journal_fails() -> bool {
        FAIL_JOURNAL.with(|c| {
            let n = c.get();
            if n > 0 {
                c.set(n - 1);
            }
            n > 0
        })
    }

    pub(super) fn rename_fails() -> bool {
        RENAMES.with(|c| c.set(c.get() + 1));
        FAIL_RENAME.with(|c| c.get())
    }

    /// Whole-folder renames tried since [`set`].
    pub(crate) fn renames() -> usize {
        RENAMES.with(|c| c.get())
    }

    /// A classifier that reports every entry named `cloud.txt` as an
    /// online-only file and reads everything else as it is.
    pub(crate) fn cloud_txt_is_online_only(
        p: &std::path::Path,
    ) -> std::io::Result<scenery_core::reparse::Entry> {
        if p.file_name().is_some_and(|n| n == "cloud.txt") {
            Ok(scenery_core::reparse::Entry::OtherReparse {
                tag: scenery_core::reparse::TAG_CLOUD,
            })
        } else {
            scenery_core::reparse::classify(p)
        }
    }

    #[derive(Clone, Default)]
    struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
        type Writer = LogBuf;
        fn make_writer(&'a self) -> LogBuf {
            self.clone()
        }
    }

    /// Runs `f` with WARN-and-up logging captured; returns `f`'s value and
    /// the warning lines.
    pub(crate) fn warnings_during<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
        let buf = LogBuf::default();
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .finish();
        let out = tracing::subscriber::with_default(sub, f);
        let bytes = buf.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let lines = String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_string)
            .collect();
        (out, lines)
    }
}

fn classifier() -> Option<Classifier> {
    #[cfg(test)]
    if let Some(c) = seam::classifier() {
        return Some(c);
    }
    if cfg!(windows) {
        Some(scenery_core::reparse::classify)
    } else {
        None
    }
}

/// Does [`held_entry`] look at anything here? False on macOS and Linux (no
/// classifier): callers skip the whole held-folder check, ownership reads
/// included.
pub(crate) fn walks() -> bool {
    classifier().is_some()
}

/// Carries this thread's test classifier (the seam is thread-local) into a
/// `spawn_blocking` task: take it with [`carry`] on the calling thread, call
/// [`Carry::enter`] first thing on the blocking one. Outside tests it is
/// empty and does nothing.
#[derive(Clone, Copy, Default)]
pub(crate) struct Carry {
    #[cfg(test)]
    classify: Option<Classifier>,
}

/// This thread's test classifier, for [`Carry::enter`] on another thread.
pub(crate) fn carry() -> Carry {
    Carry {
        #[cfg(test)]
        classify: seam::classifier(),
    }
}

/// Puts the blocking thread's classifier back when dropped (blocking threads
/// are pooled and reused).
pub(crate) struct Entered {
    #[cfg(test)]
    set: bool,
}

impl Carry {
    pub(crate) fn enter(self) -> Entered {
        #[cfg(test)]
        {
            seam::set_classifier(self.classify);
            Entered {
                set: self.classify.is_some(),
            }
        }
        #[cfg(not(test))]
        Entered {}
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        #[cfg(test)]
        if self.set {
            seam::set_classifier(None);
        }
    }
}

/// What a whole-folder rename here does: [`fs_retry::rename`].
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if seam::rename_fails() {
        return Err(io::Error::other(
            "the system cannot move the file to a different disk drive (test)",
        ));
    }
    fs_retry::rename(from, to)
}

/// The first reparse point that is not a link at or under `root`, top-down,
/// going only into plain folders (a link is never followed), or `None`.
/// Nothing is opened but each entry's attributes. An entry that cannot be
/// read is an error: the caller must then treat the tree as held. macOS and
/// Linux: always `None`.
pub fn held_entry(root: &Path) -> io::Result<Option<PathBuf>> {
    let Some(classify) = classifier() else {
        return Ok(None);
    };
    match classify(root)? {
        Entry::OtherReparse { .. } => return Ok(Some(root.to_path_buf())),
        Entry::Dir => {}
        Entry::Missing | Entry::File | Entry::Link(_) => return Ok(None),
    }
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for child in std::fs::read_dir(&d)? {
            let c = child?.path();
            match classify(&c)? {
                Entry::Dir => dirs.push(c),
                Entry::OtherReparse { .. } => return Ok(Some(c)),
                Entry::Missing | Entry::File | Entry::Link(_) => {}
            }
        }
    }
    Ok(None)
}

/// [`held_entry`] as one answer: `Some(why)` when the tree must be moved
/// whole (it holds such an entry, or it could not be read through).
pub fn held_reason(root: &Path) -> Option<String> {
    match held_entry(root) {
        Ok(None) => None,
        Ok(Some(p)) => Some(format!(
            "{} is a special file (such as an online-only file) that Scenery never copies or deletes",
            p.display()
        )),
        Err(e) => Some(format!(
            "{} could not be read through ({e}), so it is not copied or deleted",
            root.display()
        )),
    }
}

/// Whether an error from a removal is the refusal of a tree that holds such
/// an entry (`fs_retry::remove_dir_all`, or [`remove_entry`] on the entry
/// itself), anywhere in its chain.
pub fn is_refusal(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.is::<SpecialEntry>()
            || c.downcast_ref::<io::Error>().is_some_and(|io| {
                fs_retry::is_reparse_refusal(io)
                    || io.get_ref().is_some_and(|inner| inner.is::<SpecialEntry>())
            })
    })
}

/// [`remove_entry`]'s refusal of a special entry.
#[derive(Debug)]
#[cfg_attr(unix, allow(dead_code))]
struct SpecialEntry(String);

impl std::fmt::Display for SpecialEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SpecialEntry {}

/// Rename the folder at `src` whole into `restore-backups/<ts>/reparse-held/<slug>`
/// and journal it (`file_delete`, `source`, `detail.reason =
/// "held_reparse_point"` plus `extra`'s members). Returns where it went.
///
/// The journal is written only once the rename has worked, so a rename
/// that keeps failing (another drive, a file in use) never touches it. The
/// destination is chosen once per hold and kept in the hold record
/// (`moving_to`, one `state.db` write per hold, not per try): a crash right
/// after the rename is finished by the next [`pass`], which finds the folder
/// at that destination and writes the entry then. A journal write that fails
/// after the rename puts the folder back. Nothing is copied or deleted.
pub fn move_whole_into_backups(
    db: &Path,
    journal: &RestoreJournal,
    slug: &str,
    src: &Path,
    source: JournalSource,
    extra: serde_json::Value,
) -> Result<PathBuf> {
    let prior = recorded(db, src);
    let dest = match prior.as_ref().and_then(|h| h.moving_to.clone()) {
        Some(d) => PathBuf::from(d),
        None => {
            let d = journal
                .new_backup_dest(BACKUP_KIND, slug)
                .as_std_path()
                .to_path_buf();
            // A fresh record is `moving` (not yet a hold): a rename that
            // fails then records `held` as a change of state.
            let mut h = prior.clone().unwrap_or_else(|| Hold {
                state: "moving".into(),
                ..Hold::held("moving whole")
            });
            h.path = Some(src.to_string_lossy().to_string());
            h.slug = Some(slug.to_string());
            h.moving_to = Some(d.to_string_lossy().to_string());
            write(db, src, &h).context("reparse hold: recording where the folder goes")?;
            d
        }
    };
    let kind_dir = dest
        .parent()
        .context("reparse hold: backup path has no parent")?
        .to_path_buf();
    std::fs::create_dir_all(&kind_dir)
        .with_context(|| format!("reparse hold: creating {}", kind_dir.display()))?;
    if let Err(e) = rename(src, &dest) {
        // No empty backup folders are left while the folder stays.
        let _ = fs_retry::remove_dir(&kind_dir);
        if let Some(ts) = kind_dir.parent() {
            let _ = fs_retry::remove_dir(ts);
        }
        return Err(anyhow::Error::new(e).context(format!(
            "{} holds a special file (such as an online-only file) and could not be moved whole into Scenery's backups (a folder on another drive is not moved); it was left as it is",
            src.display()
        )));
    }
    if let Err(e) = journal_move(journal, slug, src, &dest, source, extra) {
        if rename(&dest, src).is_err() {
            // Still recorded (`moving_to`): the next pass journals it.
            return Err(e.context("reparse hold: the folder is in Scenery's backups; its restore entry is written on the next pass"));
        }
        return Err(e.context("reparse hold: journaling the move (the folder was put back)"));
    }
    Ok(dest)
}

fn journal_move(
    journal: &RestoreJournal,
    slug: &str,
    src: &Path,
    dest: &Path,
    source: JournalSource,
    extra: serde_json::Value,
) -> Result<()> {
    let d = dest.to_string_lossy().to_string();
    if journal
        .read_all()
        .unwrap_or_default()
        .iter()
        .any(|e| e.backup_path.as_deref() == Some(d.as_str()))
    {
        return Ok(());
    }
    #[cfg(test)]
    if seam::journal_fails() {
        anyhow::bail!("journal write failed (test)");
    }
    let mut detail = serde_json::json!({ "reason": REASON_HELD, "moved_whole": true });
    if let (Some(dm), serde_json::Value::Object(more)) = (detail.as_object_mut(), extra) {
        dm.extend(more);
    }
    journal.append(
        JournalEntry::new(
            JournalOp::FileDelete,
            source,
            src.to_string_lossy().to_string(),
        )
        .with_slug(slug)
        .with_backup_path(d)
        .with_detail(detail),
    )
}

/// A recorded hold: what was found, and the one backup already made of the
/// folder, if any.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Hold {
    /// `held` (a special entry, nothing copied), `moving` (a whole move is
    /// being tried for the first time), `copied` (a backup was made but the
    /// folder could not be removed), `unreadable` (`copied`, and whether the
    /// folder still is what the backup holds cannot be read) or `freed` (an
    /// IT removal's folder no longer holds a special entry and its normal
    /// removal failed). The last two exist so their warning is written once.
    pub state: String,
    /// Why, in words (for the log and `doctor`).
    pub why: String,
    /// The one backup made of the folder while it stays, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// `copied`: a stat-level fingerprint of the folder left in place, taken
    /// right after its removal failed (see [`stat_print`]). The removal is
    /// retried only while the folder still matches it (and so the backup
    /// holds everything in it). `None`: it could not be read, so nothing is
    /// known about the folder and it is never removed on the backup's word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// The folder, as given (the key holds it only in its stored form).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The name its backup folder takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// The `managed_path_markers` row kept while the folder stays (an IT
    /// removal that left it in place), dropped once it is moved or gone.
    /// Such a hold is retried by [`revisit_all`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// The registry id of the skill an IT removal left here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    /// IT has been told the removal is incomplete: the
    /// `skill_removal_incomplete` audit row is queued (written in the same
    /// transaction as this flag). A hold with it set sends
    /// `skill_removal_completed` when it clears; one without it never does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub it_told: bool,
    /// Where the whole move goes, chosen once (see [`move_whole_into_backups`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_to: Option<String>,
}

impl Hold {
    pub fn held(why: impl Into<String>) -> Self {
        Self {
            state: "held".into(),
            why: why.into(),
            backup: None,
            fingerprint: None,
            path: None,
            slug: None,
            marker: None,
            skill_id: None,
            it_told: false,
            moving_to: None,
        }
    }

    /// A backup was made but the folder could not be removed. The folder's
    /// stat fingerprint is taken now, as it was left; one that cannot be
    /// read records the hold as `unreadable`.
    pub fn copied(why: impl Into<String>, backup: &Path, left: &Path) -> Self {
        let fingerprint = stat_print(left);
        Self {
            state: if fingerprint.is_some() {
                "copied"
            } else {
                "unreadable"
            }
            .into(),
            backup: Some(backup.to_string_lossy().to_string()),
            fingerprint,
            ..Self::held(why)
        }
    }

    /// Names the folder and its slug (for [`revisit_all`]).
    pub fn at(mut self, path: &Path, slug: &str) -> Self {
        self.path = Some(path.to_string_lossy().to_string());
        self.slug = Some(slug.to_string());
        self
    }

    /// The marker row kept while the folder stays.
    pub fn with_marker(mut self, marker: &str) -> Self {
        self.marker = Some(marker.to_string());
        self
    }
}

/// A stat-level fingerprint of a folder: for every entry (so the number of
/// entries counts too) its relative name, kind, size, modification time and
/// change stamp (Unix: ctime and inode; Windows: ChangeTime and file id,
/// read through a handle that opens no content and follows no reparse
/// point), sorted, hashed. No file content is read, so it is cheap enough
/// for every pass.
///
/// It is the only guard before a `copied` folder's retried removal, so it
/// must catch an edit that keeps size and mtime (`touch -r`, `rsync -t`, an
/// edit within the mtime granularity): the change stamp moves with every
/// write or rename and no tool can set it back. An entry whose stamp cannot
/// be read, or a listing that fails, gives `None`: UNKNOWN, at record time or
/// later. [`pass`] then neither removes the folder nor lets it be backed up
/// again; it stays as it is.
fn stat_print(p: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    if !matches!(scenery_core::reparse::classify(p), Ok(Entry::Dir)) {
        return None;
    }
    let mut lines = Vec::new();
    let mut dirs = vec![p.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for child in std::fs::read_dir(&d).ok()? {
            let c = child.ok()?.path();
            let meta = std::fs::symlink_metadata(&c).ok()?;
            let rel = c.strip_prefix(p).ok()?.to_string_lossy().to_string();
            let kind = if meta.file_type().is_symlink() {
                "l"
            } else if meta.is_dir() {
                dirs.push(c.clone());
                "d"
            } else {
                "f"
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let stamp = crate::sync::revoke_sweep::change_stamp(&c, &meta)?;
            lines.push(format!("{kind}\t{}\t{mtime}\t{stamp}\t{rel}", meta.len()));
        }
    }
    lines.sort();
    let mut h = Sha256::new();
    h.update(
        crate::sync::revoke_sweep::change_stamp(p, &std::fs::symlink_metadata(p).ok()?)?.as_bytes(),
    );
    for l in &lines {
        h.update(l.as_bytes());
        h.update(b"\n");
    }
    Some(hex::encode(h.finalize()))
}

fn key(path: &Path) -> String {
    format!("{KEY_PREFIX}{}", scenery_core::path_key::stored(path))
}

fn open(db: &Path) -> Result<Connection> {
    let conn = Connection::open(db).context("reparse hold: open state DB")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .context("reparse hold: busy timeout")?;
    Ok(conn)
}

fn read(conn: &Connection, path: &Path) -> Option<Hold> {
    let v: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            [key(path)],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
}

fn write_on(conn: &Connection, path: &Path, hold: &Hold) -> Result<()> {
    let value = serde_json::to_string(hold).context("reparse hold: encode")?;
    conn.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key(path), value],
    )
    .context("reparse hold: write")?;
    Ok(())
}

fn write(db: &Path, path: &Path, hold: &Hold) -> Result<()> {
    write_on(&open(db)?, path, hold)
}

/// The hold recorded for `path`, if any (a read error reads as none).
pub fn recorded(db: &Path, path: &Path) -> Option<Hold> {
    read(&open(db).ok()?, path)
}

/// Do `a` and `b` name the same folder on this volume? `Some(true)` for the
/// same place by `path_key` (Windows: case-insensitive), or, on a volume
/// that ignores case (default macOS, Windows), two names in one folder that
/// differ only in capital letters and are one file (volume and file id on
/// Windows, device and inode on Unix; a link is not followed). `Some(false)`
/// when the names differ beyond capitals, or either is missing. `None` when
/// either identity cannot be read: callers treat that as "may be the same
/// folder" and move nothing. Read-only.
pub fn same_folder(a: &Path, b: &Path) -> Option<bool> {
    use scenery_core::path_key;
    if path_key::same_place(a, b) {
        return Some(true);
    }
    let (Some(pa), Some(pb), Some(na), Some(nb)) =
        (a.parent(), b.parent(), a.file_name(), b.file_name())
    else {
        return Some(false);
    };
    if !(path_key::same_place(pa, pb)
        && na.to_string_lossy().to_lowercase() == nb.to_string_lossy().to_lowercase())
    {
        return Some(false);
    }
    match (folder_identity(a), folder_identity(b)) {
        (Ok(x), Ok(y)) => Some(x == y),
        (Err(e), _) | (_, Err(e)) if e.kind() == io::ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

/// The identity of the entry at `p` itself (never followed).
fn folder_identity(p: &Path) -> io::Result<(u64, u128)> {
    #[cfg(test)]
    if seam::identity_fails() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    #[cfg(windows)]
    {
        crate::sync::revoke_sweep::win::identity(p)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(p)?;
        Ok((m.dev(), u128::from(m.ino())))
    }
}

/// A hold an IT removal recorded, with its marker row kept, for a folder
/// that is, or may be, `path` on this volume under another spelling
/// ([`same_folder`] true or unknown): its recorded path and the hold. The exact spelling is [`recorded`]'s.
/// Read-only; a read error reads as none.
pub fn owed_under_another_spelling(db: &Path, path: &Path) -> Option<(PathBuf, Hold)> {
    list(db).into_iter().find_map(|(_, h)| {
        let at = PathBuf::from(h.path.as_deref()?);
        // Unknown counts as the same folder: the push is refused (retried).
        (h.marker.is_some()
            && scenery_core::path_key::stored(&at) != scenery_core::path_key::stored(path)
            && same_folder(&at, path) != Some(false))
        .then_some((at, h))
    })
}

/// Whether an ACTIVE skill owns the folder at `path` under another
/// spelling: a skill marker row for the same folder ([`same_folder`]) whose
/// slug [`tool_active`] reads as active. `None`: it cannot be read, or a
/// row's folder may be the same one but its identity cannot be read (the
/// caller then moves nothing).
fn active_under_another_spelling(db: &Path, path: &Path) -> Option<bool> {
    let conn = open(db).ok()?;
    let mut st = conn
        .prepare("SELECT path, slug FROM managed_path_markers WHERE kind = 'skill'")
        .ok()?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?
        .collect::<rusqlite::Result<_>>()
        .ok()?;
    let mut active = false;
    for (p, slug) in rows {
        let at = Path::new(&p);
        if scenery_core::path_key::stored(at) == scenery_core::path_key::stored(path) {
            continue;
        }
        // Unknown: it may be the same folder, so nothing is moved.
        match same_folder(at, path)? {
            false => continue,
            true => active |= tool_active(db, &slug)?,
        }
    }
    Some(active)
}

/// Whether `path` is a folder an IT removal left in place with its marker
/// row kept ([`revisit_all`] looks after it; nothing else hashes, uploads or
/// moves it). Reads through `conn`; a read error reads as no.
pub fn left_by_removal(conn: &Connection, path: &Path) -> bool {
    read(conn, path).is_some_and(|h| h.marker.is_some())
}

/// Record `hold` for `path`. What an earlier record knew and `hold` does
/// not (the kept marker row, the skill id, whether IT was told, where a
/// whole move goes) is kept. `true` when this is a change of state (nothing was
/// recorded, or another state or backup was): the caller then writes its
/// warning; otherwise it stays quiet. A write that fails also answers
/// `true`, so a failure is never hidden.
pub fn note(db: &Path, path: &Path, hold: &Hold) -> bool {
    let Ok(conn) = open(db) else {
        return true;
    };
    let prior = read(&conn, path);
    let changed = prior
        .as_ref()
        .map_or(true, |p| p.state != hold.state || p.backup != hold.backup);
    let mut merged = hold.clone();
    if let Some(p) = &prior {
        merged.marker = merged.marker.or_else(|| p.marker.clone());
        merged.skill_id = merged.skill_id.or_else(|| p.skill_id.clone());
        merged.it_told |= p.it_told;
        merged.moving_to = merged.moving_to.or_else(|| p.moving_to.clone());
        merged.path = merged.path.or_else(|| p.path.clone());
        merged.slug = merged.slug.or_else(|| p.slug.clone());
        if !changed {
            // Same state: the words of the first report stay.
            merged.why = p.why.clone();
        }
    }
    if prior.as_ref() == Some(&merged) {
        return false;
    }
    if write_on(&conn, path, &merged).is_err() {
        return true;
    }
    changed
}

fn audit(event_type: &str, skill_id: &str) -> scenery_core::audit::AuditEvent {
    scenery_core::audit::AuditEvent {
        event_type: event_type.to_string(),
        payload: serde_json::json!({ "skill_id": skill_id, "reason": REASON_HELD }),
    }
}

/// Queue one audit row (the test seam can make it fail).
fn queue(conn: &Connection, event: &scenery_core::audit::AuditEvent) -> Result<()> {
    #[cfg(test)]
    if seam::audit_fails() {
        anyhow::bail!("audit write failed (test)");
    }
    scenery_core::audit::insert_audit_event(conn, event)
}

/// Tell IT, once per hold, that the removal of `skill_id` left its folder at
/// `path`: `skill_removal_incomplete` `{skill_id, reason}` is queued in the
/// durable audit queue and `it_told` set in ONE transaction, so a failure
/// leaves neither (the next pass tries again) and a restart neither loses
/// nor repeats it. Independent of [`note`]'s `newly`, which drift and the
/// reappear sweep share. `true` when it was queued now.
pub fn tell_it(db: &Path, path: &Path, slug: &str, skill_id: &str) -> bool {
    let Ok(mut conn) = open(db) else {
        return false;
    };
    let immediate = rusqlite::TransactionBehavior::Immediate;
    // 1. Name the skill on the hold (kept even when the report below fails,
    //    so a later pass can retry it). Read inside the transaction: a hold
    //    cleared meanwhile is never brought back.
    let named = conn
        .transaction_with_behavior(immediate)
        .map_err(anyhow::Error::from)
        .and_then(|tx| {
            let Some(mut h) = read(&tx, path) else {
                return Ok(false);
            };
            if h.it_told {
                return Ok(false);
            }
            h.path = h.path.or_else(|| Some(path.to_string_lossy().to_string()));
            h.slug = h.slug.or_else(|| Some(slug.to_string()));
            h.skill_id = Some(skill_id.to_string());
            write_on(&tx, path, &h)?;
            tx.commit()?;
            Ok(true)
        });
    if !matches!(named, Ok(true)) {
        return false;
    }
    // 2. Queue the report and set the flag together. `it_told` is read again
    //    under the write lock (BEGIN IMMEDIATE), so two callers never both
    //    queue it.
    let done = conn
        .transaction_with_behavior(immediate)
        .map_err(anyhow::Error::from)
        .and_then(|tx| {
            let Some(mut h) = read(&tx, path) else {
                return Ok(false);
            };
            if h.it_told {
                return Ok(false);
            }
            queue(&tx, &audit("skill_removal_incomplete", skill_id))?;
            h.it_told = true;
            write_on(&tx, path, &h)?;
            tx.commit()?;
            Ok(true)
        });
    match done {
        Ok(told) => told,
        Err(e) => {
            warn!(skill_id, error = %e, "could not queue the report of an incomplete removal; retrying on the next pass");
            false
        }
    }
}

/// Forget the hold of `path` (the folder was moved, removed or is gone, or
/// no longer holds a special entry). A hold IT was told about sends
/// `skill_removal_completed` in the same transaction as the delete; if that
/// fails nothing changes and the next pass clears it again. Empty backup
/// folders made for a move that never happened go too. `true` when a record
/// was cleared.
pub fn clear(db: &Path, path: &Path) -> bool {
    drop_record(db, path)
}

fn drop_record(db: &Path, path: &Path) -> bool {
    let Ok(mut conn) = open(db) else {
        return false;
    };
    let done = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(anyhow::Error::from)
        .and_then(|tx| {
            let Some(h) = read(&tx, path) else {
                return Ok(None);
            };
            if let (true, Some(id)) = (h.it_told, h.skill_id.as_deref()) {
                queue(&tx, &audit("skill_removal_completed", id))?;
            }
            tx.execute("DELETE FROM sync_state WHERE key = ?1", [key(path)])
                .context("reparse hold: clear")?;
            tx.commit()?;
            Ok(Some(h))
        });
    let h = match done {
        Ok(Some(h)) => h,
        Ok(None) => return false,
        Err(e) => {
            warn!(path = %path.display(), error = %e, "could not finish the record of a held folder; retrying on the next pass");
            return false;
        }
    };
    if let Some(d) = h.moving_to.as_deref().map(Path::new) {
        if std::fs::symlink_metadata(d).is_err() {
            if let Some(kind) = d.parent() {
                let _ = fs_retry::remove_dir(kind);
                if let Some(ts) = kind.parent() {
                    let _ = fs_retry::remove_dir(ts);
                }
            }
        }
    }
    true
}

/// Whether `path` is a live REMOVAL hold: an IT removal left the folder
/// there (the hold keeps its marker row), the folder is there and it still
/// holds a special entry (one classify pass, only when such a hold is
/// recorded). A hold drift recorded (no marker row) is not one: drift held
/// the folder because it holds an edit, so an install meets the usual
/// unuploaded-edit check first (`DirtyLocalEdit` / the skipped install); one
/// that gets past it is refused by the push itself, which never writes into
/// a folder holding a special entry (`pusher::HeldFolderAtPath`).
pub fn held_at(db: &Path, path: &Path) -> bool {
    recorded(db, path).is_some_and(|h| h.marker.is_some())
        && std::fs::symlink_metadata(path).is_ok()
        && held_reason(path).is_some()
}

fn list(db: &Path) -> Vec<(String, Hold)> {
    let Ok(c) = open(db) else {
        return Vec::new();
    };
    let Ok(mut st) = c.prepare("SELECT key, value FROM sync_state WHERE key LIKE 'reparse_held:%'")
    else {
        return Vec::new();
    };
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    rows.into_iter()
        .filter_map(|(k, v)| serde_json::from_str(&v).ok().map(|h| (k, h)))
        .collect()
}

/// Whether the skill named `slug` is installed and active on this device
/// (its folder is then not pending removal, so [`revisit_all`] never moves
/// it). `None`: it cannot be read.
fn tool_active(db: &Path, slug: &str) -> Option<bool> {
    open(db)
        .ok()?
        .query_row(
            "SELECT COUNT(*) FROM installed_skills WHERE COALESCE(deactivated, 0) = 0 \
             AND (skill_id = ?1 OR skill_id IN \
                  (SELECT registry_id FROM skill_local_names WHERE local_slug = ?1))",
            [slug],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .map(|n| n > 0)
}

/// A folder one pass looks at, and how a whole move of it is journaled.
pub struct Mover<'a> {
    pub db: &'a Path,
    pub journal: &'a RestoreJournal,
    /// The name its backup folder takes.
    pub slug: &'a str,
    pub src: &'a Path,
    pub source: JournalSource,
    /// Members added to the journal entry's `detail`.
    pub extra: serde_json::Value,
    /// Who is asking, for the log.
    pub who: &'a str,
}

/// What one [`pass`] found and did.
#[derive(Debug)]
pub enum Pass {
    /// Nothing is held there and nothing was recorded (or the record was
    /// cleared): the caller takes its usual path.
    Normal,
    /// Nothing is there any more (a record is cleared).
    Gone,
    /// Moved whole into `restore-backups/<ts>/reparse-held/<slug>`.
    Moved(PathBuf),
    /// A folder copied earlier, whose removal had failed, is now removed;
    /// the path is the backup made then.
    Removed(PathBuf),
    /// Still in place; nothing was copied, deleted or journaled.
    /// `newly`: it entered this state on this pass (the caller warns once).
    Stays { why: String, newly: bool },
}

/// One look at a folder that may be held, cheap while it stays held: one
/// classify pass and at most one rename; never a copy, never a second
/// backup, and the journal written only after a rename that worked.
///
/// - A whole move cut short by a crash (`moving_to` holds the folder, its
///   source is gone): journaled now, [`Pass::Moved`].
/// - Nothing there: the record (if any) is cleared, [`Pass::Gone`].
/// - It holds a special entry: one try at the whole-folder move
///   ([`move_whole_into_backups`]); it stays held otherwise.
/// - Recorded `copied`, still matching its stat fingerprint: only the
///   removal is retried. Changed since (the user edited it): the record is
///   cleared and the caller takes its usual path (a new backup). A
///   fingerprint that could not be read, then or now, is UNKNOWN: the folder
///   is neither removed nor backed up again, it stays (`unreadable`).
/// - Recorded `held`, no longer holding a special entry: cleared, usual
///   path. An IT removal's record (it keeps its marker row) is not cleared
///   here: [`revisit_all`] finishes that removal.
///
/// A record cleared here is logged at warn (a change of state); a pass that
/// changes nothing is quiet.
pub fn pass(m: &Mover<'_>) -> Pass {
    let rec = recorded(m.db, m.src);
    let src_there = std::fs::symlink_metadata(m.src).is_ok();
    if let (false, Some(d)) = (src_there, rec.as_ref().and_then(|h| h.moving_to.clone())) {
        let d = PathBuf::from(d);
        if std::fs::symlink_metadata(&d).is_ok() {
            // The rename happened (`d` is a fresh path Scenery chose) but
            // its journal entry was not written: keep the hold, with its
            // destination, until it is. Never cleared before that, or
            // `scenery uninstall` could not put the folder back.
            return match journal_move(m.journal, m.slug, m.src, &d, m.source, m.extra.clone()) {
                Ok(()) => {
                    clear(m.db, m.src);
                    warn!(who = m.who, path = %m.src.display(), backup = %d.display(), "a whole move of a held folder cut short earlier is journaled now");
                    Pass::Moved(d)
                }
                Err(e) => {
                    let why = format!(
                        "the folder is in Scenery's backups at {} but its restore entry could not be written yet ({e:#})",
                        d.display()
                    );
                    debug!(who = m.who, path = %m.src.display(), error = %why, "retrying the restore entry on the next pass");
                    Pass::Stays { why, newly: false }
                }
            };
        }
    }
    if !src_there {
        if rec.is_some() && clear(m.db, m.src) {
            warn!(who = m.who, path = %m.src.display(), "the folder Scenery could not move is gone; it is no longer held");
        }
        return Pass::Gone;
    }
    if let Some(why) = held_reason(m.src) {
        if let Some(reason) = cannot_rename(m.src, m.journal) {
            let why = format!("{why}; {reason}");
            let newly = note(m.db, m.src, &Hold::held(&why).at(m.src, m.slug));
            return Pass::Stays { why, newly };
        }
        return match move_whole_into_backups(
            m.db,
            m.journal,
            m.slug,
            m.src,
            m.source,
            m.extra.clone(),
        ) {
            Ok(dest) => {
                clear(m.db, m.src);
                warn!(
                    who = m.who,
                    path = %m.src.display(),
                    backup = %dest.display(),
                    "the folder holds a special file (such as an online-only file); it was moved whole into Scenery's backups, nothing was copied or deleted"
                );
                Pass::Moved(dest)
            }
            Err(e) => {
                let why = format!("{e:#}");
                let newly = note(m.db, m.src, &Hold::held(&why).at(m.src, m.slug));
                Pass::Stays { why, newly }
            }
        };
    }
    let Some(rec) = rec else {
        return Pass::Normal;
    };
    if matches!(rec.state.as_str(), "copied" | "unreadable") {
        let backup = rec.backup.as_deref().map(PathBuf::from);
        let backup_kept = backup
            .as_deref()
            .is_some_and(|b| std::fs::symlink_metadata(b).is_ok());
        let (Some(was), Some(is)) = (rec.fingerprint.clone(), stat_print(m.src)) else {
            // Unknown whether the folder still is what the backup holds:
            // never removed on the backup's word, never backed up again.
            let why = format!(
                "{}; whether it changed since its backup cannot be read, so it is neither removed nor copied again",
                rec.why
            );
            let newly = note(
                m.db,
                m.src,
                &Hold {
                    state: "unreadable".into(),
                    ..rec
                },
            );
            return Pass::Stays { why, newly };
        };
        if let (true, true, Some(backup)) = (backup_kept, was == is, backup) {
            return match remove_entry(m.src) {
                Ok(()) => {
                    clear(m.db, m.src);
                    warn!(who = m.who, path = %m.src.display(), backup = %backup.display(), "the folder copied into Scenery's backups earlier is removed now");
                    Pass::Removed(backup)
                }
                Err(e) => {
                    debug!(who = m.who, path = %m.src.display(), error = %e, "the copied folder still cannot be removed");
                    // A removal that failed part-way took out only what the
                    // backup holds: what is left is the new baseline (one
                    // more stat walk, only when something was taken out).
                    let now = stat_print(m.src);
                    if now != rec.fingerprint {
                        let mut h = rec.clone();
                        h.fingerprint = now;
                        note(m.db, m.src, &h);
                    }
                    Pass::Stays {
                        why: rec.why,
                        newly: false,
                    }
                }
            };
        }
    }
    if rec.marker.is_none() {
        clear(m.db, m.src);
        warn!(who = m.who, path = %m.src.display(), "the folder Scenery could not move has changed or no longer holds a special file; it is handled as usual again");
    }
    // A removal's record stays until its folder is moved or gone, so the
    // completion is reported only then.
    Pass::Normal
}

/// Why a rename of `src` into the backups cannot work, known without trying:
/// the backups are on another drive. Windows only (a drive letter or share
/// differs); `None` elsewhere.
fn cannot_rename(src: &Path, journal: &RestoreJournal) -> Option<String> {
    #[cfg(windows)]
    {
        use std::path::Component;
        let root = journal.backups_root();
        let drive = |p: &Path| match p.components().next() {
            Some(Component::Prefix(x)) => Some(x.as_os_str().to_string_lossy().to_lowercase()),
            _ => None,
        };
        let (a, b) = (drive(src), drive(root.as_std_path()));
        if a.is_some() && b.is_some() && a != b {
            return Some(format!(
                "it is on another drive than Scenery's backups, so it cannot be moved whole and was left as it is ({})",
                src.display()
            ));
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = (src, journal);
        None
    }
}

/// Every hold an IT removal recorded with a kept marker row, looked at again
/// under the skill-removal lock (the lock a push onto such a path takes too,
/// so the two never interleave):
///
/// - IT not told yet (the queue write failed): told now ([`tell_it`]).
/// - The tool's state cannot be read: nothing is done on this pass.
/// - The tool is installed and active again: its folder is never moved or
///   removed here. Once that folder no longer holds a special entry (or is
///   gone) the removal left over is finished: the record is cleared, with
///   `skill_removal_completed` when IT was told, and the marker row stays
///   (it is the install's). This is the only way such a hold ends, so a
///   push that crashed right after writing needs nothing more.
/// - Otherwise one [`pass`]: moved whole, removed or gone, the marker row
///   goes and the record is cleared (with its completion). A folder that no
///   longer holds a special entry is always removed ([`finish_freed`]):
///   moved whole, or by the pusher's normal removal when it cannot be.
///
/// Any other recorded hold whose folder is gone is cleared too. Cheap with
/// nothing recorded: one query.
pub fn revisit_all(state: &scenery_core::state::AppState) {
    let db = state.db_path.as_std_path();
    let rows = list(db);
    if rows.is_empty() {
        return;
    }
    let _lock = match super::marker::try_lock_skill_removal(db) {
        Ok(Some(l)) => l,
        _ => return,
    };
    let journal = RestoreJournal::for_state(state);
    for (_, hold) in rows {
        let Some(path) = hold.path.as_deref().map(PathBuf::from) else {
            continue;
        };
        let slug = hold.slug.clone().unwrap_or_default();
        let m = Mover {
            db,
            journal: &journal,
            slug: &slug,
            src: &path,
            source: JournalSource::Adopted,
            extra: serde_json::json!({}),
            who: "revisit",
        };
        let there = std::fs::symlink_metadata(&path).is_ok();
        let Some(marker) = hold.marker.clone() else {
            // Another owner's hold whose folder is gone: cleared, or, when a
            // whole move of it was cut short, journaled first (by `pass`).
            if !there {
                pass(&m);
            }
            continue;
        };
        if let (false, Some(id)) = (hold.it_told, hold.skill_id.as_deref()) {
            tell_it(db, &path, &slug, id);
        }
        // The same folder may be an active skill's under another spelling
        // (its name changed only in capital letters and it was installed
        // again): that is the active tool's, never moved.
        let active = match tool_active(db, &slug) {
            Some(false) if there => active_under_another_spelling(db, &path),
            other => other,
        };
        match active {
            // Unknown: never move or remove what may be in use.
            None => continue,
            Some(true) => {
                if !there {
                    pass(&m);
                } else if held_reason(&path).is_some() {
                    debug!(path = %path.display(), "a held folder of an active tool is not moved");
                } else if clear(db, &path) {
                    warn!(path = %path.display(), "the tool is installed again at a folder an earlier removal had left; that removal is finished");
                }
                continue;
            }
            Some(false) => {}
        }
        match pass(&m) {
            Pass::Gone | Pass::Moved(_) | Pass::Removed(_) => drop_marker(db, &marker),
            Pass::Normal => finish_freed(state, &path, &slug, &marker, hold.skill_id.as_deref()),
            Pass::Stays { why, newly } => {
                if newly {
                    warn!(path = %path.display(), error = %why, "a skill folder Scenery removed still holds a special file and cannot be moved; it is left as it is");
                } else {
                    debug!(path = %path.display(), "a held skill folder is still where it was");
                }
            }
        }
    }
}

/// The folder an IT removal left at `path` no longer holds a special entry,
/// so the removal finishes now. The lossless way first: one rename of the
/// whole folder into the backups (it is its own backup, so nothing the user
/// put there is lost). When that rename cannot be made (the backups are on
/// another drive) the removal finishes the way any tool's does, by the
/// pusher's normal removal: its usual backup copy, then the delete. The
/// caller holds the skill-removal lock. Then the record is cleared, with its
/// completion. A removal that fails is recorded (`freed`, one warning) and
/// tried again on the next pass.
fn finish_freed(
    state: &scenery_core::state::AppState,
    path: &Path,
    slug: &str,
    marker: &str,
    skill_id: Option<&str>,
) {
    let db = state.db_path.as_std_path();
    let journal = RestoreJournal::for_state(state);
    let whole = serde_json::json!({});
    match move_whole_into_backups(db, &journal, slug, path, JournalSource::Adopted, whole) {
        Ok(dest) => {
            clear(db, path);
            drop_marker(db, marker);
            warn!(path = %path.display(), backup = %dest.display(), "a skill folder Scenery had to leave is moved whole into Scenery's backups now");
            return;
        }
        Err(e) => {
            debug!(path = %path.display(), error = %format!("{e:#}"), "the freed folder cannot be moved whole; removing it the normal way")
        }
    }
    let out = super::pusher::ManagedPathsPusher::new(state).finish_held_removal(slug, path);
    if let (Ok(out), Some(id)) = (&out, skill_id) {
        // What any IT removal reports (a failed edit backup).
        crate::sync::reconciler::report_revoke_outcome(state, id, out);
    }
    match out {
        // It holds a special entry again: the removal recorded that itself.
        Ok(out) if out.incomplete.is_some() => {}
        Ok(out) => {
            clear(db, path);
            match out.left_in_place {
                // Not Scenery's copy any more (the user replaced it): theirs.
                Some(_) => {
                    warn!(path = %path.display(), "a skill folder Scenery had to leave is no longer its own copy; it stays as the user's")
                }
                None => {
                    warn!(path = %path.display(), "a skill folder Scenery had to leave is removed now")
                }
            }
        }
        Err(e) => {
            let h = Hold {
                state: "freed".into(),
                ..Hold::held(format!("{e:#}"))
            }
            .at(path, slug)
            .with_marker(marker);
            if note(db, path, &h) {
                warn!(path = %path.display(), error = %format!("{e:#}"), "a skill folder Scenery removed could not be removed yet; it is left as it is and tried again");
            }
        }
    }
}

/// The folder a held skill named `slug` was moved whole into, newest first
/// (for a message that says where it went).
pub fn held_backup_for(journal: &RestoreJournal, slug: &str) -> Option<PathBuf> {
    journal
        .read_all()
        .ok()?
        .into_iter()
        .rev()
        .filter(|e| {
            e.slug.as_deref() == Some(slug)
                && e.detail.get("reason").and_then(|v| v.as_str()) == Some(REASON_HELD)
        })
        .filter_map(|e| e.backup_path.map(PathBuf::from))
        .find(|b| std::fs::symlink_metadata(b).is_ok())
}

fn drop_marker(db: &Path, marker: &str) {
    if let Ok(c) = open(db) {
        let _ = super::marker::marker_key(&c, marker).and_then(|key| {
            c.execute(
                "DELETE FROM managed_path_markers WHERE path = ?1",
                rusqlite::params![key],
            )
        });
    }
}

/// Remove one entry without following it: nothing there is fine, a link is
/// removed as a link, a folder through `fs_retry::remove_dir_all` (which
/// refuses a tree holding a special entry), a plain file as a file, and on
/// Windows a special entry itself (an online-only file) is never removed
/// (on Unix a FIFO or socket is unlinked, as before).
pub fn remove_entry(p: &Path) -> io::Result<()> {
    match scenery_core::reparse::classify(p)? {
        Entry::Missing => Ok(()),
        Entry::Link(_) => scenery_core::links::remove_link(p),
        Entry::Dir => fs_retry::remove_dir_all(p),
        Entry::File => fs_retry::remove_file(p),
        // A FIFO, socket or device: removed as before.
        #[cfg(unix)]
        Entry::OtherReparse { .. } => fs_retry::remove_file(p),
        #[cfg(not(unix))]
        Entry::OtherReparse { .. } => Err(io::Error::other(SpecialEntry(format!(
            "{} is a special file (such as an online-only file) that Scenery does not remove; nothing was deleted",
            p.display()
        )))),
    }
}

#[cfg(test)]
#[path = "reparse_hold_tests.rs"]
mod tests;
