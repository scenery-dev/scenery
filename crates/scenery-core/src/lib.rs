//! Scenery runner — core app logic.
//!
//! The app-support directory is `Scenery/` (macOS: `~/Library/Application
//! Support/Scenery/`; Linux: `$XDG_DATA_HOME/scenery/`).
//!
//! # M0 scope
//!
//! - `app` / `state` — bootstrap paths, SQLite schema, Unix socket path helper
//! - `policy` — `PolicyClient` trait + `MockPolicyClient`
//! - `registry` — `RegistryClient` trait + `MockRegistryClient` + `HttpRegistryClient` stub
//! - `audit` — `AuditBuffer` trait + `NoOpAuditBuffer`
//! - `model` — `ModelClient` trait + `MockModelClient`
//!
//! # Deferred to M1+
//!
//! installer, importer, validator, resolver, executor, ollama, auth, updater —
//! none of these are needed by the M0 daemon or shim. They will be ported in M1
//! once the daemon/shim socket protocol is validated end-to-end.

/// Default registry base URL used when no `--registry-url` / `SCENERY_REGISTRY_URL` is set.
pub const DEFAULT_REGISTRY_URL: &str = "https://app.scenery.dev";

pub mod app;
pub mod approvals;
pub mod atomic_file;
pub mod audit;
pub mod authoring;
pub mod basic_check;
pub mod binary_path;
pub mod bounded_read;
pub mod crash;
mod crash_redact;
pub mod db_pass;
pub mod device_uninstall_outbox;
pub mod exec_bit;
pub mod fs_retry;
pub mod governed_plugins;
pub mod home;
pub mod links;
pub mod local_state;
pub mod managed;
pub mod mask_context;
pub mod model;
pub mod name_collision;
pub mod own_uninstall_outbox;
pub mod owner_only;
pub mod pack;
pub mod path_key;
pub mod path_mask;
pub mod pkg_mode;
pub mod platform;
pub mod policy;
pub mod registry;
pub mod registry_url;
pub mod reparse;
pub mod restore_journal;
pub mod revocation;
pub mod safe_copy;
pub mod safe_path;
pub mod safe_unpack;
pub mod scan_identity;
pub mod secret_file;
pub mod signed;
pub mod skill_tree;
pub mod skill_tree_cache;
pub mod state;
pub mod timefmt;
pub mod trust;
pub mod upload_guard;
pub mod verifier;
pub mod win_credential;
pub mod win_names;
pub mod win_policy;

// M1 modules
pub mod auth;
pub mod bundle_dir;
pub mod executor;
pub mod gateway_model;
pub mod http;
pub mod importer;
pub mod installer;
pub mod ollama;
pub mod resolver;
pub mod schema_guard;
pub mod validator;

// `updater` re-enabled in M1.4 — RegistryClient now has the full HTTP impl
// with all methods updater.rs requires (fetch_skill_detail,
// fetch_artifact_metadata, download_artifact, check_skill_status).
pub mod updater;

// M1.2: MCP governance types + HTTP helpers consumed by `scenery-mcp::tools`.
// Some of these helpers will migrate onto `RegistryClient` proper as M1.4's
// trait expansion settles.
pub mod mcp_governance;

// GAP-11: .mcpb Desktop Extension export/import.
pub mod plugin_export;
pub mod plugin_import;

// GAP-05: ratings + execution-count tracking for registry sync.
pub mod ratings;

// SEC3: scan client — `POST /runner/scan` verdict fetch with fail-open semantics.
pub mod scan;

// AUTH2b: heuristic recommendation engine for SKILL.md authoring.
pub mod recommend;
