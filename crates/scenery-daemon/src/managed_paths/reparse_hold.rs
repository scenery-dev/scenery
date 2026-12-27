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
//!   where it is, untouched, and the error names it. The state is recorded
//!   in `sync_state` ([`note`]), so the next tick does not copy it, does not
//!   make another backup, and does not log the same failure again: a warning
//!   is written once per change of state ([`note`] answers whether it
//!   changed).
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

/// Rename the folder at `src` whole into a fresh
/// `restore-backups/<ts>/reparse-held/<slug>`, the journal entry written
/// first (`file_delete`, `source`, `detail.reason = "held_reparse_point"`
/// plus `extra`'s members). Returns where it went. A rename that fails takes
/// the entry and the empty backup folders back and fails with an error
/// naming `src`; nothing is copied or deleted.
pub fn move_whole_into_backups(
    journal: &RestoreJournal,
    slug: &str,
    src: &Path,
    source: JournalSource,
    extra: serde_json::Value,
) -> Result<PathBuf> {
    let dest = journal.new_backup_dest(BACKUP_KIND, slug);
    let dest_std = dest.as_std_path().to_path_buf();
    let kind_dir = dest_std
        .parent()
        .context("reparse hold: backup path has no parent")?
        .to_path_buf();
    std::fs::create_dir_all(&kind_dir)
        .with_context(|| format!("reparse hold: creating {}", kind_dir.display()))?;
    let mut detail = serde_json::json!({ "reason": REASON_HELD, "moved_whole": true });
    if let (Some(d), serde_json::Value::Object(more)) = (detail.as_object_mut(), extra) {
        d.extend(more);
    }
    let drop_folders = || {
        let _ = fs_retry::remove_dir(&kind_dir);
        if let Some(ts) = kind_dir.parent() {
            let _ = fs_retry::remove_dir(ts);
        }
    };
    if let Err(e) = journal.append(
        JournalEntry::new(
            JournalOp::FileDelete,
            source,
            src.to_string_lossy().to_string(),
        )
        .with_slug(slug)
        .with_backup_path(dest.to_string())
        .with_detail(detail),
    ) {
        drop_folders();
        return Err(e.context("reparse hold: journaling the move"));
    }
    if let Err(e) = rename(src, &dest_std) {
        let d = dest.to_string();
        let _ = journal.remove_where(|x| x.backup_path.as_deref() == Some(d.as_str()));
        drop_folders();
        return Err(anyhow::Error::new(e).context(format!(
            "{} holds a special file (such as an online-only file) and could not be moved whole into Scenery's backups (a folder on another drive is not moved); it was left as it is",
            src.display()
        )));
    }
    Ok(dest_std)
}

/// A recorded hold: what was found, and the one backup already made of the
/// folder, if any.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Hold {
    /// `held` (a special entry, nothing copied) or `copied` (a backup was
    /// made but the folder could not be removed).
    pub state: String,
    /// Why, in words (for the log and `doctor`).
    pub why: String,
    /// The one backup made of the folder while it stays, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// `copied`: the fingerprint of the folder left in place, taken right
    /// after its removal failed. The removal is retried only while the
    /// folder still equals it (and so the backup holds everything in it).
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
        }
    }

    /// A backup was made but the folder could not be removed. The folder's
    /// fingerprint is taken now, as it was left.
    pub fn copied(why: impl Into<String>, backup: &Path, left: &Path) -> Self {
        Self {
            state: "copied".into(),
            why: why.into(),
            backup: Some(backup.to_string_lossy().to_string()),
            fingerprint: fingerprint(left),
            path: None,
            slug: None,
            marker: None,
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

/// The fingerprint of a folder (`None` for anything else, or one that cannot
/// be read through).
fn fingerprint(p: &Path) -> Option<String> {
    match scenery_core::reparse::classify(p) {
        Ok(Entry::Dir) => scenery_core::safe_copy::tree_fingerprint(p, &[]).ok(),
        _ => None,
    }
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

/// The hold recorded for `path`, if any (a read error reads as none).
pub fn recorded(db: &Path, path: &Path) -> Option<Hold> {
    let conn = open(db).ok()?;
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

/// Whether `path` is a folder an IT removal left in place with its marker
/// row kept ([`revisit_all`] looks after it; nothing else hashes, uploads or
/// moves it). Reads through `conn`; a read error reads as no.
pub fn left_by_removal(conn: &Connection, path: &Path) -> bool {
    conn.query_row(
        "SELECT value FROM sync_state WHERE key = ?1",
        [key(path)],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|v| serde_json::from_str::<Hold>(&v).ok())
    .is_some_and(|h| h.marker.is_some())
}

/// Record `hold` for `path`. `true` when this is a change of state (nothing
/// was recorded, or another state or backup was): the caller then writes its
/// warning; otherwise it stays quiet. A write that fails also answers `true`,
/// so a failure is never hidden.
pub fn note(db: &Path, path: &Path, hold: &Hold) -> bool {
    let prior = recorded(db, path);
    let changed = prior
        .as_ref()
        .map_or(true, |p| p.state != hold.state || p.backup != hold.backup);
    // Who it names (path, slug, kept marker row) is kept up to date
    // without counting as a change of state.
    let names_differ = prior.as_ref().map_or(true, |p| {
        p.marker != hold.marker
            || p.path != hold.path
            || p.slug != hold.slug
            || p.fingerprint != hold.fingerprint
    });
    if !changed && !names_differ {
        return false;
    }
    let Ok(value) = serde_json::to_string(hold) else {
        return true;
    };
    if let Ok(conn) = open(db) {
        let _ = conn.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key(path), value],
        );
    }
    changed
}

/// Forget the hold of `path` (the folder was moved or is gone). `true` when
/// one was recorded.
pub fn clear(db: &Path, path: &Path) -> bool {
    open(db)
        .and_then(|c| {
            c.execute("DELETE FROM sync_state WHERE key = ?1", [key(path)])
                .context("reparse hold: clear")
        })
        .is_ok_and(|n| n > 0)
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
    /// Still in place; nothing was copied, deleted or journaled for good.
    /// `newly`: it entered this state on this pass (the caller warns once).
    Stays { why: String, newly: bool },
}

/// One look at a folder that may be held, cheap while it stays held: one
/// classify pass and at most one rename; never a copy, never a second
/// backup, the journal written only right before a rename that can work.
///
/// - Nothing there: the record (if any) is cleared, [`Pass::Gone`].
/// - It holds a special entry: one try at the whole-folder move
///   ([`move_whole_into_backups`]); it stays held otherwise.
/// - Recorded `copied`, still equal to what was left: only the removal is
///   retried. Changed since (the user edited it): the record is cleared and
///   the caller takes its usual path (a new backup of the new content).
/// - Recorded `held`, no longer holding a special entry: cleared, usual path.
///
/// A record cleared here is logged at warn (a change of state); a pass that
/// changes nothing is quiet.
pub fn pass(m: &Mover<'_>) -> Pass {
    let rec = recorded(m.db, m.src);
    if std::fs::symlink_metadata(m.src).is_err() {
        if rec.is_some() && clear(m.db, m.src) {
            warn!(who = m.who, path = %m.src.display(), "the folder Scenery could not move is gone; it is no longer held");
        }
        return Pass::Gone;
    }
    if let Some(why) = held_reason(m.src) {
        if let Some(reason) = cannot_rename(m.src, m.journal) {
            let why = format!("{why}; {reason}");
            let newly = note(
                m.db,
                m.src,
                &keep_marker(Hold::held(&why), &rec).at(m.src, m.slug),
            );
            return Pass::Stays { why, newly };
        }
        return match move_whole_into_backups(m.journal, m.slug, m.src, m.source, m.extra.clone()) {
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
                let newly = note(
                    m.db,
                    m.src,
                    &keep_marker(Hold::held(&why), &rec).at(m.src, m.slug),
                );
                Pass::Stays { why, newly }
            }
        };
    }
    let Some(rec) = rec else {
        return Pass::Normal;
    };
    if rec.state == "copied" {
        let backup = rec.backup.as_deref().map(PathBuf::from);
        let backup_kept = backup
            .as_deref()
            .is_some_and(|b| std::fs::symlink_metadata(b).is_ok());
        let same = rec.fingerprint.is_none() || fingerprint(m.src) == rec.fingerprint;
        if let (true, true, Some(backup)) = (backup_kept, same, backup) {
            return match remove_entry(m.src) {
                Ok(()) => {
                    clear(m.db, m.src);
                    warn!(who = m.who, path = %m.src.display(), backup = %backup.display(), "the folder copied into Scenery's backups earlier is removed now");
                    Pass::Removed(backup)
                }
                Err(e) => {
                    debug!(who = m.who, path = %m.src.display(), error = %e, "the copied folder still cannot be removed");
                    // A removal that failed part-way took out only what the
                    // backup holds: what is left is the new baseline.
                    let mut now = rec.clone();
                    now.fingerprint = fingerprint(m.src);
                    note(m.db, m.src, &now);
                    Pass::Stays {
                        why: rec.why,
                        newly: false,
                    }
                }
            };
        }
    }
    clear(m.db, m.src);
    warn!(who = m.who, path = %m.src.display(), "the folder Scenery could not move has changed or no longer holds a special file; it is handled as usual again");
    Pass::Normal
}

/// A held record keeps the marker row an earlier record named.
fn keep_marker(h: Hold, prior: &Option<Hold>) -> Hold {
    match prior.as_ref().and_then(|p| p.marker.as_deref()) {
        Some(mk) => h.with_marker(mk),
        None => h,
    }
}

/// Why a rename of `src` into the backups cannot work, known without trying
/// (and so without journaling): the backups are on another drive. Windows
/// only (a drive letter or share differs); `None` elsewhere.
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
/// (one [`pass`] each, under the skill-removal lock): moved whole or gone,
/// the marker row goes and the record is cleared. Any other recorded hold
/// whose folder is gone is cleared too (its owner's own pass handles the
/// rest). Cheap with nothing recorded: one query.
pub fn revisit_all(db: &Path, journal: &RestoreJournal) {
    let rows: Vec<(String, String)> = match open(db).and_then(|c| {
        let mut st = c
            .prepare("SELECT key, value FROM sync_state WHERE key LIKE 'reparse_held:%'")
            .context("reparse hold: list")?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .context("reparse hold: list")?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }) {
        Ok(r) => r,
        Err(e) => {
            debug!(error = %e, "reparse hold: cannot list holds; retrying later");
            return;
        }
    };
    if rows.is_empty() {
        return;
    }
    let _lock = match super::marker::try_lock_skill_removal(db) {
        Ok(Some(l)) => l,
        _ => return,
    };
    for (key, value) in rows {
        let Ok(hold) = serde_json::from_str::<Hold>(&value) else {
            continue;
        };
        let Some(path) = hold.path.as_deref().map(PathBuf::from) else {
            continue;
        };
        let Some(marker) = hold.marker.clone() else {
            if std::fs::symlink_metadata(&path).is_err() {
                if let Ok(c) = open(db) {
                    let _ = c.execute("DELETE FROM sync_state WHERE key = ?1", [&key]);
                }
            }
            continue;
        };
        let slug = hold.slug.clone().unwrap_or_default();
        let m = Mover {
            db,
            journal,
            slug: &slug,
            src: &path,
            source: JournalSource::Adopted,
            extra: serde_json::json!({}),
            who: "revisit",
        };
        match pass(&m) {
            Pass::Gone | Pass::Moved(_) | Pass::Removed(_) => drop_marker(db, &marker),
            Pass::Normal => {
                // No longer held: the IT removal it was left over from
                // finishes with the same whole move (a rename is the backup),
                // so nothing of it is ever copied here. A move that fails is
                // recorded again and retried on the next pass.
                match move_whole_into_backups(
                    journal,
                    &slug,
                    &path,
                    JournalSource::Adopted,
                    serde_json::json!({}),
                ) {
                    Ok(dest) => {
                        drop_marker(db, &marker);
                        warn!(path = %path.display(), backup = %dest.display(), "a skill folder Scenery removed is moved whole into Scenery's backups now");
                    }
                    Err(e) => {
                        let h = Hold::held(format!("{e:#}"))
                            .at(&path, &slug)
                            .with_marker(&marker);
                        if note(db, &path, &h) {
                            warn!(path = %path.display(), error = %format!("{e:#}"), "a skill folder Scenery removed cannot be moved; it is left as it is");
                        }
                    }
                }
            }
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
