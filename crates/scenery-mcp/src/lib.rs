//! Scenery runner — MCP protocol, aggregator, and `Backend` trait.
//!
//! # Modules
//!
//! - `protocol` — JSON-RPC 2.0 + MCP protocol types
//! - `aggregator` — `BackendRegistry`, tool namespacing (`server_id__tool_name`),
//!   tool budget enforcement
//! - `sampling` — `McpSamplingClient`, `HybridModelClient` (sampling delegation)
//! - `setup` — AI client detection, `mcp setup` config writing (Claude Code path
//!   for M0; full matrix in M1)
//! - `backend` — the `Backend` trait + three implementations:
//!   `EmbeddedBackend` (in-process, functional in M0),
//!   `SocketBackend` (relay to daemon, scaffolded),
//!   `RealBackend` (daemon backend, scaffolded)
//! - `server` — `Server<B: Backend>` — the MCP JSON-RPC dispatch loop
//!
//! # What is NOT in M0
//!
//! - `tools.rs` / management tool handlers — deferred; M0 just proves the
//!   Backend round-trip. Management tools (`scenery_*`) land
//!   in M1.
//! - `backends_config.rs` / local YAML backend config — deferred to M1.
//! - Real HTTP dispatch in `SocketBackend::relay` — the struct exists and compiles;
//!   the daemon shim stream (Stream 3) fills in the relay loop.

// fs_retry sweep: Task 15 of the Windows files plan removes this.
#![allow(clippy::disallowed_methods)]

pub mod aggregator;
pub mod backend;
pub mod http_rpc;
pub mod http_session;
pub mod ownership;
pub mod protocol;
pub mod server;
pub mod setup;
pub mod stdio_process;
pub mod wire;

// Modules that depend on `scenery-core` and `scenery-manifest`.
// Gated behind the `daemon` Cargo feature so the shim binary does not link
// in rusqlite, the full registry HTTP client, or the skill-execution stack.
// The daemon enables this feature by default; the shim explicitly opts out.
#[cfg(feature = "daemon")]
pub mod authoring_tools;
#[cfg(feature = "daemon")]
pub mod config_edit;
#[cfg(feature = "daemon")]
pub mod instructions;
#[cfg(feature = "daemon")]
pub mod oauth;
#[cfg(feature = "daemon")]
pub mod remote_skills;
#[cfg(feature = "daemon")]
pub mod sampling;
#[cfg(feature = "daemon")]
pub mod tools;
