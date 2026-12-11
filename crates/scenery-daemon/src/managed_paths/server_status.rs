//! Cache of the server's status for this Mac's discoveries (Teams mode).
//!
//! The discoveries tick POSTs what this Mac has; the server then decides
//! (adopted, blocked, waiting for IT review, ...). One read per tick brings
//! those answers back into `discovery_status` so the Mac app can say, per tool,
//! what the server thinks, without a network call of its own.

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection};
use scenery_core::http::AsyncSendTrackedExt;
use scenery_core::state::AppState;
use serde::Deserialize;

/// One cached row, as read back by [`load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRow {
    pub kind: String,
    pub slug: String,
    pub source_path: String,
    pub discovery_id: Option<String>,
    pub status: Option<String>,
    pub tracked_reason: Option<String>,
    pub blocked_reason: Option<String>,
    pub skill_id: Option<String>,
    pub share_status: Option<String>,
    pub request_id: Option<String>,
    pub request_status: Option<String>,
    pub request_decision: Option<String>,
    pub fetched_at: i64,
}

#[derive(Deserialize, Default)]
struct ListResponse {
    #[serde(default)]
    items: Vec<ServerRow>,
}

#[derive(Deserialize)]
struct ServerRow {
    #[serde(default)]
    id: Option<String>,
    kind: String,
    slug: String,
    source_path: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    blocked_reason: Option<String>,
    #[serde(default)]
    tracked_reason: Option<String>,
    #[serde(default)]
    skill: Option<SkillInfo>,
    #[serde(default)]
    request: Option<RequestInfo>,
}

#[derive(Deserialize)]
struct SkillInfo {
    #[serde(default)]
    skill_id: Option<String>,
    #[serde(default)]
    share_status: Option<String>,
}

#[derive(Deserialize)]
struct RequestInfo {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    decision: Option<String>,
}

/// Read the server's rows for `device_id` and replace the cache with them in one
/// transaction. Any error (network, non-2xx, bad body, database) leaves the
/// cached rows untouched. Returns the number of rows stored.
///
/// The server has no paging on this route (it returns every row), so this is
/// one GET per call. Rows of other devices are dropped here as well, so a
/// backend that ignores `device_id` is still handled.
pub async fn refresh(
    http: &reqwest::Client,
    registry_url: &str,
    token: &str,
    state: &AppState,
    device_id: &str,
) -> Result<usize> {
    let url = format!(
        "{}/portal/managed-paths/discoveries",
        registry_url.trim_end_matches('/')
    );
    let resp = http
        .get(&url)
        .query(&[("status", "all"), ("device_id", device_id)])
        .header(
            scenery_core::http::RUNNER_VERSION_HEADER,
            scenery_core::http::RUNNER_VERSION,
        )
        .bearer_auth(token)
        .send_tracked()
        .await
        .context("discovery status: GET failed")?;
    if !resp.status().is_success() {
        return Err(anyhow!(
            "discovery status: server answered {}",
            resp.status()
        ));
    }
    let body: ListResponse = resp
        .json()
        .await
        .context("discovery status: unreadable response")?;
    let now = scenery_core::timefmt::now_unix();
    let rows: Vec<StatusRow> = body
        .items
        .into_iter()
        .filter(|r| r.device_id.as_deref() == Some(device_id))
        .map(|r| StatusRow {
            kind: r.kind,
            slug: r.slug,
            source_path: r.source_path,
            discovery_id: r.id,
            status: r.status,
            tracked_reason: r.tracked_reason,
            blocked_reason: r.blocked_reason,
            skill_id: r.skill.as_ref().and_then(|s| s.skill_id.clone()),
            share_status: r.skill.and_then(|s| s.share_status),
            request_id: r.request.as_ref().and_then(|q| q.id.clone()),
            request_status: r.request.as_ref().and_then(|q| q.status.clone()),
            request_decision: r.request.and_then(|q| q.decision),
            fetched_at: now,
        })
        .collect();
    let db_path = state.db_path.clone();
    tokio::task::spawn_blocking(move || replace_all(&db_path, &rows))
        .await
        .context("discovery status: write task")?
}

fn replace_all(db_path: &camino::Utf8Path, rows: &[StatusRow]) -> Result<usize> {
    let mut conn = Connection::open(db_path).context("discovery status: open state DB")?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM discovery_status", [])?;
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO discovery_status (kind, slug, source_path, discovery_id, \
             status, tracked_reason, blocked_reason, skill_id, share_status, request_id, \
             request_status, request_decision, fetched_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for r in rows {
            ins.execute(params![
                r.kind,
                r.slug,
                r.source_path,
                r.discovery_id,
                r.status,
                r.tracked_reason,
                r.blocked_reason,
                r.skill_id,
                r.share_status,
                r.request_id,
                r.request_status,
                r.request_decision,
                r.fetched_at
            ])?;
        }
    }
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM discovery_status", [], |r| r.get(0))?;
    tx.commit()?;
    Ok(n as usize)
}

/// Every cached row, ordered by kind, slug, path.
pub fn load(state: &AppState) -> Result<Vec<StatusRow>> {
    let conn = Connection::open(&state.db_path).context("discovery status: open state DB")?;
    let mut st = conn.prepare(
        "SELECT kind, slug, source_path, discovery_id, status, tracked_reason, blocked_reason, \
         skill_id, share_status, request_id, request_status, request_decision, fetched_at \
         FROM discovery_status ORDER BY kind, slug, source_path",
    )?;
    let rows = st
        .query_map([], |r| {
            Ok(StatusRow {
                kind: r.get(0)?,
                slug: r.get(1)?,
                source_path: r.get(2)?,
                discovery_id: r.get(3)?,
                status: r.get(4)?,
                tracked_reason: r.get(5)?,
                blocked_reason: r.get(6)?,
                skill_id: r.get(7)?,
                share_status: r.get(8)?,
                request_id: r.get(9)?,
                request_status: r.get(10)?,
                request_decision: r.get(11)?,
                fetched_at: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
#[path = "server_status_tests.rs"]
mod tests;
