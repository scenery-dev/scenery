//! The local transport between the Scenery daemon and its clients (shim,
//! CLI, installer), and the one place the daemon's endpoint is derived.
//!
//! - [`Endpoint`]: where the daemon listens (a socket path on Unix, a
//!   named pipe `\\.\pipe\scenery-agent-<SID>` on Windows).
//! - [`IpcListener`] / [`IpcStream`]: async listener and stream for tokio.
//! - [`blocking::Stream`]: a blocking client for the CLI and installer,
//!   which can ask the kernel who is serving the endpoint.
//!
//! This crate is linked by the shim, so it stays small: no `scenery-core`,
//! no `camino`, no background thread or timer.

#[cfg(not(any(unix, windows)))]
compile_error!("scenery-ipc has no transport backend for this target");

pub mod blocking;
/// Windows only: the per-user change event the daemon sets for the tray icon.
#[cfg(windows)]
pub mod change_event;
mod endpoint;
pub mod home;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_blocking;
/// Windows only: the current user's SID and owner-only security descriptors.
#[cfg(windows)]
pub mod windows_security;

pub use endpoint::{test_data_dir_override, Endpoint};
#[cfg(unix)]
pub use unix::{IpcListener, IpcReadHalf, IpcStream, IpcWriteHalf};
#[cfg(windows)]
pub use windows::{IpcListener, IpcReadHalf, IpcStream, IpcWriteHalf};

#[cfg(all(test, unix))]
#[path = "tests.rs"]
mod tests;

#[cfg(all(test, windows))]
#[path = "windows_tests.rs"]
mod windows_tests;
