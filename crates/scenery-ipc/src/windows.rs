//! Windows backend: a local named pipe, owner-only.
//!
//! - The daemon creates the first instance with `FILE_FLAG_FIRST_PIPE_INSTANCE`
//!   and `PIPE_REJECT_REMOTE_CLIENTS`, under a security descriptor whose owner
//!   is the current user and whose DACL holds only that user (full control).
//!   A name that already exists fails the bind with `AddrInUse`.
//! - After each connection the listener creates the next instance (same
//!   descriptor, no first-instance flag) before handing the client out, so a
//!   client always has an instance to open while the daemon runs.
//! - Every client opens at identification level (the server cannot act as
//!   the client), waits out `ERROR_PIPE_BUSY`, then checks the pipe's owner
//!   is the current user before it writes a byte: the first-instance flag
//!   does not stop another local account from creating the name first.
//!
//! No background thread or timer: a busy async connect waits in
//! `WaitNamedPipeW` on tokio's blocking pool for that wait only. The
//! blocking client is in `windows_blocking.rs`.

use crate::endpoint::Endpoint;
use crate::windows_security::{self, OwnedSecurityAttributes};
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::INFINITE;

/// How long an async connect waits for a busy pipe to free an instance.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

fn no_runtime(what: &str) -> io::Error {
    io::Error::other(format!("{what} needs a running Tokio runtime"))
}

pub(crate) fn wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub(crate) fn is_os_error(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// Milliseconds left until `deadline`, at least 1 (0 would mean the pipe's
/// default wait to `WaitNamedPipeW`), or `None` once it has passed.
pub(crate) fn millis_left(deadline: Instant) -> Option<u32> {
    let left = deadline.checked_duration_since(Instant::now())?;
    if left.is_zero() {
        return None;
    }
    Some(left.as_millis().clamp(1, u128::from(INFINITE - 1)) as u32)
}

pub(crate) fn busy_timeout(name: &OsStr) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "the Scenery daemon pipe {} stayed busy; try again",
            name.to_string_lossy()
        ),
    )
}

/// `WaitNamedPipeW` for up to `ms`. `Ok(())` when an instance may be free
/// (or the wait timed out: the caller re-checks its deadline); an error when
/// the pipe is gone.
pub(crate) fn wait_named_pipe(wide: &[u16], ms: u32) -> io::Result<()> {
    // SAFETY: `wide` is a NUL-terminated wide string alive for the call.
    if unsafe { WaitNamedPipeW(wide.as_ptr(), ms) } != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if is_os_error(&err, ERROR_SEM_TIMEOUT) {
        return Ok(());
    }
    Err(err)
}

// ── Listener ──────────────────────────────────────────────────────────────────

/// The daemon's listening pipe: always one unconnected instance ready.
#[derive(Debug)]
pub struct IpcListener {
    name: std::ffi::OsString,
    attrs: OwnedSecurityAttributes,
    next: NamedPipeServer,
}

fn create_instance(
    name: &OsStr,
    attrs: &mut OwnedSecurityAttributes,
    first: bool,
) -> io::Result<NamedPipeServer> {
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first).reject_remote_clients(true);
    // SAFETY: `attrs.as_mut_ptr()` points at a valid SECURITY_ATTRIBUTES
    // whose descriptor lives as long as `attrs`, which outlives this call;
    // CreateNamedPipeW copies the descriptor into the new pipe.
    unsafe { opts.create_with_security_attributes_raw(name, attrs.as_mut_ptr()) }
}

impl IpcListener {
    /// Create the first pipe instance, owner-only. If the name already
    /// exists (another daemon, or anything else holding it) this returns
    /// `AddrInUse` and touches nothing. Must be called from within a Tokio
    /// runtime with I/O enabled; outside one it returns an error.
    pub fn bind(endpoint: &Endpoint) -> io::Result<IpcListener> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(no_runtime("IpcListener::bind"));
        }
        let name = endpoint.pipe_name().to_owned();
        let mut attrs = windows_security::owner_only_security_attributes()?;
        let next = create_instance(&name, &mut attrs, true).map_err(|e| {
            // With the first-instance flag, an existing name is ACCESS_DENIED
            // (or PIPE_BUSY when every instance it allows is taken).
            if is_os_error(&e, ERROR_ACCESS_DENIED) || is_os_error(&e, ERROR_PIPE_BUSY) {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "the pipe {} already exists (another Scenery daemon is running, \
                         or another program holds the name)",
                        name.to_string_lossy()
                    ),
                )
            } else {
                e
            }
        })?;
        Ok(IpcListener { name, attrs, next })
    }

    /// Wait for the next client. Once one connects, the next instance is
    /// created before the connection is returned. Cancel-safe: dropping the
    /// future leaves the waiting instance in place. If creating the next
    /// instance fails, the error is returned and the connected client stays
    /// in place, handed out by the next `accept` that succeeds.
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        loop {
            match self.next.connect().await {
                Ok(()) => break,
                // The client connected and closed before we got to it: reset
                // the instance and wait again.
                Err(e) if is_os_error(&e, ERROR_NO_DATA) => self.next.disconnect()?,
                Err(e) => return Err(e),
            }
        }
        let fresh = create_instance(&self.name, &mut self.attrs, false)?;
        let connected = std::mem::replace(&mut self.next, fresh);
        Ok(IpcStream {
            inner: Pipe::Server(connected),
        })
    }
}

// ── Async stream ──────────────────────────────────────────────────────────────

#[derive(Debug)]
enum Pipe {
    Client(NamedPipeClient),
    Server(NamedPipeServer),
}

/// A connected stream, either end. Implements `AsyncRead + AsyncWrite`.
#[derive(Debug)]
pub struct IpcStream {
    inner: Pipe,
}

fn open_client(name: &OsStr) -> io::Result<NamedPipeClient> {
    ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)
}

impl IpcStream {
    /// Connect to the daemon at `endpoint`. Waits up to 2 s for a busy pipe;
    /// `PermissionDenied` (nothing sent) when the pipe is not owned by the
    /// current user. Must run inside a Tokio runtime.
    pub async fn connect(endpoint: &Endpoint) -> io::Result<IpcStream> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(no_runtime("IpcStream::connect"));
        }
        let name = endpoint.pipe_name();
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let client = loop {
            match open_client(name) {
                Ok(client) => break client,
                Err(e) if is_os_error(&e, ERROR_PIPE_BUSY) => {
                    let Some(ms) = millis_left(deadline) else {
                        return Err(busy_timeout(name));
                    };
                    let wide = wide_nul(name);
                    tokio::task::spawn_blocking(move || wait_named_pipe(&wide, ms))
                        .await
                        .map_err(io::Error::other)??;
                }
                Err(e) => return Err(e),
            }
        };
        windows_security::check_pipe_owner(client.as_raw_handle())?;
        Ok(IpcStream {
            inner: Pipe::Client(client),
        })
    }

    /// Split into halves that can be moved to different tasks. A pipe has
    /// no half-close: dropping the write half does not signal end-of-stream
    /// to the peer (the Unix halves do); dropping both halves closes it.
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf) {
        let (read, write) = tokio::io::split(self);
        (IpcReadHalf { inner: read }, IpcWriteHalf { inner: write })
    }
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Pipe::Client(p) => Pin::new(p).poll_read(cx, buf),
            Pipe::Server(p) => Pin::new(p).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().inner {
            Pipe::Client(p) => Pin::new(p).poll_write(cx, buf),
            Pipe::Server(p) => Pin::new(p).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Pipe::Client(p) => Pin::new(p).poll_flush(cx),
            Pipe::Server(p) => Pin::new(p).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Pipe::Client(p) => Pin::new(p).poll_shutdown(cx),
            Pipe::Server(p) => Pin::new(p).poll_shutdown(cx),
        }
    }
}

/// The read half of an [`IpcStream`].
#[derive(Debug)]
pub struct IpcReadHalf {
    inner: tokio::io::ReadHalf<IpcStream>,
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

/// The write half of an [`IpcStream`].
#[derive(Debug)]
pub struct IpcWriteHalf {
    inner: tokio::io::WriteHalf<IpcStream>,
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
