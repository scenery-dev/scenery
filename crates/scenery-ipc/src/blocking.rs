//! A blocking client for callers with no Tokio runtime: the CLI, the
//! installer, and the daemon's own takeover probe before its runtime is up.

use crate::endpoint::Endpoint;
#[cfg(unix)]
use crate::unix::peer_creds;
#[cfg(windows)]
use crate::windows_blocking::BlockingStream;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// A connected blocking stream. Implements `std::io::Read + Write`.
#[derive(Debug)]
pub struct Stream {
    #[cfg(unix)]
    inner: UnixStream,
    #[cfg(windows)]
    inner: BlockingStream,
}

impl Stream {
    /// Connect to `endpoint`.
    ///
    /// On Unix `timeout` is not applied to the connect itself: a local
    /// socket connect with nothing bound fails at once, and one to a bound
    /// listener completes as soon as the kernel queues it (on Linux it can
    /// block while that listener's backlog is full). `timeout` becomes the
    /// stream's initial read and write timeout, so a caller that never calls
    /// [`Stream::set_timeouts`] still cannot hang on a silent server.
    ///
    /// On Windows `timeout` also bounds the wait for a busy pipe, and the
    /// connect fails with `PermissionDenied` (nothing sent) when the pipe is
    /// not owned by the current user.
    pub fn connect(endpoint: &Endpoint, timeout: Duration) -> io::Result<Stream> {
        #[cfg(unix)]
        let inner = UnixStream::connect(endpoint.as_path())?;
        #[cfg(windows)]
        let inner = BlockingStream::connect(endpoint, timeout)?;
        inner.set_read_timeout(Some(timeout))?;
        inner.set_write_timeout(Some(timeout))?;
        Ok(Stream { inner })
    }

    /// Set the read and write timeouts (`None` blocks without limit).
    pub fn set_timeouts(&self, read: Option<Duration>, write: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(read)?;
        self.inner.set_write_timeout(write)
    }

    /// Kernel-reported pid of the process serving this endpoint.
    pub fn server_pid(&self) -> Option<u32> {
        #[cfg(unix)]
        return peer_creds(&self.inner).pid;
        #[cfg(windows)]
        return self.inner.server_pid();
    }

    /// Kernel-reported uid of the peer. Always `None` on Windows.
    pub fn server_uid(&self) -> Option<u32> {
        #[cfg(unix)]
        return peer_creds(&self.inner).uid;
        #[cfg(windows)]
        return self.inner.server_uid();
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
