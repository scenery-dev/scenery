//! Unix backend: an `AF_UNIX` stream socket, owner-only (mode 0600).

use crate::endpoint::Endpoint;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};

/// The daemon's listening socket.
#[derive(Debug)]
pub struct IpcListener {
    inner: UnixListener,
}

impl IpcListener {
    /// Bind and restrict to the current user (mode 0600 on the socket).
    ///
    /// Does not remove an existing socket file; the caller decides that
    /// (binding over an existing path fails with `AddrInUse`). Must be
    /// called from within a Tokio runtime with I/O enabled; outside one it
    /// returns an error and creates nothing.
    pub fn bind(endpoint: &Endpoint) -> io::Result<IpcListener> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(io::Error::other(
                "IpcListener::bind needs a running Tokio runtime",
            ));
        }
        let path = endpoint.as_path();
        let inner = UnixListener::bind(path)?;
        let owner_only = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(path, owner_only) {
            // The socket file is ours (bind just created it), so take it
            // away again rather than leave one other users could reach.
            drop(inner);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        Ok(IpcListener { inner })
    }

    /// Wait for the next client.
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        let (inner, _addr) = self.inner.accept().await?;
        Ok(IpcStream { inner })
    }
}

/// A connected stream, either end. Implements `AsyncRead + AsyncWrite`.
#[derive(Debug)]
pub struct IpcStream {
    inner: UnixStream,
}

impl IpcStream {
    /// Connect to the daemon at `endpoint`.
    pub async fn connect(endpoint: &Endpoint) -> io::Result<IpcStream> {
        let inner = UnixStream::connect(endpoint.as_path()).await?;
        Ok(IpcStream { inner })
    }

    /// Split into halves that can be moved to different tasks.
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf) {
        let (read, write) = self.inner.into_split();
        (IpcReadHalf { inner: read }, IpcWriteHalf { inner: write })
    }
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// The read half of an [`IpcStream`].
#[derive(Debug)]
pub struct IpcReadHalf {
    inner: OwnedReadHalf,
}

impl AsyncRead for IpcReadHalf {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

/// The write half of an [`IpcStream`]. Dropping it shuts down the write
/// direction, as with tokio's own owned halves.
#[derive(Debug)]
pub struct IpcWriteHalf {
    inner: OwnedWriteHalf,
}

impl AsyncWrite for IpcWriteHalf {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

// ── Peer credentials ──────────────────────────────────────────────────────────
//
// `SO_PEERCRED` (Linux) and `LOCAL_PEERPID`/`getpeereid` (macOS) are
// kernel-verified facts about the process on the other end of an
// already-connected `AF_UNIX` socket, not something the peer can lie about
// by crafting its argv or environment. Moved here from the daemon's
// `peer_handshake` module.

/// Kernel-reported identity of the peer. Either field may be `None` if the
/// platform call failed; never treat `None` as "verified absent".
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PeerCreds {
    pub(crate) pid: Option<u32>,
    pub(crate) uid: Option<u32>,
}

#[cfg(target_os = "linux")]
pub(crate) fn peer_creds(stream: &std::os::unix::net::UnixStream) -> PeerCreds {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();
    // SAFETY: `ucred` is a plain C struct of integers; all-zero is valid.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `fd` is a valid, connected AF_UNIX socket for the duration
    // of this call; `cred`/`len` are sized exactly for `SO_PEERCRED`.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 {
        PeerCreds {
            pid: Some(cred.pid as u32),
            uid: Some(cred.uid),
        }
    } else {
        PeerCreds::default()
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn peer_creds(stream: &std::os::unix::net::UnixStream) -> PeerCreds {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();

    let mut pid: libc::pid_t = 0;
    let mut pid_len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `fd` is a valid, connected AF_UNIX socket; `pid`/`pid_len`
    // are sized exactly for `LOCAL_PEERPID`.
    let pid_rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            &mut pid as *mut _ as *mut libc::c_void,
            &mut pid_len,
        )
    };

    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: `fd` is a valid, connected AF_UNIX socket; `uid`/`gid` are
    // plain out-parameters `getpeereid` writes through.
    let uid_rc = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };

    PeerCreds {
        pid: (pid_rc == 0).then_some(pid as u32),
        uid: (uid_rc == 0).then_some(uid),
    }
}

/// Other Unixes: no peer lookup is wired up, so both fields are unknown,
/// which every caller already reads as "unknown", never as "absent".
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn peer_creds(_stream: &std::os::unix::net::UnixStream) -> PeerCreds {
    PeerCreds::default()
}
