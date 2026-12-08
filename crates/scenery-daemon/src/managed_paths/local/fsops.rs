//! Filesystem moves for free mode. A user-visible destination is always
//! claimed with an exclusive `create_dir` first, a copy is verified before
//! its source is removed, and only trees Scenery created are removed.

use super::super::conversion::remove_tree;
use super::super::marker::ORIGIN_LOCAL_MANAGED;
use super::compare::{has_our_sidecar, tree_equal};
use super::paths::inside;
use super::{is_local_entry, Hooks, SIDECAR};
use anyhow::{Context, Result};
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::safe_copy::{copy_tree, unique_token};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// A cross-device move found the source different from its fresh copy (it
/// changed while being copied): the copy was removed, the source kept.
#[derive(Debug)]
pub(super) struct SourceChangedDuringCopy;

impl std::fmt::Display for SourceChangedDuringCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the folder changed while it was being copied across disks")
    }
}

impl std::error::Error for SourceChangedDuringCopy {}

/// Remove a tree Scenery created or may delete (read-only directories
/// included). The caller has shown the tree is Scenery's; this checks nothing.
pub(crate) fn remove_any(p: &Path) -> io::Result<()> {
    remove_tree(p)
}

/// Delete an aside copy (the caller has checked it equals its backup), then
/// its token folder, but only if that folder is empty afterwards.
/// Never removes the token folder while anything else is in it.
pub(super) fn drop_aside(aside: &Path) -> io::Result<()> {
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
/// Never follows a symlinked `~/Scenery-restored` and never changes the mode
/// of an existing one; on error `from` stays where it was (unless a
/// cross-disk removal stopped half way: the verified copy is then kept).
pub(crate) fn set_aside_dir(home: &Path, slug: &str, from: &Path) -> Result<PathBuf> {
    let dest = claim_restored(home, slug)?;
    if let Err(e) = move_into_claimed(&Hooks::real(), from, &dest) {
        let _ = fs::remove_dir(&dest); // our own empty placeholder
        return Err(e);
    }
    if has_our_sidecar(&dest) {
        let _ = fs::remove_file(dest.join(SIDECAR));
    }
    Ok(dest)
}

/// Move one file to `~/Scenery-restored/<slug>[-N]/<its name>`. The folder is
/// claimed with an exclusive `create_dir` (so nothing existing is touched) and
/// the file keeps its name. A symlink is moved as a link, never followed.
/// On error `from` stays where it was.
pub(crate) fn set_aside_file(home: &Path, slug: &str, from: &Path) -> Result<PathBuf> {
    let name = from
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("the file has no name"))?;
    let dir = claim_restored(home, slug)?;
    let dest = dir.join(name);
    let moved = match fs::rename(from, &dest) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => fs::copy(from, &dest)
            .and_then(|_| fs::remove_file(from))
            .map_err(anyhow::Error::from),
        Err(e) => Err(e.into()),
    };
    if let Err(e) = moved {
        let _ = fs::remove_file(&dest);
        let _ = fs::remove_dir(&dir);
        return Err(e).context("could not move the file to ~/Scenery-restored");
    }
    Ok(dest)
}

/// Save `bytes` as `~/Scenery-restored/<slug>[-N]/<file_name>`. The folder is
/// claimed with an exclusive `create_dir`, so nothing existing is touched. The
/// file is created owner-only (it may hold tokens). On error nothing is left.
// Used by the config engine (Task 3 of part 3); until then only its test calls it.
#[allow(dead_code)]
pub(crate) fn set_aside_bytes(
    home: &Path,
    slug: &str,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    anyhow::ensure!(
        !file_name.is_empty() && !file_name.contains(['/', '\\']) && file_name != "..",
        "the kept file has no usable name"
    );
    let dir = claim_restored(home, slug)?;
    let dest = dir.join(file_name);
    if let Err(e) = scenery_core::atomic_file::write_atomic(&dest, bytes, Some(0o600)) {
        let _ = fs::remove_file(&dest);
        let _ = fs::remove_dir(&dir);
        return Err(e).context("could not save the kept copy to ~/Scenery-restored");
    }
    Ok(dest)
}

/// Create `~/Scenery-restored` if needed (never through a link) and claim a
/// fresh `<slug>`, `<slug>-2`, ... folder in it.
fn claim_restored(home: &Path, slug: &str) -> Result<PathBuf> {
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
    loop {
        let cand = if n == 1 {
            base.join(slug)
        } else {
            base.join(format!("{slug}-{n}"))
        };
        match fs::create_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).context("could not create the folder for the kept copy"),
        }
    }
}

/// Copy `backup` to a temporary folder in the data dir, then move it to
/// `dest` (which must be absent). Directory modes come from the backup.
/// Never touches the backup; refuses (with `dest` untouched) if anything
/// appeared at `dest`.
pub(super) fn restore_from_backup(root: &Path, backup: &Path, dest: &Path) -> Result<()> {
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

/// Move `from` to `to`, which must not exist: `to` is first claimed with an
/// exclusive `create_dir` (fails if anything is there), so nothing existing
/// is ever merged into, replaced or removed. See [`move_into_claimed`].
pub(super) fn move_dir(hooks: &Hooks, from: &Path, to: &Path) -> Result<()> {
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
/// preserved by the file copy. Changes modes only inside `dst`, never in
/// `src`.
#[cfg(unix)]
pub(super) fn sync_dir_modes(src: &Path, dst: &Path) {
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
pub(super) fn sync_dir_modes(_src: &Path, _dst: &Path) {}

/// Back `path` up before free mode changes it: a brand-new
/// `restore-backups/<unique ts>/adopted/<slug>` copy and a restore-journal
/// entry tagged `detail.origin = "local_managed"`, so the backup is always
/// known to be free mode's (never a full-runner leftover). If the entry
/// cannot be written the fresh copy is removed again and `Err` returned;
/// `path` is never touched.
pub(super) fn back_up_local(
    journal: &RestoreJournal,
    slug: &str,
    path: &Path,
) -> Result<camino::Utf8PathBuf> {
    let src = camino::Utf8Path::from_path(path)
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", path.display()))?;
    let dest = journal.new_backup_dest("adopted", slug);
    journal
        .backup_tree_to(src, &dest)
        .with_context(|| format!("failed to back up {}", path.display()))?;
    let entry = JournalEntry::new(
        JournalOp::FileDelete,
        JournalSource::Adopted,
        path.to_string_lossy().to_string(),
    )
    .with_slug(slug)
    .with_backup_path(dest.to_string())
    .with_detail(serde_json::json!({
        "reason": "adopt_takeover",
        "origin": ORIGIN_LOCAL_MANAGED,
    }));
    if let Err(e) = journal.append(entry) {
        let _ = drop_backup_tree(journal, dest.as_std_path());
        return Err(e).context("failed to record the backup in the restore journal");
    }
    Ok(dest)
}

/// Delete one free-mode backup that is no longer needed: first its
/// journal entries (free mode's only), then the tree and the emptied
/// `restore-backups/<ts>/...` folders above it. The caller has shown that
/// nothing is lost (the content is in place elsewhere, or a restore used
/// it). Refuses anything outside `restore-backups/`.
pub(super) fn drop_backup(journal: &RestoreJournal, backup: &Path) -> Result<()> {
    let key = backup.to_string_lossy().to_string();
    let root = journal.backups_root();
    anyhow::ensure!(
        inside(root.as_std_path(), backup),
        "the backup is not inside the backup folder"
    );
    journal
        .remove_where(|e| is_local_entry(e) && e.backup_path.as_deref() == Some(key.as_str()))
        .context("could not update the restore journal")?;
    drop_backup_tree(journal, backup)
}

/// The tree half of [`drop_backup`] (no journal change).
fn drop_backup_tree(journal: &RestoreJournal, backup: &Path) -> Result<()> {
    let root = journal.backups_root();
    let root = root.as_std_path();
    if !inside(root, backup) {
        anyhow::bail!("the backup is not inside the backup folder");
    }
    if fs::symlink_metadata(backup).is_ok() {
        remove_tree(backup).context("could not delete the backup")?;
    }
    let mut dir = backup.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn set_aside_bytes_numbers_a_taken_folder() {
        let home = tempfile::tempdir().unwrap();
        let a = set_aside_bytes(home.path(), "p-codex-mcp-x", "x.toml", b"one").unwrap();
        let b = set_aside_bytes(home.path(), "p-codex-mcp-x", "x.toml", b"two").unwrap();
        assert_eq!(a, home.path().join("Scenery-restored/p-codex-mcp-x/x.toml"));
        assert_eq!(
            b,
            home.path().join("Scenery-restored/p-codex-mcp-x-2/x.toml")
        );
        assert_eq!(fs::read(&a).unwrap(), b"one");
        assert_eq!(fs::read(&b).unwrap(), b"two");
        assert!(set_aside_bytes(home.path(), "s", "../x", b"").is_err());
    }
}
