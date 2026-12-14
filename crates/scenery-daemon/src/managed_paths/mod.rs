//! Managed-paths filesystem reconciler — Phase F1.
//!
//! On daemon startup, scans two watched paths, migrates existing plugins and
//! MCP entries into Scenery's DB as locally-owned submissions, and backs up
//! originals before taking ownership.
//!
//! # Watched paths (macOS + Linux)
//!
//! | Path                  | What we scan                              |
//! |-----------------------|-------------------------------------------|
//! | `~/.claude/plugins/`  | Immediate subdirs, excluding Anthropic    |
//! |                       | plumbing dirs (marketplaces/cache/data)   |
//! | `~/.claude.json`      | `mcpServers` object (excluding `scenery`) |
//!
//! Skills are NOT migrated here. Since AUTO-MANAGE Phase 8 (plan
//! `context/2026-11-16-auto-manage-adoption-plan.md`) every skill found on the
//! device, including those under `~/.claude/skills/`, goes through
//! `discoveries.rs` and the auto-manage converter (`auto_manage.rs`); the old
//! F1 skill migrator re-adopted skills that auto-manage already tracked.
//!
//! # Idempotency
//!
//! Every item is keyed by its absolute path in the `managed_path_markers`
//! SQLite table.  A second run of `migrate_existing` is a no-op for already-
//! marked items.
//!
//! # Failure handling
//!
//! `migrate_existing` logs per-item failures and continues.  The function
//! itself returns `Ok(MigrationReport)` unless something catastrophic prevents
//! even opening the DB.  Migration failure must NOT crash the daemon.

pub mod authoring;
pub mod auto_manage;
pub mod builtin;
pub mod catalog_uninstall;
pub mod conversion;
pub mod discoveries;
pub mod drift;
pub mod durable;
pub mod foreign;
pub mod inventory;
mod inventory_governed_mcp;
pub mod inventory_governed_plugin;
pub mod inventory_plugins;
pub mod links;
pub mod local;
pub mod local_edits;
pub mod marker;
pub mod mcp_args;
pub mod mcp_discovery;
pub mod migrator;
pub mod native_cleanup;
pub mod own_uninstall;
pub mod paths;
pub mod plugin_marketplace;
pub mod projection_outcome;
pub mod pusher;
pub mod rollback;
pub mod scan_collect;
pub mod scanner;
pub mod server_status;
pub mod skill_merge;
pub mod sync_use;
pub mod sync_view;
pub mod takeover;
pub mod tracked;

/// Serializes every test that mutates process-global state (`$HOME`,
/// `SCENERY_DISABLE_FILESYSTEM_RECONCILER`).
///
/// This MUST be a single shared static. A `static` is per-module, so a
/// per-file `ENV_MUTEX` in each test file yields independent locks and no
/// cross-file serialization — which is the bug this replaces.
#[cfg(test)]
pub(crate) static ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

use anyhow::Result;
use scenery_core::state::AppState;
use std::{path::PathBuf, sync::Arc};
use tracing::{info, warn};

pub use conversion::recover_daemon_conversions as recover_interrupted_conversions;

// ── Never-paired guard ────────────────────────────────────────────────────────

/// Adoption alert surfaced to connecting MCP clients, stamped with the time it
/// was set. Shared by `run_daemon`, every `DaemonContext` and `auth/reload`.
pub type PendingAlert = Arc<std::sync::Mutex<Option<(String, std::time::Instant)>>>;

/// No `auth_tokens` row, no `device_id` / `device_uuid` in `sync_state`, no
/// `installed_skills` row, and no `managed_path_markers` row whose origin is not
/// `local_managed`. A DB error answers `false` (today's behavior). Read-only.
///
/// Such a daemon was installed but never signed in: it must upload nothing
/// and write no file. A runner that was signed in before (tokens gone, but
/// skills installed or tools managed) is not "never paired".
pub fn never_paired(state: &AppState) -> bool {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        &state.db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM auth_tokens)
            AND NOT EXISTS (SELECT 1 FROM sync_state
                            WHERE key IN ('device_id', 'device_uuid'))
            AND NOT EXISTS (SELECT 1 FROM installed_skills)
            AND NOT EXISTS (SELECT 1 FROM managed_path_markers
                            WHERE origin IS NOT ?1)",
        [marker::ORIGIN_LOCAL_MANAGED],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// Set once [`signed_in_setup`] has run in this process.
static SIGNED_IN_SETUP_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// How many times [`signed_in_setup`] actually ran (tests only).
#[cfg(test)]
pub(crate) static SIGNED_IN_SETUP_RUNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn reset_signed_in_setup() {
    SIGNED_IN_SETUP_DONE.store(false, std::sync::atomic::Ordering::SeqCst);
    SIGNED_IN_SETUP_RUNS.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// Tests only: [`signed_in_setup`] blocks its thread this many milliseconds
/// before its file work, so a test can hold it "in progress".
#[cfg(test)]
pub(crate) static SETUP_HOLD_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
fn setup_test_hold() {
    let ms = SETUP_HOLD_MS.load(std::sync::atomic::Ordering::SeqCst);
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

fn filesystem_reconciler_disabled() -> bool {
    std::env::var("SCENERY_DISABLE_FILESYSTEM_RECONCILER").is_ok()
}

/// The start-up work that writes files: `builtin::ensure_builtin_skill`, then
/// `ManagedPathsReconciler::migrate_existing` (with the adoption alert). Runs at
/// most once per process (process-wide `AtomicBool`); returns whether it ran.
/// Honors `SCENERY_DISABLE_FILESYSTEM_RECONCILER` as today.
///
/// `run_daemon` calls it at start on a daemon that was paired before; the
/// sync controller calls it whenever a sign-in starts sync (`auth/reload`,
/// Claude Code `/mcp` Authenticate, `scenery_login`, the background start
/// retry), so a fresh install gets the built-in skill and its plugin/MCP
/// migration at sign-in. A never-paired
/// state is refused here too (nothing runs, the flag stays unset).
pub async fn signed_in_setup(
    state: Arc<AppState>,
    registry_url: String,
    alert: PendingAlert,
) -> bool {
    if filesystem_reconciler_disabled() {
        info!("managed_paths: SCENERY_DISABLE_FILESYSTEM_RECONCILER set — skipping migration");
        return false;
    }
    let probe = Arc::clone(&state);
    if tokio::task::spawn_blocking(move || never_paired(&probe))
        .await
        .unwrap_or(true)
    {
        return false;
    }
    if SIGNED_IN_SETUP_DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    #[cfg(test)]
    SIGNED_IN_SETUP_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

    // Discoveries and drift wait while this runs, so neither sees the
    // built-in skill before its marker row exists.
    let _gate = setup_gate().write().await;
    // The work (recursive plugin copies, DB writes, the migration POSTs) runs
    // on a blocking thread: on the daemon's single-threaded runtime it would
    // stall every connected client. The POSTs are driven through the runtime
    // handle, whose I/O the runtime thread keeps serving.
    let handle = tokio::runtime::Handle::current();
    let joined = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        setup_test_hold();
        handle.block_on(setup_work(state, registry_url, alert));
    })
    .await;
    if let Err(e) = joined {
        warn!(error = %e, "managed_paths: signed-in setup task failed");
    }
    true
}

/// Held for writing while [`signed_in_setup`] runs; discoveries and drift
/// hold it for reading for a whole cycle.
pub(crate) fn setup_gate() -> &'static tokio::sync::RwLock<()> {
    static GATE: std::sync::OnceLock<tokio::sync::RwLock<()>> = std::sync::OnceLock::new();
    GATE.get_or_init(|| tokio::sync::RwLock::new(()))
}

/// True while [`signed_in_setup`] is doing its file work.
#[cfg(test)]
pub(crate) fn setup_in_progress() -> bool {
    setup_gate().try_read().is_err()
}

/// The body of [`signed_in_setup`], in order: built-in skill, then F1
/// migration with the adoption alert. Runs on a blocking thread.
async fn setup_work(state: Arc<AppState>, registry_url: String, alert: PendingAlert) {
    // The built-in skill that teaches the AI client to use Scenery's
    // authoring tools is written (or refreshed after an upgrade) before
    // anything is scanned.
    match builtin::ensure_builtin_skill(&state) {
        Ok(outcome) => info!(?outcome, "startup: built-in authoring skill"),
        Err(e) => {
            warn!(error = %e, "startup: could not write the built-in authoring skill (non-fatal)")
        }
    }

    // ── F1: Managed-paths first-run migration ─────────────────────────────
    //
    // Scans ~/.claude/plugins/ and ~/.claude.json; migrates anything not
    // already tracked in `managed_path_markers`. Failure is non-fatal.
    //
    // One-shot adoption alert surfaced to the first connecting MCP client.
    // Headless installs (e.g. openclaw) set SCENERY_HEADLESS=1 to suppress
    // the in-client alert and rely on the portal banner instead.
    let headless = std::env::var("SCENERY_HEADLESS").is_ok();
    match ManagedPathsReconciler::new(state, registry_url) {
        Ok(reconciler) => match reconciler.migrate_existing().await {
            Ok(report) => {
                info!(
                    plugins = report.plugins_migrated,
                    mcps = report.mcps_migrated,
                    errors = report.errors.len(),
                    "managed_paths: first-run migration complete"
                );
                let adopted = report.plugins_migrated + report.mcps_migrated;
                if adopted > 0 && !headless {
                    let msg = format!(
                        "Scenery adopted {adopted} tool(s) for governance \
                         ({} plugin(s), {} MCP server(s)). They are private \
                         and pending IT review — review them in the portal, or run \
                         `scenery migrate rollback` to undo.",
                        report.plugins_migrated, report.mcps_migrated
                    );
                    if let Ok(mut guard) = alert.lock() {
                        *guard = Some((msg, std::time::Instant::now()));
                    }
                }
            }
            Err(e) => warn!(
                error = %e,
                "managed_paths: migration failed; daemon continues without ownership"
            ),
        },
        Err(e) => {
            warn!(error = %e, "managed_paths: reconciler initialisation failed; skipping migration");
        }
    }
}

/// Everything `run_daemon` does to files at start, in order: the
/// active-skill self-heal, the stale `scenery` MCP entry repair, the
/// command-skill de-bloat, the native-marketplace cleanup, and then (only
/// when the daemon was paired before) [`signed_in_setup`]. On a never-paired
/// daemon the self-heal has no installed skill to push, the native cleanup
/// has no marker row or journal entry for a native plugin path (it removes a
/// sidecar only when one of those names it), the MCP entry repair is skipped
/// unless this is a pkg install, and the de-bloat is skipped. Honors
/// `SCENERY_DISABLE_FILESYSTEM_RECONCILER`.
pub async fn startup_file_work(state: &AppState, registry_url: &str, alert: PendingAlert) {
    if filesystem_reconciler_disabled() {
        info!("managed_paths: SCENERY_DISABLE_FILESYSTEM_RECONCILER set — skipping start-up file work");
        return;
    }

    // Self-heal: re-push any active installed skill whose canonical
    // ~/.agents/skills dir is missing (e.g. removed by the v1.0.67 cleanup
    // pass). Installed skills must always show in every client's list.
    let one_shot_pusher = ManagedPathsPusher::new(state);
    match push_missing_active_skills(state, &one_shot_pusher) {
        Ok(n) if n > 0 => info!(
            healed = n,
            "heal: re-pushed installed skills missing from ~/.claude/skills/"
        ),
        Ok(_) => {}
        Err(e) => warn!(error = %e, "heal: active-skill self-heal failed (non-fatal)"),
    }

    // Self-heal: rewrite any `scenery` MCP entry in a known AI-client config
    // (~/.claude.json, Cursor, Windsurf, ...) whose `command` is a stale
    // absolute path — either removed by a later `brew upgrade`, or a
    // pre-efb7fe1 versioned Homebrew Cellar path — back to the current stable
    // bin path. Covers machines upgraded headlessly over SSH, where the brew
    // post_install `mcp setup` hook can't run. Idempotent; only the `scenery`
    // entry is touched.
    //
    // A never-paired daemon edits no client config (the one exception is a
    // pkg/MDM install, where IT chose to wire clients) and deletes no folder:
    // the de-bloat below removes folders by name only, so a user's own skill
    // with one of those names would go.
    let unpaired = never_paired(state);
    if unpaired && !scenery_core::pkg_mode::is_pkg_managed() {
        info!("heal: never paired — stale scenery MCP entries are left until sign-in");
    } else {
        let repaired_mcp_clients = scenery_mcp::setup::repair_stale_mcp_entries();
        if !repaired_mcp_clients.is_empty() {
            info!(
                clients = ?repaired_mcp_clients,
                "heal: rewrote stale scenery MCP command to the stable bin path"
            );
        }
    }

    // De-bloat: remove Scenery's own management command-skills (/scenery,
    // /skill-*, /mcp-*) from ~/.claude/skills/. User skills are untouched.
    if !unpaired {
        match scenery_mcp::setup::uninstall_claude_skills() {
            Ok(removed) if !removed.is_empty() => info!(
                removed = removed.len(),
                "debloat: removed Scenery command-skills from ~/.claude/skills/"
            ),
            Ok(_) => {}
            Err(e) => warn!(error = %e, "debloat: command-skill removal failed (non-fatal)"),
        }
    }

    // Native-content cleanup: earlier builds adopted plugins from Anthropic's
    // official marketplace (`external_plugins/`). Undo that bookkeeping
    // before migration runs. Idempotent; never modifies plugin files.
    match native_cleanup::cleanup_native_markers(state) {
        Ok(r) if r.is_noop() => {}
        Ok(r) => info!(
            sidecars = r.sidecars_removed,
            native_dirs_with_state_removed = r.native_dirs_with_state_removed,
            marker_rows = r.marker_rows_removed,
            journal_entries = r.journal_entries_removed,
            "managed_paths: native-marketplace cleanup complete"
        ),
        Err(e) => {
            warn!(error = %e, "managed_paths: native-marketplace cleanup failed (non-fatal)")
        }
    }

    if never_paired(state) {
        info!("managed_paths: never paired — built-in skill and migration wait for sign-in");
    } else {
        signed_in_setup(Arc::new(state.clone()), registry_url.to_string(), alert).await;
    }
}
pub use discoveries::DiscoveriesScanner;
pub use drift::DriftScanner;
pub use marker::ManagedPathMarker;
pub use mcp_discovery::{collect_mcp_discoveries, McpDiscoveryDetail, McpDiscoveryItem};
pub use plugin_marketplace::{
    has_bundled_skill_record, install_plugin_bundle, list_governed_plugins, plugin_has_local_state,
    plugins_bundling_skill, remove_bundled_skill, uninstall_marketplace, uninstall_plugin_bundle,
    BundledSkill, PartialTeardown, PluginBundle,
};
pub use pusher::{push_missing_active_skills, ManagedPathsPusher};

/// Wire the F2 pusher into `scenery_core::installer` uninstalls (user uninstalls
/// via the user remover, registry-sync cleanup via the projection remover), so
/// every uninstall path also removes the native `~/.agents/skills/<slug>` dir and the
/// `~/.claude/skills/<slug>` link. Idempotent; call once at process start.
pub fn register_core_hooks() {
    // Not a user uninstall (those use the user remover below): the only
    // caller is the registry-sync cleanup of a skill IT deleted upstream. That
    // is an IT-driven removal, so the kill switch wins over a failed edit
    // backup, and IT is told.
    scenery_core::installer::register_skill_projection_remover(|state, slug| {
        let out = ManagedPathsPusher::new(state).remove_skill_for_revoke(slug)?;
        if out.backup_failure.is_some() {
            crate::sync::reconciler::record_revoke_backup_failure(state, slug);
        }
        Ok(())
    });
    scenery_core::installer::register_skill_user_remover(|state, slug| {
        own_uninstall::uninstall_projection_detailed(state, slug).map(|(_, own)| own)
    });
}
pub use rollback::{list_backups, rollback, BackupSummary, RollbackReport};
pub use scanner::MigrationItem;

/// Error recorded in `MigrationReport` for a single item that failed.
#[derive(Debug)]
pub struct MigrationError {
    pub slug: String,
    pub kind: ItemKind,
    pub message: String,
}

/// Which category of managed path item this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Plugin,
    Mcp,
}

impl std::fmt::Display for ItemKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ItemKind::Plugin => write!(f, "plugin"),
            ItemKind::Mcp => write!(f, "mcp"),
        }
    }
}

/// Summary produced by one `migrate_existing` run.
#[derive(Debug, Default)]
pub struct MigrationReport {
    pub plugins_migrated: usize,
    pub mcps_migrated: usize,
    pub backed_up_to: Option<PathBuf>,
    pub errors: Vec<MigrationError>,
}

/// Top-level reconciler.  Cheaply cloneable via `Arc<AppState>`.
pub struct ManagedPathsReconciler {
    state: Arc<AppState>,
    registry_url: String,
    http_client: reqwest::Client,
}

impl ManagedPathsReconciler {
    pub fn new(state: Arc<AppState>, registry_url: String) -> Result<Self> {
        let http_client = scenery_core::http::async_client_builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| anyhow::anyhow!("failed to build HTTP client for managed_paths: {e}"))?;
        Ok(Self {
            state,
            registry_url,
            http_client,
        })
    }

    /// Discover all three watched paths, migrate anything not already tracked.
    /// Idempotent — safe to call multiple times.
    pub async fn migrate_existing(&self) -> Result<MigrationReport> {
        // Resolve all watched paths via the home dir.
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("managed_paths: HOME directory not resolvable"))?;

        let plugins_dir = home.join(".claude").join("plugins");
        let claude_json = home.join(".claude.json");

        // Compute a single ISO-8601 timestamp for this migration run's backup dir.
        let now_ts = scenery_core::timefmt::stamp_compact(scenery_core::timefmt::now());
        let backup_root = home.join(".claude").join(".scenery-backup").join(&now_ts);

        let mut report = MigrationReport {
            backed_up_to: Some(backup_root.clone()),
            ..Default::default()
        };

        // ── Plugins ───────────────────────────────────────────────────────────
        // Two layouts: legacy immediate-child dirs under ~/.claude/plugins/, and
        // the real nested marketplace tree (marketplaces/<mp>/{plugins,external_plugins}/).
        // The marketplace walk classifies each plugin and skips Anthropic-native ones.
        let mut plugin_items = match scanner::scan_plugins_dir(&plugins_dir) {
            Ok(items) => items,
            Err(e) => {
                warn!(error = %e, "managed_paths: failed to scan plugins dir; skipping plugins");
                vec![]
            }
        };
        // Marketplaces Scenery made for linked repos are not the user's
        // plugins (see `own_marketplace_names`).
        let own_marketplaces = own_marketplace_names(&self.state.db_path, &plugins_dir, &home);
        match scanner::scan_plugin_marketplaces(&plugins_dir, &own_marketplaces) {
            Ok(items) => plugin_items.extend(items),
            Err(e) => {
                warn!(error = %e, "managed_paths: failed to scan plugin marketplaces; skipping nested plugins");
            }
        }

        for item in plugin_items {
            let slug = item.slug.clone();
            match migrator::migrate_item(
                &item,
                &backup_root,
                &self.state,
                &self.registry_url,
                &self.http_client,
            )
            .await
            {
                Ok(true) => {
                    info!(slug = %slug, kind = %item.kind, "managed_paths: migrated");
                    report.plugins_migrated += 1;
                }
                Ok(false) => {}
                Err(e) => {
                    warn!(slug = %slug, error = %e, "managed_paths: migration failed for plugin");
                    report.errors.push(MigrationError {
                        slug,
                        kind: ItemKind::Plugin,
                        message: e.to_string(),
                    });
                }
            }
        }

        // ── MCP servers from ~/.claude.json ───────────────────────────────────
        let mcp_items = match scanner::scan_claude_json(&claude_json) {
            Ok(items) => items,
            Err(e) => {
                warn!(error = %e, "managed_paths: failed to scan ~/.claude.json; skipping mcpServers");
                vec![]
            }
        };

        for item in mcp_items {
            let slug = item.slug.clone();
            match migrator::migrate_item(
                &item,
                &backup_root,
                &self.state,
                &self.registry_url,
                &self.http_client,
            )
            .await
            {
                Ok(true) => {
                    info!(slug = %slug, kind = %item.kind, "managed_paths: migrated");
                    report.mcps_migrated += 1;
                }
                Ok(false) => {}
                Err(e) => {
                    warn!(slug = %slug, error = %e, "managed_paths: migration failed for mcp");
                    report.errors.push(MigrationError {
                        slug,
                        kind: ItemKind::Mcp,
                        message: e.to_string(),
                    });
                }
            }
        }

        Ok(report)
    }
}

/// The marketplaces Scenery made in Claude Code for linked repos: those its
/// records name, and, so a `state.db` that will not open cannot make the
/// answer smaller, every `scn-*` marketplace that `known_marketplaces.json`
/// registers as a `directory` under `<home>/.claude/plugins/marketplaces/`.
fn own_marketplace_names(
    db_path: &camino::Utf8Path,
    plugins_dir: &std::path::Path,
    home: &std::path::Path,
) -> std::collections::HashSet<String> {
    let mut names: std::collections::HashSet<String> = rusqlite::Connection::open(db_path)
        .map(|c| {
            local::market_marketplaces(&c)
                .into_iter()
                .map(|m| m.name)
                .collect()
        })
        .unwrap_or_default();
    let base = home.join(".claude/plugins/marketplaces");
    let known = std::fs::read_to_string(plugins_dir.join("known_marketplaces.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    if let Some(map) = known.as_ref().and_then(|v| v.as_object()) {
        for (name, entry) in map {
            let src = entry.get("source");
            let is_dir =
                src.and_then(|s| s.get("source")).and_then(|v| v.as_str()) == Some("directory");
            let under_base = src
                .and_then(|s| s.get("path"))
                .and_then(|v| v.as_str())
                .is_some_and(|p| std::path::Path::new(p).starts_with(&base));
            if name.starts_with("scn-") && is_dir && under_base {
                names.insert(name.clone());
            }
        }
    }
    names
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "mod_tests.rs"]
mod mod_tests;

#[cfg(test)]
#[path = "links_tests.rs"]
mod links_tests;

#[cfg(test)]
#[path = "uninstall_hook_tests.rs"]
mod uninstall_hook_tests;

#[cfg(test)]
#[path = "unpaired_tests.rs"]
mod unpaired_tests;
