//! Flushing a whole tree to stable storage before something that depends on
//! it (deleting the only other copy) happens.
//!
//! `fsync` on macOS hands the data to the drive but does not make the drive
//! write it out; `F_FULLFSYNC` does. It is used there, with a fallback to the
//! plain `sync_all` when the volume does not support it (network and some
//! external volumes answer `ENOTSUP`/`EINVAL`). Elsewhere `sync_all` is the
//! full flush.
//!
//! Windows: each entry is classified first ([`scenery_core::reparse::classify`],
//! never followed). A plain file is flushed (`FlushFileBuffers`, through
//! `sync_all`) on a handle opened for write without truncating, sharing read,
//! write and delete, with `FILE_FLAG_OPEN_REPARSE_POINT` so the open never
//! goes through a reparse point. A link, an online-only file or any other
//! reparse point is skipped (opening it could follow the link or download
//! the file), and so is a read-only file. Such a file may well be one
//! Scenery just copied into a fresh backup (the copy keeps the attribute),
//! but `FlushFileBuffers` needs a handle with write access and Windows
//! refuses one to a read-only file, so it could only be flushed by clearing
//! the attribute, which Scenery never does to the user's files or their
//! copies. A debug line names it; its data reaches the drive through the
//! system's normal write-back, so a power loss right after the backup can
//! leave that one file incomplete in it. Folders are not flushed: NTFS journals
//! folder changes itself, and a folder handle would need backup semantics.

#[cfg(not(windows))]
use anyhow::Context;
use anyhow::Result;
use std::fs;
use std::path::Path;

/// Flush one open file or directory handle.
fn full_sync(f: &fs::File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `fcntl(F_FULLFSYNC)` takes only the descriptor, which `f`
        // keeps open for the whole call.
        let rc = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_FULLFSYNC) };
        if rc == 0 {
            return Ok(());
        }
    }
    f.sync_all()
}

/// Flush one path (file or directory) without following a link.
pub fn sync_path(p: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        win::sync_entry(p)
    }
    #[cfg(not(windows))]
    {
        let f = fs::File::open(p).with_context(|| format!("could not open {}", p.display()))?;
        full_sync(&f).with_context(|| format!("could not flush {}", p.display()))
    }
}

/// Flush every regular file and directory under `root` (links are not
/// followed: their entry is flushed with the directory that holds it), then
/// `root` itself and the directory that holds it. Windows: every plain file
/// under `root` (see the module doc).
pub fn sync_tree(root: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        win::sync_tree(root)
    }
    #[cfg(not(windows))]
    {
        let meta = fs::symlink_metadata(root)
            .with_context(|| format!("could not read {}", root.display()))?;
        if meta.is_dir() {
            for e in
                fs::read_dir(root).with_context(|| format!("could not read {}", root.display()))?
            {
                let p = e
                    .with_context(|| format!("could not read {}", root.display()))?
                    .path();
                let m = fs::symlink_metadata(&p)
                    .with_context(|| format!("could not read {}", p.display()))?;
                if m.is_dir() {
                    sync_dir_contents(&p)?;
                } else if m.is_file() {
                    sync_path(&p)?;
                }
            }
            sync_path(root)?;
        } else if meta.is_file() {
            sync_path(root)?;
        }
        if let Some(parent) = root.parent() {
            sync_path(parent)?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn sync_dir_contents(dir: &Path) -> Result<()> {
    for e in fs::read_dir(dir).with_context(|| format!("could not read {}", dir.display()))? {
        let p = e
            .with_context(|| format!("could not read {}", dir.display()))?
            .path();
        let m =
            fs::symlink_metadata(&p).with_context(|| format!("could not read {}", p.display()))?;
        if m.is_dir() {
            sync_dir_contents(&p)?;
        } else if m.is_file() {
            sync_path(&p)?;
        }
    }
    sync_path(dir)
}

#[cfg(windows)]
mod win {
    use super::full_sync;
    use anyhow::{Context, Result};
    use scenery_core::reparse::{classify, Entry};
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    /// One entry: a plain file is flushed, anything else is left alone.
    pub(super) fn sync_entry(p: &Path) -> Result<()> {
        match classify(p).with_context(|| format!("could not read {}", p.display()))? {
            Entry::File => flush_file(p),
            Entry::Dir => Ok(()),
            other => {
                tracing::debug!(path = %p.display(), entry = ?other, "durable: not flushed (a link or special entry)");
                Ok(())
            }
        }
    }

    pub(super) fn sync_tree(root: &Path) -> Result<()> {
        let mut dirs =
            match classify(root).with_context(|| format!("could not read {}", root.display()))? {
                Entry::Dir => vec![root.to_path_buf()],
                _ => return sync_entry(root),
            };
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(&d).with_context(|| format!("could not read {}", d.display()))? {
                let p = e
                    .with_context(|| format!("could not read {}", d.display()))?
                    .path();
                match classify(&p).with_context(|| format!("could not read {}", p.display()))? {
                    Entry::Dir => dirs.push(p),
                    _ => sync_entry(&p)?,
                }
            }
        }
        Ok(())
    }

    /// `FlushFileBuffers` needs a handle with write access; a read-only file
    /// cannot be opened so without clearing its attribute, and is skipped
    /// (see the module doc).
    fn flush_file(p: &Path) -> Result<()> {
        let meta =
            fs::symlink_metadata(p).with_context(|| format!("could not read {}", p.display()))?;
        if meta.permissions().readonly() {
            tracing::debug!(path = %p.display(), "durable: a read-only file is not flushed");
            return Ok(());
        }
        let f = fs::OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)
            .with_context(|| format!("could not open {}", p.display()))?;
        full_sync(&f).with_context(|| format!("could not flush {}", p.display()))
    }
}

#[cfg(test)]
#[path = "durable_tests.rs"]
mod tests;
