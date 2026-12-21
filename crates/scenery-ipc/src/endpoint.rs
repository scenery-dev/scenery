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
    #[cfg(windows)]
    pub fn for_current_user() -> io::Result<Endpoint> {
        let sid = crate::windows_security::current_user_sid_string()?;
        Ok(Endpoint {
            path: PathBuf::from(format!("{PIPE_PREFIX}scenery-agent-{sid}")),
        })
    }

    /// The current user's daemon endpoint (see the Windows variant above).
    #[cfg(unix)]
    pub fn for_current_user() -> io::Result<Endpoint> {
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

    /// Windows: the pipe name depends only on the user's SID; the data dir
    /// does not affect it.
    #[cfg(windows)]
    pub fn in_data_dir(_root: &Path) -> io::Result<Endpoint> {
        Endpoint::for_current_user()
    }

    /// An explicit endpoint: a socket path on Unix, a full pipe name on
    /// Windows (`\\.\pipe\<name>`, `<name>` not empty; anything else is
    /// `InvalidInput`). An empty value is rejected.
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

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.display())
    }
}
