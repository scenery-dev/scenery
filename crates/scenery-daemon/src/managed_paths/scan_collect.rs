//! Storage-free collector for `scenery scan --once`.
//!
//! Runs the daemon's own discovery rules (skills via
//! [`discoveries::collect_discoveries_in`], MCP servers via
//! [`mcp_discovery::collect_mcp_discoveries_in`], plugins via the
//! [`scanner`] walkers) against an in-memory schema, so a scan leaves no
//! state dir, DB file or any other file behind. Every `source_path` is
//! `~`-masked, plugin details carry only the allowlisted manifest strings,
//! and the batch is cut to the backend's report limits.

use super::discoveries::{self, DiscoveryItem};
use super::{foreign, marker, mcp_discovery, paths, scanner};
use anyhow::Result;
use std::path::Path;
use tracing::warn;

/// Most items the backend accepts in one scan report.
pub const MAX_REPORT_ITEMS: usize = 5000;
/// Most entries the backend accepts in an MCP item's `detail.args`.
pub const MAX_ARGS: usize = 256;
/// Longest single `detail.args` entry the backend accepts, in bytes.
pub const MAX_ARG_BYTES: usize = 4096;
/// Budget for the serialized item list. The backend caps the whole report
/// body at 8 MiB; 64 KiB is left for the envelope (format, identity, ...).
pub const MAX_ITEMS_BYTES: usize = 8 * 1024 * 1024 - 64 * 1024;

/// What [`collect_for_scan`] found, cut to the backend's limits.
#[derive(Debug, Clone)]
pub struct Collected {
    pub items: Vec<DiscoveryItem>,
    /// Items left out to fit the limits (skills only, unless MCP servers and
    /// plugins alone are over them).
    pub dropped: usize,
}

/// Collect every skill, shadow MCP server and plugin on this machine for a
/// one-shot scan report. `include_args` is the `auto_submit_mcp` answer from
/// `GET /scan/session`: redacted MCP args travel only when it is true.
///
/// Reads only. The marker DB is in memory and starts empty, so nothing is
/// treated as Scenery-managed and nothing is written anywhere. The one read of
/// the real `state.db` (read-only, only when it exists) reports a free-mode
/// skill as a plain skill instead of a suspicious one.
pub fn collect_for_scan(home: &Path, include_args: bool) -> Result<Collected> {
    let conn = scenery_core::state::ephemeral_schema_connection()?;
    let mut items = discoveries::collect_discoveries_in(&conn, &discoveries::extra_roots());
    unflag_free_mode_skills(&mut items);
    let clients = scenery_mcp::setup::detect_ai_clients();
    for mcp in mcp_discovery::collect_mcp_discoveries_in(&conn, &clients, include_args) {
        items.push(discoveries::mcp_item_to_discovery_item(mcp));
    }
    if let Some(plugins_dir) = paths::plugins_dir() {
        items.extend(collect_plugins(&plugins_dir));
    }
    for item in &mut items {
        item.source_path = mask_home(&item.source_path, home);
        item.local = None;
    }
    let dropped = enforce_limits(&mut items, MAX_REPORT_ITEMS, MAX_ITEMS_BYTES);
    Ok(Collected { items, dropped })
}

/// A skill whose sidecar names it Scenery-managed reads as suspicious
/// (`unverified_managed_marker`) against the empty in-memory schema. When the
/// real `state.db` (opened read-only, only if it exists) has a `local_managed`
/// row at its path, free mode manages it: it is reported as a plain skill with
/// its classifier detail instead. Never skipped. Any DB failure leaves the
/// items as they are.
fn unflag_free_mode_skills(items: &mut [DiscoveryItem]) {
    let flagged = |i: &DiscoveryItem| {
        i.kind == "skill"
            && i.detail
                .as_ref()
                .and_then(|d| d.get("suspicious_reason"))
                .and_then(|v| v.as_str())
                == Some("unverified_managed_marker")
    };
    if !items.iter().any(flagged) {
        return;
    }
    let Some(conn) = open_state_db_read_only() else {
        return;
    };
    let ctx = foreign::ClassifyContext::from_env().for_scan();
    for item in items.iter_mut().filter(|i| flagged(i)) {
        let path = Path::new(&item.source_path);
        if marker::is_local_managed_path(&conn, path) {
            item.detail = foreign::classify_skill(path, &item.slug, &ctx)
                .treatment
                .detail();
        }
    }
}

/// This user's `state.db`, read-only and immutable (no lock, no journal,
/// `-wal` or `-shm` file), when the file exists. Never creates it.
fn open_state_db_read_only() -> Option<rusqlite::Connection> {
    let db = scenery_core::state::AppState::resolve_root_dir()
        .ok()?
        .join("state.db");
    if !db.as_std_path().is_file() {
        return None;
    }
    scenery_core::state::open_read_only_immutable(db.as_std_path()).ok()
}

/// Top-level and marketplace plugins as `kind: "plugin"` items. `detail`
/// holds `name`, `version` and `description` from
/// [`scanner::sanitize_plugin_manifest`] only, plus the marketplace name for
/// the nested layout (`null` for a top-level plugin).
fn collect_plugins(plugins_dir: &Path) -> Vec<DiscoveryItem> {
    let mut found = Vec::new();
    for (label, scan) in [
        ("plugins", scanner::scan_plugins_dir(plugins_dir)),
        (
            "marketplaces",
            scanner::scan_plugin_marketplaces(plugins_dir, &Default::default()),
        ),
    ] {
        match scan {
            Ok(list) => found.extend(list),
            Err(e) => warn!(error = %e, label, "scan_collect: plugin scan failed — skipping"),
        }
    }
    let marketplaces = plugins_dir.join("marketplaces");
    let mut items = Vec::with_capacity(found.len());
    for m in found {
        let manifest = m.payload.get("manifest_json").cloned().unwrap_or_default();
        let clean = scanner::sanitize_plugin_manifest(&manifest);
        let marketplace = m
            .source_path
            .strip_prefix(&marketplaces)
            .ok()
            .and_then(|rest| rest.components().next())
            .map(|c| c.as_os_str().to_string_lossy().to_string());
        let detail = serde_json::json!({
            "name": clean.get("name"),
            "version": clean.get("version"),
            "description": clean.get("description"),
            "marketplace": marketplace,
        });
        items.push(DiscoveryItem {
            kind: "plugin".to_string(),
            slug: m.slug,
            source_path: m.source_path.to_string_lossy().to_string(),
            canonical_hash: m.canonical_hash,
            detail: Some(detail),
            local: None,
        });
    }
    items
}

/// `~`-mask `value` with the shared upload helper: `home` first, then any
/// other `/Users/<x>`, `/home/<x>` or `C:\Users\<x>` prefix.
fn mask_home(value: &str, home: &Path) -> String {
    scenery_core::path_mask::mask_user_paths_in(value, Some(home))
}

/// Fit `items` to the backend's limits: at most `max_items` items, MCP
/// `detail.args` cut to [`MAX_ARGS`] entries of at most [`MAX_ARG_BYTES`]
/// bytes, and the serialized list within `max_bytes`. Over the byte budget,
/// every item's `args` is dropped first (the inventory survives without
/// them). Items are then dropped skills first (from the end): an MCP server
/// or plugin is cut only when they alone are over a limit. Returns how many
/// items were dropped.
pub fn enforce_limits(items: &mut Vec<DiscoveryItem>, max_items: usize, max_bytes: usize) -> usize {
    let found = items.len();
    // Skills first, then everything else, so cutting from the end takes
    // skills before any MCP server or plugin. Stable: order within each
    // group is kept.
    items.sort_by_key(|i| i.kind != "skill");
    let skills = items.iter().filter(|i| i.kind == "skill").count();
    if items.len() > max_items {
        warn!(
            found = items.len(),
            max_items, "scan_collect: too many items — skills left out of the report"
        );
        let cut = (items.len() - max_items).min(skills);
        items.drain(skills - cut..skills);
        items.truncate(max_items);
    }
    for item in items.iter_mut() {
        if let Some(args) = args_mut(item) {
            cap_args(args);
        }
    }
    if serialized_len(items) <= max_bytes {
        return found - items.len();
    }
    warn!("scan_collect: report over the size budget — dropping MCP args");
    for item in items.iter_mut() {
        if let Some(obj) = item.detail.as_mut().and_then(|d| d.as_object_mut()) {
            obj.remove("args");
        }
    }
    let lens: Vec<usize> = items
        .iter()
        .map(|item| serde_json::to_vec(item).map(|v| v.len()).unwrap_or(0))
        .collect();
    // `[` + `]` + one comma between neighbours.
    let size = |n: usize, sum: usize| 2 + sum + n.saturating_sub(1);
    let mut keep = vec![true; items.len()];
    let (mut n, mut sum) = (lens.len(), lens.iter().sum::<usize>());
    // Skills from the end first, then the rest from the end.
    let skills = items.iter().filter(|i| i.kind == "skill").count();
    let order = (0..skills).rev().chain((skills..items.len()).rev());
    for idx in order {
        if size(n, sum) <= max_bytes {
            break;
        }
        keep[idx] = false;
        n -= 1;
        sum -= lens[idx];
        warn!("scan_collect: report over the size budget — dropping an item");
    }
    let mut flags = keep.into_iter();
    items.retain(|_| flags.next().unwrap_or(true));
    found - items.len()
}

fn args_mut(item: &mut DiscoveryItem) -> Option<&mut Vec<serde_json::Value>> {
    item.detail.as_mut()?.get_mut("args")?.as_array_mut()
}

fn cap_args(args: &mut Vec<serde_json::Value>) {
    args.truncate(MAX_ARGS);
    for arg in args.iter_mut() {
        if let Some(s) = arg.as_str() {
            if s.len() > MAX_ARG_BYTES {
                let mut cut = MAX_ARG_BYTES;
                while !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                *arg = serde_json::Value::String(s[..cut].to_string());
            }
        }
    }
}

fn serialized_len(items: &[DiscoveryItem]) -> usize {
    serde_json::to_vec(items)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "scan_collect_tests.rs"]
mod scan_collect_tests;
