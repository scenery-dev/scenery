//! One sync state per inventory item (Teams mode), read from `state.db`.
//!
//! Rules, first match wins: `turned_off`, `held`, `blocked`, `failed`,
//! `rejected`, `in_review`, `approved`, `synced`, `tracked`, `not_sent`. Every
//! read is read-only. A query that fails reads as "no row"; callers that must
//! not guess (the inventory) check the tables with [`tables_readable`] first.
//! An `auto_manage_attempts` row in status `revoked` or `skipped` matches no
//! rule, so the item falls through to the later ones.
//!
//! While the user has an own skill turned off (`scenery local disable` under a
//! runner) its marker row is gone and its `local_items` row is `disabled`, so
//! `own` is FALSE and `state` is `turned_off`. A consumer must offer "Turn on"
//! from `state == turned_off`, never from `own`; turn on itself refuses a
//! skill IT removed meanwhile.
use anyhow::Result;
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

/// `Ok(None)` for no row and for a table an older database does not have yet;
/// any other failure (a lock, a broken file, a column that is not there) is an
/// error, never "no row".
fn found<T>(r: rusqlite::Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) if e.to_string().contains("no such table") => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The sync state of one item. `slug` is the item's name (a plugin: its
/// `name@marketplace` key); `source_path` is where it lives (a skill: the
/// entry in the client's folder, an MCP server: `<config>#<key>`, a Claude
/// Code plugin: `<installed_plugins.json>#<key>`).
///
/// Any read error is returned: the caller must then show no state at all.
pub fn for_item(db: &Connection, kind: &str, slug: &str, source_path: &Path) -> Result<SyncView> {
    let raw = source_path.to_string_lossy().into_owned();
    // The form the upload gave the path, which the server's rows carry. An
    // MCP server's own name keeps the computer name there.
    let masked = if kind == "mcp" {
        super::mcp_discovery::wire_source_path(&raw, slug)
    } else {
        scenery_core::path_mask::mask_user_paths(&raw)
    };
    // The same item can be recorded under its link or its real path. The
    // attempt and marker tables keep paths in `path_key::stored` form.
    let stored = scenery_core::path_key::stored(source_path);
    let real = scenery_core::path_key::canonical(source_path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let key = |table: &str, column: &str, p: &str| {
        scenery_core::state::path_row_key(db, table, column, p)
    };

    // Local records are keyed by name; a plugin's is its name alone.
    let local_name = if kind == "plugin" {
        slug.split('@').next().unwrap_or(slug)
    } else {
        slug
    };
    let local: Vec<String> = match db
        .prepare("SELECT state FROM local_items WHERE kind = ?1 AND (slug = ?2 OR slug = ?3)")
        .and_then(|mut st| {
            st.query_map([kind, slug, local_name], |r| r.get::<_, String>(0))?
                .collect()
        }) {
        Ok(v) => v,
        Err(e) if e.to_string().contains("no such table") => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let local_is = |s: &[&str]| local.iter().any(|l| s.contains(&l.as_str()));

    // Exact path first, then its `~` form, then the real path.
    let mut attempt: Option<Attempt> = None;
    for (p, by_place) in [
        Some((&stored, true)),
        Some((&masked, false)),
        real.as_ref().map(|r| (r, true)),
    ]
    .into_iter()
    .flatten()
    {
        let p = if by_place {
            key("auto_manage_attempts", "source_path", p)?
        } else {
            p.clone()
        };
        let row = found(db.query_row(
            "SELECT status, reason FROM auto_manage_attempts \
             WHERE slug = ?1 AND source_path = ?2",
            [slug, p.as_str()],
            |r| {
                Ok(Attempt {
                    status: r.get(0)?,
                    reason: r.get(1)?,
                })
            },
        ))?;
        // Only the statuses the table names; `revoked` and `skipped` fall through.
        if let Some(a) = row.filter(|a| {
            matches!(
                a.status.as_str(),
                "managed" | "tracked" | "held" | "blocked" | "failed"
            )
        }) {
            attempt = Some(a);
            break;
        }
    }
    let att = |s: &str| attempt.as_ref().filter(|a| a.status == s);

    let server = found(db.query_row(
        "SELECT discovery_id, status, tracked_reason, blocked_reason, skill_id, \
                request_id, request_status \
         FROM discovery_status WHERE kind = ?1 AND source_path IN (?2, ?3) \
         ORDER BY fetched_at DESC LIMIT 1",
        [kind, raw.as_str(), masked.as_str()],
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
    ))?
    .unwrap_or_default();
    let request = server.request_status.as_deref();
    let server_status = server.status.as_deref();

    // A marker at the item's path or its real path (a link into the shared
    // folder), or for an MCP server the `<config>:<key>` form the pusher writes.
    let mut marker_paths = vec![stored.clone()];
    marker_paths.extend(real.clone());
    if let Some((cfg, entry)) = stored.rsplit_once('#') {
        marker_paths.push(format!("{cfg}:{entry}"));
    }
    let mut marker: Option<(Option<String>, Option<String>)> = None;
    for p in &marker_paths {
        let p = key("managed_path_markers", "path", p)?;
        let row = found(db.query_row(
            "SELECT origin, skill_id FROM managed_path_markers \
             WHERE kind = ?1 AND slug = ?2 AND path = ?3",
            [kind, slug, p.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ))?;
        if row.is_some() {
            marker = row;
            break;
        }
    }

    let own = kind == "skill"
        && (marker.as_ref().and_then(|m| m.0.as_deref()) == Some("auto_managed")
            || local_is(&["synced"]));

    // What a server row `blocked` means depends on who blocked it: IT's revoke
    // is the only IT decision; an ingest or security-scan refusal is a failed
    // sync; a runner hold echoed back is ignored (the local attempt row is the
    // authority for those).
    let server_blocked = (server_status == Some("blocked"))
        .then(|| server.blocked_reason.as_deref().unwrap_or_default());
    let server_revoked = server_blocked == Some("revoked");
    let server_refused = server_blocked
        .filter(|r| *r != "revoked" && !is_runner_hold_reason(r))
        .map(str::to_string);

    // "Synced": the daemon took it over (attempt `managed`, an `auto_managed`
    // marker, a handed-over `local_items` row) or it is a catalog install. A
    // free-mode (`local_managed`) or other skill marker alone is not. For an
    // MCP server or plugin any marker but a free-mode one still counts.
    let marker_origin = marker.as_ref().map(|m| m.0.as_deref().unwrap_or_default());
    let synced_by_marker = match marker_origin {
        None => false,
        Some(o) if kind == "skill" => o == "auto_managed",
        Some(o) => o != "local_managed",
    };
    // Keyed by name, so it counts only for the item at the canonical folder
    // (or a link to it): a same-named copy in another client folder is not
    // the catalog install.
    let in_canonical = |p: &Path| p.parent().is_some_and(|d| d.ends_with(".agents/skills"));
    let at_canonical =
        in_canonical(source_path) || real.as_deref().is_some_and(|r| in_canonical(Path::new(r)));
    let catalog_installed = kind == "skill" && at_canonical && {
        let skill_id = marker.as_ref().and_then(|m| m.1.as_deref());
        match super::local::still_installed(db, slug, skill_id) {
            Ok(b) => b,
            Err(e) if e.to_string().contains("no such table") => false,
            Err(e) => return Err(e.into()),
        }
    };

    let (state, reason): (&'static str, Option<String>) = if local_is(&["disabled", "off"]) {
        ("turned_off", None)
    } else if let Some(a) = att("held") {
        ("held", a.reason.clone())
    } else if let Some(a) = att("blocked") {
        ("blocked", a.reason.clone().or(server_refused.clone()))
    } else if server_revoked {
        ("blocked", Some("revoked".to_string()))
    } else if let Some(a) = att("failed") {
        ("failed", a.reason.clone())
    } else if let Some(r) = server_refused {
        ("failed", Some(r))
    } else if request == Some("rejected") {
        ("rejected", None)
    } else if request == Some("pending")
        || (server_status == Some("submitted") && request != Some("approved"))
    {
        // An approved request outranks a discovery status the server has not
        // moved on from `submitted` yet.
        ("in_review", None)
    } else if request == Some("approved") {
        ("approved", None)
    } else if att("managed").is_some()
        || synced_by_marker
        || local_is(&["synced"])
        || catalog_installed
    {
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
    } else if server.discovery_id.is_some() || server.status.is_some() {
        // The server has a row for it: it was reported ("Seen on this Mac").
        ("tracked", None)
    } else {
        ("not_sent", None)
    };

    Ok(SyncView {
        state,
        reason,
        skill_id: server.skill_id.clone().or_else(|| marker.and_then(|m| m.1)),
        discovery_id: server.discovery_id,
        request_id: server.request_id,
        own,
    })
}

/// A hold reason the runner itself reports (its classifier's holds and the
/// suspicious-marker holds). On a cached server row it is only an echo.
/// `secrets_detected` is also an ingest outcome (the server's own secret
/// check), so on a server row it reads as a refused sync; a local hold for
/// it is an attempt row and wins first anyway.
fn is_runner_hold_reason(r: &str) -> bool {
    (r != "secrets_detected" && super::foreign::LOCAL_HOLD_REASONS.contains(&r))
        || r.starts_with("suspicious")
        || r == "held"
        || r == "held_by_backend"
}

#[cfg(test)]
#[path = "sync_view_tests.rs"]
mod tests;
