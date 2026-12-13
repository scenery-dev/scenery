//! Flushing a whole tree to stable storage before something that depends on
//! it (deleting the only other copy) happens.
//!
//! `fsync` on macOS hands the data to the drive but does not make the drive
//! write it out; `F_FULLFSYNC` does. It is used there, with a fallback to the
//! plain `sync_all` when the volume does not support it (network and some
//! external volumes answer `ENOTSUP`/`EINVAL`). Elsewhere `sync_all` is the
//! full flush.

use anyhow::{Context, Result};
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
    let f = fs::File::open(p).with_context(|| format!("could not open {}", p.display()))?;
    full_sync(&f).with_context(|| format!("could not flush {}", p.display()))
}

/// Flush every regular file and directory under `root` (links are not
/// followed: their entry is flushed with the directory that holds it), then
/// `root` itself and the directory that holds it.
pub fn sync_tree(root: &Path) -> Result<()> {
    let meta =
        fs::symlink_metadata(root).with_context(|| format!("could not read {}", root.display()))?;
    if meta.is_dir() {
        for e in fs::read_dir(root).with_context(|| format!("could not read {}", root.display()))? {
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
