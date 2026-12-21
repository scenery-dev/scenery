//! The local transport between the Scenery daemon and its clients (shim,
//! CLI, installer), and the one place the daemon's endpoint is derived.
//!
//! - [`Endpoint`]: where the daemon listens (a socket path on Unix).
//! - [`IpcListener`] / [`IpcStream`]: async listener and stream for tokio.
//! - [`blocking::Stream`]: a blocking client for the CLI and installer,
//!   which can ask the kernel who is serving the endpoint.
//!
//! This crate is linked by the shim, so it stays small: no `scenery-core`,
//! no `camino`, no background thread or timer.

#[cfg(not(unix))]
compile_error!("scenery-ipc has no transport backend for this target yet");

pub mod blocking;
mod endpoint;
mod unix;

pub use endpoint::Endpoint;
pub use unix::{IpcListener, IpcReadHalf, IpcStream, IpcWriteHalf};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
