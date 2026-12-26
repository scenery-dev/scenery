//! `scenery sync attention --json` and `scenery sync now --json`: what the
//! Mac app's menu bar item reads.
//!
//! `sync attention` lists the tools that need the user in Teams mode, without
//! scanning any client folder: candidates come from `state.db`
//! (`auto_manage_attempts`, `discovery_status`, `local_items`), each one's
//! state from `sync_view::for_item` (the one copy of the rules, also behind
//! `inventory --json`), and each id from the inventory's own id functions, so
//! the two commands name an item the same way. It reads `state.db` the way
//! `sync status` does: read-only, one read transaction, nothing created.
//!
//! ```json
//! {"schema": 1, "command": "sync_attention", "sign_in": "ok|none|unreadable|locked|missing|ended",
//!  "last_sync": "<RFC 3339>" | null,
//!  "items": [{"id": "skill:claude-code:x", "kind": "skill|mcp|plugin", "name": "x",
//!             "state": "held|failed|blocked|rejected|turned_off", "reason": "..."}],
//!  "skipped": 2}
//! ```
//!
//! `items` holds only `held`, `failed`, `blocked`, `rejected` and `turned_off`
//! for skills whose off was not the user's own (a `local_items` row whose
//! `prev_value` JSON has `"by":"user"`; a missing key counts as not the
//! user's, so it is listed). A plugin that is off is never listed: in Teams
//! mode nothing turns a plugin off on its own, so it is the user's choice. A row whose inventory id cannot be worked out from the database
//! alone (a skill path with no folder, an MCP slug that names no client) is
//! left out and counted in `skipped` (present only when above 0). Exit 0, or 1
//! with plain words on stderr when `state.db` is missing, locked or unreadable.
//! A revoked MCP server installed for this device is listed `blocked` with
//! reason `revoked`, id `mcp:shared:<key>`, as the inventory lists it.
//!
//! `sync now` asks the running daemon (socket method `sync/kick`) for one
//! discoveries tick and one sync tick. Exit 0 started, 1 the runner is not
//! running.
//!
//! ```json
//! {"schema": 1, "command": "sync_now", "started": true, "message": "Sync started."}
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use camino::Utf8Path;
use rusqlite::Connection;
use scenery_daemon::managed_paths::{inventory, inventory_plugins, sync_view};
use scenery_ipc::Endpoint;
use serde::Serialize;

use crate::doctor::{Db, OpenErr};
use crate::status::{last_sync_rfc3339, sign_in_of};

const NEEDS_THE_USER: &[&str] = &["held", "failed", "blocked", "rejected", "turned_off"];

#[derive(Debug, Serialize)]
pub(crate) struct AttentionReport {
    pub schema: u32,
    pub command: &'static str,
    pub sign_in: &'static str,
    pub last_sync: Option<String>,
    pub items: Vec<AttentionItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct AttentionItem {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One thing to ask `for_item` about, with the id the inventory gives it.
struct Candidate {
    id: String,
    kind: &'static str,
    name: String,
    /// What `for_item` is keyed by (a plugin: `name@marketplace`).
    slug: String,
    path: PathBuf,
    /// Built from the skill's `local_items` row (the source of truth for a
    /// turned-off skill and its id).
    from_local_row: bool,
}

/// `~/x` as an absolute path under `home` (the database may hold either form).
fn unmask(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

/// The inventory id of a skill at `path`, from the path alone: the client is
/// named by the folder the skill sits in. `None` when there is no such folder.
fn skill_candidate(slug: &str, path: &str, home: &Path) -> Option<Candidate> {
    let abs = unmask(path, home);
    let root = abs.parent().filter(|r| !r.as_os_str().is_empty())?;
    if !abs.is_absolute() {
        return None;
    }
    let client = inventory::skill_client(root, home);
    Some(Candidate {
        id: inventory::skill_item_id(&client, slug),
        kind: "skill",
        name: slug.to_string(),
        slug: slug.to_string(),
        path: abs,
        from_local_row: false,
    })
}

/// An MCP server: the slug is `<client name>:<key>`, the path `<config>#<key>`.
fn mcp_candidate(slug: &str, path: &str, home: &Path) -> Option<Candidate> {
    let (client_name, key) = slug.split_once(':')?;
    if client_name.is_empty() || key.is_empty() {
        return None;
    }
    let client = inventory::mcp_client_label(client_name);
    Some(Candidate {
        id: inventory::mcp_item_id(&client, key),
        kind: "mcp",
        name: key.to_string(),
        slug: key.to_string(),
        path: unmask(path, home),
        from_local_row: false,
    })
}

/// A Claude Code plugin: the slug is its `installed_plugins.json` key
/// (`name@marketplace`). A plugin from a Scenery-made marketplace is one
/// `local_items` item of its own, so its Claude Code listing is not a candidate.
fn plugin_candidate(slug: &str, path: &str, home: &Path) -> Option<Option<Candidate>> {
    let (name, market) = match slug.rsplit_once('@') {
        Some((n, m)) => (n, Some(m)),
        None => (slug, None),
    };
    if name.is_empty() {
        return None;
    }
    if market.is_some_and(|m| m.starts_with("scn-")) {
        return Some(None);
    }
    Some(Some(Candidate {
        id: inventory_plugins::plugin_item_id("claude-code", name, market),
        kind: "plugin",
        name: name.to_string(),
        slug: slug.to_string(),
        path: unmask(path, home),
        from_local_row: false,
    }))
}

fn rows<T>(
    conn: &Connection,
    sql: &str,
    f: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    match conn.prepare(sql) {
        Ok(mut st) => st.query_map([], f)?.collect(),
        // A table an older database lacks.
        Err(e) if e.to_string().contains("no such table") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// True when a `local_items` skill row that is turned off records
/// `"by":"user"` in its `prev_value`. A missing key, or a value that is not
/// JSON, is not the user's.
fn off_by_user(conn: &Connection, slug: &str) -> rusqlite::Result<bool> {
    let prevs: Vec<Option<String>> = match conn
        .prepare(
            "SELECT prev_value FROM local_items \
             WHERE kind = 'skill' AND slug = ?1 AND state IN ('disabled', 'off')",
        )
        .and_then(|mut st| {
            st.query_map([slug], |r| r.get::<_, Option<String>>(0))?
                .collect()
        }) {
        Ok(v) => v,
        Err(e) if e.to_string().contains("no such table") => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok(prevs.into_iter().flatten().any(|p| {
        serde_json::from_str::<serde_json::Value>(&p)
            .ok()
            .and_then(|v| v.get("by").and_then(|b| b.as_str()).map(|b| b == "user"))
            .unwrap_or(false)
    }))
}

/// Does this device have a record of the skill at this path: an attempt row,
/// a marker row, or a `local_items` row for the slug that is not `removed`?
/// (Rows are matched by the path as stored and as unmasked.)
fn has_local_skill_record(conn: &Connection, slug: &str, stored: &str, abs: &Path) -> Result<bool> {
    let abs = abs.to_string_lossy();
    let abs_attempt =
        scenery_core::state::path_row_key(conn, "auto_manage_attempts", "source_path", &abs)?;
    let abs_marker = scenery_core::state::path_row_key(conn, "managed_path_markers", "path", &abs)?;
    let q = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<bool> {
        match conn.query_row(sql, params, |r| r.get::<_, i64>(0)) {
            Ok(n) => Ok(n > 0),
            Err(e) if e.to_string().contains("no such table") => Ok(false),
            Err(e) => Err(e.into()),
        }
    };
    Ok(q(
        "SELECT COUNT(*) FROM auto_manage_attempts WHERE source_path IN (?1, ?2) AND slug = ?3",
        &[&stored, &abs_attempt, &slug],
    )? || q(
        "SELECT COUNT(*) FROM managed_path_markers \
         WHERE kind = 'skill' AND path IN (?1, ?2) AND slug = ?3",
        &[&stored, &abs_marker, &slug],
    )? || q(
        "SELECT COUNT(*) FROM local_items WHERE kind = 'skill' AND slug = ?1 AND state != 'removed'",
        &[&slug],
    )?)
}

/// Reads everything from `conn` (the caller keeps one read transaction open).
pub(crate) fn collect(conn: &Connection, home: &Path, root: &Utf8Path) -> Result<AttentionReport> {
    let has_row = rows(conn, "SELECT COUNT(*) FROM auth_tokens", |r| {
        r.get::<_, i64>(0)
    })?
    .first()
    .is_some_and(|n| *n > 0);
    let registry = rows(
        conn,
        "SELECT registry_url FROM auth_tokens ORDER BY saved_at DESC LIMIT 1",
        |r| r.get::<_, String>(0),
    )?
    .into_iter()
    .next();
    let ended = scenery_core::auth::session_ended(conn)?;
    let revoked = scenery_core::auth::device_revoked(conn)?;
    let sign_in = sign_in_of(has_row, registry.as_deref(), ended, revoked, root);
    let last_sync = rows(
        conn,
        "SELECT value FROM meta WHERE key = 'last_sync_at'",
        |r| r.get::<_, String>(0),
    )?
    .into_iter()
    .next()
    .and_then(|v| last_sync_rfc3339(&v));

    let mut skipped = 0u32;
    let mut cands: Vec<Candidate> = Vec::new();
    fn take(cands: &mut Vec<Candidate>, skipped: &mut u32, c: Option<Candidate>) {
        match c {
            Some(c) => cands.push(c),
            None => *skipped += 1,
        }
    }

    // Skills the auto-manage tick held, blocked or failed on.
    for (slug, path) in rows(
        conn,
        "SELECT slug, source_path FROM auto_manage_attempts \
         WHERE status IN ('held', 'blocked', 'failed') ORDER BY slug, source_path",
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )? {
        take(
            &mut cands,
            &mut skipped,
            skill_candidate(&slug, &path, home),
        );
    }

    // What the server said about this Mac's discoveries.
    for (kind, slug, path) in rows(
        conn,
        "SELECT kind, slug, source_path FROM discovery_status ORDER BY kind, slug, source_path",
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )? {
        match kind.as_str() {
            // A skill row is a candidate only while this device still has the
            // skill: a cached row for a path it no longer has (a copy set
            // aside) is never listed, whatever the server's reason.
            "skill" => match skill_candidate(&slug, &path, home) {
                // A path in the runner's own data folder (a turned-off skill's
                // parked copy, `<data>/disabled/<slug>`) is the same skill as
                // its `local_items` row, never another item.
                Some(c) if c.path.starts_with(root.as_std_path()) => {}
                Some(c) if !has_local_skill_record(conn, &slug, &path, &c.path)? => {}
                other => take(&mut cands, &mut skipped, other),
            },
            "mcp" => take(&mut cands, &mut skipped, mcp_candidate(&slug, &path, home)),
            "plugin" => match plugin_candidate(&slug, &path, home) {
                Some(Some(c)) => cands.push(c),
                // A Scenery-made marketplace's plugin: its own item elsewhere.
                Some(None) => {}
                None => skipped += 1,
            },
            _ => skipped += 1,
        }
    }

    // Skills turned off. The row's id is the inventory id. A plugin turned off
    // is never listed: in Teams mode nothing turns a plugin off on its own, so
    // every one is the user's own choice.
    for (id, slug) in rows(
        conn,
        "SELECT id, slug FROM local_items \
         WHERE kind = 'skill' AND state IN ('disabled', 'off') ORDER BY id",
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )? {
        cands.push(Candidate {
            id,
            kind: "skill",
            name: slug.clone(),
            slug,
            path: PathBuf::new(),
            from_local_row: true,
        });
    }

    let mut found: BTreeMap<String, AttentionItem> = BTreeMap::new();
    for c in cands {
        if found.contains_key(&c.id) {
            continue;
        }
        let view = sync_view::for_item(conn, c.kind, &c.slug, &c.path)?;
        if !NEEDS_THE_USER.contains(&view.state) {
            continue;
        }
        if view.state == "turned_off" {
            // A plugin that is off is never something that needs the user. A
            // turned-off skill is listed once, from its `local_items` row
            // (its id): any other candidate of that slug reads turned off by
            // name only.
            if c.kind != "skill" || !c.from_local_row || off_by_user(conn, &c.slug)? {
                continue;
            }
        }
        found.insert(
            c.id.clone(),
            AttentionItem {
                id: c.id,
                kind: c.kind.to_string(),
                name: c.name,
                state: view.state,
                reason: view
                    .reason
                    .map(|r| scenery_core::path_mask::mask_user_paths(&r)),
            },
        );
    }

    // MCP servers installed for this device that IT revoked (the inventory's
    // `mcp:shared:<key>` items, `blocked`/`revoked`) until the runner tears
    // them down.
    for name in rows(
        conn,
        "SELECT m.mcp_server_name FROM mcp_installations m \
         JOIN artifact_revocations r \
           ON r.artifact_type = 'mcp_server' AND r.artifact_key = m.mcp_server_id \
         ORDER BY m.mcp_server_name",
        |r| r.get::<_, String>(0),
    )? {
        let key = scenery_daemon::mcp_server_slug(&name);
        if key.is_empty() || key == "scenery" {
            continue;
        }
        let id = format!("mcp:shared:{key}");
        found.entry(id.clone()).or_insert(AttentionItem {
            id,
            kind: "mcp".to_string(),
            name,
            state: "blocked",
            reason: Some("revoked".to_string()),
        });
    }

    Ok(AttentionReport {
        schema: 1,
        command: "sync_attention",
        sign_in: sign_in.as_str(),
        last_sync,
        items: found.into_values().collect(),
        skipped: (skipped > 0).then_some(skipped),
    })
}

/// Opens `state.db` the way `sync status` does and collects the report.
pub(crate) fn collect_in(
    root: &Utf8Path,
    home: &Path,
    busy: std::time::Duration,
) -> Result<AttentionReport> {
    let db = match Db::open_with(root, busy) {
        Ok(db) => db,
        Err(OpenErr::Missing) => {
            anyhow::bail!("Scenery has no local data yet (state.db is missing)")
        }
        Err(OpenErr::Busy) => anyhow::bail!(
            "Scenery's data is busy right now (state.db is locked); try again in a moment"
        ),
        Err(OpenErr::Bad(_)) => anyhow::bail!("could not read Scenery's data (state.db)"),
    };
    collect(db.conn(), home, root).map_err(|e| {
        let busy = e
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(crate::doctor::is_busy);
        if busy {
            anyhow::anyhow!(
                "Scenery's data is busy right now (state.db is locked); try again in a moment"
            )
        } else {
            anyhow::anyhow!("could not read Scenery's data (state.db)")
        }
    })
}

fn render_text(r: &AttentionReport) -> String {
    use std::fmt::Write as _;
    let mut out = format!("sign in: {}\n", r.sign_in);
    if r.items.is_empty() {
        out.push_str("Nothing needs attention.\n");
    }
    for i in &r.items {
        let _ = match &i.reason {
            Some(why) => writeln!(out, "{:<10} {} {} ({why})", i.state, i.kind, i.name),
            None => writeln!(out, "{:<10} {} {}", i.state, i.kind, i.name),
        };
    }
    if let Some(n) = r.skipped {
        let _ = writeln!(out, "{n} not listed (could not be identified)");
    }
    out
}

/// Prints the report; the exit code is 0, or 1 (words on stderr, nothing on
/// `out`) when the data cannot be read.
pub(crate) fn run_in(
    root: &Utf8Path,
    home: &Path,
    json: bool,
    out: &mut dyn std::io::Write,
) -> i32 {
    match collect_in(root, home, std::time::Duration::from_secs(2)) {
        Ok(r) => {
            let text = if json {
                serde_json::to_string_pretty(&r).map(|s| s + "\n")
            } else {
                Ok(render_text(&r))
            };
            match text {
                Ok(t) if out.write_all(t.as_bytes()).is_ok() => 0,
                _ => 1,
            }
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub(crate) fn run(json: bool) -> Result<i32> {
    let root = scenery_core::state::AppState::resolve_root_dir()
        .map_err(|_| anyhow::anyhow!("could not find Scenery's data folder"))?;
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    Ok(run_in(&root, &home, json, &mut std::io::stdout()))
}

// ── sync now ─────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub(crate) struct NowReport {
    pub schema: u32,
    pub command: &'static str,
    pub started: bool,
    pub message: String,
}

const NOT_RUNNING: &str = "The Scenery runner is not running.";

/// One length-prefixed JSON-RPC call on the daemon endpoint, as
/// `auth/reload` does it. `None` when nothing answers (no daemon, a dead
/// socket or pipe, no reply). The reply is framed, so nothing relies on a
/// half-close (a Windows pipe has none).
async fn daemon_call(endpoint: &Endpoint, method: &str) -> Option<serde_json::Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::{timeout, Duration};

    let stream = timeout(
        Duration::from_secs(2),
        scenery_ipc::IpcStream::connect(endpoint),
    )
    .await
    .ok()?
    .ok()?;
    let (mut reader, mut writer) = stream.into_split();
    let body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": {}
    }))
    .ok()?;
    writer
        .write_all(&(body.len() as u32).to_be_bytes())
        .await
        .ok()?;
    writer.write_all(&body).await.ok()?;
    writer.flush().await.ok()?;
    let frame = timeout(Duration::from_secs(10), async {
        loop {
            let mut len = [0u8; 4];
            reader.read_exact(&mut len).await?;
            let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
            reader.read_exact(&mut buf).await?;
            // Notifications carry no id; the answer to ours does.
            let v: serde_json::Value = serde_json::from_slice(&buf).unwrap_or_default();
            if v.get("id").is_some() {
                return Ok::<_, std::io::Error>(v);
            }
        }
    })
    .await
    .ok()?
    .ok()?;
    frame.get("result").cloned()
}

pub(crate) async fn now_report(endpoint: &Endpoint) -> NowReport {
    let answer = daemon_call(endpoint, "sync/kick").await;
    let started = answer
        .as_ref()
        .and_then(|r| r.get("started"))
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    let message = answer
        .as_ref()
        .and_then(|r| r.get("message"))
        .and_then(|m| m.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| NOT_RUNNING.to_string());
    NowReport {
        schema: 1,
        command: "sync_now",
        started,
        message,
    }
}

/// [`now_report`] on `root`'s endpoint; a root with no endpoint reads as
/// "not running".
pub(crate) async fn now_report_in(root: &Utf8Path) -> NowReport {
    match scenery_core::state::endpoint_in(root) {
        Ok(endpoint) => now_report(&endpoint).await,
        Err(_) => NowReport {
            schema: 1,
            command: "sync_now",
            started: false,
            message: NOT_RUNNING.to_string(),
        },
    }
}

/// Asks the running daemon for one sync. Exit 0 started, 1 not running.
pub(crate) async fn run_now(json: bool) -> Result<i32> {
    let root = scenery_core::state::AppState::resolve_root_dir()
        .map_err(|_| anyhow::anyhow!("could not find Scenery's data folder"))?;
    let report = now_report_in(&root).await;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.message);
    }
    Ok(if report.started { 0 } else { 1 })
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sync_attention_tests.rs"]
mod sync_attention_tests;
