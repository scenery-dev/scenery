//! Learn who is on the other end of the daemon's Unix socket, and what
//! version they're running.
//!
//! # Peer credentials
//!
//! `SO_PEERCRED` (Linux) and `LOCAL_PEERPID`/`getpeereid` (macOS) are
//! kernel-verified facts about the process on the other end of an
//! already-connected `AF_UNIX` socket — not something the peer can lie
//! about by crafting its argv or environment. This is the most trustworthy
//! signal `daemon_takeover` ever has access to. The platform calls live in
//! `scenery-ipc` (`blocking::Stream::server_pid` / `server_uid`).
//!
//! # Version
//!
//! Every build of this daemon since M0 answers an `initialize` JSON-RPC
//! request over this socket with its own `CARGO_PKG_VERSION` in
//! `serverInfo.version` (see `scenery-mcp`'s `backend.rs`) — this is
//! the wire protocol's oldest, most stable surface, so even a daemon too
//! old to have `instance_lock` or `binary_watch` answers it correctly.
//! [`query_version`] exploits exactly that.
//!
//! # Why blocking, not tokio
//!
//! This is only ever called once, very early in `run_daemon` — before the
//! tokio accept loop exists or any background task has been spawned — or
//! from the fully synchronous CLI installer, which has no tokio runtime at
//! all. A short, bounded-timeout blocking call costs nothing at either call
//! site and keeps this module usable, unmodified, from both.

use crate::protocol_frame;
use scenery_ipc::blocking::Stream;
use std::time::Duration;

/// JSON-RPC id of the version probe [`query_version`] sends. The daemon
/// answers it like any `initialize` but does not treat it as a client
/// connecting (no discoveries kick): a second daemon started by a competing
/// service manager probes every few seconds, and each kick was a full scan.
pub const PROBE_REQUEST_ID: &str = "vh-takeover-probe";

/// Kernel-reported identity of the process on the other end of a connected
/// `AF_UNIX` socket. Either field may be `None` if the platform call
/// failed — never treat `None` as "verified absent."
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerCreds {
    pub pid: Option<u32>,
    pub uid: Option<u32>,
}

/// Send a minimal `initialize` request over an already-connected stream
/// and parse the peer's reported version from `serverInfo.version`.
/// Returns `None` on any I/O error, timeout, malformed response, or
/// unparseable version string — callers must treat `None` as "unknown,"
/// never as a signal either way about staleness.
pub fn query_version(stream: &mut Stream, timeout: Duration) -> Option<semver::Version> {
    stream.set_timeouts(Some(timeout), Some(timeout)).ok()?;

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": PROBE_REQUEST_ID,
        "method": "initialize",
        "params": {},
    });
    let body = serde_json::to_vec(&request).ok()?;
    protocol_frame::write_framed_blocking(stream, &body).ok()?;

    let response = protocol_frame::read_framed_blocking(stream).ok()??;
    let value: serde_json::Value = serde_json::from_slice(&response).ok()?;
    let version_str = value
        .get("result")?
        .get("serverInfo")?
        .get("version")?
        .as_str()?;
    semver::Version::parse(version_str).ok()
}

/// Connect to `socket_path`, read peer credentials, and query its version
/// — the one-shot combined probe `daemon_takeover`'s callers actually use.
/// Every field of the result may independently be unknown; a connect
/// failure (nothing listening) yields all-`None`, which callers correctly
/// treat as "nothing to take over" rather than "ambiguous."
pub fn connect_and_probe(
    socket_path: &camino::Utf8Path,
    timeout: Duration,
) -> (PeerCreds, Option<semver::Version>) {
    let Ok(endpoint) = scenery_ipc::Endpoint::from_override(socket_path.as_str()) else {
        return (PeerCreds::default(), None);
    };
    let Ok(mut stream) = Stream::connect(&endpoint, timeout) else {
        return (PeerCreds::default(), None);
    };
    let creds = PeerCreds {
        pid: stream.server_pid(),
        uid: stream.server_uid(),
    };
    let version = query_version(&mut stream, timeout);
    (creds, version)
}

#[cfg(test)]
#[path = "peer_handshake_tests.rs"]
mod tests;
