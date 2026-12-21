//! Reading a user-controlled file during a scan without hanging and without
//! reading without end.
//!
//! The scans (discoveries, the startup plugin scanner, the inventory, MCP
//! discovery and the audit scan) read files anyone with access to the home
//! folder can replace: a FIFO there blocks `open`/`read` forever, and a link
//! to `/dev/zero` reads until memory runs out. Every such read goes through
//! [`read_regular`]: the file is opened without blocking (`O_NONBLOCK`),
//! judged on the opened handle (it must be a regular file, never a FIFO,
//! socket or device), and read to `cap` plus one byte, so an oversize file is
//! refused rather than read whole. A link to a regular file is followed (a
//! dotfiles-managed client config is a link); [`read_regular_no_follow`]
//! refuses links too.

use std::fs;
use std::io::Read;
use std::path::Path;

/// Largest `SKILL.md` the scans read (8 MiB: a skill is text).
pub const SKILL_MD_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Largest AI client config the scans read. `~/.claude.json` also holds
/// Claude Code's history, so this is generous.
pub const CLIENT_CONFIG_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// Largest plugin manifest or plugin-list file the scans read.
pub const PLUGIN_FILE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Why a file could not be read.
#[derive(Debug)]
pub enum ReadFailure {
    /// Nothing there.
    Missing,
    /// Not a regular file once opened (FIFO, socket, device, directory), or
    /// a link where links are refused.
    NotRegular,
    /// Larger than the cap.
    TooLarge,
    /// Any other I/O error.
    Io(std::io::Error),
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadFailure::Missing => f.write_str("not found"),
            ReadFailure::NotRegular => f.write_str("not a regular file"),
            ReadFailure::TooLarge => f.write_str("too large"),
            ReadFailure::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ReadFailure {}

impl From<ReadFailure> for std::io::Error {
    fn from(e: ReadFailure) -> Self {
        match e {
            ReadFailure::Io(e) => e,
            ReadFailure::Missing => std::io::Error::new(std::io::ErrorKind::NotFound, e),
            other => std::io::Error::new(std::io::ErrorKind::InvalidData, other),
        }
    }
}

/// Read `path` (links followed) if the opened handle is a regular file of at
/// most `cap` bytes. Never blocks on a FIFO and never reads past `cap + 1`.
pub fn read_regular(path: &Path, cap: u64) -> Result<Vec<u8>, ReadFailure> {
    read_impl(path, cap, false)
}

/// [`read_regular`], but a link at `path` itself is refused too.
pub fn read_regular_no_follow(path: &Path, cap: u64) -> Result<Vec<u8>, ReadFailure> {
    read_impl(path, cap, true)
}

/// [`read_regular`] as UTF-8 text (invalid UTF-8 is an `Io` failure).
pub fn read_regular_to_string(path: &Path, cap: u64) -> Result<String, ReadFailure> {
    let bytes = read_regular(path, cap)?;
    String::from_utf8(bytes)
        .map_err(|e| ReadFailure::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

fn read_impl(path: &Path, cap: u64, no_follow: bool) -> Result<Vec<u8>, ReadFailure> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut flags = libc::O_NONBLOCK;
        if no_follow {
            flags |= libc::O_NOFOLLOW;
        }
        opts.custom_flags(flags);
    }
    #[cfg(not(unix))]
    {
        // No FIFO semantics to guard against; judge the path first.
        let meta = if no_follow {
            fs::symlink_metadata(path)
        } else {
            fs::metadata(path)
        };
        match meta {
            Ok(m) if !m.is_file() => return Err(ReadFailure::NotRegular),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadFailure::Missing),
            _ => {}
        }
    }
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadFailure::Missing),
        // `O_NOFOLLOW` on a link answers ELOOP.
        #[cfg(unix)]
        Err(e) if no_follow && e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(ReadFailure::NotRegular)
        }
        Err(e) => return Err(ReadFailure::Io(e)),
    };
    let meta = file.metadata().map_err(ReadFailure::Io)?;
    if !meta.is_file() {
        return Err(ReadFailure::NotRegular);
    }
    if meta.len() > cap {
        return Err(ReadFailure::TooLarge);
    }
    let mut out = Vec::with_capacity(meta.len() as usize);
    file.take(cap.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(ReadFailure::Io)?;
    if out.len() as u64 > cap {
        return Err(ReadFailure::TooLarge);
    }
    Ok(out)
}

#[cfg(test)]
#[path = "bounded_read_tests.rs"]
mod bounded_read_tests;
