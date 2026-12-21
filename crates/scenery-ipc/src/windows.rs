//! Windows backend placeholder: the named-pipe transport is not built yet.
//!
//! Every constructor fails with `io::ErrorKind::Unsupported`, so no value of
//! these types can exist on Windows and every method on them is unreachable
//! by construction (each holds an uninhabited field). Nothing here quietly
//! does less: a caller that needs the daemon gets an error it must handle.

use crate::endpoint::Endpoint;
use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Why every call here fails.
const NOT_BUILT: &str =
    "the Windows daemon transport is not available yet in this build of Scenery";

pub(crate) fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, NOT_BUILT)
}

/// The daemon's listening endpoint. Cannot be created on Windows yet.
#[derive(Debug)]
pub struct IpcListener {
    never: Infallible,
}

impl IpcListener {
    /// Always fails with `Unsupported` on Windows for now.
    pub fn bind(_endpoint: &Endpoint) -> io::Result<IpcListener> {
        Err(unsupported())
    }

    /// Unreachable: no listener can exist.
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        match self.never {}
    }
}

/// A connected stream. Cannot be created on Windows yet.
#[derive(Debug)]
pub struct IpcStream {
    never: Infallible,
}

impl IpcStream {
    /// Always fails with `Unsupported` on Windows for now.
    pub async fn connect(_endpoint: &Endpoint) -> io::Result<IpcStream> {
        Err(unsupported())
    }

    /// Unreachable: no stream can exist.
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf) {
        match self.never {}
    }
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.never {}
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.never {}
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.never {}
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.never {}
    }
}

/// The read half of an [`IpcStream`]. Cannot exist on Windows yet.
#[derive(Debug)]
pub struct IpcReadHalf {
    never: Infallible,
}

impl AsyncRead for IpcReadHalf {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.never {}
    }
}

/// The write half of an [`IpcStream`]. Cannot exist on Windows yet.
#[derive(Debug)]
pub struct IpcWriteHalf {
    never: Infallible,
}

impl AsyncWrite for IpcWriteHalf {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.never {}
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.never {}
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.never {}
    }
}

/// The blocking client stream. Cannot be created on Windows yet.
#[derive(Debug)]
pub(crate) struct BlockingStream {
    never: Infallible,
}

impl BlockingStream {
    pub(crate) fn connect(_endpoint: &Endpoint) -> io::Result<BlockingStream> {
        Err(unsupported())
    }

    pub(crate) fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        match self.never {}
    }

    pub(crate) fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
        match self.never {}
    }

    pub(crate) fn server_pid(&self) -> Option<u32> {
        match self.never {}
    }

    pub(crate) fn server_uid(&self) -> Option<u32> {
        match self.never {}
    }
}

impl io::Read for BlockingStream {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        match self.never {}
    }
}

impl io::Write for BlockingStream {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        match self.never {}
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.never {}
    }
}
