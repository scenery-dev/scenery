//! One sync state per inventory item (Teams mode), read from `state.db`.
//!
//! Rules, first match wins: `turned_off`, `held`, `blocked`, `failed`,
//! `rejected`, `in_review`, `approved`, `synced`, `tracked`, `not_sent`. Every
//! read is read-only. A query that fails reads as "no row"; callers that must
//! not guess (the inventory) check the tables with [`tables_readable`] first.
//! An `auto_manage_attempts` row in status `revoked` or `skipped` matches no
//! rule, so the item falls through to the later ones.
use rusqlite::Connection;
use serde::Serialize;
use std::path::Path;

/// What Scenery knows about one item's sync, as `inventory --json` prints it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncView {
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovery_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub own: bool,
}

/// Every table `for_item` reads, readable (or absent: an older database has no
/// `discovery_status` yet and reads as empty). A locked or broken database is
/// `false`, so the caller reports "unavailable" instead of a wrong state.
pub fn tables_readable(db: &Connection) -> bool {
    [
        "auto_manage_attempts",
        "local_items",
        "managed_path_markers",
        "discovery_status",
    ]
    .iter()
    .all(|t| {
        match db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(_) => true,
            Err(e) => e.to_string().contains("no such table"),
        }
    })
}

struct Attempt {
    status: String,
    reason: Option<String>,
}

#[derive(Default)]
struct Server {
    discovery_id: Option<String>,
    status: Option<String>,
    tracked_reason: Option<String>,
    blocked_reason: Option<String>,
    skill_id: Option<String>,
    request_id: Option<String>,
    request_status: Option<String>,
}

/// The sync state of one item. `slug` is the item's name (a plugin: its
/// `name@marketplace` key); `source_path` is where it lives (a skill: the
/// entry in the client's folder, an MCP server: `<config>#<key>`, a Claude
/// Code plugin: `<installed_plugins.json>#<key>`).
pub fn for_item(db: &Connection, kind: &str, slug: &str, source_path: &Path) -> SyncView {
    let raw = source_path.to_string_lossy().into_owned();
    let masked = scenery_core::path_mask::mask_user_paths(&raw);
    let paths = [raw.as_str(), masked.as_str()];

    // Local records are keyed by name; a plugin's is its name alone.
    let local_name = if kind == "plugin" {
        slug.split('@').next().unwrap_or(slug)
    } else {
        slug
    };
    let local: Vec<String> = db
        .prepare("SELECT state FROM local_items WHERE kind = ?1 AND (slug = ?2 OR slug = ?3)")
        .and_then(|mut st| {
            st.query_map([kind, slug, local_name], |r| r.get::<_, String>(0))?
                .collect()
        })
        .unwrap_or_default();
    let local_is = |s: &[&str]| local.iter().any(|l| s.contains(&l.as_str()));

    let attempt: Option<Attempt> = db
        .query_row(
            "SELECT status, reason FROM auto_manage_attempts \
             WHERE slug = ?1 AND source_path IN (?2, ?3) \
             ORDER BY last_try DESC LIMIT 1",
            [slug, paths[0], paths[1]],
            |r| {
                Ok(Attempt {
                    status: r.get(0)?,
                    reason: r.get(1)?,
                })
            },
        )
        .ok()
        // Only the statuses the table names; the rest fall through.
        .filter(|a| {
            matches!(
                a.status.as_str(),
                "managed" | "tracked" | "held" | "blocked" | "failed"
            )
        });
    let att = |s: &str| attempt.as_ref().filter(|a| a.status == s);

    let server = db
        .query_row(
            "SELECT discovery_id, status, tracked_reason, blocked_reason, skill_id, \
                    request_id, request_status \
             FROM discovery_status WHERE kind = ?1 AND source_path IN (?2, ?3) \
             ORDER BY fetched_at DESC LIMIT 1",
            [kind, paths[0], paths[1]],
            |r| {
                Ok(Server {
                    discovery_id: r.get(0)?,
                    status: r.get(1)?,
                    tracked_reason: r.get(2)?,
                    blocked_reason: r.get(3)?,
                    skill_id: r.get(4)?,
                    request_id: r.get(5)?,
                    request_status: r.get(6)?,
                })
            },
        )
        .ok()
        .unwrap_or_default();
    let request = server.request_status.as_deref();
    let server_status = server.status.as_deref();

    // A marker at the item's path or its real path (a link into the shared
    // folder), or for an MCP server the `<config>:<key>` form.
    let mut marker_paths = vec![raw.clone()];
    if let Ok(real) = std::fs::canonicalize(source_path) {
        marker_paths.push(real.to_string_lossy().into_owned());
    }
    if let Some((cfg, key)) = raw.rsplit_once('#') {
        marker_paths.push(format!("{cfg}:{key}"));
    }
    let mut marker: Option<(Option<String>, Option<String>)> = None;
    for p in &marker_paths {
        let row = db
            .query_row(
                "SELECT origin, skill_id FROM managed_path_markers \
                 WHERE kind = ?1 AND slug = ?2 AND path = ?3",
                [kind, slug, p.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if row.is_some() {
            marker = row;
            break;
        }
    }

    let own = kind == "skill"
        && (marker.as_ref().and_then(|m| m.0.as_deref()) == Some("auto_managed")
            || local_is(&["synced"]));

    let (state, reason): (&'static str, Option<String>) = if local_is(&["disabled", "off"]) {
        ("turned_off", None)
    } else if let Some(a) = att("held") {
        ("held", a.reason.clone())
    } else if let Some(a) = att("blocked") {
        (
            "blocked",
            a.reason.clone().or(server.blocked_reason.clone()),
        )
    } else if server_status == Some("blocked") {
        ("blocked", server.blocked_reason.clone())
    } else if let Some(a) = att("failed") {
        ("failed", a.reason.clone())
    } else if request == Some("rejected") {
        ("rejected", None)
    } else if request == Some("pending") || server_status == Some("submitted") {
        ("in_review", None)
    } else if request == Some("approved") {
        ("approved", None)
    } else if att("managed").is_some() || marker.is_some() || local_is(&["synced"]) {
        ("synced", None)
    } else if let Some(a) = att("tracked") {
        (
            "tracked",
            a.reason.clone().or(server.tracked_reason.clone()),
        )
    } else if server
        .tracked_reason
        .as_deref()
        .is_some_and(|r| !r.is_empty())
    {
        ("tracked", server.tracked_reason.clone())
    } else {
        ("not_sent", None)
    };

    SyncView {
        state,
        reason,
        skill_id: server.skill_id.clone().or_else(|| marker.and_then(|m| m.1)),
        discovery_id: server.discovery_id,
        request_id: server.request_id,
        own,
    }
}

#[cfg(test)]
#[path = "sync_view_tests.rs"]
mod tests;
