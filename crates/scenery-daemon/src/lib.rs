//! `scenery` — Scenery runner daemon library.
//!
//! Long-running per-user agent. The binary `scenery` is a thin wrapper
//! around [`run_daemon`]; the user CLI's `scenery daemon run --foreground`
//! also calls [`run_daemon`] so support has a single code path to debug.
//!
//! # Process model
//!
//! - Tokio current-thread runtime (the caller chooses; defaults to
//!   `current_thread` in the binary).
//! - One task per accepted shim connection, routed through `socket_dispatch`.
//! - SIGTERM / SIGINT (Windows: Ctrl-C, Ctrl-Break, console close) or a
//!   `daemon/stop` over the local transport cause the accept loop to stop; in-flight tasks drain for
//!   200 ms, then the socket file is removed and the function returns.
//!
//! # Socket
//!
//! The endpoint comes from `scenery-ipc` (`AppState::ipc_endpoint()`):
//! - macOS: `~/Library/Application Support/Scenery/agent.sock`
//! - Linux: `$XDG_RUNTIME_DIR/scenery/agent.sock` (falls back to data dir)
//!
//! `IpcListener::bind` makes the socket owner-only (0600). A stale socket
//! file from a previous daemon run is removed on startup.
//!
//! # spawn_blocking discipline (M1.6 audit)
//!
//! The daemon uses `tokio::runtime::Builder::new_current_thread()`. Any
//! blocking call on the executor thread stalls ALL concurrent connections.
//! The following invariants are enforced and must be preserved by future
//! contributors:
//!
//! ## Hot path (per-shim-connection tasks spawned by the accept loop)
//!
//! - `socket_dispatch::serve_connection` → `RealBackend::call_tool` → SAFE:
//!   - `BackendTransport::Stub`: pure in-memory, no I/O.
//!   - `BackendTransport::Http`: async `reqwest` (tokio-native), non-blocking.
//!   - `BackendTransport::Stdio`: wrapped in `tokio::task::spawn_blocking` in
//!     `aggregator.rs::dispatch`.
//! - `audit.record()` from `RealBackend` — NOT YET WIRED (M1.4 pending). When
//!   it is wired, the call site MUST go through `spawn_blocking` because
//!   `SqliteAuditBuffer::record` opens a `rusqlite::Connection` synchronously.
//!   See the TODO comment in `socket_dispatch.rs`.
//!
//! ## Background tasks
//!
//! - Registry sync loop: wraps `run_sync_tick` in `spawn_blocking`. This
//!   function issues sync HTTP (`reqwest::blocking`) and sync SQLite calls.
//!   Adding any new sync I/O to `run_sync_tick` is safe.
//! - Discoveries scanner (`managed_paths::discoveries::run_once`): wraps its
//!   skill/MCP collection step (`extra_roots()`, `detect_ai_clients()`, and
//!   `collect_all_discoveries`) in `spawn_blocking`. Covers extra-root
//!   directory walks, per-client `Path::exists()` checks, MCP config file
//!   reads (JSON/JSONC/TOML), SHA-256 hashing, and the
//!   `managed_path_markers` SQLite lookup — all sync I/O. Only the final
//!   HTTP POST stays on the async executor (native `reqwest`, non-blocking).
//! - Final audit flush on shutdown: wrapped in `spawn_blocking`.
//! - Binary-replacement watch (`binary_watch` module): wraps its periodic
//!   `stat()` of the watch path in `spawn_blocking`. See `binary_watch`'s
//!   module docs for why the watch exists and which path it stats.
//!
//! ## Startup (before accept loop)
//!
//! - `AppState::bootstrap()`, `std::fs::create_dir_all`, `std::fs::remove_file`,
//!   `std::fs::set_permissions`: called once before the Tokio accept loop is hot.
//!   These are acceptable at startup time and must NOT be moved into the accept
//!   loop or per-connection handlers without adding `spawn_blocking`.

// fs_retry sweep: Task 15 of the Windows files plan removes this.
#![allow(clippy::disallowed_methods)]

mod auth_dispatch;
#[cfg(unix)]
mod binary_watch;
mod crash_upload;
pub mod daemon_takeover;
pub mod daemon_takeover_signal;
mod instance_lock;
pub mod launch_gate;
pub mod legacy_pending;
pub mod malloc_tuning;
pub mod managed_paths;
pub mod market;
mod mcp_http;
pub mod notify;
pub mod oauth_listener;
mod oauth_state;
pub mod peer_handshake;
pub mod process_probe;
mod protocol_frame;
mod socket_dispatch;
#[cfg(unix)]
mod socket_watch;
pub mod stop_request;
pub mod sync;
mod sync_retry;
use scenery_core::http::AsyncSendTrackedExt;
use sync::SyncEvent;

use anyhow::{Context, Result};
use scenery_core::{
    audit::{AuditBuffer, SqliteAuditBuffer},
    auth::{
        load_all_tokens, load_tokens, record_refresh_failure, save_tokens, AuthClient, StoredTokens,
    },
    gateway_model::GatewayModelClient,
    model::ModelClient,
    ollama::OllamaClient,
    policy::PolicyClient,
    registry::{HttpPolicyClient, RegistryClient},
    state::AppState,
};
#[cfg(unix)]
use scenery_ipc::IpcStream;
use scenery_ipc::{Endpoint, IpcListener};
use scenery_mcp::sampling::HybridModelClient;
use scenery_mcp::{
    aggregator::{BackendEntry, BackendRegistry, BackendTransport, ToolVisibility},
    backend::{Backend, RealBackend},
    tools::UpdateCheckCache,
};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, Notify};
use tracing::{debug, error, info, warn};

pub use oauth_state::OAuthState;
pub use socket_dispatch::DaemonContext;

/// Bridges `OAuthState` (daemon crate) to `OAuthSubscriber` (MCP crate) so
/// that `tools::handle_login_with_oauth` can await browser callbacks without
/// introducing a direct dependency on the daemon crate from the MCP crate.
struct OAuthStateSubscriber(Arc<OAuthState>);

impl scenery_mcp::oauth::OAuthSubscriber for OAuthStateSubscriber {
    fn wait_for_code(
        &self,
        state: String,
        timeout_secs: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send>> {
        let oauth_state = Arc::clone(&self.0);
        Box::pin(async move {
            let rx = match oauth_state.subscribe(state).await {
                Ok(rx) => rx,
                Err(e) => {
                    warn!(error = %e, "OAuthStateSubscriber: subscribe failed");
                    return None;
                }
            };
            match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), rx).await {
                Ok(Ok(Ok((code, _state)))) => Some(code),
                Ok(Ok(Err(reason))) => {
                    warn!(%reason, "OAuthStateSubscriber: sign-in denied or failed");
                    None
                }
                Ok(Err(_)) => None, // channel closed — daemon shutting down
                Err(_) => None,     // timeout elapsed
            }
        })
    }
}

/// Bridges `SyncController` (daemon crate) to `TokensSavedHook` (MCP crate) so
/// that `tools::handle_login_with_oauth`'s background task can register the
/// device and start sync after `scenery_login` saves fresh tokens, without
/// introducing a direct dependency on the daemon crate from the MCP crate —
/// mirrors `OAuthStateSubscriber` above. `ensure_started` is idempotent, so
/// this is safe to call even if sync is already running (e.g. the CLI's
/// `auth/reload` beat it to it).
struct SyncControllerHook(Arc<SyncController>);

impl scenery_mcp::aggregator::TokensSavedHook for SyncControllerHook {
    fn on_tokens_saved(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let sync_controller = Arc::clone(&self.0);
        Box::pin(async move {
            // Who signed in, for `scenery status` (best effort, off thread).
            let state = (*sync_controller.state).clone();
            let url = sync_controller.registry_url.clone();
            let _ = tokio::task::spawn_blocking(move || {
                match scenery_core::auth::load_tokens(&state, &url) {
                    Ok(Some(t)) => Some((state, url, t.access_token)),
                    _ => None,
                }
            })
            .await
            .ok()
            .flatten()
            .map(|(state, url, token)| spawn_identity_refresh(state, url, token));
            if sync_controller.ensure_started().await {
                info!("scenery_login: device registered / sync started");
            } else {
                warn!(
                    "scenery_login: sync did not start after login (no usable \
                     token or registration failed) — will retry on next auth event"
                );
            }
        })
    }
}

/// Configuration for the daemon entry point.
///
/// The binary's `main.rs` populates these from environment variables; the CLI
/// (`scenery daemon run`) populates them from CLI flags.
#[derive(Debug, Default, Clone)]
pub struct DaemonOpts {
    /// Override the registry URL. If `None`, falls back to env
    /// (`SCENERY_REGISTRY_URL`) or registry-driven defaults.
    pub registry_url: Option<String>,

    /// Override the socket path. If `None`, uses `AppState::ipc_endpoint()`.
    /// Turned into an endpoint with `scenery_ipc::Endpoint::from_override`.
    pub socket_path_override: Option<camino::Utf8PathBuf>,

    /// Override the Ollama base URL. If `None`, falls back to env
    /// (`SCENERY_OLLAMA_URL`) then managed config then the default
    /// `http://127.0.0.1:11434`.
    pub ollama_url: Option<String>,

    /// Override the Ollama model tag. If `None`, falls back to env
    /// (`SCENERY_OLLAMA_MODEL`) then managed config then an empty string
    /// (resolved at call time via `resolve_model`).
    pub ollama_model: Option<String>,
}

/// How often (in seconds) the background sync loop ticks.
const SYNC_INTERVAL_SECS: u64 = 300;

/// How often (in seconds) the token refresh loop checks for near-expiry tokens.
const REFRESH_INTERVAL_SECS: u64 = 60;

/// How often the daemon re-checks that the user's AI clients have the
/// Scenery MCP entry (see `scenery_mcp::wire`). One `spawn_blocking` pass
/// that only reads small config files and writes nothing when nothing
/// changed.
const WIRE_POLL: std::time::Duration = std::time::Duration::from_secs(60);

/// Run the daemon to completion.
///
/// Bootstraps state, builds the backend registry, starts the registry sync
/// loop + audit flush loop, listens on the Unix socket, and serves shim
/// connections until SIGTERM/SIGINT.
///
/// **Tracing must be initialized by the caller** before invoking this function.
pub async fn run_daemon(opts: DaemonOpts) -> Result<()> {
    // Hand free heap pages back to the OS now and then (glibc only): sync work
    // grows the heap, and without this an idle daemon keeps the high-water mark.
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let _ = tokio::task::spawn_blocking(malloc_tuning::trim).await;
        }
    });
    let state = AppState::bootstrap().context("failed to bootstrap application state")?;
    info!(root = %state.root_dir, "application state bootstrapped");

    // Resolved early (it's a pure path computation — see
    // `AppState::ipc_endpoint`) so both the takeover attempt below and the
    // real `acquire_socket` call further down use the exact same endpoint.
    let endpoint = match &opts.socket_path_override {
        Some(path) => {
            Endpoint::from_override(path.as_str()).context("invalid daemon socket path override")?
        }
        None => state
            .ipc_endpoint()
            .context("failed to resolve the daemon endpoint")?,
    };
    // The socket file itself (stale-file reclaim, identity watch, removal at
    // shutdown) is a Unix concern the daemon still handles by path. A named
    // pipe has no file: it goes away with the last handle.
    #[cfg(unix)]
    let socket_path = endpoint_socket_path(&endpoint)?;

    // ── Automatic takeover of a verified stale daemon ────────────────────
    //
    // If an older `scenery daemon run` process (or one whose on-disk
    // binary has been replaced/deleted) is holding the instance lock
    // and/or the socket, verify it and take it over *before* the real
    // acquire calls below run — see `daemon_takeover`'s module docs for why
    // this gap exists (a daemon too old to hold the lock or watch its own
    // binary otherwise sits on the socket forever) and the exact rules
    // this enforces. Best-effort: if nothing is blocking us, or the holder
    // can't be verified as stale, this changes nothing and the normal
    // acquire calls below run exactly as they did before this existed.
    attempt_daemon_takeover(&state.root_dir, &endpoint);

    // Single-instance guard on `state.db` — independent of, and in addition
    // to, the socket singleton guard (`acquire_socket`) further down. See
    // `instance_lock`'s module docs for why the socket alone cannot catch an
    // already-displaced daemon that keeps ticking its sync loop against
    // shared state. Acquired first, before any other startup work, so a
    // collision fails fast without having spawned background tasks or
    // touched the registry.
    let _instance_lock = match instance_lock::acquire(&state.root_dir) {
        Ok(lock) => lock,
        Err(e) => {
            // Windows: the holder of the lock normally serves the pipe too;
            // name it the way a taken pipe name is named.
            #[cfg(windows)]
            if let Some(message) = lock_holder_message(&endpoint).await {
                return Err(anyhow::anyhow!(message));
            }
            return Err(e.context(
                "failed to acquire the daemon's single-instance lock — another \
                 scenery process is already running against this state directory",
            ));
        }
    };

    state.seed_block_third_party_from_sync_state();
    record_daemon_version(&state);
    // Under the instance lock, so no other daemon is mid-write: a temp file
    // left by a crash between the write and the rename is stale.
    sync::reconciler::clean_stale_managed_mcp_temp(state.root_dir.as_std_path());

    // Crash reporting: the lock above proves any run marker left on disk
    // belongs to a dead daemon, so it is reported as an unclean shutdown.
    crash_upload::note_previous_run(
        scenery_core::crash::mark_run_started(&state.root_dir, scenery_core::http::RUNNER_VERSION)
            .unwrap_or_else(|e| {
                warn!(error = %e, "could not record daemon run marker");
                None
            })
            .as_ref(),
    );
    let _run_marker_guard = scenery_core::crash::RunMarkerGuard::new(&state.root_dir);
    scenery_core::crash::install_panic_hook(
        state.root_dir.clone(),
        scenery_core::http::RUNNER_VERSION,
    );

    let registry_url_raw = opts
        .registry_url
        .clone()
        .or_else(|| std::env::var("SCENERY_REGISTRY_URL").ok())
        .unwrap_or_else(|| scenery_core::DEFAULT_REGISTRY_URL.to_string());
    // M3: the registry URL is a trust anchor (tokens, signed content). Only
    // an https origin is accepted (loopback http in debug/opt-in builds).
    let registry_url = scenery_core::registry_url::validate_origin(&registry_url_raw)
        .with_context(|| format!("refusing registry URL {registry_url_raw:?}"))?;
    pin_registry_origin(&state, &registry_url);

    info!(registry_url, "connecting to registry");

    // Headless / CI auth: if SCENERY_TOKEN is set and looks like a PAT,
    // save it to state.db so the daemon can make authenticated registry calls
    // without a browser-based OAuth flow (openclaw, CI pipelines, etc.).
    if let Ok(pat) = std::env::var("SCENERY_TOKEN") {
        if pat.starts_with("scn_pat_") {
            match scenery_core::auth::save_tokens(&state, &registry_url, &pat, &pat) {
                Ok(()) => {
                    info!("SCENERY_TOKEN: PAT saved for {registry_url}");
                    spawn_identity_refresh(state.clone(), registry_url.clone(), pat.clone());
                }
                Err(e) => warn!(error = %e, "SCENERY_TOKEN: failed to save PAT to state DB"),
            }
        } else {
            warn!("SCENERY_TOKEN is set but does not start with 'scn_pat_' — ignoring");
        }
    }

    // Blocking reqwest clients are built and used off the runtime thread
    // (see "spawn_blocking discipline" above): building one probes with a
    // throwaway runtime, which must not be dropped inside this one.
    let registry = {
        let url = registry_url.clone();
        Arc::new(off_runtime(move || RegistryClient::new(&url)).await)
    };
    let audit_buffer = Arc::new(SqliteAuditBuffer::new(Arc::clone(&registry), &state));

    // Broadcast channel for `notifications/tools/list_changed`.
    // Capacity 16: if a subscriber falls behind by 16 messages it will receive
    // a `RecvError::Lagged` and coalesce (send one notification). This is
    // safe because list_changed is idempotent.
    let (list_changed_tx, _list_changed_rx_seed) = broadcast::channel::<()>(16);

    // Create the update-check cache before the sync loop so both the sync loop
    // and RealBackend share the same Arc. The sync loop populates it each tick;
    // RealBackend reads it when serving tool calls.
    let update_check_cache: UpdateCheckCache =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));

    // NOTE: the registry sync loop (SYNC_INTERVAL_SECS tick, `run_sync_tick`)
    // is spawned further down, *after* `sync_controller` exists — its periodic
    // snapshot-reconcile step needs `sync_controller.event_sender()` to reach
    // the reconciler's channel, and that sender doesn't exist until the SSE
    // sync subsystem has (possibly) started. See "RUN2: Device registration"
    // below for where it's spawned.

    let managed_config = scenery_core::managed::load_managed_config(&state);

    // Resolve Ollama URL (priority: CLI opt → env var → managed config → default).
    let resolved_ollama_url = opts
        .ollama_url
        .clone()
        .or_else(|| std::env::var("SCENERY_OLLAMA_URL").ok())
        .or_else(|| managed_config.as_ref().and_then(|c| c.ollama_url.clone()))
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());

    // Resolve Ollama model (priority: CLI opt → env var → managed config → empty string).
    let resolved_ollama_model = opts
        .ollama_model
        .clone()
        .or_else(|| std::env::var("SCENERY_OLLAMA_MODEL").ok())
        .or_else(|| managed_config.as_ref().and_then(|c| c.ollama_model.clone()))
        .unwrap_or_default();

    // Built and probed off the runtime thread, with the gateway client.
    let (ollama, gateway) = {
        let (url, model) = (resolved_ollama_url.clone(), resolved_ollama_model.clone());
        let (gateway_url, gateway_state) = (registry_url.clone(), Arc::new(state.clone()));
        off_runtime(move || {
            let ollama = OllamaClient::new(url.clone(), model.clone());

            // Report Ollama health at startup.
            let health = ollama.health_check();
            if health.reachable {
                info!(
                    url = %url,
                    model = %model,
                    "Ollama reachable — local LLM execution enabled"
                );
                if let Ok(models) = ollama.list_models() {
                    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
                    info!(available_models = ?names, "Ollama models available");
                }
            } else {
                warn!(
                    url = %url,
                    "Ollama not reachable — LLM steps will fail without a model client"
                );
            }

            // A GatewayModelClient pointing at the same registry URL, so LLM
            // steps can fall through to the cloud gateway when a local
            // Ollama model is not available or not preferred.
            let gateway = GatewayModelClient::new(gateway_url, gateway_state);
            (ollama, gateway)
        })
        .await
    };

    // Wire HybridModelClient: Ollama (optional local) → GatewayModelClient.
    // The sampling fallback (McpSamplingClient) is handled at the per-shim
    // connection level in server.rs; the daemon-level client provides the
    // Ollama + gateway tier only.
    let hybrid = HybridModelClient::with_third_party_blocking(
        Some(Box::new(ollama) as Box<dyn ModelClient>),
        Box::new(gateway) as Box<dyn ModelClient>,
        state.block_third_party_handle(),
    );
    let model_client: Option<Arc<dyn ModelClient>> = Some(Arc::new(hybrid) as Arc<dyn ModelClient>);

    // Prime the shared gateway token handle before registering backends, then
    // keep it current so gateway calls survive portal-JWT rotation.
    init_gateway_token_refresh(&state, &registry_url);
    let vh_registry = Arc::new(build_stub_registry());
    let activated_mcp = load_managed_mcp_into_registry(
        &state,
        &vh_registry,
        list_changed_tx.clone(),
        &registry_url,
    );
    if !activated_mcp.is_empty() {
        // Rows a 2.2.0 runner held as pending are no longer excluded.
        if let Err(e) = sync::reconciler::write_managed_mcp_json(&state) {
            warn!(error = %e, "startup: failed to rewrite managed-mcp.json after activation");
        }
    }

    // ── Interrupted in-place conversions ──────────────────────────────────────
    //
    // A crash or full disk during an adopt-in-place conversion leaves a
    // sibling staging dir and/or the original moved aside. Roll those back
    // BEFORE anything can push, so the user's directory is whole again and the
    // half-finished tree is never rediscovered as a "user skill". Runs even
    // under the killswitch: it only restores, never installs.
    //
    // Windows: held with all client file work (nothing can have been
    // converted there yet).
    if scenery_core::platform::require_client_files_ready("start-up conversion recovery").is_ok() {
        managed_paths::drift::settle_sync_use(&state);
        let recovery = managed_paths::recover_interrupted_conversions(&state);
        if !recovery.failed.is_empty() {
            warn!(
                failed = ?recovery.failed,
                "startup: could not roll back interrupted skill conversions (will retry next start)"
            );
        }
    }

    // ── Authoring with Scenery ────────────────────────────────────────────────
    //
    // The create hook lets `scenery_create_skill` register + convert a new
    // skill at once. The built-in skill that teaches the AI client to use it
    // is written by `managed_paths::signed_in_setup` (below, or at sign-in).
    managed_paths::authoring::init(Arc::new(state.clone()));

    // Servers activated from a 2.2.0 pending hold were removed from the
    // clients' configs; put them back. Windows: held (client configs).
    if std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_err()
        && !activated_mcp.is_empty()
        && scenery_core::platform::require_client_files_ready("start-up MCP entry push").is_ok()
    {
        let one_shot_pusher = managed_paths::ManagedPathsPusher::new(&state);
        for row in &activated_mcp {
            let slug = mcp_server_slug(&row.mcp_server_name);
            if let Err(e) = one_shot_pusher.push_mcp(
                &slug,
                Some(&row.installation_id),
                row.gateway_url.is_some(),
            ) {
                warn!(slug = %slug, error = %e, "startup: push_mcp for activated server failed (non-fatal)");
            }
        }
    }

    // ── Start-up file work ────────────────────────────────────────────────────
    //
    // Self-heal, stale MCP entry repair, de-bloat and native cleanup, then
    // (only on a daemon that was paired before) the built-in authoring skill
    // and the F1 plugin/MCP migration. A never-paired daemon writes no file
    // and uploads nothing: that work runs at sign-in (`auth/reload`) instead.
    // The adoption alert is surfaced to connecting MCP clients.
    let pending_alert: managed_paths::PendingAlert = Arc::new(std::sync::Mutex::new(None));
    managed_paths::startup_file_work(&state, &registry_url, Arc::clone(&pending_alert)).await;

    // ── F3: Drift scanner ─────────────────────────────────────────────────────
    //
    // Periodically (default 5 min) re-hashes every managed_path_markers row
    // and reports any divergence to the backend. Policy-aware: quarantines
    // when mode=quarantine, moves aside until IT approves when mode=approve_required.
    // Killswitch: same SCENERY_DISABLE_FILESYSTEM_RECONCILER env var.
    let tick_kicks = Arc::new(socket_dispatch::TickKicks::default());
    // Windows: not spawned (it moves and quarantines client files).
    if std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_err()
        && scenery_core::platform::require_client_files_ready("drift scanner").is_ok()
    {
        let state_arc_f3 = Arc::new(state.clone());
        // Persist registry_url so the SSE drift-resolution handler can find it.
        if let Err(e) = state_arc_f3.set_sync_state("registry_url", &registry_url) {
            warn!(error = %e, "drift: failed to persist registry_url to sync_state");
        }
        match managed_paths::DriftScanner::new(state_arc_f3, registry_url.clone()) {
            Ok(scanner) => {
                Arc::new(scanner.with_forced_kick(Arc::clone(&tick_kicks.drift))).spawn_loop();
                info!("drift: scanner spawned");
            }
            Err(e) => {
                warn!(error = %e, "drift: scanner init failed; running without drift detection");
            }
        }
    }

    // ── Tier-2: Local discoveries scanner ────────────────────────────────────
    //
    // Periodically scans extra skill roots (~/.agents/skills/ and
    // SCENERY_EXTRA_SKILL_ROOTS) for skills not yet tracked in
    // managed_path_markers. Found items are POSTed to
    // /portal/managed-paths/discoveries so the portal can offer adoption.
    // Report-only: no local writes, no markers.
    // Default interval: 300s. Override: SCENERY_DISCOVERIES_INTERVAL_SECS.
    // Killswitch: same SCENERY_DISABLE_FILESYSTEM_RECONCILER env var.
    //
    // `discoveries_kick` is also shared with every DaemonContext so that a
    // successful MCP `initialize` handshake triggers an immediate scan instead
    // of waiting for the next periodic tick. Debounced to 10 s inside the loop.
    let discoveries_kick = Arc::new(Notify::new());
    // Windows: not spawned (its ticks auto-manage, hand over and take back
    // skills in client folders).
    if std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_err()
        && scenery_core::platform::require_client_files_ready("discoveries scanner").is_ok()
    {
        let discoveries_state = Arc::new(state.clone());
        Arc::new(
            managed_paths::discoveries::DiscoveriesScanner::new(
                discoveries_state,
                registry_url.clone(),
                Arc::clone(&discoveries_kick),
            )
            .with_forced_kick(Arc::clone(&tick_kicks.discoveries)),
        )
        .spawn_loop();
    }

    // Backend archive of user-uninstalled own skills, retried until confirmed.
    // Also sends the `deactivated` PATCH of catalog skills and MCP servers
    // the user removed from this device; an MCP server's live backend is
    // stopped first, and the connected shims hear the tool list changed.
    let outbox_registry = Arc::clone(&vh_registry);
    let outbox_list_changed = list_changed_tx.clone();
    managed_paths::own_uninstall::spawn_retry_loop(
        Arc::new(state.clone()),
        Arc::clone(&tick_kicks.outbox),
        Arc::new(move |key: &str| {
            if outbox_registry.remove_backend(key) {
                info!(aggregator_key = %key, "removed an MCP server the user removed from this device");
                let _ = outbox_list_changed.send(());
            }
        }),
    );

    if let Some(ref m) = managed_config {
        info!(
            org = m.org.as_deref().unwrap_or("(unspecified)"),
            "running in managed mode — MCP instructions will name the org and \
             include governance language"
        );
    }

    let registry_url_opt: Option<String> = Some(registry_url.clone());

    // Use the real registry-backed policy client. No I/O happens until
    // `fetch_policy` is called; the client is built off the runtime thread
    // like the one above. The 7-day offline grace window in `HttpPolicyClient`
    // means policy enforcement degrades gracefully when the registry is
    // unreachable.
    let policy_registry = {
        let url = registry_url.clone();
        off_runtime(move || RegistryClient::new(&url)).await
    };
    let policy_client: Arc<dyn PolicyClient + Send + Sync> =
        Arc::new(HttpPolicyClient::new(policy_registry, &state));

    let state_arc = Arc::new(state.clone());

    // Build the OAuth notification hub.
    let oauth_state = Arc::new(OAuthState::new());

    // Start the OAuth callback HTTP listener (non-fatal if all ports in use).
    let (listener_port, listener_handle) = match oauth_listener::start_listener(Arc::clone(
        &oauth_state,
    ))
    .await
    {
        Ok(Some((addr, handle))) => {
            info!(port = addr.port(), "OAuth callback listener started");
            (Some(addr.port()), Some(handle))
        }
        Ok(None) => {
            warn!("OAuth callback listener could not bind — auth login will be unavailable");
            (None, None)
        }
        Err(e) => {
            warn!(error = %e, "OAuth callback listener failed to start — auth login will be unavailable");
            (None, None)
        }
    };

    // ── RUN2: Device registration + SSE sync subsystem ───────────────────────
    //
    // After the daemon is authenticated, register this device with the backend
    // and start the SSE-driven reconciler.  Both steps are best-effort: if the
    // backend is unreachable (offline mode) we log a warning and continue.
    let sync_state_arc = Arc::new(state.clone());

    // F2: Build the managed-paths pusher (gated by the same env var as F1).
    // Windows: no pusher (the reconciler holds its file work anyway).
    let f2_pusher = if std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_err()
        && scenery_core::platform::require_client_files_ready("managed-paths pusher").is_ok()
    {
        let pusher_state = state.clone();
        Some(Arc::new(managed_paths::ManagedPathsPusher::new(
            &pusher_state,
        )))
    } else {
        None
    };

    let sync_controller = Arc::new(SyncController::new(
        registry_url.clone(),
        Arc::clone(&sync_state_arc),
        list_changed_tx.clone(),
        Arc::clone(&vh_registry),
        f2_pusher,
    ));
    // A sign-in on any path runs the deferred start-up file work and wakes
    // the wire loop (which writes nothing while the daemon is never paired).
    let wire_kick = Arc::new(Notify::new());
    sync_controller.set_signed_in_hook(Arc::clone(&pending_alert), Arc::clone(&wire_kick));
    sync_controller.set_shared_registry(Arc::clone(&registry));
    // Fire-and-forget: do NOT await this at boot. `ensure_started` now waits
    // (bounded, up to `SSE_CONNECT_CONFIRM_TIMEOUT` — 8s) for the SSE
    // connection to actually come up, so it can no longer be assumed to
    // return promptly — it used to be a sub-millisecond spawn-and-return.
    // Awaiting it here, before `IpcListener::bind` further down, would delay
    // the socket bind itself by up to that timeout whenever a token exists
    // but the connect is slow (registry hiccup, wifi/VPN reconnect). That
    // window is exactly when it matters most: the shim's socket-connect
    // probe has its own much shorter timeout
    // (`scenery-mcp/src/backend.rs`) and, on failure, latches into
    // `DaemonRequired` for the rest of the client session with no retry
    // (`scenery-shim/src/lib.rs`) — so a slow boot-time sync connect
    // would have made every AI client whose shim starts during that window
    // hard-fail for its entire session. The socket must be accepting
    // connections immediately regardless of how long the first sync attempt
    // takes; sync starting a few seconds late is a background concern
    // (logged below, from the spawned task) and still self-heals via the
    // periodic sync tick / `auth/reload` / the `scenery_login` hook.
    let sync_retry_kick = Arc::new(Notify::new());
    let boot_sync_controller = Arc::clone(&sync_controller);
    let boot_kick = Arc::clone(&sync_retry_kick);
    tokio::spawn(async move {
        if boot_sync_controller.ensure_started().await {
            info!("sync subsystem started");
        } else {
            info!(
                "sync subsystem not started (no readable auth token, registration failed, or \
                 the SSE connection did not come up in time) — retrying in the background \
                 every 30s, backing off to 5 min, and right away on a token refresh or \
                 `auth login` / `auth pair`"
            );
        }
        // Keep trying for as long as sync is not running; this is what makes
        // the message above true.
        boot_sync_controller
            .run_start_retry(sync_retry::RetryConfig::default(), boot_kick)
            .await;
    });

    // Spawn the token refresh loop (60 s interval).
    // Checks every stored access token and refreshes any that are within 5 min
    // of expiry.  All sync I/O (SQLite + HTTP) happens inside spawn_blocking
    // per the spawn_blocking discipline documented at the top of this file.
    //
    // Spawned after `sync_controller` exists: a tick that read the token
    // store successfully hands the daemon's token to the controller, and if
    // sync is not running, wakes the start-retry loop (see `sync_retry`).
    let refresh_state = state.clone();
    let refresh_db_path = state.db_path.clone();
    let refresh_registry_url = registry_url.clone();
    let refresh_controller = Arc::clone(&sync_controller);
    let refresh_kick = Arc::clone(&sync_retry_kick);
    tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(REFRESH_INTERVAL_SECS));
        // Skip the immediate first tick — let the accept loop start first.
        interval.tick().await;

        loop {
            interval.tick().await;

            let state_view = refresh_state.clone();
            let reg_url = refresh_registry_url.clone();

            let result =
                tokio::task::spawn_blocking(move || refresh_tick(&state_view, &reg_url)).await;

            match result {
                Ok(Ok(token)) => {
                    // The load just recorded this process's sign-in outcome
                    // (ok, locked, ...): tell the Mac app if it changed.
                    notify::tick_finished(refresh_db_path.as_std_path());
                    let have_token = token.is_some();
                    publish_gateway_token(token.as_deref());
                    refresh_controller.note_token(token);
                    if have_token && !refresh_controller.is_started() {
                        refresh_kick.notify_one();
                    }
                }
                Ok(Err(e)) => {
                    warn!(error = %e, "token refresh tick failed; will retry on next interval");
                }
                Err(join_err) => {
                    warn!(error = %join_err, "token refresh task panicked; will retry");
                }
            }
        }
    });

    // R1: wire the same idempotent (re)start into the `scenery_login`
    // MCP-tool path. `vh_registry` is the same `Arc<BackendRegistry>` that
    // `sync_controller` above and `RealBackend` below both share, so this
    // hook fires regardless of which client called `scenery_login`.
    vh_registry.set_tokens_saved_hook(Arc::new(SyncControllerHook(Arc::clone(&sync_controller))));

    // Spawn the registry sync loop (300 s interval).
    // All synchronous I/O happens inside spawn_blocking so the current-thread
    // Tokio executor is never blocked by HTTP or SQLite calls.
    //
    // Spawned here — after `sync_controller` exists — rather than earlier in
    // this function because its periodic snapshot-reconcile step needs
    // `sync_controller.event_sender()`: the reconciler's event channel is only
    // created once the SSE sync subsystem has (possibly) started above.
    let sync_registry = Arc::clone(&registry);
    let sync_audit = Arc::clone(&audit_buffer);
    let sync_db_path = state.db_path.clone();
    let sync_root_dir = state.root_dir.clone();
    let sync_list_changed_tx = list_changed_tx.clone();
    let sync_update_cache = Arc::clone(&update_check_cache);
    let sync_controller_for_tick = Arc::clone(&sync_controller);
    let sync_forced_kick = Arc::clone(&tick_kicks.sync);
    // Card 2 fix: the daemon's real, shared block_third_party_inference
    // handle — the same one wired into `HybridModelClient` above — not a
    // fresh disconnected flag. Without this, a flip the periodic tick's
    // org-policy snapshot reconcile (Card 3) makes would be invisible to
    // every other part of the daemon that reads the live atomic.
    let sync_block_third_party = state.block_third_party_handle();
    tokio::spawn(async move {
        // Crash reports go out right away, not after the first 5-minute tick.
        spawn_crash_upload(
            &sync_registry,
            &sync_db_path,
            &sync_root_dir,
            &sync_block_third_party,
        )
        .await;

        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(SYNC_INTERVAL_SECS));
        // Skip the immediate first tick — let the accept loop start first.
        interval.tick().await;
        let mut forced_gate = socket_dispatch::ForcedGate::new(socket_dispatch::FORCED_TICK_FLOOR);

        loop {
            // The periodic tick, or an explicit `sync/kick` (Sync now).
            tokio::select! {
                _ = interval.tick() => {}
                _ = sync_forced_kick.notified() => {
                    forced_gate.settle(&sync_forced_kick).await;
                }
            }

            let reg = Arc::clone(&sync_registry);
            let aud = Arc::clone(&sync_audit);
            let db = sync_db_path.clone();
            let root = sync_root_dir.clone();
            let cache = Arc::clone(&sync_update_cache);
            let block_third_party = Arc::clone(&sync_block_third_party);
            // `event_sender` locks a tokio Mutex, so it must be awaited here
            // in the async task — before handing off to spawn_blocking below.
            // Returns `None` until the SSE sync subsystem has started (device
            // not yet paired); the snapshot-reconcile step inside
            // `run_sync_tick` skips cleanly in that case.
            let snapshot_tx = sync_controller_for_tick.event_sender().await;

            let result = tokio::task::spawn_blocking(move || {
                run_sync_tick(
                    &reg,
                    &aud,
                    &db,
                    &root,
                    &cache,
                    snapshot_tx.as_ref(),
                    &block_third_party,
                )
            })
            .await;

            spawn_crash_upload(
                &sync_registry,
                &sync_db_path,
                &sync_root_dir,
                &sync_block_third_party,
            )
            .await;

            match result {
                Ok(Ok(changed)) => {
                    if changed {
                        // Sync updated the tool set — notify all connected shims.
                        // Ignore errors: no receivers means no connected shims.
                        let _ = sync_list_changed_tx.send(());
                    }
                }
                Ok(Err(e)) => {
                    warn!(error = %e, "registry sync tick failed; will retry on next interval");
                }
                Err(join_err) => {
                    warn!(error = %join_err, "registry sync task panicked; will retry");
                }
            }
            // Tell the Mac app if this tick changed what it shows.
            notify::tick_finished(sync_db_path.as_std_path());
        }
    });

    let mut backend = RealBackend::with_full_context(
        Arc::clone(&vh_registry),
        Arc::clone(&audit_buffer) as Arc<dyn AuditBuffer>,
        managed_config,
        state_arc,
        registry_url_opt,
        policy_client,
        model_client,
        update_check_cache,
    );

    // Wire the OAuth callback port + subscriber so scenery_login can
    // complete the PKCE flow automatically after the browser redirects.
    if let Some(port) = listener_port {
        backend = backend.with_oauth(
            port,
            std::sync::Arc::new(OAuthStateSubscriber(Arc::clone(&oauth_state))),
        );
    }

    let backend = Arc::new(backend);
    info!(
        "backend registry ready ({} backends)",
        vh_registry.backend_count()
    );

    // ── Zero-CLI Phase 2: local MCP HTTP resource server ─────────────────────
    //
    // Serves the exact same tool surface as the Unix socket (same
    // `RealBackend`, same `sync_controller`) over `http://127.0.0.1:<port>/mcp`
    // so Claude Code can authenticate with native OAuth via `/mcp` →
    // Authenticate instead of the `scenery_login` MCP-tool/CLI flow. Starts
    // only after `daemon.lock` (`_instance_lock`, acquired at the very top of
    // this function) is held. Non-fatal: `mcp_http::start_listener` returns
    // `Ok(None)` (logging loudly) when the feature is disabled or the port
    // can't be bound, and the daemon continues on stdio/Unix-socket only.
    // `daemon/stop` from the local transport (see `stop_request`).
    let stop = Arc::new(Notify::new());
    let mcp_http_ctx = DaemonContext {
        backend: Arc::clone(&backend),
        oauth_state: Arc::clone(&oauth_state),
        listener_port,
        list_changed_tx: list_changed_tx.clone(),
        discoveries_kick: Arc::clone(&discoveries_kick),
        tick_kicks: Arc::clone(&tick_kicks),
        sync_controller: Arc::clone(&sync_controller),
        pending_alert: Arc::clone(&pending_alert),
        state: state.clone(),
        registry_url: registry_url.clone(),
        // Its own signal that nothing waits on: `dispatch` never notifies
        // `stop`, and even a future mistake there could not stop the daemon
        // from the HTTP listener.
        stop: Arc::new(Notify::new()),
    };
    let mut mcp_http_port: Option<u16> = None;
    let mcp_http_handle = match mcp_http::start_listener(mcp_http_ctx).await {
        Ok(Some((addr, handle))) => {
            info!(port = addr.port(), "local MCP HTTP resource server started");
            mcp_http_port = Some(addr.port());
            Some(handle)
        }
        Ok(None) => {
            info!("local MCP HTTP resource server not started — stdio/Unix-socket path unaffected");
            None
        }
        Err(e) => {
            warn!(error = %e, "local MCP HTTP resource server failed to start — stdio/Unix-socket path unaffected");
            None
        }
    };

    // `socket_path` was already resolved above (before `attempt_daemon_takeover`),
    // from the endpoint: `Endpoint::from_override(opts.socket_path_override)` or
    // `state.ipc_endpoint()`.
    #[cfg(unix)]
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create socket parent dir: {parent}"))?;
    }

    // `IpcListener::bind` (inside `acquire_socket` / `bind_pipe`) makes it
    // owner-only.
    #[cfg(unix)]
    let mut listener = acquire_socket(&socket_path).await?;
    #[cfg(unix)]
    info!(path = %socket_path, "listening on Unix socket");
    #[cfg(windows)]
    let mut listener = bind_pipe(&endpoint).await?;
    #[cfg(windows)]
    info!(pipe = %endpoint, "listening on named pipe");

    // ── AI-client wiring ──────────────────────────────────────────────────────
    //
    // Spawned only after the instance lock AND the socket are ours, so a
    // daemon that loses either never writes client configs.
    //
    // Add the Scenery MCP entry to the user's AI clients at start and every
    // `WIRE_POLL` after (a client installed later gets wired within a
    // minute). pkg installs enforce the entry; brew/curl installs add it
    // once per client and respect a deliberate removal. The first tick
    // fires immediately, so this is also the start-up pass.
    //
    // Windows: the wiring loop does not run (Clients plan).
    if cfg!(windows) {
        warn!(
            "{}: AI-client wiring (Clients plan)",
            scenery_core::platform::WINDOWS_NOT_READY
        );
    } else if std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_err() {
        if let Some(home) = scenery_core::home::home_dir() {
            let wire_state = state.clone();
            let policy = if scenery_core::pkg_mode::is_pkg_managed() {
                scenery_mcp::wire::WirePolicy::Enforce
            } else {
                scenery_mcp::wire::WirePolicy::FirstTimeOnly
            };
            let wire_kick = Arc::clone(&wire_kick);
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(WIRE_POLL);
                loop {
                    tokio::select! {
                        _ = interval.tick() => {}
                        _ = wire_kick.notified() => {}
                    }
                    let state = wire_state.clone();
                    let home = home.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        let claude_http = mcp_http_port
                            .and_then(|port| state.local_mcp_key().ok().map(|key| (port, key)));
                        wire_tick(
                            &home,
                            std::path::Path::new("/"),
                            policy,
                            &state,
                            claude_http,
                        )
                    })
                    .await;
                    match result {
                        Ok(written) if !written.is_empty() => {
                            info!(clients = ?written, "wired Scenery MCP entry into AI clients")
                        }
                        Ok(_) => {}
                        Err(e) => warn!(error = %e, "client wiring pass failed; will retry"),
                    }
                }
            });
        }
    }

    // ── Socket-identity watch ─────────────────────────────────────────────
    //
    // See `socket_watch`'s module docs for why: a pre-1.0.91 binary started
    // by hand (or any binary that predates this watch) can unlink and
    // rebind `socket_path` out from under an already-running daemon,
    // cutting every shim/CLI connection off without this daemon noticing
    // on its own. Record our own bound identity now, then periodically
    // re-stat the path; on a mismatch, `attempt_socket_rebind_takeover`
    // verifies and (only if safe) takes over and rebinds, handing the
    // fresh listener back over `relisten_rx` below. Never kills on
    // uncertainty — see that function's and `daemon_takeover`'s doc
    // comments.
    //
    // Stat'ing our own freshly-bound socket should never fail; if it
    // somehow does, the watch is simply skipped for this run rather than
    // failing daemon startup over a non-critical safeguard.
    //
    // Windows: no watch. Nothing can take a pipe name over while this
    // daemon holds an instance of it, so the sender is dropped and the
    // `relisten_rx` arm below never fires.
    let (relisten_tx, mut relisten_rx) = mpsc::channel::<IpcListener>(1);
    #[cfg(unix)]
    spawn_socket_watch(&socket_path, &endpoint, relisten_tx);
    #[cfg(windows)]
    drop(relisten_tx);

    // ── Binary-replacement watch ─────────────────────────────────────────────
    //
    // See `binary_watch` module docs for the full why (upgrade invisibility on
    // Linux, `post_install` being sandboxed on both platforms, `brew upgrade`
    // not restarting services). Record the watch path's identity now, then
    // notify `binary_watch_notify` from a periodic background task the moment
    // it changes; the accept loop below breaks out of its `select!` on that
    // notification and falls through the same drain/flush/socket-cleanup path
    // used for SIGTERM/SIGINT, so `acquire_socket`'s singleton guard never
    // blocks the replacement binary from starting.
    //
    // Resolving or stat'ing the watch path can fail (no writable exe path,
    // odd sandbox, race at the exact instant of startup); either failure
    // disables the watch for this run rather than failing daemon startup —
    // a daemon that can't self-detect upgrades should still run normally.
    // Set when the watch fires, so the shutdown tail below can stand down with
    // a non-zero code (see `binary_watch::BINARY_REPLACED_EXIT_CODE`).
    //
    // Windows: no binary watch (upgrades are the installer's job), so
    // nothing notifies `binary_watch_notify` and its arm below never fires.
    #[cfg(unix)]
    let mut binary_replaced = false;
    let binary_watch_notify = Arc::new(Notify::new());
    #[cfg(unix)]
    spawn_binary_watch(Arc::clone(&binary_watch_notify));

    let shutdown = shutdown_signal()?;
    tokio::pin!(shutdown);

    #[cfg(unix)]
    let socket_path_for_cleanup = socket_path.clone();

    // Backoff after a failed accept, so a listener that keeps failing (for
    // example a pipe instance that cannot be created, or EMFILE) does not
    // spin a core. Reset by the next accept that succeeds. The wait is its
    // own `select!` arm (accepting is off until `accept_after`), so shutdown,
    // a stop request or a relisten is never held up by it.
    let mut accept_backoff = ACCEPT_BACKOFF_MIN;
    let mut accept_after: Option<tokio::time::Instant> = None;

    loop {
        tokio::select! {
            () = tokio::time::sleep_until(
                accept_after.unwrap_or_else(tokio::time::Instant::now)
            ), if accept_after.is_some() => {
                accept_after = None;
            }
            accepted = listener.accept(), if accept_after.is_none() => {
                match accepted {
                    Ok(stream) => {
                        let ctx = DaemonContext {
                            backend: Arc::clone(&backend),
                            oauth_state: Arc::clone(&oauth_state),
                            listener_port,
                            list_changed_tx: list_changed_tx.clone(),
                            discoveries_kick: Arc::clone(&discoveries_kick),
                            tick_kicks: Arc::clone(&tick_kicks),
                            sync_controller: Arc::clone(&sync_controller),
                            pending_alert: Arc::clone(&pending_alert),
                            state: state.clone(),
                            registry_url: registry_url.clone(),
                            stop: Arc::clone(&stop),
                        };
                        tokio::spawn(socket_dispatch::serve_connection(stream, ctx));
                        accept_backoff = ACCEPT_BACKOFF_MIN;
                    }
                    Err(e) => {
                        error!(error = %e, retry_in = ?accept_backoff, "accept failed");
                        accept_after = Some(tokio::time::Instant::now() + accept_backoff);
                        accept_backoff = (accept_backoff * 2).min(ACCEPT_BACKOFF_MAX);
                    }
                }
            }
            () = &mut shutdown => {
                break;
            }
            () = stop.notified() => {
                info!("stop requested over the local transport");
                break;
            }
            _ = binary_watch_notify.notified() => {
                info!("binary-replacement watch fired — shutting down");
                #[cfg(unix)]
                {
                    binary_replaced = true;
                }
                break;
            }
            Some(new_listener) = relisten_rx.recv() => {
                info!(
                    path = %endpoint,
                    "socket watch: swapped to a freshly rebound listener after taking \
                     over a process that had stolen our socket"
                );
                listener = new_listener;
                accept_after = None;
            }
        }
    }

    // Graceful stop begins here: from now on a SIGKILL during the (possibly
    // slow) drain / audit flush is the service manager's timeout, not a crash,
    // so the run marker goes first. Real crash paths never reach this line.
    crash_upload::mark_graceful_shutdown(&state.root_dir);

    info!("draining in-flight connections (200 ms)");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // Cancel all pending OAuth waiters so CLI subscribers get a clean error.
    oauth_state.cancel_all().await;

    // Stop the OAuth HTTP listener.
    if let Some(handle) = listener_handle {
        handle.abort();
    }

    // Stop the local MCP HTTP resource server (Zero-CLI Phase 2).
    if let Some(handle) = mcp_http_handle {
        handle.abort();
    }

    // Final audit flush on clean shutdown (best-effort — do not abort shutdown on error).
    //
    // Credentials are re-read from SQLite first: the shared `RegistryClient`
    // only gets a token on a sync tick, so a service restart shortly after
    // start (before the first tick) or after a token rotation would otherwise
    // upload with no/stale Bearer and get a 401. A failed flush is not an
    // error: unsent events stay in `audit_events` (uploaded = 0) and the next
    // start's first tick uploads them.
    let final_audit = Arc::clone(&audit_buffer);
    let final_registry = Arc::clone(&registry);
    let shutdown_state = state.clone();
    run_final_audit_flush(
        move || final_audit_flush(&final_registry, &final_audit, &shutdown_state),
        FINAL_AUDIT_FLUSH_TIMEOUT,
    )
    .await;

    backend.on_shutdown().await;

    #[cfg(unix)]
    if socket_path_for_cleanup.exists() {
        if let Err(e) = std::fs::remove_file(&socket_path_for_cleanup) {
            warn!(
                error = %e,
                path = %socket_path_for_cleanup,
                "failed to remove socket on shutdown"
            );
        } else {
            info!(path = %socket_path_for_cleanup, "socket removed");
        }
    }

    scenery_core::crash::clear_run_marker(&state.root_dir);
    info!("scenery shut down cleanly");

    // Stand down with a non-zero code when the binary was replaced, so *every*
    // service definition restarts us onto it — including the legacy
    // `Restart=on-failure` / `KeepAlive: {SuccessfulExit: false}` ones that
    // ignore a clean exit and that we can no longer rewrite. See
    // `binary_watch::BINARY_REPLACED_EXIT_CODE`. All shutdown work above has
    // already run, so exiting the process directly here is safe.
    #[cfg(unix)]
    if binary_replaced {
        exit_binary_replaced();
    }

    Ok(())
}

/// First and longest wait after a failed `accept` (see the accept loop).
const ACCEPT_BACKOFF_MIN: std::time::Duration = std::time::Duration::from_millis(50);
const ACCEPT_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(1);

/// One pass of the AI-client wire loop. A never-paired daemon writes no
/// client config: under `FirstTimeOnly` (brew/curl) only the one-time
/// baseline pass runs, which records what is there in `state.db` and writes
/// no config; the passes that write wait for sign-in. `Enforce` (pkg/MDM)
/// wires as always, because the wired entry is how those users sign in
/// (Claude Code `/mcp` Authenticate). Once paired, every pass is as before.
pub fn wire_tick(
    home: &std::path::Path,
    system_root: &std::path::Path,
    policy: scenery_mcp::wire::WirePolicy,
    state: &AppState,
    claude_http: Option<(u16, String)>,
) -> Vec<String> {
    use scenery_mcp::wire::{WireMemory, WirePolicy};
    if policy == WirePolicy::FirstTimeOnly
        && state.baseline_done()
        && managed_paths::never_paired(state)
    {
        debug!("wire: never paired — client configs are wired after sign-in");
        return Vec::new();
    }
    scenery_mcp::wire::wire_clients_in(home, system_root, policy, state, claude_http)
}

/// Upload queued crash reports on the blocking pool (best-effort, never fails).
async fn spawn_crash_upload(
    registry: &Arc<RegistryClient>,
    db_path: &camino::Utf8PathBuf,
    root_dir: &camino::Utf8PathBuf,
    block_third_party: &Arc<std::sync::atomic::AtomicBool>,
) {
    let reg = Arc::clone(registry);
    let db = db_path.clone();
    let root = root_dir.clone();
    let flag = Arc::clone(block_third_party);
    let joined = tokio::task::spawn_blocking(move || {
        crash_upload::upload_queued_crash_reports(&reg, &db, &root, &flag);
    })
    .await;
    if let Err(e) = joined {
        warn!(error = %e, "crash report upload task failed");
    }
}

/// The daemon socket's path. The socket file itself (stale-file reclaim,
/// identity watch, removal at shutdown) is a Unix concern the daemon still
/// handles by path.
#[cfg(unix)]
fn endpoint_socket_path(endpoint: &Endpoint) -> Result<camino::Utf8PathBuf> {
    camino::Utf8PathBuf::from_path_buf(endpoint.as_path().to_path_buf())
        .map_err(|p| anyhow::anyhow!("daemon socket path is not UTF-8: {}", p.display()))
}

/// Resolves on the first shutdown request: SIGTERM or SIGINT on Unix.
#[cfg(unix)]
fn shutdown_signal() -> Result<impl std::future::Future<Output = ()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut sigterm =
        signal(SignalKind::terminate()).context("failed to register SIGTERM handler")?;
    let mut sigint =
        signal(SignalKind::interrupt()).context("failed to register SIGINT handler")?;
    Ok(async move {
        tokio::select! {
            _ = sigterm.recv() => info!("received SIGTERM — shutting down"),
            _ = sigint.recv() => info!("received SIGINT — shutting down"),
        }
    })
}

/// Resolves on the first shutdown request on Windows: Ctrl-C, Ctrl-Break
/// or the console closing. All three handlers are registered before this
/// returns, so a registration failure stops `run_daemon` before its accept
/// loop instead of resolving at once.
#[cfg(windows)]
fn shutdown_signal() -> Result<impl std::future::Future<Output = ()>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
    let mut ctrl_c = ctrl_c().context("failed to register the Ctrl-C handler")?;
    let mut ctrl_break = ctrl_break().context("failed to register the Ctrl-Break handler")?;
    let mut ctrl_close = ctrl_close().context("failed to register the console close handler")?;
    Ok(async move {
        tokio::select! {
            _ = ctrl_c.recv() => info!("received Ctrl-C — shutting down"),
            _ = ctrl_break.recv() => info!("received Ctrl-Break — shutting down"),
            _ = ctrl_close.recv() => info!("console closing — shutting down"),
        }
    })
}

/// Socket-identity watch: see the call site in `run_daemon` and
/// `socket_watch`'s module docs.
#[cfg(unix)]
fn spawn_socket_watch(
    socket_path: &camino::Utf8Path,
    endpoint: &Endpoint,
    relisten_tx: mpsc::Sender<IpcListener>,
) {
    let socket_path = socket_path.to_path_buf();
    let endpoint = endpoint.clone();
    if let Some(mut recorded) = socket_watch::stat_identity(&socket_path) {
        let watch_path = socket_path.clone();
        let watch_endpoint = endpoint;
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(
                socket_watch::SOCKET_WATCH_INTERVAL_SECS,
            ));
            // Skip the immediate first tick — let the accept loop start first.
            interval.tick().await;

            loop {
                interval.tick().await;

                let stat_path = watch_path.clone();
                let current =
                    tokio::task::spawn_blocking(move || socket_watch::stat_identity(&stat_path))
                        .await
                        .unwrap_or(None);

                if !socket_watch::socket_changed(recorded, current) {
                    continue;
                }

                warn!(
                    path = %watch_path,
                    "socket watch: socket path no longer resolves to the inode we bound \
                     — probing for a thief"
                );

                let Some(new_listener) =
                    attempt_socket_rebind_takeover(&watch_path, &watch_endpoint).await
                else {
                    // Logged inside attempt_socket_rebind_takeover; nothing
                    // more to do this tick — try again on the next one.
                    continue;
                };

                // Rebound successfully: our baseline identity is now the
                // fresh bind, not the stolen one, so the next tick compares
                // against reality instead of immediately re-detecting a
                // "change" against ourselves.
                recorded = socket_watch::stat_identity(&watch_path).unwrap_or(recorded);

                if relisten_tx.send(new_listener).await.is_err() {
                    // The main accept loop has already shut down — nothing
                    // left to hand the new listener to.
                    return;
                }
            }
        });
    } else {
        warn!(
            path = %socket_path,
            "socket watch: could not stat the socket we just bound — watch disabled \
             for this run"
        );
    }
}

/// Binary-replacement watch: see the call site in `run_daemon` and
/// `binary_watch`'s module docs.
#[cfg(unix)]
fn spawn_binary_watch(binary_watch_notify: Arc<Notify>) {
    if binary_watch::watch_disabled() {
        info!("SCN_NO_BINARY_WATCH set — binary-replacement watch disabled");
    } else {
        match binary_watch::resolve_watch_path() {
            Ok(watch_path) => match binary_watch::stat_identity(&watch_path) {
                Some(recorded) => {
                    info!(
                        watch_path = %watch_path.display(),
                        dev = recorded.dev,
                        ino = recorded.ino,
                        "binary-replacement watch armed"
                    );
                    let notify = Arc::clone(&binary_watch_notify);
                    tokio::spawn(async move {
                        let mut interval = tokio::time::interval(std::time::Duration::from_secs(
                            binary_watch::BINARY_WATCH_INTERVAL_SECS,
                        ));
                        // Skip the immediate first tick — let the accept loop start first.
                        interval.tick().await;

                        loop {
                            interval.tick().await;

                            let stat_path = watch_path.clone();
                            let current = tokio::task::spawn_blocking(move || {
                                binary_watch::stat_identity(&stat_path)
                            })
                            .await
                            .unwrap_or(None);

                            if binary_watch::binary_changed(recorded, current) {
                                // `binary_changed` only returns true for `Some`, so this
                                // unwrap is safe by construction.
                                let new_id = current.expect("binary_changed implies Some");
                                warn!(
                                    watch_path = %watch_path.display(),
                                    old_dev = recorded.dev,
                                    old_ino = recorded.ino,
                                    new_dev = new_id.dev,
                                    new_ino = new_id.ino,
                                    "binary at watch path was replaced (upgrade) — \
                                     exiting cleanly so the service manager restarts \
                                     the daemon on the new version"
                                );
                                notify.notify_one();
                                return;
                            }
                        }
                    });
                }
                None => {
                    warn!(
                        watch_path = %watch_path.display(),
                        "binary-replacement watch: could not stat watch path at \
                         startup — watch disabled for this run"
                    );
                }
            },
            Err(e) => {
                warn!(
                    error = %e,
                    "binary-replacement watch: failed to resolve watch path — \
                     watch disabled for this run"
                );
            }
        }
    }
}

/// Stand down with `binary_watch::BINARY_REPLACED_EXIT_CODE`.
#[cfg(unix)]
fn exit_binary_replaced() -> ! {
    warn!(
        code = binary_watch::BINARY_REPLACED_EXIT_CODE,
        "binary was replaced — exiting non-zero so the service manager \
         starts the new build"
    );
    std::process::exit(binary_watch::BINARY_REPLACED_EXIT_CODE);
}

/// Run `f` on a blocking thread and wait for it; a panic in `f` resumes here.
async fn off_runtime<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// Bind this user's daemon pipe, refusing clearly when the name is taken.
///
/// On `AddrInUse` the name is probed with a 500 ms connect and the error
/// names what holds it: this user's Scenery daemon (by the server pid's
/// image, `is_daemon_run`), another program of this user (by pid), or a
/// pipe of another account (`PermissionDenied`). A daemon never takes a
/// pipe over here: the takeover that may stop a stale daemon ran earlier
/// (`attempt_daemon_takeover`), and anything still holding the name now is
/// left alone.
#[cfg(windows)]
async fn bind_pipe(endpoint: &Endpoint) -> Result<IpcListener> {
    match IpcListener::bind(endpoint) {
        Ok(listener) => Ok(listener),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let holder = probe_pipe_holder(endpoint).await?;
            Err(anyhow::anyhow!(pipe_taken_message(endpoint, &holder)))
        }
        Err(e) => Err(e).with_context(|| format!("failed to create the named pipe {endpoint}")),
    }
}

/// Connect to `endpoint` once (500 ms) and say who serves it.
#[cfg(windows)]
async fn probe_pipe_holder(endpoint: &Endpoint) -> Result<PipeHolder> {
    use process_probe::ProcessInspector;

    let probe_endpoint = endpoint.clone();
    tokio::task::spawn_blocking(move || {
        let probe = scenery_ipc::blocking::Stream::connect(
            &probe_endpoint,
            std::time::Duration::from_millis(500),
        )
        .map(|stream| stream.server_pid());
        match probe {
            Ok(Some(pid)) => PipeHolder::Pid {
                pid,
                is_daemon: process_probe::SystemProcessOps.is_daemon_run(pid),
            },
            Ok(None) => PipeHolder::UnknownPid,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => PipeHolder::OtherAccount,
            Err(e) => PipeHolder::NoAnswer(e),
        }
    })
    .await
    .context("the pipe probe task failed")
}

/// The message for a held instance lock when something serves the pipe:
/// [`pipe_taken_message`] for it. `None` when no pipe of that name exists
/// (the lock error then stands) or the probe itself failed.
#[cfg(windows)]
async fn lock_holder_message(endpoint: &Endpoint) -> Option<String> {
    match probe_pipe_holder(endpoint).await.ok()? {
        PipeHolder::NoAnswer(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        holder => Some(pipe_taken_message(endpoint, &holder)),
    }
}

/// What the probe in [`bind_pipe`] found holding the pipe name.
#[cfg(windows)]
#[derive(Debug)]
enum PipeHolder {
    /// A server answered with its pid. `is_daemon` when that process's
    /// image is `scenery.exe` (Windows reads no command line).
    Pid { pid: u32, is_daemon: bool },
    /// A server answered but its pid could not be read.
    UnknownPid,
    /// The pipe belongs to another account.
    OtherAccount,
    /// The name exists but nothing answered (busy, or gone meanwhile).
    NoAnswer(std::io::Error),
}

#[cfg(windows)]
fn pipe_taken_message(endpoint: &Endpoint, holder: &PipeHolder) -> String {
    match holder {
        PipeHolder::Pid {
            pid,
            is_daemon: true,
        } => format!(
            "Scenery is already running for this user (pid {pid}). To restart it, run \
             `scenery daemon restart`."
        ),
        PipeHolder::Pid {
            pid,
            is_daemon: false,
        } => format!(
            "Another program (pid {pid}) holds Scenery's pipe name {endpoint}, so Scenery did \
             not start. Close that program and try again."
        ),
        PipeHolder::UnknownPid => format!(
            "Another program holds Scenery's pipe name {endpoint}, so Scenery did not start. \
             Close that program and try again."
        ),
        PipeHolder::OtherAccount => format!(
            "A pipe named {endpoint} exists but belongs to another account, so Scenery did \
             not start."
        ),
        PipeHolder::NoAnswer(e) => format!(
            "Scenery's pipe name {endpoint} is in use but did not answer ({e}), so Scenery \
             did not start. Try again in a moment."
        ),
    }
}

/// Acquire the daemon's Unix socket at `path`, refusing to steal it from a
/// live daemon.
///
/// A socket *file* existing on disk does not mean a daemon is listening —
/// the previous process may have crashed without cleaning up. So before
/// treating the file as stale, probe it with a real connect:
///
/// - Connect succeeds → another daemon owns this socket right now. Do NOT
///   remove the file and do NOT bind; return an error naming the socket path
///   so the caller can tell the operator how to resolve it.
/// - Connect fails with a *definitive* "nobody is listening" signal
///   (`ECONNREFUSED`, `ENOENT`, ...) → the file (if any) is genuinely stale.
///   Remove it and bind, exactly as before.
/// - Anything else (probe timeout, `EACCES`/`EPERM` permission-denied, ...)
///   does NOT disprove a live listener — e.g. a daemon running as another
///   user, or a permission change on the socket. Refuse, the same as a live
///   connect, rather than guess.
///
/// The governing rule: reclaim the socket ONLY on a definitive "nobody is
/// listening" signal; refuse whenever liveness cannot be disproven. Guessing
/// wrong in the reclaim direction is exactly the silent-corruption bug this
/// function exists to prevent, so every ambiguous outcome fails safe.
///
/// The probe is a local Unix-domain connect, so it stays cheap and bounded
/// (a short timeout) — this runs before `IpcListener::bind` and must not
/// meaningfully delay it; see the boot-time sync ordering note above.
#[cfg(unix)]
async fn acquire_socket(path: &camino::Utf8Path) -> Result<IpcListener> {
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);

    let endpoint = Endpoint::from_override(path.as_str())
        .with_context(|| format!("invalid socket path: {path}"))?;
    if path.exists() {
        let probe = tokio::time::timeout(PROBE_TIMEOUT, IpcStream::connect(&endpoint)).await;
        match probe {
            Ok(Ok(_stream)) => {
                anyhow::bail!(
                    "another scenery is already running and listening on {path} — \
                     stop it first (`scenery daemon restart` if it's the managed \
                     instance, or `lsof {path}` to find and kill the process holding \
                     the socket) before starting a new one"
                );
            }
            Err(_elapsed) => {
                // The probe timed out. A Unix-domain connect completes as
                // soon as a listener accepts it into its backlog, so this is
                // rare — but "slow" is not "absent", and the one outcome we
                // must never produce is stealing a live daemon's socket.
                // Refusing is recoverable: the operator reads the message.
                // Guessing wrong the other way is the silent corruption this
                // whole function exists to prevent, so fail safe.
                anyhow::bail!(
                    "timed out probing the existing socket at {path} — refusing to \
                     assume it is stale. Another scenery may be running; check \
                     with `lsof {path}` and remove the file only if nothing holds it"
                );
            }
            Ok(Err(e)) if connect_error_is_definitively_stale(&e) => {
                // ECONNREFUSED / ENOENT / etc: nothing is listening. Genuinely stale.
                warn!(path = %path, "removing stale socket file from previous run");
                std::fs::remove_file(path)
                    .with_context(|| format!("failed to remove stale socket: {path}"))?;
            }
            Ok(Err(e)) => {
                // Most commonly EACCES/EPERM: we were not allowed to probe
                // the socket. That does not disprove a live listener (e.g. a
                // daemon running as another user, or a permission change on
                // the socket) — refuse rather than assume stale.
                anyhow::bail!(
                    "the socket at {path} exists but could not be probed due to a \
                     permission error ({e}) — refusing to assume it is stale. If no \
                     daemon actually owns it, fix the socket's permissions or remove \
                     it manually, then retry"
                );
            }
        }
    }

    IpcListener::bind(&endpoint).with_context(|| format!("failed to bind socket at {path}"))
}

/// Classify a socket connect failure as a *definitive* "nobody is
/// listening" signal (safe to reclaim the socket file) versus something
/// ambiguous that must not be reclaimed — see [`acquire_socket`]'s doc
/// comment for the governing rule.
///
/// Only `PermissionDenied` (`EACCES`/`EPERM` — verified on this toolchain to
/// be how both raw errno values surface via `io::Error::kind()`, so no
/// separate `raw_os_error()` match is needed) is treated as ambiguous: being
/// refused permission to even attempt the connection says nothing about
/// whether a listener is present, e.g. a daemon running as another user, or
/// a permission change on the socket. Every other connect error — most
/// commonly `ConnectionRefused` (`ECONNREFUSED`, a stale socket nothing is
/// bound to) or `NotFound` (`ENOENT`) — is treated as definitively stale,
/// matching the original behaviour for all non-permission errors.
#[cfg(unix)]
fn connect_error_is_definitively_stale(e: &std::io::Error) -> bool {
    !matches!(e.kind(), std::io::ErrorKind::PermissionDenied)
}

/// Best-effort: verify and take over a stale `scenery daemon run`
/// process blocking the instance lock and/or the socket. See this
/// function's call site in `run_daemon` and `daemon_takeover`'s module
/// docs for the rules this enforces. Never panics, never blocks longer than
/// the bounded timeouts below, and changes nothing when nothing is
/// blocking us or the holder can't be verified as stale.
fn attempt_daemon_takeover(root_dir: &camino::Utf8Path, endpoint: &Endpoint) {
    use process_probe::ProcessInspector;

    let our_pid = std::process::id();
    let Ok(our_version) = semver::Version::parse(env!("CARGO_PKG_VERSION")) else {
        // Should be unreachable (our own crate version is always valid
        // semver), but never guess about staleness without it.
        return;
    };

    let probe_timeout = std::time::Duration::from_millis(500);
    let (socket_peer, socket_version) = peer_handshake::connect_and_probe(endpoint, probe_timeout);

    // Independent of the socket — see `instance_lock`'s module docs for
    // why a pre-`instance_lock` daemon can hold the socket without this,
    // and a post-`instance_lock` daemon can (in principle) hold this
    // without yet having bound the socket. Acquiring and immediately
    // dropping is a pure probe: the guard releases the flock before this
    // statement ends, well before the real `instance_lock::acquire` call
    // that follows this function's return in `run_daemon`.
    let lock_held_by_other = instance_lock::acquire(root_dir).is_err();

    // Windows: only the server of this user's pipe is ever a candidate; a
    // lock held with no pipe server is left alone (no process scan).
    let candidate_pid = match (socket_peer.pid, lock_held_by_other) {
        (Some(pid), _) => Some(pid),
        #[cfg(unix)]
        (None, true) => daemon_takeover::resolve_unique_daemon_run_pid(
            &process_probe::SystemProcessOps,
            our_pid,
        ),
        #[cfg(windows)]
        (None, true) => None,
        (None, false) => None,
    };

    let Some(pid) = candidate_pid else {
        return; // nothing is blocking us — the normal acquire path proceeds untouched
    };

    let verdict = daemon_takeover::verify_pid(
        &process_probe::SystemProcessOps,
        pid,
        our_pid,
        &our_version,
        socket_version,
    );

    match verdict {
        daemon_takeover::Verdict::Refuse(reason) => {
            warn!(pid, %reason, "daemon takeover: leaving the existing process alone");
        }
        daemon_takeover::Verdict::TakeOver { pid, reason } => {
            info!(
                pid,
                ?reason,
                "daemon takeover: verified stale — taking over"
            );
            let fingerprint = process_probe::SystemProcessOps
                .identity(pid)
                .unwrap_or_default();
            #[cfg(unix)]
            let killer = process_probe::SystemProcessOps;
            #[cfg(windows)]
            let killer = process_probe::PipeStopKiller::new(endpoint.clone());
            let mut io = daemon_takeover_signal::SystemTakeoverIo::new(
                pid,
                fingerprint,
                &process_probe::SystemProcessOps,
                &killer,
            );
            let result = daemon_takeover_signal::execute_takeover(
                &mut io,
                std::time::Duration::from_secs(5),
                std::time::Duration::from_secs(2),
                std::time::Duration::from_millis(200),
            );
            info!(pid, ?result, "daemon takeover: sequence finished");
        }
    }
}

/// Best-effort: react to the socket-watch task (see `socket_watch`'s module
/// docs) noticing that `socket_path` no longer resolves to the inode this
/// daemon bound — i.e. something else has unlinked and rebound it out from
/// under a *running* daemon. Identifies the new holder via a live socket
/// probe, verifies it through the exact same rules `attempt_daemon_takeover`
/// applies at startup, and — only if verified stale — takes it over and
/// rebinds.
///
/// Returns `Some(new_listener)` only after a successful takeover AND a
/// successful rebind; the caller swaps it into the live accept loop. Every
/// other outcome (holder's pid couldn't be learned, verification refused,
/// the takeover didn't actually free the socket, rebind itself failed)
/// returns `None` and is logged loudly at the call site below — never
/// escalated into killing anything further. The blocking pieces (socket
/// connect+probe, signal, bounded sleep) run inside `spawn_blocking`,
/// matching this crate's documented spawn_blocking discipline; only the
/// final rebind (`acquire_socket`, tokio-native) runs on the executor.
#[cfg(unix)]
async fn attempt_socket_rebind_takeover(
    socket_path: &camino::Utf8Path,
    endpoint: &Endpoint,
) -> Option<IpcListener> {
    let our_pid = std::process::id();
    let Ok(our_version) = semver::Version::parse(env!("CARGO_PKG_VERSION")) else {
        return None;
    };

    let probe_endpoint = endpoint.clone();
    let (verdict, result) = tokio::task::spawn_blocking(move || {
        let probe_timeout = std::time::Duration::from_millis(500);
        let (socket_peer, socket_version) =
            peer_handshake::connect_and_probe(&probe_endpoint, probe_timeout);

        let Some(pid) = socket_peer.pid else {
            return (
                daemon_takeover::Verdict::Refuse(
                    "socket watch: path's identity changed but the new holder's pid \
                     could not be learned via SO_PEERCRED/LOCAL_PEERPID — refusing"
                        .to_string(),
                ),
                None,
            );
        };

        daemon_takeover::decide_and_signal_takeover(
            &process_probe::SystemProcessOps,
            pid,
            our_pid,
            &our_version,
            socket_version,
            |pid, argv| {
                let mut io = daemon_takeover_signal::SystemTakeoverIo::new(
                    pid,
                    argv,
                    &process_probe::SystemProcessOps,
                    &process_probe::SystemProcessOps,
                );
                daemon_takeover_signal::execute_takeover(
                    &mut io,
                    std::time::Duration::from_secs(5),
                    std::time::Duration::from_secs(2),
                    std::time::Duration::from_millis(200),
                )
            },
        )
    })
    .await
    .unwrap_or((
        daemon_takeover::Verdict::Refuse("socket watch: background task panicked".to_string()),
        None,
    ));

    match (verdict, result) {
        (daemon_takeover::Verdict::Refuse(reason), _) => {
            warn!(%reason, "socket watch: thief detected but refusing to take over");
            None
        }
        (daemon_takeover::Verdict::TakeOver { pid, reason }, Some(takeover_result)) => {
            let freed = matches!(
                takeover_result,
                daemon_takeover_signal::TakeoverResult::AcquiredAfterTerm
                    | daemon_takeover_signal::TakeoverResult::AcquiredAfterKill
            );
            if !freed {
                warn!(
                    pid,
                    ?reason,
                    ?takeover_result,
                    "socket watch: takeover did not free the socket — leaving it alone"
                );
                return None;
            }
            info!(
                pid,
                ?reason,
                ?takeover_result,
                "socket watch: took over the process holding our socket — rebinding"
            );
            match acquire_socket(socket_path).await {
                // `IpcListener::bind` already made the rebound socket owner-only.
                Ok(new_listener) => Some(new_listener),
                Err(e) => {
                    warn!(
                        error = %e,
                        path = %socket_path,
                        "socket watch: took over the stale holder but failed to rebind \
                         — will retry on the next watch tick"
                    );
                    None
                }
            }
        }
        (daemon_takeover::Verdict::TakeOver { pid, .. }, None) => {
            // Structurally unreachable — `decide_and_signal_takeover` always
            // returns `Some` for a `TakeOver` verdict — but handled rather
            // than unwrapped, per this crate's no-panics-in-glue-code rule.
            warn!(
                pid,
                "socket watch: takeover decided but produced no result — leaving the socket alone"
            );
            None
        }
    }
}

/// One tick of the token refresh loop.
///
/// Called from `spawn_blocking` — issues synchronous SQLite and HTTP I/O.
///
/// Steps:
/// 1. Load all rows from `auth_tokens`.
/// 2. For each row whose `access_token` expires within 5 minutes, call
///    `AuthClient::refresh` using the stored `refresh_token`.
/// 3. On success, overwrite the row with the new tokens and log INFO.
/// 4. On failure, log WARN and continue to the next row (do not panic).
///
/// This function is exposed as `pub` so tests can drive a single tick
/// without running the full 60-second loop.
pub fn refresh_one_tick(state: &AppState, registry_url: &str) -> Result<()> {
    refresh_tick(state, registry_url).map(|_| ())
}

/// [`refresh_one_tick`] that also reports the access token the daemon holds
/// for `registry_url` after the tick: the rotated token, or the stored one
/// when it did not need refreshing. `None` when there is no session, the
/// refresh failed, or the user was revoked, so callers never act on a token
/// that is known bad.
pub(crate) fn refresh_tick(state: &AppState, registry_url: &str) -> Result<Option<String>> {
    let mut current: Option<String> = None;
    let mut rows =
        load_all_tokens(state).context("refresh_one_tick: failed to load auth_tokens")?;
    use_unsaved_rotations(state, &mut rows);

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    for row in rows {
        let is_primary = row.registry_url == registry_url;
        if !AuthClient::needs_refresh(&row.access_token) {
            if is_primary {
                current = Some(row.access_token.clone());
            }
            continue;
        }

        // Honor backoff: if a prior 401 set a future next_refresh_attempt_at,
        // skip this row until that timestamp passes. Without this guard the
        // 60-second loop would hammer a known-bad refresh token forever
        // (the bug that prompted this change — 126 consecutive 401s in
        // one hour seen in backend logs).
        if let Some(next_at) = row.next_refresh_attempt_at {
            if next_at > now_unix {
                let secs_left = next_at - now_unix;
                tracing::debug!(
                    registry_url = %row.registry_url,
                    refresh_failures = row.refresh_failures,
                    secs_until_retry = secs_left,
                    "skipping refresh — in backoff window after persistent auth failure"
                );
                continue;
            }
        }

        tracing::debug!(
            registry_url = %row.registry_url,
            "token near expiry — attempting refresh"
        );

        let client = AuthClient::new(&row.registry_url);
        match client.refresh_detailed(&row.refresh_token) {
            Ok(new_tokens) => {
                // save_tokens clears the backoff counters on success.
                match save_tokens(
                    state,
                    &row.registry_url,
                    &new_tokens.access_token,
                    &new_tokens.refresh_token,
                ) {
                    Ok(()) => {
                        unsaved_rotations().remove(&unsaved_key(state, &row.registry_url));
                        info!(
                            registry_url = %row.registry_url,
                            "refresh_one_tick: token rotated successfully"
                        );
                        if is_primary {
                            current = Some(new_tokens.access_token.clone());
                        }
                    }
                    // The keychain would not take the rotated tokens (the old
                    // refresh token is now spent): keep them here, keep
                    // working with them, and retry the save every tick.
                    Err(e) if scenery_core::auth::is_keychain_save_failed(&e) => {
                        let held = UnsavedRotation {
                            access_token: new_tokens.access_token.clone(),
                            refresh_token: new_tokens.refresh_token.clone(),
                            row_saved_at: scenery_core::auth::sign_in_saved_at(
                                state,
                                &row.registry_url,
                            )
                            .ok()
                            .flatten(),
                        };
                        let first = unsaved_rotations()
                            .insert(unsaved_key(state, &row.registry_url), held)
                            .is_none();
                        if first {
                            warn!(
                                registry_url = %row.registry_url,
                                "refresh_one_tick: could not save the rotated sign-in to the \
                                 keychain; using it from memory and retrying the save"
                            );
                        }
                        if is_primary {
                            current = Some(new_tokens.access_token.clone());
                        }
                    }
                    Err(e) => {
                        warn!(
                            error = %e,
                            registry_url = %row.registry_url,
                            "refresh_one_tick: failed to save rotated token"
                        );
                    }
                }
            }
            Err(err) if err.is_user_revoked() => {
                // Terminal: the user was deleted/revoked. Clear the session
                // once; with the token rows gone every later tick is a no-op,
                // so the refresh loop is effectively stopped until a re-pair
                // stores new tokens.
                let cleared = scenery_core::auth::handle_user_revoked(state, &row.registry_url);
                managed_paths::tracked::reconcile(state);
                match cleared {
                    Ok(true) => warn!(
                        registry_url = %row.registry_url,
                        "refresh_one_tick: your Scenery account was removed or revoked by \
                         an admin — session cleared. Run `scenery auth pair` to re-pair."
                    ),
                    Ok(false) => {}
                    Err(e) => warn!(
                        error = %e,
                        registry_url = %row.registry_url,
                        "refresh_one_tick: failed to clear the revoked session"
                    ),
                }
            }
            Err(err) => {
                let (status_label, backoff) =
                    classify_refresh_failure(&err, row.rejection_streak());
                let next_attempt_at = backoff.map(|secs| now_unix + secs as i64);
                if err.is_auth_failure() {
                    warn!(
                        registry_url = %row.registry_url,
                        rejections = row.rejection_streak() + 1,
                        backoff_secs = backoff.unwrap_or(0),
                        "refresh_one_tick: refresh token rejected — user must re-login \
                         (scenery auth login && scenery daemon restart)"
                    );
                } else {
                    warn!(
                        error = %err,
                        registry_url = %row.registry_url,
                        "refresh_one_tick: token refresh HTTP call failed"
                    );
                }
                if let Err(e) =
                    record_refresh_failure(state, &row.registry_url, status_label, next_attempt_at)
                {
                    warn!(
                        error = %e,
                        registry_url = %row.registry_url,
                        "refresh_one_tick: failed to record refresh failure state"
                    );
                }
            }
        }
    }

    Ok(current)
}

/// Rotated tokens the keychain would not take, held by the refresh loop
/// until a later tick saves them (the SSE client reads them too, see
/// [`unsaved_access_token`]). `row_saved_at` is the
/// `auth_tokens.saved_at` when the save failed: a failed save changes no
/// row, so a different value (or no row) means a sign-out or a newer
/// sign-in happened since, and these tokens are dropped.
#[derive(Clone)]
struct UnsavedRotation {
    access_token: String,
    refresh_token: String,
    row_saved_at: Option<String>,
}

type UnsavedRotations = std::collections::HashMap<(String, String), UnsavedRotation>;

fn unsaved_rotations() -> std::sync::MutexGuard<'static, UnsavedRotations> {
    static HELD: std::sync::OnceLock<std::sync::Mutex<UnsavedRotations>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn unsaved_key(state: &AppState, registry_url: &str) -> (String, String) {
    (state.db_path.to_string(), registry_url.to_string())
}

/// The access token of a rotation still held for `registry_url` because the
/// keychain would not take it. Read only: `None` when there is none or it no
/// longer belongs to the stored sign-in.
pub(crate) fn unsaved_access_token(state: &AppState, registry_url: &str) -> Option<String> {
    let held = unsaved_rotations()
        .get(&unsaved_key(state, registry_url))
        .cloned()?;
    let row_saved_at = scenery_core::auth::sign_in_saved_at(state, registry_url).ok()??;
    (held.row_saved_at.as_deref() == Some(row_saved_at.as_str())).then_some(held.access_token)
}

/// Retry saving every rotation this daemon holds for `state`, and make
/// `rows` use the held tokens (adding a row the store could not load, e.g.
/// while the keychain is locked) so the tick refreshes and reports from
/// them.
fn use_unsaved_rotations(state: &AppState, rows: &mut Vec<StoredTokens>) {
    let db = state.db_path.to_string();
    let urls: Vec<String> = unsaved_rotations()
        .keys()
        .filter(|(d, _)| *d == db)
        .map(|(_, u)| u.clone())
        .collect();
    for url in urls {
        let key = unsaved_key(state, &url);
        let Ok(row_saved_at) = scenery_core::auth::sign_in_saved_at(state, &url) else {
            continue; // the database could not be read: try next tick
        };
        let Some(held) = unsaved_rotations().get(&key).cloned() else {
            continue;
        };
        if row_saved_at.is_none() || row_saved_at != held.row_saved_at {
            // Signed out, or signed in again, since: drop them.
            unsaved_rotations().remove(&key);
            continue;
        }
        if save_tokens(state, &url, &held.access_token, &held.refresh_token).is_ok() {
            unsaved_rotations().remove(&key);
            info!(
                registry_url = %url,
                "refresh_one_tick: saved the rotated sign-in to the keychain"
            );
        }
        match rows.iter_mut().find(|r| r.registry_url == url) {
            Some(r) => {
                r.access_token = held.access_token;
                r.refresh_token = held.refresh_token;
            }
            None => rows.push(StoredTokens {
                access_token: held.access_token,
                refresh_token: held.refresh_token,
                registry_url: url,
                refresh_failures: 0,
                next_refresh_attempt_at: None,
                last_refresh_status: None,
            }),
        }
    }
}

/// Decide the next backoff window and the status label to persist for a
/// refresh attempt that did not succeed. Transport errors keep the normal
/// 60-second cadence (no backoff window applied); auth failures escalate
/// exponentially up to a 1-hour ceiling.
fn classify_refresh_failure(
    err: &scenery_core::auth::RefreshError,
    prior_rejections: u32,
) -> (&'static str, Option<u64>) {
    use scenery_core::auth::RefreshError;
    match err {
        RefreshError::AuthFailed { .. } => {
            // Exponential: 60s → 2m → 4m → 8m → 16m → 32m → 60m (capped).
            // The first failure waits 60s — enough to absorb a flaky token
            // rotation race — but rapid consecutive 401s walk the daemon
            // up to 1-hour intervals so a permanently-dead refresh token
            // doesn't generate 60 attempts/hour against the registry.
            let next = prior_rejections.saturating_add(1).min(7);
            let secs = 60u64.saturating_mul(1u64 << next.saturating_sub(1));
            (
                scenery_core::auth::REFRESH_STATUS_REJECTED,
                Some(secs.min(3600)),
            )
        }
        RefreshError::ServerError { .. } => ("server_error", None),
        RefreshError::Transport { .. } => ("transport_error", None),
        RefreshError::Decode(_) => ("decode_error", None),
    }
}

// ── RUN2: Device registration + sync startup ─────────────────────────────────

/// The sync subsystem as last started by [`SyncController::ensure_started`]:
/// its reconciler handle, its event-channel sender, an abort handle for the
/// separately-spawned SSE-client task, and the LIVE credential fingerprint —
/// `device_id` (fixed at start) plus the SSE client's *current* access token
/// (tracked live, not just what it started with) — so a later call can tell
/// whether the credentials this connection is actually using right now are
/// still current.
struct RunningSync {
    reconciler: sync::ReconcilerHandle,
    event_tx: mpsc::Sender<SyncEvent>,
    /// Abort handle for the spawned `sse_client::run` task. Aborting this
    /// (alongside `reconciler.abort()`) is how `ensure_started` tears down a
    /// stale connection before starting a fresh one with new credentials.
    sse_abort: tokio::task::AbortHandle,
    /// `device_id` this subsystem was started with, for the fingerprint
    /// comparison below — captured once and compared as-is against a fresh
    /// read of `sync_state["device_id"]` on each `ensure_started` call,
    /// which is exactly what is needed to detect a changed value regardless
    /// of when it changed. This field is NOT what the running SSE task
    /// itself uses for its own reconnect attempts after the initial
    /// connect — `sse_client::run` re-reads `sync_state["device_id"]`
    /// directly on every retry, so a `device_id` written by `auth
    /// pair`/`auth login` while this subsystem is already running (the
    /// normal case: pairing again does not require the daemon to be down)
    /// is picked up even before `ensure_started` gets a chance to tear this
    /// task down and replace it.
    device_id: String,
    /// The SSE client's *current* access token — the same
    /// `Arc<tokio::sync::RwLock<String>>` handed to the running task via
    /// `sync::SyncConfig::live_token`. Seeded with the token used to start
    /// the connection, then overwritten in place by
    /// `sse_client`'s internal `try_refresh_token` on every successful
    /// 401-triggered refresh. Reading this (rather than a value captured
    /// once at spawn) is what makes `ensure_started` compare against the
    /// token the connection is ACTUALLY using now — fixing a bug where a
    /// silent internal refresh left the on-disk token ahead of a
    /// spawn-frozen fingerprint, causing the next legitimate
    /// `auth login`/`auth pair` call to see a spurious mismatch and restart
    /// an already-healthy connection.
    live_token: Arc<tokio::sync::RwLock<String>>,
    /// `true` while the SSE client currently has a live connection to
    /// `/api/sync/events` — `false` from spawn until the first successful
    /// connect, and `false` again for the gap between any disconnect and the
    /// next reconnect. `ensure_started` waits on this (bounded) to answer
    /// "is sync genuinely running", rather than treating "the task was
    /// spawned" as equivalent to "sync is active" (see that function's doc
    /// comment for the bug this fixes).
    connected_rx: tokio::sync::watch::Receiver<bool>,
}

/// Runtime-controllable handle to the SSE sync subsystem.
///
/// At daemon boot we frequently have no auth token yet: the user runs
/// `scenery auth login` / `auth pair` *after* the daemon is already up.
/// Without this controller, picking up the new credentials required a full
/// daemon restart — until then device registration never happened and the SSE
/// feed delivered nothing (no governed skills/MCP reached the machine).
///
/// The CLI calls the `auth/reload` JSON-RPC method after saving tokens, which
/// invokes [`SyncController::ensure_started`].
///
/// **Credential-aware, not blindly idempotent.** If sync is already running
/// *and* was started with the same `(access_token, device_id)` still on disk,
/// the call is a cheap no-op. But if the on-disk credentials have changed
/// since sync was started — e.g. the daemon's SSE connection went stale
/// (expired token) and the user ran `auth pair`/`auth login`/`auth token` to
/// fix it, writing a fresh access token (and possibly a new device_id) —
/// `ensure_started` tears down the stale SSE-client and reconciler tasks and
/// starts fresh ones with the current credentials. Without this, a daemon
/// whose SSE loop was already up would keep looping forever on the *old*
/// captured token (only refreshable via its own stale refresh_token on a
/// 401), silently ignoring the new tokens the user just supplied — matching
/// the "needs re-auth" portal badge that only `scenery daemon restart`
/// used to clear. It is still safe to call from every auth path and on every
/// invocation: unchanged credentials remain a no-op, so a healthy connection
/// is never thrashed.
pub struct SyncController {
    registry_url: String,
    state: Arc<AppState>,
    list_changed_tx: broadcast::Sender<()>,
    backend_registry: Arc<BackendRegistry>,
    pusher: Option<Arc<managed_paths::ManagedPathsPusher>>,
    /// The currently running sync subsystem, or `None` if sync has not
    /// started yet (or was torn down because credentials vanished). The mutex
    /// also serializes concurrent `ensure_started` callers.
    handle: tokio::sync::Mutex<Option<RunningSync>>,
    /// The access token for `registry_url` the daemon already holds in
    /// memory, set by the refresh loop after a tick that read the token store
    /// successfully. The background start-retry (see `sync_retry`) prefers it
    /// over re-reading the token store, because on macOS every read of a
    /// keychain item the user has not approved can raise an ACL prompt.
    /// Cleared when the session is revoked or a refresh fails.
    token_hint: std::sync::Mutex<Option<String>>,
    /// What to do when a sign-in starts sync: set once by `run_daemon` (see
    /// [`SyncController::set_signed_in_hook`]). Unset in most tests, so a
    /// test controller never writes into HOME.
    signed_in_hook: std::sync::OnceLock<SignedInHook>,
    /// The shared `RegistryClient` (audit, ratings, stats): set once by
    /// `run_daemon` so sign-out can drop its bearer at once.
    shared_registry: std::sync::OnceLock<Arc<RegistryClient>>,
}

/// The adoption alert `run_daemon` owns, and the kick that wakes the
/// AI-client wire loop.
/// Record this daemon's version in `state.db` (`meta.daemon_version`) so
/// `scenery status` can tell an older daemon from this one. One small write
/// to a database the daemon already writes at start; a failure is logged.
pub(crate) fn record_daemon_version(state: &AppState) {
    if let Err(e) = state.record_daemon_version(scenery_core::http::RUNNER_VERSION) {
        warn!(error = %e, "startup: could not record the daemon version");
    }
}

/// Best effort, on a blocking thread: cache who just signed in
/// ([`scenery_core::auth::refresh_identity`]). Never delays the sign-in; a
/// failure leaves the cached identity cleared and is logged.
pub(crate) fn spawn_identity_refresh(
    state: AppState,
    registry_url: String,
    access_token: String,
) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        match scenery_core::auth::refresh_identity(&state, &registry_url, &access_token) {
            Ok(_) => info!("sign-in: identity cached for scenery status"),
            Err(e) => warn!(error = %format!("{e:#}"), "sign-in: identity not cached"),
        }
    })
}

struct SignedInHook {
    alert: managed_paths::PendingAlert,
    wire_kick: Arc<Notify>,
}

impl SyncController {
    pub(crate) fn new(
        registry_url: String,
        state: Arc<AppState>,
        list_changed_tx: broadcast::Sender<()>,
        backend_registry: Arc<BackendRegistry>,
        pusher: Option<Arc<managed_paths::ManagedPathsPusher>>,
    ) -> Self {
        Self {
            registry_url,
            state,
            list_changed_tx,
            backend_registry,
            pusher,
            handle: tokio::sync::Mutex::new(None),
            token_hint: std::sync::Mutex::new(None),
            signed_in_hook: std::sync::OnceLock::new(),
            shared_registry: std::sync::OnceLock::new(),
        }
    }

    /// Hand over the daemon's shared `RegistryClient`. Set once.
    pub(crate) fn set_shared_registry(&self, registry: Arc<RegistryClient>) {
        let _ = self.shared_registry.set(registry);
    }

    /// Whether `auth_tokens` has a row for this registry, by a plain SQLite
    /// query (no keychain). `None` when the database cannot be read.
    pub(crate) fn session_row_exists(&self) -> Option<bool> {
        rusqlite::Connection::open(&self.state.db_path)
            .and_then(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM auth_tokens WHERE registry_url = ?1",
                    [&self.registry_url],
                    |r| r.get::<_, i64>(0),
                )
            })
            .ok()
            .map(|n| n > 0)
    }

    /// Forget every credential the daemon holds in memory.
    pub(crate) fn drop_session_memory(&self) {
        self.note_token(None);
        if let Some(r) = self.shared_registry.get() {
            r.clear_auth();
        }
    }

    /// Run [`managed_paths::signed_in_setup`] (with `alert`) and wake the
    /// wire loop (`wire_kick`) every time a sign-in starts sync. Set once.
    pub(crate) fn set_signed_in_hook(
        &self,
        alert: managed_paths::PendingAlert,
        wire_kick: Arc<Notify>,
    ) {
        let _ = self.signed_in_hook.set(SignedInHook { alert, wire_kick });
    }

    /// Called whenever device registration succeeded and sync was spawned:
    /// the one point every sign-in path passes through (`auth/reload`, Claude
    /// Code `/mcp` Authenticate, the `scenery_login` hook, the background
    /// start retry). A daemon that started never paired did no start-up file
    /// work, so it runs now; `signed_in_setup` runs at most once per process.
    fn on_signed_in(&self) {
        let Some(hook) = self.signed_in_hook.get() else {
            return;
        };
        tokio::spawn(managed_paths::signed_in_setup(
            Arc::clone(&self.state),
            self.registry_url.clone(),
            Arc::clone(&hook.alert),
        ));
        hook.wire_kick.notify_one();
    }

    /// (Re)start the sync subsystem if it isn't already running with the
    /// current on-disk credentials: register the device (if not already
    /// registered) and spin up the SSE client + reconciler.
    ///
    /// Credential-aware: if sync is already running with the same `(access
    /// token, device_id)` still on disk, this is a cheap no-op. If it's
    /// running but those credentials have since changed (a fresh `auth
    /// login`/`auth pair`/`auth token` wrote new ones — see the struct doc
    /// comment) — or vanished — the stale SSE-client and reconciler tasks are
    /// aborted first, and this falls through to the same start path used when
    /// nothing was running.
    ///
    /// Returns `true` once sync is genuinely running after the call — the
    /// SSE client has an actual live connection to `/api/sync/events`, not
    /// merely "the task was spawned" (see [`wait_for_connected`] and
    /// [`RunningSync::connected_rx`]). Returns `false` when there is still no
    /// usable auth token, device registration failed, or the SSE connection
    /// didn't come up within [`SSE_CONNECT_CONFIRM_TIMEOUT`] — the daemon
    /// keeps running and retrying in the background regardless, so a later
    /// `ensure_started` (or the connection simply catching up on its own)
    /// can still succeed.
    ///
    /// **Why "spawned" isn't "active".** Spawning the SSE-client and
    /// reconciler tasks (`try_start_sync` / `sync::run`) can never itself
    /// fail — `tokio::spawn` always succeeds — so treating `try_start_sync`'s
    /// `Some(..)` as proof of a working connection made `auth/reload` report
    /// `sync_active: true` (or blindly assume an unchanged-fingerprint
    /// connection was still healthy) even when the connection had not
    /// actually come up yet, or had since dropped. That produced exactly the
    /// inverse-looking bug this fixes: a live sales-demo `scenery auth
    /// pair` printed "the daemon could not start syncing yet" — false —
    /// because the (correct) credential-change restart this same call
    /// triggered was sampled for "active" before its freshly-spawned SSE
    /// task had actually connected; the daemon log showed the connection
    /// succeed a few milliseconds later, after the RPC response had already
    /// gone out. Waiting here on the connection's own live state (bounded, so
    /// a genuine failure — bad credentials, unreachable registry — still gets
    /// reported within the CLI's 15 s `auth/reload` read timeout) closes that
    /// gap in both directions.
    pub(crate) async fn ensure_started(&self) -> bool {
        // Signed out (no session row for this registry): forget the
        // in-memory token and the shared client's bearer, so neither this
        // start nor the background retry can bring sync back. A plain
        // SQLite check, no keychain read. An unreadable database keeps
        // them.
        if self.session_row_exists() == Some(false) {
            self.drop_session_memory();
        }
        let mut guard = self.handle.lock().await;

        if let Some(running) = guard.as_ref() {
            let current = current_credential_fingerprint(&self.registry_url, &self.state);
            // Read the SSE client's LIVE token rather than a value frozen at
            // spawn time — see `RunningSync::live_token`'s doc comment. This
            // is what stops a silent internal 401-refresh from looking like
            // a credential change on the next `ensure_started` call.
            let running_token = running.live_token.read().await.clone();
            let running_fingerprint = (running_token, running.device_id.clone());
            if current.as_ref() == Some(&running_fingerprint) {
                // Already running with exactly the credentials still on disk
                // — nothing to restart. That is not the same guarantee as
                // "connected right now" (the existing task could be
                // mid-backoff after a drop), so confirm live state instead of
                // assuming success — this is what keeps a healthy connection
                // from being thrashed on every `auth/reload` call while still
                // answering honestly.
                let mut rx = running.connected_rx.clone();
                drop(guard);
                return wait_for_connected(&mut rx).await;
            }

            info!(
                registry_url = %self.registry_url,
                "sync: on-disk credentials changed since sync subsystem started — \
                 restarting SSE client + reconciler with current credentials"
            );
            running.sse_abort.abort();
            running.reconciler.abort();
            *guard = None;
        }

        self.start_locked(guard, None).await
    }

    /// Start sync from scratch while holding the `handle` lock: register the
    /// device, spawn the SSE client + reconciler, and wait (bounded) for the
    /// connection. `token_hint`, when given, is used instead of reading the
    /// token store.
    async fn start_locked(
        &self,
        mut guard: tokio::sync::MutexGuard<'_, Option<RunningSync>>,
        token_hint: Option<String>,
    ) -> bool {
        let started = try_start_sync(
            &self.registry_url,
            Arc::clone(&self.state),
            self.list_changed_tx.clone(),
            Arc::clone(&self.backend_registry),
            self.pusher.clone(),
            token_hint,
        )
        .await;
        let mut connected_rx = started.as_ref().map(|r| r.connected_rx.clone());
        let signed_in = started.is_some();
        *guard = started;
        drop(guard);
        if signed_in {
            self.on_signed_in();
        }

        match connected_rx.as_mut() {
            Some(rx) => wait_for_connected(rx).await,
            // No token, or device registration failed — nothing was spawned,
            // so there is no connection to wait for.
            None => false,
        }
    }

    /// Return a clone of the reconciler's event-channel sender, if the sync
    /// subsystem has started. `None` before the device is paired (no auth
    /// token yet) — callers should skip whatever they wanted to feed in.
    pub(crate) async fn event_sender(&self) -> Option<mpsc::Sender<SyncEvent>> {
        self.handle
            .lock()
            .await
            .as_ref()
            .map(|running| running.event_tx.clone())
    }
}

/// Upper bound on how long [`SyncController::ensure_started`] waits for a
/// (re)started SSE connection to actually come up before reporting
/// `sync_active: false`.
///
/// Chosen to leave headroom inside the CLI's 15 s `auth/reload` read timeout
/// (`daemon_auth_reload` in `scenery-cli/src/main.rs`) alongside
/// `register_device`'s own network round trip and RPC framing/socket
/// overhead — a real connect is typically well under a second (the demo
/// reproduction that motivated this connected 32 ms after being spawned);
/// this budget is generous slack for a slow network, not the expected case.
const SSE_CONNECT_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Wait up to [`SSE_CONNECT_CONFIRM_TIMEOUT`] for `rx` to report a live SSE
/// connection, returning whether one was observed within the budget.
///
/// `watch::Receiver::wait_for` re-checks the *current* value first, so this
/// returns immediately (no wait at all) if the connection is already up —
/// the common case for an established, credential-unchanged connection. On
/// timeout the underlying SSE-client task is left running and retrying: this
/// only affects what `ensure_started` reports for *this* call, matching its
/// existing "the daemon keeps running and a later call can succeed" contract.
async fn wait_for_connected(rx: &mut tokio::sync::watch::Receiver<bool>) -> bool {
    matches!(
        tokio::time::timeout(
            SSE_CONNECT_CONFIRM_TIMEOUT,
            rx.wait_for(|&connected| connected)
        )
        .await,
        Ok(Ok(_))
    )
}

/// Read the `(access_token, device_id)` currently on disk for `registry_url`,
/// or `None` if either half is missing (no token saved yet, or the device
/// hasn't completed registration yet — no `sync_state["device_id"]` row).
///
/// This is the "on-disk fingerprint" [`SyncController::ensure_started`]
/// compares against the running sync subsystem's LIVE fingerprint — its
/// `device_id` plus the SSE client's *current* access token, kept current
/// across the client's own internal refreshes rather than frozen at spawn
/// time (see `RunningSync::live_token`) — to decide whether credentials have
/// changed since. It is safe to call
/// on every `ensure_started` invocation: `ensure_started` is only ever called
/// right after a genuine user-initiated auth action (CLI `auth/reload`, or
/// the `scenery_login` MCP tool's `notify_tokens_saved` hook) — never by
/// the SSE client's own internal 401-triggered background token refresh
/// (which calls `save_tokens` directly, bypassing this hook) — so there is no
/// risk of a routine background refresh spuriously tripping this comparison
/// and restarting a healthy connection.
fn current_credential_fingerprint(
    registry_url: &str,
    state: &AppState,
) -> Option<(String, String)> {
    let token = load_all_tokens(state)
        .ok()?
        .into_iter()
        .find(|r| r.registry_url == registry_url)?
        .access_token;
    let device_id = state.get_sync_state("device_id").ok().flatten()?;
    Some((token, device_id))
}

/// Register this device with the backend and start the SSE sync subsystem.
///
/// Returns `None` if no auth token is available or registration fails.
/// The daemon continues to operate without sync in that case. On success, the
/// returned [`RunningSync`] carries the `(access_token, device_id)`
/// fingerprint sync was started with, for later comparison by
/// [`SyncController::ensure_started`].
async fn try_start_sync(
    registry_url: &str,
    state: Arc<AppState>,
    list_changed_tx: broadcast::Sender<()>,
    backend_registry: Arc<BackendRegistry>,
    pusher: Option<Arc<managed_paths::ManagedPathsPusher>>,
    token_hint: Option<String>,
) -> Option<RunningSync> {
    // M3: never sync against a registry other than the one this device was
    // paired with.
    if !registry_origin_matches(&state, registry_url) {
        return None;
    }
    // Use the in-memory token when the caller has one (no token-store read);
    // otherwise do exactly one read of the token store.
    let token = match token_hint {
        Some(t) => Some(t),
        None => match scenery_core::auth::load_tokens(&state, registry_url) {
            Ok(row) => row.map(|r| r.access_token),
            Err(e) => {
                warn!(error = %e, "sync: failed to load auth tokens");
                return None;
            }
        },
    };

    let token = match token {
        Some(t) => t,
        None => {
            info!("sync: no auth token for {registry_url} — skipping device registration");
            return None;
        }
    };

    // Register device (or confirm existing registration).
    let device_id = match register_device(registry_url, &token, Arc::clone(&state)).await {
        Ok(id) => id,
        Err(e) => {
            warn!(error = %e, "sync: device registration failed — skipping SSE sync");
            return None;
        }
    };

    // Retrieve the last SSE event ID for resume.
    let last_event_id = state.get_sync_state("last_event_id").ok().flatten();

    // The SSE client's live-token handle: seeded with the token used to
    // start it, then kept current by its own internal 401-refresh (see
    // `sync::SyncConfig::live_token`'s doc comment). Cloned into
    // `RunningSync` below so `ensure_started` reads the connection's actual
    // current token rather than a value frozen at spawn time.
    let live_token = Arc::new(tokio::sync::RwLock::new(token.clone()));

    let sync_config = sync::SyncConfig {
        registry_url: registry_url.to_string(),
        token,
        device_id: device_id.clone(),
        last_event_id,
        pusher,
        live_token: Arc::clone(&live_token),
    };

    match sync::run(sync_config, state, list_changed_tx, backend_registry) {
        Ok((reconciler, event_tx, sse_abort, connected_rx)) => Some(RunningSync {
            reconciler,
            event_tx,
            sse_abort,
            device_id,
            live_token,
            connected_rx,
        }),
        Err(e) => {
            warn!(error = %e, "sync: failed to start sync subsystem");
            None
        }
    }
}

/// Register this device with the backend, on every daemon start.
///
/// Calls `POST /api/devices/register` with a stable device UUID and system
/// info.  The backend returns a `device_id` which we persist in `sync_state`.
///
/// A `device_id` cached from a previous run is a FALLBACK for when the call
/// fails — never a reason to skip the call. `POST /devices/register` is
/// idempotent on `device_uuid`, and its existing-device branch is what
/// refreshes the backend's view of this machine's `agent_version` and
/// `hostname`. Returning early on a cached id (as this did until 1.0.90)
/// froze `agent_version` at whatever version first paired the device: a box
/// upgraded six releases still advertised its original version, and the
/// portal's per-device agent column — a fleet-governance surface IT reads to
/// know what is actually deployed — silently went stale. Liveness kept
/// updating from the SSE connect, so nothing looked broken.
///
/// On success, returns the `device_id` to use for SSE connections.
///
/// Device-revocation-v2: if this device was revoked (`device_revoked_at` set
/// in `sync_state` by [`AppState::mark_device_revoked`]), this refuses to
/// even attempt a network call — it must never auto-generate a fresh
/// `device_uuid` and silently register it on its own. That would resurrect
/// access through an unattended daemon restart rather than the deliberate
/// `scenery auth pair` the revocation model requires (revocation-model-
/// decisions, 2026-10-06: "every device, new or existing, must get in only
/// through the pairing flow with a logged-in user"). Only `auth pair` clears
/// `device_revoked_at` (see its implementation), so this stays a no-op until
/// the user deliberately re-pairs.
async fn register_device(registry_url: &str, token: &str, state: Arc<AppState>) -> Result<String> {
    if state.get_sync_state("device_revoked_at")?.is_some() {
        anyhow::bail!(
            "this device was revoked by an admin — run `scenery auth pair` \
             to re-pair as a new device"
        );
    }

    // Retrieve or generate a stable device UUID.
    let device_uuid = match state.get_sync_state("device_uuid")? {
        Some(u) => u,
        None => {
            let new_uuid = uuid::Uuid::new_v4().to_string();
            state.set_sync_state("device_uuid", &new_uuid)?;
            new_uuid
        }
    };

    let cached_id = state.get_sync_state("device_id")?;

    match register_with_backend(registry_url, token, &device_uuid, Arc::clone(&state)).await {
        Ok(id) => Ok(id),
        // A device-revoked 403 already cleared device_uuid/device_id and
        // stamped device_revoked_at inside register_with_backend — the
        // cached_id above is now for a dead identity, so never fall back
        // to it here (unlike the generic "registry unreachable" case
        // below).
        Err(e) if e.downcast_ref::<DeviceRevokedError>().is_some() => Err(e),
        // A registry that is down, unreachable, or holding an expired token
        // must not stop an already-registered daemon from booting — it still
        // has work to do offline. Only a device that has never registered has
        // nothing to fall back to.
        Err(e) => match cached_id {
            Some(id) => {
                warn!(error = %e, device_id = %id, "device re-registration failed; continuing with cached device_id");
                Ok(id)
            }
            None => Err(e),
        },
    }
}

/// Marker error distinguishing "the backend told us this device is
/// revoked" from an ordinary network/registry failure — downcast-matched in
/// [`register_device`] so it never falls back to a cached `device_id` for
/// an identity the backend will never accept again.
#[derive(Debug)]
struct DeviceRevokedError;

impl std::fmt::Display for DeviceRevokedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "device revoked by admin")
    }
}

impl std::error::Error for DeviceRevokedError {}

/// The network half of [`register_device`]: one `POST /api/devices/register`
/// round trip, persisting the returned `device_id`.
async fn register_with_backend(
    registry_url: &str,
    token: &str,
    device_uuid: &str,
    state: Arc<AppState>,
) -> Result<String> {
    let url = format!(
        "{}/api/devices/register",
        registry_url.trim_end_matches('/')
    );

    let hostname = scenery_core::scan_identity::hostname();
    // Linking key for runnerless scans. May spawn `ioreg` once (waited on);
    // registration runs once per daemon start, so no idle cost.
    let scan_identity = scenery_core::scan_identity::derive().hash;

    let payload = serde_json::json!({
        "device_uuid": device_uuid,
        "hostname": hostname,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "agent_version": env!("CARGO_PKG_VERSION"),
        "scan_identity": scan_identity,
    });

    let client = scenery_core::http::async_client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("failed to build HTTP client for device registration")?;

    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(&payload)
        .send_tracked()
        .await
        .with_context(|| format!("device registration HTTP call failed to {url}"))?;

    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::bail!("device registration returned 401 — token expired");
    }

    if resp.status() == reqwest::StatusCode::FORBIDDEN {
        let body = resp.text().await.unwrap_or_default();
        if crate::sync::sse_client::is_device_revoked_body(&body) {
            if let Err(e) = state.mark_device_revoked() {
                warn!(error = %e, "failed to persist device-revoked state locally");
            }
            managed_paths::tracked::reconcile(&state);
            warn!(
                "device registration rejected — this device was revoked by an admin. \
                 Run `scenery auth pair` to re-pair as a new device."
            );
            return Err(anyhow::Error::new(DeviceRevokedError));
        }
        anyhow::bail!("device registration failed (HTTP 403): {body}");
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("device registration failed (HTTP {status}): {body}");
    }

    #[derive(serde::Deserialize)]
    struct RegisterResponse {
        device_id: String,
        /// Contract item 3: the device's org, stored for statement checks.
        #[serde(default)]
        org_id: Option<String>,
    }

    let reg: RegisterResponse = resp
        .json()
        .await
        .context("failed to deserialize device registration response")?;

    state
        .set_sync_state("device_id", &reg.device_id)
        .context("failed to persist device_id")?;
    // Device removals queued under an earlier pairing can never be sent.
    if let Err(e) = scenery_core::device_uninstall_outbox::drop_other_pairings(&state) {
        warn!(error = %format!("{e:#}"), "could not drop device removals of an earlier pairing");
    }

    // Pin the org the first time we learn it. An already-stored value is only
    // replaced by a re-pair (CLI), never silently by the daemon.
    if let Some(org) = reg.org_id.as_deref().filter(|o| !o.is_empty()) {
        match scenery_core::verifier::device_org(&state) {
            None => {
                if let Err(e) = state.set_sync_state(scenery_core::verifier::ORG_ID_KEY, org) {
                    warn!(error = %e, "failed to persist org_id");
                }
            }
            Some(stored) if stored != org => {
                warn!(stored = %stored, reported = %org, "backend reports a different org than this device was paired with");
            }
            Some(_) => {}
        }
    }

    info!(device_id = %reg.device_id, "device registered with backend");
    Ok(reg.device_id)
}

/// Install the freshest stored access token and device ID on the shared
/// `RegistryClient` so authenticated calls (audit upload, ratings, stats) send
/// the current credentials. Used by every sync tick and by the final audit
/// flush at shutdown, which may run before any tick or after a token rotation.
pub(crate) fn install_registry_credentials(state_view: &AppState, registry: &RegistryClient) {
    // Load the current access token from SQLite and install it on the shared
    // RegistryClient so that all authenticated calls in this tick (audit upload,
    // execution stats, skill ratings) send the device Bearer token.
    // The token-refresh loop may have rotated it since the last tick; reading
    // fresh from SQLite each tick ensures we use the current token.
    match load_tokens(state_view, &registry.base_url) {
        Ok(Some(tokens)) if !tokens.access_token.is_empty() => {
            registry.set_auth(&tokens.access_token);
        }
        Ok(_) => {
            // No token stored for the configured registry URL — clear any stale
            // token that may have been set by a previous tick or a different
            // registry URL, so we do not accidentally send the wrong credentials.
            registry.clear_auth();
        }
        Err(e) => {
            warn!(error = %e, "sync: failed to load auth token; audit upload will be unauthenticated");
        }
    }

    // Load the backend-assigned device UUID (stored in sync_state["device_id"]
    // at registration time) and install it on the registry client so audit
    // uploads include X-Device-ID.  Without this header the backend cannot
    // attribute events to an org and they are invisible in the admin Activity Log.
    match state_view.get_sync_state("device_id") {
        Ok(Some(id)) => {
            registry.set_device_id(&id);
        }
        Ok(None) => {
            // Device not yet registered — events will upload without X-Device-ID
            // and be unattributed until registration completes.
        }
        Err(e) => {
            warn!(error = %e, "sync: failed to load device_id for X-Device-ID audit header");
        }
    }
}

/// Upper bound for the shutdown audit flush. launchd gives a daemon 20 s
/// (`ExitTimeOut`) before SIGKILL, and the rest of shutdown still has to run.
const FINAL_AUDIT_FLUSH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Is `e` a plain network failure (cannot reach the registry, timeout, TLS
/// connect) as opposed to something that will not fix itself on retry, like a
/// 4xx auth rejection, a parse error or a local DB error?
fn is_network_failure(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>()
            .is_some_and(|r| r.is_timeout() || r.is_connect() || r.is_request())
    })
}

/// Run `flush` with a hard `timeout`, logging how it went. Never fails.
///
/// The flush runs on a detached OS thread, not the tokio blocking pool: the
/// registry HTTP client's own timeout is 30 s, and a blocking-pool task still
/// running at exit would hold the runtime drop past launchd's 20 s limit. A
/// detached thread dies with the process.
///
/// Events that are not uploaded stay in `audit_events` (`uploaded = 0`) and
/// are retried by the next start's first tick.
async fn run_final_audit_flush<F>(flush: F, timeout: std::time::Duration)
where
    F: FnOnce() -> Result<usize> + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("final-audit-flush".into())
        .spawn(move || {
            let _ = tx.send(flush());
        });
    if let Err(e) = spawned {
        warn!(error = %e, "could not start the shutdown audit flush; pending events stay in the local store and retry on next start");
        return;
    }
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(Ok(n))) => info!(uploaded = n, "final audit flush on shutdown complete"),
        Ok(Ok(Err(e))) if scenery_core::audit::note_if_upload_held(&e) => {}
        Ok(Ok(Err(e))) if is_network_failure(&e) => info!(
            error = format!("{e:#}"),
            "final audit flush on shutdown could not reach the registry; pending events stay in the local store and retry on next start"
        ),
        Ok(Ok(Err(e))) => warn!(
            error = format!("{e:#}"),
            "final audit flush on shutdown failed (not a network error); pending events stay in the local store and retry on next start"
        ),
        Ok(Err(_)) => warn!("final audit flush thread ended without a result; pending events stay in the local store and retry on next start"),
        Err(_) => info!(
            timeout_secs = timeout.as_secs(),
            "final audit flush on shutdown timed out; pending events stay in the local store and retry on next start"
        ),
    }
}

/// Upload pending audit events once, with fresh credentials. See the shutdown
/// call site for why credentials are reloaded.
fn final_audit_flush(
    registry: &RegistryClient,
    audit: &SqliteAuditBuffer,
    state: &AppState,
) -> Result<usize> {
    install_registry_credentials(state, registry);
    audit.flush(state)
}

/// One tick of the registry sync loop.
///
/// Called from `spawn_blocking` — issues synchronous SQLite and HTTP I/O.
///
/// Steps:
/// 1. Desired-state snapshot reconcile: poll `GET /api/sync/snapshot` and feed
///    it to the reconciler — a safety net for an SSE delta dropped while the
///    connection stays healthy (the SSE stream otherwise only re-converges on
///    reconnect). Skipped when the SSE sync subsystem hasn't started yet.
/// 2. Flush pending audit events to the registry.
/// 3. Refresh the approved-server list.
/// 4. Check skill lifecycle status + run version updates for all installed skills,
///    populating `update_check_cache` with skills that have a newer version available.
/// 5. Flush unsynced skill ratings to the registry.
/// 6. Flush execution stats to the registry.
/// 7. Scan AI client configs for unmanaged MCP servers; buffer audit events.
///
/// Each step failure logs at WARN and continues; only a total inability to
/// open the database returns `Err`.
///
/// Returns `true` if the sync detected changes to the approved-server list or
/// skill set that might alter the tool list visible to connected shims.  The
/// caller broadcasts `list_changed` when this returns `true`. The snapshot
/// reconcile step (1) never contributes to this return value directly — any
/// resulting install/deactivate/purge work is handled asynchronously by the
/// reconciler, which fires its own `list_changed` notification once the work
/// completes.
pub fn run_sync_tick(
    registry: &RegistryClient,
    audit: &SqliteAuditBuffer,
    db_path: &camino::Utf8PathBuf,
    root_dir: &camino::Utf8PathBuf,
    update_cache: &UpdateCheckCache,
    snapshot_tx: Option<&mpsc::Sender<SyncEvent>>,
    block_third_party: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<bool> {
    use scenery_core::policy::MockPolicyClient;

    let mut changed = false;

    // Card 2 fix: this used to be `Arc::new(AtomicBool::new(false))` — a
    // fresh, disconnected flag that discarded any flip this tick made the
    // instant the function returned. Now it's the caller's real shared
    // handle (the daemon's long-running `AppState.block_third_party_inference`,
    // or the standalone `scenery mcp sync`/`skill update` CLI's own
    // seeded handle), so a flip made via the org-policy snapshot reconcile
    // below (Card 3) is actually observed by whatever reads this flag for
    // live enforcement.
    let state_view = AppState {
        root_dir: root_dir.clone(),
        db_path: db_path.clone(),
        block_third_party_inference: Arc::clone(block_third_party),
    };

    // M3: refuse to sync against a registry other than the paired one.
    let configured_origin = scenery_core::registry_url::validate_origin(&registry.base_url)
        .unwrap_or_else(|_| registry.base_url.trim_end_matches('/').to_string());
    if !registry_origin_matches(&state_view, &configured_origin) {
        return Ok(false);
    }

    // ── 0. Auth token + device ID sync ───────────────────────────────────────
    install_registry_credentials(&state_view, registry);

    // ── 1. Desired-state snapshot reconcile ──────────────────────────────────
    // Safety net for a live SSE delta dropped while the connection stays
    // healthy (256-slot broadcast queue full, half-open socket, unknown-event
    // swallow, etc.) — the SSE client otherwise only re-converges by fetching
    // a fresh snapshot on *reconnect*, which may not happen for a long time.
    //
    // The revocation list is applied UNCONDITIONALLY whenever a snapshot can
    // be fetched — a direct, reconciler-independent SQLite write (bug-
    // revoke-loop fix) — not gated on `snapshot_tx`. `scenery mcp sync`
    // (`cmd_mcp_sync`) is a one-shot CLI invocation with no reconciler
    // running at all (`snapshot_tx` is always `None` there), and before this
    // fix the entire fetch was skipped in that case, so that command could
    // never lift a stale local revocation gate from an admin "unblock" — the
    // one thing an impatient user reaches for instead of waiting out the
    // next periodic tick. Forwarding the REST of the snapshot
    // (installs/mcp/plugins) to the reconciler for a full diff still
    // requires `snapshot_tx`: that dedup/concurrency machinery
    // (`skill_locks`, `install_tasks`) only exists inside the long-running
    // daemon.
    //
    // `snapshot_tx` is `None` until the SSE sync subsystem has started
    // (device not yet paired); guard the fetch on having a device_id at all
    // (set above in step 0) so an unpaired tick doesn't spam a doomed
    // request. Fetch + parse failures are logged and never fail the tick:
    // this is a best-effort top-up, and the SSE stream remains the primary
    // path.
    let have_device_id = matches!(state_view.get_sync_state("device_id"), Ok(Some(_)));
    if have_device_id {
        match registry.fetch_sync_snapshot() {
            Ok(body) => {
                match sync::sse_client::snapshot_event_from_json(&body) {
                    Ok(event) => {
                        // ── Org-policy reconcile (Card 3) ────────────────────
                        //
                        // Applied UNCONDITIONALLY — same reasoning as the
                        // revocation-list reconcile just below: this tick
                        // runs even with no reconciler at all (`snapshot_tx
                        // == None`, e.g. standalone `scenery mcp sync`),
                        // so org policy must converge here directly rather
                        // than relying solely on the forwarded event
                        // reaching a reconciler that may not exist. `None`
                        // means the backend omitted `org_policy` (older
                        // backend) — leave sync_state/the live atomic alone.
                        if let SyncEvent::Snapshot {
                            ref org_policy,
                            ref mcp_installations,
                            ref org_id,
                            ..
                        } = event
                        {
                            // First verified snapshot pins the org (TOFU).
                            let mut stmts: Vec<(&str, &scenery_core::signed::Envelope)> =
                                Vec::new();
                            if let Some(env) = org_policy.as_ref().and_then(|p| p.signed.as_ref()) {
                                stmts.push((scenery_core::signed::TYP_ORG_POLICY, env));
                            }
                            for rec in mcp_installations.iter().flatten() {
                                if let Some(env) = rec.signed.as_ref() {
                                    stmts.push((scenery_core::signed::TYP_MCP_SERVER, env));
                                }
                            }
                            sync::trust_apply::pin_org_from_snapshot(
                                &state_view,
                                org_id.as_deref(),
                                &stmts,
                            );
                        }

                        if let SyncEvent::Snapshot {
                            org_policy: Some(ref policy),
                            ..
                        } = event
                        {
                            // Only a verified `org_policy.v1` statement is applied.
                            sync::trust_apply::apply_org_policy_snapshot(&state_view, policy);
                        }

                        if let SyncEvent::Snapshot {
                            revocations: Some(ref revs),
                            ..
                        } = event
                        {
                            // Revoked unless a verified `cleared` statement says
                            // otherwise; a dropped entry is not a clear.
                            let plan = sync::trust_apply::plan_revocations(&state_view, revs);
                            if let Err(e) = scenery_core::revocation::merge_snapshot(
                                &state_view,
                                &plan.active,
                                &plan.cleared,
                            ) {
                                warn!(error = %e, "sync: failed to persist revocation snapshot");
                            }
                        }

                        if let Some(tx) = snapshot_tx {
                            match tx.try_send(event) {
                                Ok(()) => {
                                    debug!("sync: snapshot reconcile tick delivered to reconciler")
                                }
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    warn!("sync: reconciler channel full — snapshot reconcile skipped this tick");
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    warn!("sync: reconciler channel closed — snapshot reconcile skipped");
                                }
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "sync: failed to parse snapshot reconcile payload"),
                }
            }
            Err(e) => warn!(error = %e, "sync: snapshot reconcile fetch failed"),
        }
    }

    // ── 2. Audit flush ────────────────────────────────────────────────────────
    match audit.flush(&state_view) {
        Ok(n) if n > 0 => info!(count = n, "sync: audit flush uploaded events"),
        Ok(_) => {}
        Err(e) if scenery_core::audit::note_if_upload_held(&e) => {}
        Err(e) => {
            // `%e` (Display) only prints the outermost `.context(...)` message
            // ("failed to upload audit batch to registry") — it drops the HTTP
            // status and response body that `upload_audit_batch` bails! with
            // deeper in the chain. `{:#}` (alternate Display) walks the full
            // anyhow chain so the status/body actually reach the log.
            warn!(error = format!("{e:#}"), "sync: audit flush failed");
        }
    }

    // ── 3. Approved-server list refresh ──────────────────────────────────────
    // Any successful server-list refresh may have added or removed backends,
    // so treat a successful non-empty response as a potential tool-set change.
    match registry.fetch_approved_servers() {
        Ok(resp) => {
            info!(
                count = resp.servers.len(),
                "sync: approved server list refreshed"
            );
            if !resp.servers.is_empty() {
                changed = true;
            }
        }
        Err(e) if scenery_core::auth::is_user_revoked_error(&e) => {
            let cleared = scenery_core::auth::handle_user_revoked(&state_view, &registry.base_url);
            managed_paths::tracked::reconcile(&state_view);
            match cleared {
                Ok(true) => warn!(
                    "sync: your Scenery account was removed or revoked by an admin — \
                     session cleared. Run `scenery auth pair` to re-pair."
                ),
                Ok(false) => {}
                Err(e) => warn!(error = %e, "sync: failed to clear the revoked session"),
            }
        }
        Err(e) => {
            warn!(error = %e, "sync: failed to refresh approved server list");
        }
    }

    // ── 4. Skill lifecycle + version updates + update-check cache population ──
    let skill_ids = match state_view.list_installed_skill_ids() {
        Ok(ids) => ids,
        Err(e) => {
            warn!(error = %e, "sync: failed to read installed skills");
            // Continue to remaining steps even if skills can't be read.
            flush_ratings_and_scan(registry, &state_view, update_cache)?;
            return Ok(changed);
        }
    };

    // Windows: lifecycle enforcement and updates write client folders; held.
    if !skill_ids.is_empty()
        && scenery_core::platform::require_client_files_ready("skill lifecycle and updates").is_ok()
    {
        // check_skill_updates performs lifecycle enforcement (uninstall unknown,
        // deactivate unpublished) AND voluntary version updates. It also calls
        // check_skill_status internally, so there is no separate lifecycle-only call.
        let policy_client = MockPolicyClient::new();
        match scenery_core::updater::check_skill_updates(&state_view, registry, &policy_client) {
            Ok(changes) => {
                if changes > 0 {
                    info!(changes, "sync: skill updates applied");
                    changed = true;
                }
            }
            Err(e) => {
                warn!(error = %e, "sync: skill update check failed");
            }
        }

        // Populate the update-check cache so MCP tool handlers can surface
        // "update available" hints without re-querying the registry per call.
        populate_update_check_cache(registry, &state_view, update_cache);
    }

    flush_ratings_and_scan(registry, &state_view, update_cache)?;

    // Record successful sync time so `scenery doctor` can show it.
    let _ = state_view.record_sync_time();

    Ok(changed)
}

/// Populate the `UpdateCheckCache` by comparing each installed skill's active
/// version against the registry's latest version. Runs after `check_skill_updates`
/// so any just-applied updates are reflected.
///
/// Failures per skill are logged at DEBUG and skipped — a stale cache entry is
/// better than aborting the whole tick.
fn populate_update_check_cache(
    registry: &RegistryClient,
    state: &AppState,
    cache: &UpdateCheckCache,
) {
    use rusqlite::Connection;
    use scenery_mcp::tools::UpdateCheckEntry;
    use semver::Version;

    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "sync: cannot open DB for update-cache population");
            return;
        }
    };

    let mut stmt = match conn.prepare(
        "SELECT skill_id, active_version FROM installed_skills WHERE current_status = 'active'",
    ) {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "sync: failed to prepare installed-skills query for cache");
            return;
        }
    };

    let rows: Vec<(String, String)> = match stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|iter| iter.collect::<rusqlite::Result<Vec<_>>>())
    {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "sync: failed to read active skills for cache");
            return;
        }
    };
    drop(stmt);
    drop(conn);

    let now = std::time::Instant::now();

    for (skill_id, active_version) in rows {
        // Skills kept under a different registry id are not asked about by
        // folder name (that would query the catalog's skill of the same name).
        if state.registry_name_for_local(&skill_id).is_some() {
            continue;
        }
        let installed = match Version::parse(&active_version) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let latest_version = match registry.fetch_skill_detail(&skill_id) {
            Ok(detail) => detail.latest_version.and_then(|v| Version::parse(&v).ok()),
            Err(e) => {
                tracing::debug!(skill_id, error = %e, "sync: cache population: fetch detail failed");
                continue;
            }
        };

        let newer = latest_version.filter(|latest| latest > &installed);

        if let Ok(mut guard) = cache.lock() {
            guard.insert(
                skill_id,
                UpdateCheckEntry {
                    checked_at: now,
                    latest_version: newer,
                },
            );
        }
    }
}

/// Steps 4–6 of `run_sync_tick`: ratings flush, execution-stats flush, and
/// unmanaged server scan. Split out so the early-return path when skill_ids is
/// empty still runs these steps.
fn flush_ratings_and_scan(
    registry: &RegistryClient,
    state: &AppState,
    _update_cache: &UpdateCheckCache,
) -> Result<()> {
    use scenery_core::ratings::{get_execution_stats, get_unsynced_ratings, mark_ratings_synced};

    // ── 5. Ratings flush ──────────────────────────────────────────────────────
    match rusqlite::Connection::open(&state.db_path) {
        Ok(conn) => {
            match get_unsynced_ratings(&conn) {
                Ok(ratings) if !ratings.is_empty() => {
                    // Rows are keyed by LOCAL folder; the registry knows the
                    // REGISTRY id (`<owner>~<slug>` for a private skill).
                    let wire: Vec<_> = ratings
                        .iter()
                        .cloned()
                        .map(|mut r| {
                            r.skill_id = scenery_core::updater::registry_id_of(state, &r.skill_id);
                            r
                        })
                        .collect();
                    match registry.upload_skill_ratings(&wire) {
                        Ok(()) => {
                            let ids: Vec<i64> = ratings.iter().map(|r| r.id).collect();
                            match mark_ratings_synced(&conn, &ids) {
                                Ok(()) => info!(count = ids.len(), "sync: skill ratings flushed"),
                                Err(e) => {
                                    warn!(error = %e, "sync: failed to mark ratings synced after upload")
                                }
                            }
                        }
                        Err(e) => warn!(error = %e, "sync: ratings upload failed"),
                    }
                }
                Ok(_) => {}
                Err(e) => warn!(error = %e, "sync: failed to read unsynced ratings"),
            }

            // ── 6. Execution stats flush ──────────────────────────────────────
            match get_execution_stats(&conn) {
                Ok(mut stats) if !stats.is_empty() => {
                    for s in &mut stats {
                        s.skill_id = scenery_core::updater::registry_id_of(state, &s.skill_id);
                    }
                    match registry.upload_execution_stats(&stats) {
                        Ok(()) => info!(count = stats.len(), "sync: execution stats flushed"),
                        Err(e) => warn!(error = %e, "sync: execution stats upload failed"),
                    }
                }
                Ok(_) => {}
                Err(e) => warn!(error = %e, "sync: failed to read execution stats"),
            }
        }
        Err(e) => {
            warn!(error = %e, "sync: failed to open DB for ratings/stats flush");
        }
    }

    // ── 7. Unmanaged MCP server scan ──────────────────────────────────────────
    scan_unmanaged_servers(state);

    Ok(())
}

/// Step 7 of the registry sync tick: scan AI client config files for
/// non-scenery MCP servers and buffer an audit event for each one that is
/// NEW since the last report (see `unmanaged_audit`). IT admins use this
/// stream to detect shadow MCP installations that bypass governance, and an
/// unchanged machine must not re-send the same events every tick.
///
/// Windows: held until client files work. Nothing is read, buffered or
/// recorded as reported, so no row is kept with a path masked before Windows
/// masking is done.
fn scan_unmanaged_servers(state: &AppState) {
    use scenery_core::audit::AuditEvent;
    use scenery_mcp::setup::detect_unmanaged_servers;

    if scenery_core::platform::require_client_files_ready("unmanaged MCP server scan").is_err() {
        return;
    }
    let unmanaged = match rusqlite::Connection::open(&state.db_path) {
        Ok(conn) => {
            let marked = |config: &std::path::Path, key: &str| {
                managed_paths::mcp_discovery::has_mcp_marker(
                    &conn,
                    &format!("{}:{key}", config.display()),
                )
            };
            detect_unmanaged_servers(
                managed_paths::mcp_discovery::recorded_http_port(&conn),
                &marked,
            )
        }
        // No record can be read: only shapes that need none count as ours.
        Err(_) => detect_unmanaged_servers(None, &|_, _| false),
    };
    let fresh = unmanaged_audit::newly_seen(state, &unmanaged);
    // Servers whose event was not buffered: not recorded as reported, so the
    // next tick tries again.
    let mut failed: Vec<&scenery_mcp::setup::UnmanagedServer> = Vec::new();
    if !fresh.is_empty() {
        match rusqlite::Connection::open(&state.db_path) {
            Ok(conn) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                for server in &fresh {
                    let event = AuditEvent {
                        event_type: "unmanaged_server_detected".to_string(),
                        payload: serde_json::json!({
                            "server_name": server.server_name,
                            "config_path": scenery_core::path_mask::mask_user_paths(&server.config_path),
                            "client_name": server.client_name,
                        }),
                    };
                    let payload_json = serde_json::to_string(&event.payload).unwrap_or_default();
                    // Write directly to SQLite (we're already in spawn_blocking).
                    if let Err(e) = conn.execute(
                        "INSERT INTO audit_events (event_type, payload, created_at, uploaded) VALUES (?1, ?2, ?3, 0)",
                        rusqlite::params![event.event_type, payload_json, now],
                    ) {
                        failed.push(server);
                        warn!(error = %e, server = %server.server_name, "sync: failed to buffer unmanaged audit event");
                    }
                }
                info!(
                    count = fresh.len() - failed.len(),
                    total = unmanaged.len(),
                    "sync: new unmanaged MCP servers detected — audit events buffered"
                );
            }
            Err(e) => {
                failed.extend(fresh.iter().copied());
                warn!(error = %e, "sync: cannot open DB for unmanaged audit events");
            }
        }
    }
    unmanaged_audit::record(state, &unmanaged, &failed);
}

/// Record the registry origin on first start (devices paired before 2.2.0
/// have none). A later mismatch makes [`registry_origin_matches`] false and
/// stops sync until the user re-pairs.
fn pin_registry_origin(state: &AppState, registry_url: &str) {
    if scenery_core::verifier::registry_origin(state).is_none() {
        match state.set_sync_state(scenery_core::verifier::REGISTRY_ORIGIN_KEY, registry_url) {
            Ok(()) => info!(
                registry_url,
                "pinned registry origin (first start under 2.2)"
            ),
            Err(e) => warn!(error = %e, "failed to pin registry origin"),
        }
    }
}

/// M3: does the registry this daemon was pointed at match the origin the
/// device was paired against? A mismatch refuses sync and tells the user to
/// re-pair. Fails closed on a read error.
pub(crate) fn registry_origin_matches(state: &AppState, registry_url: &str) -> bool {
    match scenery_core::verifier::registry_origin(state) {
        Some(pinned) if pinned != registry_url => {
            warn!(
                pinned = %pinned,
                configured = %registry_url,
                "registry URL differs from the origin this device was paired with — \
                 sync refused. Run `scenery auth pair` against the new registry to re-pair."
            );
            false
        }
        _ => true,
    }
}

/// Load any rows from `mcp_installations` (via SQLite) and register each as a
/// live backend in the aggregator at daemon startup.
///
/// This is the startup path that makes previously-installed MCP servers visible
/// to Claude Code immediately on daemon launch, without waiting for the next SSE
/// event. Failures are logged at WARN per entry and never abort startup — a
/// missing or malformed row is skipped rather than crashing the daemon.
///
/// Called once from `run_daemon` after `build_stub_registry()`.
fn load_managed_mcp_into_registry(
    state: &AppState,
    registry: &Arc<BackendRegistry>,
    list_changed_tx: tokio::sync::broadcast::Sender<()>,
    registry_url: &str,
) -> Vec<scenery_core::state::McpInstallRow> {
    let rows = match state.list_mcp_installs() {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "startup: failed to read mcp_installations — no managed MCP backends loaded");
            return Vec::new();
        }
    };

    // Gateway-brokered backends authenticate via the shared live token handle
    // (kept current by the refresh task), so no token is captured here.
    let mut loaded = 0usize;
    let mut activated: Vec<scenery_core::state::McpInstallRow> = Vec::new();
    let state_arc = Arc::new(state.clone());
    let approval_rows = state.mcp_approval_rows().unwrap_or_default();
    for row in &rows {
        let legacy_pending = legacy_pending::is_legacy_pending(&approval_rows, &row.mcp_server_id);
        match mcp_row_to_backend_entry(row) {
            Launch::Ready(entry) => {
                // Held by a 2.2.0 runner awaiting local approval: that prompt
                // is gone, so activate it now and tell the backend.
                if legacy_pending {
                    legacy_pending::activate_at_startup(&state_arc, registry_url, row);
                    activated.push(row.clone());
                }
                let server_id = entry.server_id.clone();
                registry.register_backend(entry.clone());
                info!(server_id = %server_id, "startup: registered managed MCP backend");
                loaded += 1;
                spawn_tool_discovery(Arc::clone(registry), entry, list_changed_tx.clone());
            }
            Launch::Refused(why) => {
                warn!(
                    mcp_server_id = %row.mcp_server_id,
                    reason = %why,
                    "startup: refusing managed MCP backend"
                );
                if legacy_pending {
                    legacy_pending::refuse_at_startup(&state_arc, registry_url, row, &why);
                }
            }
            Launch::Unusable => {
                warn!(
                    mcp_server_id = %row.mcp_server_id,
                    mcp_server_name = %row.mcp_server_name,
                    "startup: skipping managed MCP backend — server_config missing command/url"
                );
            }
        }
    }

    if loaded > 0 {
        info!(
            count = loaded,
            "startup: managed MCP backends registered in aggregator (tool discovery running in background)"
        );
    }
    activated
}

/// Fetch a backend's tool list off-thread and re-register the entry with the
/// populated `tools` Vec. This keeps daemon startup fast (no blocking npx-pull
/// per backend) while making the tools visible to `tools/list` once each
/// backend has responded.
///
/// Re-registration via `register_backend` overwrites the existing entry by
/// server_id, so the empty-tools placeholder is replaced atomically.
pub fn spawn_tool_discovery(
    registry: Arc<BackendRegistry>,
    entry: BackendEntry,
    list_changed_tx: tokio::sync::broadcast::Sender<()>,
) {
    // Skip when no Tokio runtime is in scope (synchronous tests call
    // load_managed_mcp_into_registry directly without a runtime).
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    tokio::spawn(async move {
        let server_id = entry.server_id.clone();
        let name = entry.name.clone();
        let result = match &entry.transport {
            BackendTransport::Stdio {
                command, args, env, ..
            } => BackendRegistry::fetch_tools_stdio(command, args, env).await,
            BackendTransport::Http {
                url,
                auth_token,
                token_handle,
            } => {
                let tok = scenery_mcp::aggregator::resolve_live_token(token_handle, auth_token);
                registry.fetch_tools_http(url, tok.as_deref()).await
            }
            BackendTransport::Stub => return,
        };

        match result {
            Ok(tools) if !tools.is_empty() => {
                let mut new_entry = entry.clone();
                new_entry.tools = tools;
                let count = new_entry.tools.len();
                registry.register_backend(new_entry);
                info!(
                    server_id = %server_id,
                    name = %name,
                    tools = count,
                    "tool discovery completed — backend re-registered with tools"
                );
                // Fire a second tools/list_changed so AI clients refresh now
                // that the backend actually exposes tools. The first
                // notification fired immediately on install (when the entry
                // was still tools-empty), so without this clients see a
                // stale empty list and never re-fetch.
                let _ = list_changed_tx.send(());
            }
            Ok(_) => {
                warn!(server_id = %server_id, name = %name, "tool discovery returned zero tools");
            }
            Err(e) => {
                warn!(
                    server_id = %server_id,
                    name = %name,
                    error = %e,
                    "tool discovery failed — backend will remain visible but exposing no tools"
                );
            }
        }
    });
}

/// Translate a `McpInstallRow` from SQLite into a `BackendEntry` for the aggregator.
///
/// Translation rules for `server_config` (a JSON blob):
/// - `{"command": "...", "args": [...], "env": {...}}` → `BackendTransport::Stdio`
/// - `{"url": "..."}` → `BackendTransport::Http` (no auth_token in this pass)
/// - `null` or neither key present → returns `None` (row is skipped with a warning)
///
/// The `server_id` in the aggregator is the `mcp_server_id` UUID string so that
/// live install/deactivate events (which carry that UUID) can find the entry with
/// a direct key lookup.
///
/// Tools list starts empty. The AI client must call `tools/list` against the
/// scenery MCP server to trigger discovery — that call fans out to all
/// registered backends and caches their tool definitions. Subsequent
/// `tools/call` invocations dispatch against the cached list; calling
/// `tools/call` BEFORE any `tools/list` returns an error from
/// `aggregator.rs::dispatch` (tool name not in cache). This matches the MCP
/// protocol contract — clients must list before they call.
/// Convert an MCP server display name into a kebab-case slug suitable for the
/// aggregator's `server_id` key. Tool names surfaced to AI clients are
/// namespaced as `<server_id>__<tool>`, so a readable slug gives the user
/// `everything__echo` rather than `e9d7cc5a-a676-4682-9c5d-68a4e389f368__echo`.
///
/// Lowercases, replaces every non-alphanumeric run with a single `-`, trims
/// leading/trailing `-`. Empty input collapses to `"server"` to keep
/// `register_backend` from being called with an empty key.
pub fn mcp_server_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "server".to_string()
    } else {
        trimmed
    }
}

/// Process-global live portal-JWT handle for gateway-brokered MCP backends.
/// Initialised + refreshed at daemon startup (see `run_daemon`) so gateway
/// calls always read a current token, avoiding 401s after the JWT rotates.
static GATEWAY_TOKEN: std::sync::OnceLock<scenery_mcp::aggregator::LiveToken> =
    std::sync::OnceLock::new();

/// The shared gateway token handle (created empty on first access).
pub fn gateway_token_handle() -> scenery_mcp::aggregator::LiveToken {
    GATEWAY_TOKEN
        .get_or_init(|| std::sync::Arc::new(std::sync::RwLock::new(None)))
        .clone()
}

/// Prime the shared gateway token handle from SQLite. The refresh loop keeps
/// it current afterwards ([`publish_gateway_token`], once per refresh tick: a
/// second 60 s poll of the same row woke the process for nothing).
///
/// Gateway-brokered backends read this handle fresh on every tool call and
/// discovery, so a rotated portal JWT is used without re-registering the
/// backend. The refresh loop rotates the token ~5 minutes before expiry (and
/// the old token stays valid through that window), so the up to 60 s lag never
/// exposes an expired token.
/// Put the primary registry's current access token where gateway calls read it.
/// `None` (no token this tick) leaves the previous one in place.
pub(crate) fn publish_gateway_token(token: Option<&str>) {
    let Some(tok) = token.filter(|t| !t.is_empty()) else {
        return;
    };
    if let Ok(mut g) = gateway_token_handle().write() {
        *g = Some(tok.to_string());
    }
}

fn init_gateway_token_refresh(state: &AppState, registry_url: &str) {
    fn current_token(state: &AppState, registry_url: &str) -> Option<String> {
        scenery_core::auth::load_tokens(state, registry_url)
            .ok()
            .flatten()
            .map(|t| t.access_token)
            .filter(|t| !t.is_empty())
    }

    publish_gateway_token(current_token(state, registry_url).as_deref());
}

/// What a stored MCP row may become after the launch gate. The gate sits here
/// so startup load and live install share it.
#[derive(Debug)]
pub enum Launch {
    /// Passed the gate: register this backend.
    Ready(BackendEntry),
    /// Refused outright (for example a denylisted env key).
    Refused(String),
    /// No usable transport in the config.
    Unusable,
}

/// Gate and translate a stored row.
pub fn mcp_row_to_backend_entry(row: &scenery_core::state::McpInstallRow) -> Launch {
    match launch_gate::check(row) {
        launch_gate::Gate::Refused(why) => Launch::Refused(why),
        launch_gate::Gate::Allowed => match translate_mcp_row(row) {
            Some(entry) => Launch::Ready(entry),
            None => Launch::Unusable,
        },
    }
}

fn translate_mcp_row(row: &scenery_core::state::McpInstallRow) -> Option<BackendEntry> {
    // Gateway-brokered servers take precedence: the daemon connects to the
    // gateway proxy URL with the shared live portal JWT (read fresh per call
    // via the token handle). The credential broker injects the real upstream
    // credential, and the gateway bridges legacy SSE backends — so
    // `server_config` is irrelevant and a URL-shaped `command` is never spawned.
    if let Some(url) = row.gateway_url.as_deref().filter(|u| !u.is_empty()) {
        return Some(BackendEntry {
            server_id: mcp_server_slug(&row.mcp_server_name),
            name: row.mcp_server_name.clone(),
            transport: BackendTransport::Http {
                url: url.to_string(),
                auth_token: None,
                token_handle: Some(gateway_token_handle()),
            },
            tools: vec![],
            tool_visibility: ToolVisibility::All,
            priority: 50,
            consecutive_errors: 0,
            unhealthy: false,
        });
    }

    let config: serde_json::Value = match &row.server_config {
        Some(s) => match serde_json::from_str(s) {
            Ok(v) => v,
            Err(e) => {
                warn!(
                    mcp_server_id = %row.mcp_server_id,
                    error = %e,
                    "mcp_row_to_backend_entry: invalid server_config JSON — skipping"
                );
                return None;
            }
        },
        None => {
            return None;
        }
    };

    let transport = if let (Some(command), Some(args_val)) = (
        config.get("command").and_then(|v| v.as_str()),
        config.get("args"),
    ) {
        let args: Vec<String> = args_val
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let env: std::collections::HashMap<String, String> = config
            .get("env")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();

        BackendTransport::Stdio {
            command: command.to_string(),
            args,
            env,
            process: Arc::new(std::sync::Mutex::new(None)),
        }
    } else {
        // Neither a stdio command nor an http url — nothing we can connect to.
        let url = config.get("url").and_then(|v| v.as_str())?;
        BackendTransport::Http {
            url: url.to_string(),
            auth_token: None,
            token_handle: None,
        }
    };

    Some(BackendEntry {
        server_id: mcp_server_slug(&row.mcp_server_name),
        name: row.mcp_server_name.clone(),
        transport,
        tools: vec![],
        tool_visibility: ToolVisibility::All,
        priority: 50,
        consecutive_errors: 0,
        unhealthy: false,
    })
}

/// Construct the M0 stub `BackendRegistry`.
///
/// Construct an empty `BackendRegistry`. Live backends are loaded from
/// `managed-mcp.json` via `load_managed_mcp_into_registry`. The M0 stub
/// backend (echo/ping) was removed once real backend registration shipped.
pub fn build_stub_registry() -> BackendRegistry {
    BackendRegistry::new()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
#[path = "refresh_loop_tests.rs"]
mod refresh_loop_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sync_tick_tests.rs"]
mod sync_tick_tests;

#[cfg(all(test, unix))]
mod idle_cost_bench;

mod unmanaged_audit;

#[cfg(test)]
#[path = "unmanaged_scan_tests.rs"]
mod unmanaged_scan_tests;

#[cfg(test)]
#[path = "sync_controller_hook_tests.rs"]
mod sync_controller_hook_tests;

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "signed_in_setup_tests.rs"]
mod signed_in_setup_tests;

#[cfg(all(test, unix))]
#[path = "acquire_socket_tests.rs"]
mod acquire_socket_tests;

#[cfg(test)]
mod slug_tests {
    use super::mcp_server_slug;

    #[test]
    fn slug_lowercases_and_hyphenates() {
        assert_eq!(mcp_server_slug("Filesystem"), "filesystem");
        assert_eq!(mcp_server_slug("GitHub MCP"), "github-mcp");
        assert_eq!(
            mcp_server_slug("GW2c-Runner Default"),
            "gw2c-runner-default"
        );
    }

    #[test]
    fn slug_collapses_runs_and_trims() {
        assert_eq!(mcp_server_slug("  Foo   Bar  "), "foo-bar");
        assert_eq!(mcp_server_slug("---weird---"), "weird");
        assert_eq!(mcp_server_slug("a/b/c"), "a-b-c");
    }

    #[test]
    fn slug_strips_unicode_to_alphanumeric() {
        assert_eq!(mcp_server_slug("Atlassian™"), "atlassian");
        assert_eq!(mcp_server_slug("notion (alpha)"), "notion-alpha");
    }

    #[test]
    fn slug_empty_collapses_to_server() {
        assert_eq!(mcp_server_slug(""), "server");
        assert_eq!(mcp_server_slug("---"), "server");
    }
}

#[cfg(test)]
mod backend_entry_tests {
    use super::{gateway_token_handle, Launch};
    use scenery_core::state::McpInstallRow;
    use scenery_mcp::aggregator::{resolve_live_token, BackendTransport};

    fn mcp_row_to_backend_entry(
        row: &McpInstallRow,
    ) -> Option<scenery_mcp::aggregator::BackendEntry> {
        match super::mcp_row_to_backend_entry(row) {
            Launch::Ready(e) => Some(e),
            _ => None,
        }
    }

    fn row_with(gateway_url: Option<&str>, server_config: Option<&str>) -> McpInstallRow {
        McpInstallRow {
            mcp_server_id: "id-1".to_string(),
            installation_id: "inst-1".to_string(),
            mcp_server_name: "Home Assistant".to_string(),
            package_source: "https://ha.example/mcp_server/sse".to_string(),
            version_pin: None,
            server_config: server_config.map(str::to_string),
            auth_type: "service_account".to_string(),
            gateway_server_id: Some("home-assistant".to_string()),
            gateway_url: gateway_url.map(str::to_string),
        }
    }

    #[test]
    fn gateway_url_routes_through_gateway_with_live_token() {
        // Prime the shared live token handle; the gateway backend must resolve
        // the CURRENT value (not a captured one) so rotation is picked up.
        *gateway_token_handle().write().unwrap() = Some("jwt-abc".to_string());
        let row = row_with(
            Some("https://app.scenery.dev/gateway/home-assistant/mcp"),
            None,
        );
        let entry = mcp_row_to_backend_entry(&row).expect("entry");
        assert_eq!(entry.server_id, "home-assistant");
        match &entry.transport {
            BackendTransport::Http {
                url,
                auth_token,
                token_handle,
            } => {
                assert_eq!(url, "https://app.scenery.dev/gateway/home-assistant/mcp");
                assert!(
                    token_handle.is_some(),
                    "gateway backend must carry the live handle"
                );
                assert_eq!(
                    resolve_live_token(token_handle, auth_token).as_deref(),
                    Some("jwt-abc")
                );
                // Rotate the shared handle → the same backend resolves the new value.
                *gateway_token_handle().write().unwrap() = Some("jwt-rotated".to_string());
                assert_eq!(
                    resolve_live_token(token_handle, auth_token).as_deref(),
                    Some("jwt-rotated")
                );
            }
            other => panic!("expected Http transport, got {other:?}"),
        }
    }

    #[test]
    fn gateway_url_wins_over_url_shaped_command() {
        // The ha-claude bug: a remote URL stored as a stdio `command`. With a
        // gateway_url present the daemon must NOT spawn the URL as a subprocess.
        let bad = r#"{"command":"https://ha.example/mcp_server/sse","args":[]}"#;
        let row = row_with(
            Some("https://app.scenery.dev/gateway/home-assistant/mcp"),
            Some(bad),
        );
        let entry = mcp_row_to_backend_entry(&row).expect("entry");
        assert!(matches!(entry.transport, BackendTransport::Http { .. }));
    }

    #[test]
    fn no_gateway_url_falls_back_to_server_config() {
        let cfg = r#"{"command":"npx","args":["@scope/server"]}"#;
        let row = row_with(None, Some(cfg));
        let entry = mcp_row_to_backend_entry(&row).expect("entry");
        match entry.transport {
            BackendTransport::Stdio { command, .. } => assert_eq!(command, "npx"),
            other => panic!("expected Stdio transport, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod registry_origin_tests {
    use super::{pin_registry_origin, registry_origin_matches};
    use scenery_core::state::AppState;

    fn state() -> (tempfile::TempDir, AppState) {
        let d = tempfile::tempdir().unwrap();
        let st = AppState::bootstrap_in(
            camino::Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap(),
        )
        .unwrap();
        (d, st)
    }

    /// M3: the first start pins the origin; a daemon later pointed at a
    /// different registry refuses to sync until the user re-pairs.
    #[test]
    fn a_registry_other_than_the_paired_one_refuses_sync() {
        let (_d, st) = state();
        assert!(
            registry_origin_matches(&st, "https://a.example"),
            "unpinned: nothing to compare"
        );
        pin_registry_origin(&st, "https://app.scenery.dev");
        assert!(registry_origin_matches(&st, "https://app.scenery.dev"));
        assert!(!registry_origin_matches(&st, "https://evil.example"));
        assert!(!registry_origin_matches(
            &st,
            "https://app.scenery.dev.evil.example"
        ));
        // pinning again never overwrites.
        pin_registry_origin(&st, "https://evil.example");
        assert!(registry_origin_matches(&st, "https://app.scenery.dev"));
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod bind_pipe_tests {
    use super::*;

    #[tokio::test]
    async fn bind_pipe_names_another_program_that_holds_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = stop_request::test_endpoint(dir.path());
        let mut squatter = IpcListener::bind(&endpoint).unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok(stream) = squatter.accept().await {
                held.push(stream);
            }
        });
        let err = bind_pipe(&endpoint).await.unwrap_err().to_string();
        assert!(
            err.contains(&format!("Another program (pid {})", std::process::id())),
            "{err}"
        );
        assert!(!err.contains("already running"), "{err}");
    }

    #[test]
    fn a_daemon_holder_is_called_already_running() {
        let endpoint = stop_request::test_endpoint(std::path::Path::new(r"C:\x"));
        let msg = pipe_taken_message(
            &endpoint,
            &PipeHolder::Pid {
                pid: 42,
                is_daemon: true,
            },
        );
        assert!(
            msg.starts_with("Scenery is already running for this user (pid 42)."),
            "{msg}"
        );
        let other = pipe_taken_message(&endpoint, &PipeHolder::OtherAccount);
        assert!(other.contains("belongs to another account"), "{other}");
    }
}
