//! Where the daemon listens, derived in exactly one place.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// File name of the daemon socket.
#[cfg(unix)]
const SOCKET_FILE: &str = "agent.sock";

/// Every Windows endpoint is a local named pipe.
#[cfg(windows)]
const PIPE_PREFIX: &str = r"\\.\pipe\";

/// Debug builds only: names the Scenery data dir to use instead of the
/// real one (and, through it, the daemon's endpoint).
#[cfg(debug_assertions)]
const TEST_DATA_DIR_ENV: &str = "SCENERY_TEST_DATA_DIR";

/// The data dir a test asked for, if any.
///
/// Debug builds read `SCENERY_TEST_DATA_DIR` and honour it only when it is
/// set, non-empty and absolute; release builds never read it and always
/// return `None`. The value is the `.../Scenery` folder itself. It moves the
/// data dir and the endpoint derived from it, never the home folder.
pub fn test_data_dir_override() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        let value = std::env::var_os(TEST_DATA_DIR_ENV)?;
        if value.is_empty() {
            return None;
        }
        let path = PathBuf::from(value);
        path.is_absolute().then_some(path)
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// Where the daemon listens. Unix: a socket path. Windows: a pipe name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    path: PathBuf,
}

impl Endpoint {
    /// The current user's daemon endpoint.
    ///
    /// Linux: `$XDG_RUNTIME_DIR/scenery/agent.sock`, else
    /// `<data_dir>/Scenery/agent.sock`. macOS: `<data_dir>/Scenery/agent.sock`.
    /// Windows: `\\.\pipe\scenery-agent-<SID>`, `<SID>` the current
    /// user's SID in string form (two users on one machine never collide).
    ///
    /// Debug builds: when [`test_data_dir_override`] names a data dir, this
    /// is `Endpoint::in_data_dir(<that dir>)` on every platform.
    #[cfg(windows)]
    pub fn for_current_user() -> io::Result<Endpoint> {
        if let Some(root) = test_data_dir_override() {
            return Endpoint::in_data_dir(&root);
        }
        Ok(Endpoint {
            path: PathBuf::from(sid_pipe_name()?),
        })
    }

    /// The current user's daemon endpoint (see the Windows variant above).
    #[cfg(unix)]
    pub fn for_current_user() -> io::Result<Endpoint> {
        if let Some(root) = test_data_dir_override() {
            return Endpoint::in_data_dir(&root);
        }
        let data_dir = dirs::data_dir().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "could not find this user's data folder (is HOME set?)",
            )
        })?;
        Endpoint::in_data_dir(&data_dir.join("Scenery"))
    }

    /// Same rule as [`Endpoint::for_current_user`], for a given Scenery
    /// data dir (`root` is the `.../Scenery` folder itself).
    ///
    /// A `XDG_RUNTIME_DIR` that is not valid UTF-8 is ignored and the data
    /// dir is used, as the daemon always has on Linux.
    #[cfg(unix)]
    pub fn in_data_dir(root: &Path) -> io::Result<Endpoint> {
        #[cfg(target_os = "linux")]
        {
            if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
                if runtime.to_str().is_some() {
                    let path = PathBuf::from(runtime).join("scenery").join(SOCKET_FILE);
                    return Ok(Endpoint { path });
                }
            }
        }
        Ok(Endpoint {
            path: root.join(SOCKET_FILE),
        })
    }

    /// Windows: the default data dir (`%LOCALAPPDATA%\Scenery`) gives
    /// `\\.\pipe\scenery-agent-<SID>`; any other data dir gives
    /// `\\.\pipe\scenery-agent-<SID>-<h>`, `<h>` the 16 lowercase hex
    /// digits of FNV-1a 64 over the folder's normalized path, so a daemon on
    /// its own data dir never answers on the real daemon's pipe. Paths are
    /// compared ASCII case-insensitively, without a `\\?\` prefix or
    /// trailing separators.
    #[cfg(windows)]
    pub fn in_data_dir(root: &Path) -> io::Result<Endpoint> {
        let base = sid_pipe_name()?;
        let key = normalized_root(root);
        let is_default = dirs::data_local_dir()
            .map(|d| normalized_root(&d.join("Scenery")) == key)
            .unwrap_or(false);
        let name = if is_default {
            base
        } else {
            format!("{base}-{:016x}", fnv1a_64(key.as_bytes()))
        };
        Ok(Endpoint {
            path: PathBuf::from(name),
        })
    }

    /// An explicit endpoint: a socket path on Unix, a full pipe name on
    /// Windows (`\\.\pipe\<name>`, `<name>` not empty and free of `\`,
    /// `/`, `..` and NUL; anything else is `InvalidInput`). An empty value
    /// is rejected.
    pub fn from_override(value: &str) -> io::Result<Endpoint> {
        if value.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the daemon endpoint override is empty",
            ));
        }
        #[cfg(windows)]
        {
            let is_pipe = value.len() > PIPE_PREFIX.len()
                && value
                    .get(..PIPE_PREFIX.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(PIPE_PREFIX));
            if !is_pipe {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "the daemon endpoint override must be a pipe name ({PIPE_PREFIX}<name>)"
                    ),
                ));
            }
            let name = &value[PIPE_PREFIX.len()..];
            if name.contains(['\\', '/', '\0']) || name.contains("..") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the daemon pipe name must not contain \\, /, .. or NUL",
                ));
            }
        }
        Ok(Endpoint {
            path: PathBuf::from(value),
        })
    }

    /// The socket path.
    #[cfg(unix)]
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    /// The pipe name.
    #[cfg(windows)]
    pub(crate) fn pipe_name(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

/// `\\.\pipe\scenery-agent-<SID>` for the current user.
#[cfg(windows)]
fn sid_pipe_name() -> io::Result<String> {
    let sid = crate::windows_security::current_user_sid_string()?;
    Ok(format!("{PIPE_PREFIX}scenery-agent-{sid}"))
}

/// A data dir path as compared and hashed for its pipe name: without a
/// `\\?\` prefix or trailing separators, ASCII lowercase.
#[cfg(windows)]
fn normalized_root(root: &Path) -> String {
    let s = root.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

/// FNV-1a, 64-bit.
#[cfg(windows)]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.display())
    }
}
