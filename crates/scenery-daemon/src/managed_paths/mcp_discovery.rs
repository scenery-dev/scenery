//! Shadow-AI discovery, runner task R1: a **read-only** scanner that
//! enumerates MCP servers configured in AI clients outside Scenery
//! governance.
//!
//! This module never writes to any AI client config file. It builds
//! [`McpDiscoveryItem`]s from [`scenery_mcp::setup::detect_ai_clients`]
//! and [`scenery_mcp::setup::read_all_mcp_entries`] — the latter already
//! covers both on-disk formats (JSON clients, JSONC included, and Codex's
//! TOML `[mcp_servers]` table), so this scanner needs no parser of its own.
//!
//! Wiring these items into the existing discoveries batch POST
//! (`discoveries.rs`) is a separate task (R2) — this module only collects
//! and redacts.
//!
//! # Privacy (revised 2026-11-16, owner decision 6) — shape-based over-redaction
//!
//! History: an earlier revision screened `args`/`url` with a denylist of
//! secret-shaped patterns, and code review found that leaks by construction
//! (`["--token", "opaque-value"]`, a `"Authorization: Bearer <token>"` string,
//! a token in a URL path, ...). The ruling that followed was that `args` never
//! leave the device at all. The owner has since decided IT needs the command
//! line to review an MCP server, so `args` now travel, under rules that do
//! not depend on guessing which strings look secret.
//!
//! What is sent in [`McpDiscoveryDetail`]:
//! - identifying metadata (`client_name`, `server_key`, `transport`);
//! - `command_basename` / `command` — the executable's file name only, never
//!   its path. A `command` string that carries its own arguments is split and
//!   the arguments redacted exactly like `args`;
//! - `package_identifier` / `package` / `source_kind` — derived only from a
//!   closed set of launchers (`npx`, `bunx`, `pnpm dlx`, `uvx`, `pipx run`,
//!   `docker run`), grammar-validated (see [`derive_package_identifier`]);
//! - `url` — `scheme://host[:port]` only ([`safe_url_origin`]);
//! - `env_keys` / `header_keys` — NAMES only. Env and header VALUES never
//!   leave the machine and are never read into this struct;
//! - `args` — the REDACTED list ([`super::mcp_args::redact_args`], over-
//!   redacting and shape-based: see that module for the rules and the shared
//!   golden vectors), and only once the backend has answered an upload with
//!   `policy.auto_submit_mcp = true`. The first batch goes without args, and
//!   an org that switches `auto_submit_mcp` off stops them again.
//!   `arg_count` is always sent.
//!
//! Residual risk, accepted by the owner: a low-entropy secret in a bare
//! positional argument that happens to satisfy a launcher's package grammar
//! is not detectable from syntax. The backend repeats the redaction.
//!
//! [`McpDiscoveryItem::source_path`] gets the same `$HOME`-masking treatment
//! as `command_basename` (via [`mask_home_dir`], never the raw absolute
//! config path, which would otherwise embed the local username), and then
//! (review round 4) has `#<server key>` appended so it's unique per server,
//! not just per config file — see the field doc on
//! [`McpDiscoveryItem::source_path`] for why the plain masked path alone
//! caused a backend dedupe collision when a client config held more than one
//! shadow server.
//!
//! # What counts as "already governed" (and therefore excluded)
//!
//! 1. An entry whose value is exactly a shape the runner itself writes:
//!    [`scenery_mcp::ownership::is_runner_written_mcp_entry`] (the aggregator
//!    stdio entry naming the runner's own binary, the HTTP+OAuth entry on the
//!    recorded local port, and `pusher::push_mcp`'s per-server entry only
//!    with its `managed_path_markers` row for this file and key). The key
//!    name alone never counts: a `scenery` key with any other value is
//!    reported like any other entry. (The raw `command`/`args` are read for
//!    classification only and never reach the transmitted detail.)
//! 2. An entry Scenery installed itself: a `managed_path_markers` row of
//!    kind `mcp` at the virtual path `"<config_path>:<key>"` AND a live
//!    `mcp_installations` row for that key. A marker alone does not count: a
//!    hand-added server must always be reported to IT review, and nothing
//!    but the install path (`ManagedPathsPusher::push_mcp`) writes such a
//!    marker. (Startup used to "migrate" every `~/.claude.json` entry into a
//!    marker row, which hid it from this scan; that path is gone, and a
//!    leftover row of that kind no longer hides anything.)

use rusqlite::Connection;
use scenery_core::state::AppState;
use scenery_mcp::{
    ownership::{is_runner_written_mcp_entry, RunnerEntryRecords},
    setup::{read_all_mcp_entries, ClientConfig},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;

// ── Public types ──────────────────────────────────────────────────────────────

/// Metadata about one shadow (non-Scenery-governed) MCP server entry.
///
/// **Allowlist, not denylist** — see the module-level privacy doc. Every
/// field here is safe to transmit by construction: there is no field that
/// carries a raw `args`/`env` value or a full `url`/`command` path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpDiscoveryDetail {
    pub client_name: String,
    pub server_key: String,
    /// `"stdio"`, `"http"`, `"sse"`, or `"unknown"` — inferred from which
    /// keys are present on the entry (`command` vs `url`/`type`).
    pub transport: String,
    /// The executable's file name only — see [`command_basename_of`]. Never
    /// the full path (which could embed the local username via `$HOME`).
    pub command_basename: Option<String>,
    /// A public package/image identifier, derived only from a closed set of
    /// well-known launcher invocations — see [`derive_package_identifier`].
    /// `None` for anything else, including an unrecognized launcher; this is
    /// never a generic "first arg" dump.
    pub package_identifier: Option<String>,
    /// `scheme://host[:port]` only — see [`safe_url_origin`]. Never carries
    /// userinfo, path, query, or fragment.
    pub url: Option<String>,
    /// `env` key names only. Values are never read into this struct.
    pub env_keys: Vec<String>,
    /// `headers` key names only (e.g. `"Authorization"`). Values are never
    /// read into this struct.
    pub header_keys: Vec<String>,
    /// Count of `args`, not their content.
    pub arg_count: usize,
    /// The executable's file name (same value as `command_basename`); the
    /// contract name the backend reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The REDACTED argument list ([`super::mcp_args::redact_args`]). `None`
    /// until the backend has said `auto_submit_mcp = true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// `public_package` | `local_path` | `remote_url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    /// The public package a launcher invocation names, when it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<super::mcp_args::PackageRef>,
}

/// One discovered shadow MCP server, ready to be folded into the existing
/// discoveries batch POST (a later task — see module docs).
#[derive(Debug, Clone, Serialize)]
pub struct McpDiscoveryItem {
    pub kind: String,
    /// `"<client_name>:<key>"` — client-qualified so the same server name in
    /// two different clients (e.g. `"github-mcp"` in both Cursor and VS
    /// Code) doesn't collide.
    pub slug: String,
    /// `"<~-masked client config path>#<server key>"` (see [`mask_home_dir`]
    /// for the masking, applied before the `#`-suffix is appended) — never
    /// the raw absolute path alone.
    ///
    /// **Must be unique per server, not per config file** (review round 4):
    /// the backend dedupes uploaded discoveries on `(user_id, kind,
    /// source_path)` (`managed_path_discoveries` unique constraint /
    /// `upload_discoveries`'s existing-row lookup). A client config file
    /// (e.g. `~/.cursor/mcp.json`) commonly holds more than one shadow MCP
    /// server; using the bare masked config path as `source_path` for every
    /// server in that file would make the 2nd+ server collide with the 1st
    /// on that dedupe key and be silently dropped by the backend as a
    /// repeat sighting. Appending `#<server key>` (the same `key` that makes
    /// [`slug`](Self::slug) unique) keeps `source_path` unique and stable
    /// per server while still surfacing the config file path for IT/audit
    /// readability.
    pub source_path: String,
    /// SHA-256 of the (already-allowlisted) [`McpDiscoveryDetail`],
    /// hex-encoded.
    pub canonical_hash: String,
    pub detail: McpDiscoveryDetail,
    /// The unredacted command line (or URL) and args, kept in memory only so
    /// the local basic check can read them. Never serialized.
    #[serde(skip)]
    pub check_input: Option<RawCheckInput>,
    /// Inventory only (never serialized, always false for the daemon's
    /// callers): the entry is exactly a shape the runner writes
    /// ([`is_runner_written_mcp_entry`]).
    #[serde(skip)]
    pub scenery_entry: bool,
    /// Inventory only: `state.db` has a marker row for this entry.
    #[serde(skip)]
    pub db_managed: bool,
}

/// Raw launch text of an MCP entry. Its `Debug` prints nothing of the content,
/// so an accidental `{:?}` cannot leak a credential.
#[derive(Clone)]
pub struct RawCheckInput {
    pub command: String,
    pub args: Vec<String>,
}

impl std::fmt::Debug for RawCheckInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RawCheckInput(..)")
    }
}

/// The command (or URL, for a remote server) and args of an entry, as written.
pub(super) fn raw_check_input(value: &serde_json::Value) -> Option<RawCheckInput> {
    let args = value
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Some(command) = value.get("command").and_then(|v| v.as_str()) {
        return Some(RawCheckInput {
            command: command.to_string(),
            args,
        });
    }
    remote_url_of(value).map(|url| RawCheckInput {
        command: url.to_string(),
        args: Vec::new(),
    })
}

// ── Scan ──────────────────────────────────────────────────────────────────────

/// Scan every detected AI client for MCP server entries that are neither
/// Scenery's own nor already governed, and return one [`McpDiscoveryItem`]
/// per shadow entry found.
///
/// Read-only: never writes to any client config file, never writes to
/// `managed_path_markers` (only reads it, to exclude entries Scenery
/// installed itself).
pub fn collect_mcp_discoveries(
    clients: &[ClientConfig],
    state: &AppState,
) -> Vec<McpDiscoveryItem> {
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "mcp_discovery: cannot open state DB — reporting nothing");
            return Vec::new();
        }
    };

    // Redacted args leave the machine only after the backend has told us (in
    // an upload response) that the org auto-submits MCP servers.
    let include_args = state
        .cached_auto_manage_policy()
        .is_some_and(|p| p.auto_submit_mcp);
    collect_mcp_discoveries_in(&conn, clients, include_args)
}

/// [`collect_mcp_discoveries`] over an already-open connection, with the
/// args decision made by the caller (the daemon reads its cached policy;
/// `scenery scan` uses the `GET /scan/session` answer). Same rules, same
/// redaction, same hash.
pub fn collect_mcp_discoveries_in(
    conn: &Connection,
    clients: &[ClientConfig],
    include_args: bool,
) -> Vec<McpDiscoveryItem> {
    collect_mcp_entries(conn, clients, include_args, false)
}

/// The inventory's view: nothing is dropped. Scenery's own entries and
/// entries `state.db` already tracks are returned with `scenery_entry` /
/// `db_managed` set so the caller labels them instead of hiding them.
pub fn collect_mcp_inventory_in(
    conn: &Connection,
    clients: &[ClientConfig],
) -> Vec<McpDiscoveryItem> {
    collect_mcp_entries(conn, clients, false, true)
}

fn collect_mcp_entries(
    conn: &Connection,
    clients: &[ClientConfig],
    include_args: bool,
    keep_all: bool,
) -> Vec<McpDiscoveryItem> {
    let mut items = Vec::new();
    // Entries a market plugin wrote belong to the plugin: they are never an
    // MCP row of their own and never reach a paid backend, but only while
    // their value is still the one the record wrote. Anything else at that
    // key is the user's.
    let owned = super::local::market_owned_config_entries(conn);
    let http_port = recorded_http_port(conn);
    // Set for what is uploaded, not for the local inventory view.
    let upload_ctx = (!keep_all).then(scenery_core::mask_context::MaskContext::current);

    for client in clients {
        if !client.config_path.exists() {
            continue;
        }
        let toml_doc = (!owned.is_empty()
            && client.format == scenery_mcp::setup::ConfigFormat::Toml)
            .then(|| scenery_mcp::setup::read_client_config(&client.config_path))
            .flatten()
            .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok());

        for entry in read_all_mcp_entries(client) {
            if super::local::plugin_owns(
                &owned,
                &client.config_path,
                &entry.key,
                &entry.value,
                toml_doc.as_ref(),
            ) {
                continue;
            }
            let virtual_path = format!("{}:{}", client.config_path.display(), entry.key);
            let marked = |key: &str| key == entry.key && has_mcp_marker(conn, &virtual_path);
            let records = RunnerEntryRecords {
                http_port,
                per_server_marked: &marked,
            };
            let scenery_entry = is_runner_written_mcp_entry(&entry.key, &entry.value, &records);
            if scenery_entry && !keep_all {
                continue;
            }

            let db_managed = is_scenery_installed(conn, &virtual_path, &entry.key);
            if db_managed && !keep_all {
                continue;
            }

            let detail = build_detail(client, &entry.key, &entry.value, include_args);
            let canonical_hash = hex_sha256_of(&detail);

            // The config file's path is not the server's name: in an upload
            // the computer name in it is masked like anywhere else.
            let mut masked_config_path = mask_home_dir(&client.config_path.display().to_string());
            if let Some(ctx) = &upload_ctx {
                masked_config_path =
                    super::mcp_args::mask_host_words(&masked_config_path, &ctx.host_names);
            }

            let mut item = McpDiscoveryItem {
                kind: "mcp".to_string(),
                // The key is user-chosen text: a credential-shaped token in it
                // is masked here too (nothing dereferences an MCP slug or
                // source path downstream; the backend masks again for old
                // runners).
                slug: super::mcp_args::mask_secret_text(&format!("{}:{}", client.name, entry.key)),
                // `#<server key>` suffix keeps this unique per server — see
                // the field doc on `McpDiscoveryItem::source_path` (review
                // round 4: without it, every server in the same client
                // config file collided on the backend's dedupe key and only
                // the first one ever got reported).
                source_path: super::mcp_args::mask_secret_text(&format!(
                    "{masked_config_path}#{}",
                    entry.key
                )),
                canonical_hash,
                detail,
                check_input: raw_check_input(&entry.value),
                scenery_entry,
                db_managed,
            };
            // What is uploaded (not the local inventory view) has this
            // computer's names masked in every field but the server's name.
            if let Some(ctx) = &upload_ctx {
                mask_item_hosts(&mut item, &ctx.host_names);
            }
            items.push(item);
        }
    }

    items
}

/// Where the computer name is masked in an MCP upload: each of `hosts` (3+
/// characters, whole word, any case, also in IDNA form) becomes `<host>` in
/// every string of `detail` that derives from the client config, EXCEPT the
/// server's name: the client name, `command`, `command_basename`,
/// `package_identifier`, every `package` field, `args`, `url`, `env_keys` and
/// `header_keys`. `transport` and `source_kind` are fixed words and
/// `arg_count` a number. The hash is recomputed over the masked detail.
///
/// The server's name is its identity and is uploaded as the user wrote it
/// (owner ruling 2026-12-26, as for the account name inside a tool's name):
/// `slug` (`<client>:<key>`), `detail.server_key` and the `#<key>` end of
/// `source_path` keep the computer name. The backend keys a discovery row by
/// `source_path` and gives `slug` back, from which `sync attention` builds the
/// id the inventory uses; masked, a server named `pc-alice` on PC-ALICE came
/// back as `<host>`, and `fs@PC-ALICE` and `fs@pc-alice.corp.example.com`
/// became one row. The config file's path before the `#` is masked where
/// `source_path` is built (`collect_mcp_entries`).
pub(super) fn mask_item_hosts(item: &mut McpDiscoveryItem, hosts: &[String]) {
    if hosts.is_empty() {
        return;
    }
    let m = |s: &mut String| *s = super::mcp_args::mask_host_words(s, hosts);
    let mo = |s: &mut Option<String>| {
        if let Some(s) = s {
            *s = super::mcp_args::mask_host_words(s, hosts);
        }
    };
    let d = &mut item.detail;
    m(&mut d.client_name);
    mo(&mut d.command);
    mo(&mut d.command_basename);
    mo(&mut d.package_identifier);
    mo(&mut d.url);
    if let Some(p) = &mut d.package {
        m(&mut p.ecosystem);
        m(&mut p.name);
        mo(&mut p.version);
    }
    for a in d.args.iter_mut().flatten() {
        m(a);
    }
    d.env_keys.iter_mut().for_each(m);
    d.header_keys.iter_mut().for_each(m);
    item.canonical_hash = hex_sha256_of(&item.detail);
}

/// `ctx` with no computer name: the masking a server's own name gets (homes
/// and SIDs as everywhere, the computer name kept).
pub(crate) fn name_context(
    ctx: &scenery_core::mask_context::MaskContext,
) -> scenery_core::mask_context::MaskContext {
    scenery_core::mask_context::MaskContext {
        host_names: Vec::new(),
        ..ctx.clone()
    }
}

/// How the local `<config path>#<key>` of an MCP entry reads in an upload,
/// and so in the server's rows (`discovery_status.source_path`): the path
/// masked like any path, the key after the last `#<key>` with the computer
/// name kept (see [`mask_item_hosts`]). With no computer name in the context
/// (macOS, Linux) this is `path_mask::mask_user_paths` exactly.
pub(crate) fn wire_source_path(local: &str, key: &str) -> String {
    let ctx = scenery_core::mask_context::MaskContext::current();
    let names = name_context(&ctx);
    let masked = scenery_core::path_mask::mask_paths_with(local, &names);
    let masked_key = scenery_core::path_mask::mask_paths_with(key, &names);
    let split = masked
        .strip_suffix(masked_key.as_str())
        .and_then(|config| config.strip_suffix('#'))
        .map(|config| (config, masked_key.as_str()))
        .or_else(|| masked.rsplit_once('#'));
    match split {
        Some((config, key)) => format!(
            "{}#{key}",
            super::mcp_args::mask_host_words(config, &ctx.host_names)
        ),
        None => super::mcp_args::mask_host_words(&masked, &ctx.host_names),
    }
}

/// The computer name masked in a SAVED upload item (`scenery scan
/// --from-file` re-posts a report another build may have written), by the
/// rule of [`mask_item_hosts`]: every string of `detail` but `server_key`,
/// the config path of `source_path`, and any other member a file may carry;
/// `slug` is left as it is.
pub fn mask_saved_item_hosts(item: &mut serde_json::Value, hosts: &[String]) {
    if hosts.is_empty() {
        return;
    }
    let key = item
        .pointer("/detail/server_key")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let Some(members) = item.as_object_mut() else {
        return;
    };
    for (name, value) in members.iter_mut() {
        match (name.as_str(), value) {
            ("slug" | "source_path", _) => {}
            ("detail", serde_json::Value::Object(detail)) => {
                for (name, value) in detail.iter_mut() {
                    if name != "server_key" {
                        super::mcp_args::mask_host_words_in_json(value, hosts);
                    }
                }
            }
            (_, value) => super::mcp_args::mask_host_words_in_json(value, hosts),
        }
    }
    if let Some(serde_json::Value::String(path)) = item.get_mut("source_path") {
        let split = key
            .as_deref()
            .and_then(|k| path.strip_suffix(k)?.strip_suffix('#').map(|c| (c, k)))
            .or_else(|| path.rsplit_once('#'));
        *path = match split {
            Some((config, key)) => {
                format!("{}#{key}", super::mcp_args::mask_host_words(config, hosts))
            }
            None => super::mcp_args::mask_host_words(path, hosts),
        };
    }
}

/// The `canonical_hash` of a saved upload item's `detail`: the hash the
/// daemon computes for the same detail when it has the shape this build
/// writes, else the SHA-256 of the JSON as serde_json writes it.
pub fn saved_detail_hash(detail: &serde_json::Value) -> String {
    match serde_json::from_value::<McpDiscoveryDetail>(detail.clone()) {
        Ok(d) => hex_sha256_of(&d),
        Err(_) => hex::encode(Sha256::digest(
            serde_json::to_vec(detail).unwrap_or_default(),
        )),
    }
}

/// True when Scenery itself installed the entry at `virtual_path` (see rule 2
/// in the module docs): a kind=`mcp` marker row at that path plus a live
/// `mcp_installations` row for `key`. A DB error reads as "not Scenery's" —
/// fail-open towards reporting, never towards hiding.
fn is_scenery_installed(conn: &Connection, virtual_path: &str, key: &str) -> bool {
    has_mcp_marker(conn, virtual_path) && has_live_installation(conn, key)
}

/// Does `state.db` hold a kind `mcp` marker row at `virtual_path`
/// (`<config path>:<key>`)? A DB error reads as no.
pub(crate) fn has_mcp_marker(conn: &Connection, virtual_path: &str) -> bool {
    crate::managed_paths::marker::marker_key(conn, virtual_path)
        .and_then(|key| {
            conn.query_row(
                "SELECT 1 FROM managed_path_markers WHERE path = ?1 AND kind = 'mcp'",
                [key],
                |_| Ok(()),
            )
        })
        .is_ok()
}

/// The daemon's recorded local MCP HTTP port, if `state.db` holds one.
pub(crate) fn recorded_http_port(conn: &Connection) -> Option<u16> {
    conn.query_row(
        "SELECT value FROM sync_state WHERE key = ?1",
        [scenery_core::state::MCP_HTTP_PORT_SYNC_STATE_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|v| v.parse().ok())
}

/// Does any `mcp_installations` row map to the config key `key`?
fn has_live_installation(conn: &Connection, key: &str) -> bool {
    let Ok(mut stmt) = conn.prepare("SELECT mcp_server_name FROM mcp_installations") else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return false;
    };
    for name in rows.flatten() {
        if crate::mcp_server_slug(&name) == key {
            return true;
        }
    }
    false
}

// ── Detail construction (allowlist) ─────────────────────────────────────────

fn build_detail(
    client: &ClientConfig,
    key: &str,
    value: &serde_json::Value,
    include_args: bool,
) -> McpDiscoveryDetail {
    let command = value.get("command").and_then(|v| v.as_str());
    let mut raw_args: Vec<String> = value
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let raw_url = remote_url_of(value);
    let type_field = value.get("type").and_then(|v| v.as_str());

    // A `command` that carries its own arguments (`npx -y pkg --api-key ..`)
    // is split: the executable is the command, the rest are ordinary args and
    // get the same redaction.
    // An ambiguous Windows command (its program cannot be told from its
    // arguments) has no command, and every word and arg goes up redacted.
    // A Windows program whose file name cannot be shown (it holds a space)
    // has no command either, but its args are masked as usual: with no
    // launcher name, no positional is kept as a package.
    let mut ambiguous = false;
    let mut unnamed = false;
    let (exe, mut from_command) = match command {
        Some(c) => {
            let split = super::mcp_args::split_command_full(c);
            ambiguous = split.ambiguous;
            unnamed = split.unnamed;
            ((!split.exe.is_empty()).then_some(split.exe), split.extras)
        }
        None => (None, Vec::new()),
    };
    from_command.extend(raw_args);
    raw_args = from_command;

    let command_basename = exe.as_deref().map(command_basename_of);
    // A version or tag can carry a token after a separator (`pkg@1.0.0-ghp_...`),
    // which the grammar accepts: such an identifier is not a package.
    let package_identifier = command_basename
        .as_deref()
        .and_then(|basename| derive_package_identifier(basename, &raw_args))
        .filter(|id| !super::mcp_args::secret_shaped(id));
    let package = command_basename
        .as_deref()
        .zip(package_identifier.as_deref())
        .and_then(|(b, id)| super::mcp_args::package_of(b, id));
    let transport = infer_transport(command, raw_url, type_field);
    let source_kind = match (transport, &package) {
        (_, Some(_)) => Some("public_package"),
        ("http" | "sse", None) => Some("remote_url"),
        ("stdio", None) => Some("local_path"),
        _ => None,
    };
    let args = if ambiguous {
        include_args.then(|| vec![super::mcp_args::REDACTED.to_string(); raw_args.len()])
    } else if unnamed {
        include_args.then(|| super::mcp_args::redact_args_for_upload("", &raw_args))
    } else {
        (include_args && command_basename.is_some()).then(|| {
            super::mcp_args::redact_args_for_upload(
                command_basename.as_deref().unwrap_or_default(),
                &raw_args,
            )
        })
    };

    McpDiscoveryDetail {
        client_name: super::mcp_args::mask_secret_text(&client.name),
        server_key: super::mcp_args::mask_secret_text(key),
        transport: transport.to_string(),
        command: command_basename.clone(),
        command_basename,
        package_identifier,
        package,
        source_kind: source_kind.map(str::to_string),
        args,
        url: raw_url.and_then(safe_url_origin),
        env_keys: object_keys(value, "env"),
        header_keys: object_keys(value, "headers"),
        arg_count: raw_args.len(),
    }
}

/// Key names of an object-valued field (`env`/`headers`). Values are never
/// read — only `.keys()` is ever touched. A name that carries a
/// credential-shaped token has the token masked ([`super::mcp_args::mask_secret_text`]).
fn object_keys(value: &serde_json::Value, field: &str) -> Vec<String> {
    value
        .get(field)
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.keys()
                .map(|k| super::mcp_args::mask_secret_text(k))
                .collect()
        })
        .unwrap_or_default()
}

/// The remote endpoint of an MCP config entry, whichever field the client
/// uses for it: `url` (Claude Code, Cursor, VS Code, Codex, Gemini SSE),
/// `serverUrl` (Windsurf, Antigravity) or `httpUrl` (Gemini CLI streamable
/// HTTP). Read for classification only, like the other raw fields.
fn remote_url_of(value: &serde_json::Value) -> Option<&str> {
    ["url", "serverUrl", "httpUrl"]
        .iter()
        .find_map(|k| value.get(*k).and_then(|v| v.as_str()))
}

fn infer_transport(
    command: Option<&str>,
    url: Option<&str>,
    type_field: Option<&str>,
) -> &'static str {
    if command.is_some() {
        return "stdio";
    }
    if url.is_some() {
        return match type_field.map(str::to_ascii_lowercase) {
            Some(t) if t == "sse" => "sse",
            _ => "http",
        };
    }
    "unknown"
}

/// Reduce `command` to its executable file name only — never the full path.
///
/// A full command path (e.g. `/Users/alice/.nvm/versions/node/v20/bin/npx`)
/// embeds the local username via `$HOME`; the basename (`npx`) is all IT
/// needs to see. Falls back to masking `$HOME` with `~` in the rare case a
/// path has no extractable file name at all (e.g. it ends in `/` or `..`),
/// as a last-resort safety net rather than ever emitting the raw string.
///
/// A Windows path (`C:\Program Files\nodejs\node.exe`, on any host) is cut at
/// its last `\` or `/`; when that leaves no file name it is masked like an
/// argument ([`super::mcp_args::mask_path`]), never sent raw.
pub(super) fn command_basename_of(command: &str) -> String {
    command_basename_of_in(command, scenery_core::home::home_dir().as_deref())
}

/// [`command_basename_of`] with an explicit home for the Unix fallback.
pub(super) fn command_basename_of_in(command: &str, home: Option<&std::path::Path>) -> String {
    if super::mcp_args::windows_path(command).is_some() {
        return match command.rsplit(['\\', '/']).next() {
            Some(name) if !name.is_empty() && name != "." && name != ".." => name.to_string(),
            _ => super::mcp_args::mask_path(command),
        };
    }
    match std::path::Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
    {
        Some(name) => name.to_string(),
        None => mask_home_dir_in(command, home),
    }
}

/// Replace the current user's `$HOME` with `~` when `value` is exactly home or
/// a path under it (whole-component prefix).
/// Used both as [`command_basename_of`]'s last-resort fallback and directly
/// on [`McpDiscoveryItem::source_path`] — a raw absolute config path embeds
/// the local username (`/Users/<username>/...`), which the allowlist policy
/// (module docs) treats the same as any other locally-identifying detail:
/// mask it rather than transmit it.
pub(crate) fn mask_home_dir(value: &str) -> String {
    mask_home_dir_in(value, scenery_core::home::home_dir().as_deref())
}

/// [`mask_home_dir`] against an explicit `home`.
///
/// Unix: exactly the code before the Windows work (`Path::strip_prefix`,
/// whole components, a `..` kept as written: `/Users/a/bin/..` is `~/bin/..`).
/// Windows: compared through `path_key::starts_with` (case-insensitive, `\\?\`
/// and `/` normalised) and the rest written with `/` (`path_key::rel_slash`);
/// a drive path holding `..` is resolved lexically first, and a UNC path
/// holding `..` is `<redacted>`, so the home never comes out through a `..`.
pub(super) fn mask_home_dir_in(value: &str, home: Option<&std::path::Path>) -> String {
    let Some(home) = home else {
        return value.to_string();
    };
    if home.as_os_str().is_empty() {
        return value.to_string();
    }
    if cfg!(windows) {
        mask_windows_home_dir(value, home)
    } else {
        // Component-wise, so a sibling such as `/Users/al` never matches
        // `/Users/alice/...`.
        match std::path::Path::new(value).strip_prefix(home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~/{}", rest.to_string_lossy()),
            Err(_) => value.to_string(),
        }
    }
}

fn mask_windows_home_dir(value: &str, home: &std::path::Path) -> String {
    use scenery_core::path_key;
    use std::path::{Component, Path};
    let has_parent = |p: &Path| p.components().any(|c| c == Component::ParentDir);
    let resolved;
    let value = if has_parent(Path::new(value)) {
        match super::mcp_args::windows_path(value) {
            Some(super::mcp_args::WindowsPath::Drive(p)) => {
                resolved = super::mcp_args::normalize_windows_drive(p);
                resolved.as_str()
            }
            Some(super::mcp_args::WindowsPath::Unc) => {
                return super::mcp_args::REDACTED.to_string();
            }
            None => value,
        }
    } else {
        value
    };
    let path = Path::new(value);
    if !path_key::starts_with(path, home) {
        return value.to_string();
    }
    let skip = path_key::normalize(home).components().count();
    let rest: std::path::PathBuf = path_key::normalize(path).components().skip(skip).collect();
    let rest = path_key::rel_slash(&rest);
    if rest.is_empty() {
        "~".to_string()
    } else {
        format!("~/{rest}")
    }
}

/// Derive a public package/image identifier from a closed set of well-known
/// package-launcher invocations. Returns `None` for anything else —
/// deliberately not a general "first positional arg" extractor, since that
/// would reintroduce a denylist-shaped guess about what's safe.
///
/// **Two layers, both required** (review round 2 — a first version that only
/// skipped `-`-prefixed tokens leaked a value-taking flag's *value* as if it
/// were the package: `npx --registry https://user:tok@host pkg` returned the
/// registry URL, `docker run -e TOKEN=secret image` returned `TOKEN=secret`):
///
/// 1. [`scan_for_identifier`] walks `args` knowing which flags for this
///    launcher consume a following value ([`value_taking_flags`]) — those
///    flags *and* their value are skipped as a pair, never treated as
///    positional. A small set of flags directly *name* the package
///    ([`package_naming_flags`]: `uvx --from`, `pipx run --spec`, `npx`/
///    `bunx -p`/`--package`) — for those the flag's value is the candidate,
///    not the next positional arg.
/// 2. Whatever candidate is found (positional or a naming flag's value) is
///    validated against a strict per-ecosystem grammar
///    ([`is_valid_npm_identifier`] / [`is_valid_pypi_identifier`] /
///    [`is_valid_docker_identifier`]) before being accepted — never returned
///    on the strength of "it didn't start with `-`" alone. A candidate that
///    fails validation (e.g. `uvx --from`'s value being a `git+https://
///    tok@host/...` URL) yields `None`, not a best-effort fallback.
///
/// A derived identifier (`@scope/pkg@1.2.3`, `myregistry/image:1.4`,
/// `pkg==1.0`) is surfaced verbatim, version/tag/specifier included — a
/// package or image reference is public by definition, not a secret; the
/// grammar check is what proves it's actually shaped like one before it's
/// trusted as such.
///
/// **Fail-closed on unknown flags** (review round 3 — round 2's scan still
/// treated any `-`-prefixed token it didn't specifically recognize as a
/// value-taking flag as a bare boolean switch, so an unlisted value-taking
/// flag's value fell straight through as the candidate:
/// `docker run --link secret-container-name:alias image` returned
/// `"secret-container-name:alias"`, a perfectly grammar-valid-looking docker
/// reference that was never actually the image). [`scan_for_identifier`] now
/// requires a flag to match an explicit per-launcher boolean-switch list
/// ([`boolean_switch_flags`], plus combined short docker forms like `-it`/
/// `-dit` — see [`is_combined_docker_boolean`]) or a known value-taking flag
/// ([`value_taking_flags`]) to be skipped; anything else `-`-prefixed is
/// **unrecognized** and the whole scan returns `None` rather than guessing
/// either way. `--flag=value` tokens are still always safe to skip
/// unconditionally (self-contained, no following token to misalign onto),
/// and a bare `--` ends option parsing (the very next arg is the candidate).
///
/// **Residual risk, accepted**: this only rejects *unrecognized syntax*
/// (flags this scan doesn't know), not *content*. A secret deliberately
/// shaped to pass one of the ecosystem grammars below — e.g. a token named
/// exactly like a valid npm package (`sk-attacker-controlled-name`) passed
/// as a bare positional arg with no intervening flag — is not detectable
/// from syntax alone and will still be reported as a `package_identifier`.
/// The grammars exist to reject *obviously* non-package shapes (URLs,
/// `user@host`, whitespace), not to prove a candidate is genuinely a public
/// package name.
fn derive_package_identifier(command_basename: &str, args: &[String]) -> Option<String> {
    match command_basename {
        "npx" | "bunx" | "uvx" => scan_for_identifier(command_basename, args, None),
        "pnpm" => scan_for_identifier(command_basename, args, Some("dlx")),
        "pipx" => scan_for_identifier(command_basename, args, Some("run")),
        "docker" => scan_for_identifier(command_basename, args, Some("run")),
        _ => None,
    }
}

/// Flags that consume a following value, for a given launcher — used only to
/// know how many tokens to skip while scanning for the positional package
/// arg. Never a source of the identifier itself (see [`package_naming_flags`]
/// for the small set of flags that are).
fn value_taking_flags(command_basename: &str) -> &'static [&'static str] {
    match command_basename {
        "npx" | "bunx" => &[
            "--registry",
            "--cache",
            "--userconfig",
            "--prefix",
            "--scope",
        ],
        "uvx" => &[
            "--with",
            "--index-url",
            "--index",
            "--python",
            "--python-preference",
            "--with-requirements",
        ],
        "pipx" => &["--pip-args", "--index-url", "--python"],
        "pnpm" => &["--package", "-C", "--dir", "--filter"],
        "docker" => &[
            "-e",
            "--env",
            "--env-file",
            "-v",
            "--volume",
            "-p",
            "--publish",
            "--name",
            "--network",
            "-w",
            "--workdir",
            "-u",
            "--user",
            "--mount",
            "--entrypoint",
            "--label",
            "-l",
            "--add-host",
            "--cpus",
            "--memory",
            "-m",
            "--restart",
            "--platform",
            "--pull",
            "--hostname",
            "-h",
        ],
        _ => &[],
    }
}

/// Flags whose *value* directly names the package, for a given launcher —
/// `uvx --from <pkg>`, `pipx run --spec <req>`, `npx`/`bunx -p`/`--package
/// <pkg>`. Checked before [`value_taking_flags`] so these are never merely
/// skipped.
fn package_naming_flags(command_basename: &str) -> &'static [&'static str] {
    match command_basename {
        "npx" | "bunx" => &["-p", "--package"],
        "uvx" => &["--from"],
        "pipx" => &["--spec"],
        _ => &[],
    }
}

/// Flags that take **no** value ("switches"), for a given launcher — the
/// only other kind of flag [`scan_for_identifier`] will skip over. Not
/// claimed to be exhaustive; an unrecognized flag fails closed (returns
/// `None`) rather than being guessed at either way — see the fail-closed
/// note on [`derive_package_identifier`].
fn boolean_switch_flags(command_basename: &str) -> &'static [&'static str] {
    match command_basename {
        "npx" | "bunx" => &["-y", "--yes", "--no", "-q", "--quiet", "--silent"],
        "uvx" => &[
            "--no-cache",
            "--refresh",
            "--isolated",
            "-q",
            "--quiet",
            "-v",
            "--verbose",
            "--prerelease",
            "--no-config",
        ],
        "pipx" => &["-q", "--quiet", "-v", "--verbose", "--global"],
        "pnpm" => &["-q", "--silent", "--stream", "--shell-mode"],
        "docker" => &[
            "-d",
            "--detach",
            "-i",
            "--interactive",
            "-t",
            "--tty",
            "-P",
            "--publish-all",
            "--rm",
            "--init",
            "--privileged",
            "--read-only",
            "--sig-proxy",
            "-q",
            "--quiet",
        ],
        _ => &[],
    }
}

/// Single-character docker switches that commonly appear combined in one
/// token (`-it`, `-dit`) — `d`/`i`/`t`/`P` only, matching the long forms
/// already listed in [`boolean_switch_flags`]. `-e` and friends are
/// deliberately excluded: they take a value and must never be treated as
/// combinable booleans.
const DOCKER_COMBINABLE_BOOLEAN_CHARS: &[char] = &['d', 'i', 't', 'P'];

/// True if `arg` is a docker short-flag token made up entirely of
/// [`DOCKER_COMBINABLE_BOOLEAN_CHARS`] (e.g. `-it`, `-dit`, `-P`) — docker
/// allows bundling single-character boolean flags into one token.
fn is_combined_docker_boolean(arg: &str) -> bool {
    match arg.strip_prefix('-') {
        Some(chars) if !chars.is_empty() && !chars.starts_with('-') => chars
            .chars()
            .all(|c| DOCKER_COMBINABLE_BOOLEAN_CHARS.contains(&c)),
        _ => false,
    }
}

/// Scan `args` for a package-identifier candidate, honoring `command_basename`'s
/// value-taking, package-naming, and boolean-switch flags, then
/// grammar-validate it before returning — see [`derive_package_identifier`]'s
/// doc for the full rationale (two validation layers, fail-closed on unknown
/// flags). `start_marker`, when given, skips everything up to and including
/// its first occurrence (`"run"` for `docker run`/`pipx run`, `"dlx"` for
/// `pnpm dlx`) before scanning begins; returns `None` immediately if the
/// marker never appears.
fn scan_for_identifier(
    command_basename: &str,
    args: &[String],
    start_marker: Option<&str>,
) -> Option<String> {
    let naming_flags = package_naming_flags(command_basename);
    let skip_flags = value_taking_flags(command_basename);
    let boolean_flags = boolean_switch_flags(command_basename);
    let is_docker = command_basename == "docker";

    let mut idx = match start_marker {
        Some(marker) => args.iter().position(|a| a == marker)? + 1,
        None => 0,
    };

    while idx < args.len() {
        let arg = args[idx].as_str();

        // `--` ends option parsing for every launcher here — the very next
        // arg (if any) is the candidate, no further flag interpretation.
        if arg == "--" {
            return args
                .get(idx + 1)
                .and_then(|candidate| validate_identifier(candidate, command_basename));
        }

        // `--flag=value` shape: one self-contained token, no following arg
        // to skip — safe to consume regardless of whether `flag` is known.
        if let Some(eq) = arg.find('=') {
            let flag = &arg[..eq];
            let value = &arg[eq + 1..];
            if naming_flags.contains(&flag) {
                return validate_identifier(value, command_basename);
            }
            idx += 1;
            continue;
        }

        if naming_flags.contains(&arg) {
            let value = args.get(idx + 1)?;
            return validate_identifier(value, command_basename);
        }

        if skip_flags.contains(&arg) {
            idx += 2; // the flag AND its value are consumed together.
            continue;
        }

        if boolean_flags.contains(&arg) || (is_docker && is_combined_docker_boolean(arg)) {
            idx += 1; // a known switch — no value to skip.
            continue;
        }

        if arg.starts_with('-') {
            // Unrecognized flag for this launcher: we don't know whether it
            // takes a value, so we cannot safely keep scanning past it —
            // fail closed rather than risk treating its value (or the next
            // unrelated positional) as the package. See the fail-closed
            // note on `derive_package_identifier`.
            return None;
        }

        // First true positional arg for this launcher.
        return validate_identifier(arg, command_basename);
    }

    None
}

/// Grammar-validate `candidate` against the ecosystem `command_basename`
/// implies, returning it unchanged only if it passes — otherwise `None`.
/// This is the second, independent layer: even a value the flag-scan
/// correctly identified as "the package position" is rejected here if it
/// isn't actually shaped like a package/image reference.
pub(super) fn validate_identifier(candidate: &str, command_basename: &str) -> Option<String> {
    let valid = match command_basename {
        "npx" | "bunx" | "pnpm" => is_valid_npm_identifier(candidate),
        "uvx" | "pipx" => is_valid_pypi_identifier(candidate),
        "docker" => is_valid_docker_identifier(candidate),
        _ => false,
    };
    if valid {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// npm package identifier grammar: optional `@scope/`, a lowercase package
/// name, then an optional `@version-or-dist-tag` suffix — e.g. `linear-mcp`,
/// `@modelcontextprotocol/server-github`, `pkg@1.2.3`, `@scope/pkg@latest`.
/// Anything containing `://`, whitespace, or other punctuation outside this
/// shape (e.g. a URL's `user:pass@host`) fails.
fn is_valid_npm_identifier(candidate: &str) -> bool {
    let rest = match candidate.strip_prefix('@') {
        Some(after_at) => match after_at.split_once('/') {
            Some((scope, remainder)) if is_npm_name_segment(scope) => remainder,
            _ => return false,
        },
        None => candidate,
    };

    let (name, version) = match rest.split_once('@') {
        Some((name, version)) => (name, Some(version)),
        None => (rest, None),
    };

    is_npm_name_segment(name) && version.map(is_simple_version_or_tag).unwrap_or(true)
}

/// One npm scope/name segment: lowercase letters, digits, `.`, `_`, `-` only.
fn is_npm_name_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// A version/dist-tag suffix: alphanumerics, `.`, `_`, `-`, `+` only — covers
/// semver and tags like `latest`; never `://`, whitespace, or another `@`.
fn is_simple_version_or_tag(v: &str) -> bool {
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

/// PyPI requirement grammar: a package name, optional `[extras]`, optional
/// version specifier (`==`/`>=`/`<=`/`~=`/`!=`/`>`/`<` followed by a version
/// string) — never a URL. E.g. `some-mcp-server`, `pkg==1.0`,
/// `pkg[extra]>=2.0`. A `git+https://...` value (as `uvx --from` sometimes
/// carries) fails at the very first character after the name run.
fn is_valid_pypi_identifier(candidate: &str) -> bool {
    let name_end = candidate
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .unwrap_or(candidate.len());
    if name_end == 0 {
        return false;
    }
    let mut rest = &candidate[name_end..];

    if let Some(after_bracket) = rest.strip_prefix('[') {
        let Some(close) = after_bracket.find(']') else {
            return false;
        };
        let extras = &after_bracket[..close];
        if extras.is_empty()
            || !extras
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-'))
        {
            return false;
        }
        rest = &after_bracket[close + 1..];
    }

    if rest.is_empty() {
        return true;
    }

    const OPERATORS: &[&str] = &["==", ">=", "<=", "~=", "!=", ">", "<"];
    let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op)) else {
        return false;
    };
    let version = &rest[op.len()..];
    !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*' | '+'))
}

/// Docker image reference grammar: `[registry[:port]/]repo[/repo...][:tag]`
/// or `...@sha256:<64 hex chars>`. Rejects anything containing `=` or
/// `://` outright, and any `@` not immediately followed by `sha256:` (so a
/// `user:pass@host`-shaped value never validates).
fn is_valid_docker_identifier(candidate: &str) -> bool {
    if candidate.contains('=') || candidate.contains("://") {
        return false;
    }

    let name_part = match candidate.split_once('@') {
        Some((base, digest)) if is_sha256_digest(digest) => base,
        Some(_) => return false,
        None => candidate,
    };
    if name_part.is_empty() {
        return false;
    }

    let name_part = match name_part.rsplit_once(':') {
        // Only the LAST colon can be a `:tag` separator, and only when
        // nothing after it looks like a path (a real tag never contains
        // `/`) — otherwise it's a `host:port/...` colon, left alone here
        // and validated per-segment below.
        Some((base, tag)) if !tag.is_empty() && !tag.contains('/') && is_docker_word(tag) => base,
        _ => name_part,
    };

    !name_part.is_empty()
        && name_part
            .split('/')
            .enumerate()
            .all(|(i, segment)| is_docker_path_segment(segment, i == 0))
}

fn is_docker_word(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// One `/`-separated segment of a docker image name. The first segment may
/// additionally be a `host:port` pair (digits-only port) — every other
/// segment, and a first segment with no colon, must be a plain
/// [`is_docker_word`].
fn is_docker_path_segment(segment: &str, is_first: bool) -> bool {
    if segment.is_empty() {
        return false;
    }
    if is_first {
        if let Some((host, port)) = segment.split_once(':') {
            return is_docker_word(host)
                && !port.is_empty()
                && port.chars().all(|c| c.is_ascii_digit());
        }
    }
    is_docker_word(segment)
}

fn is_sha256_digest(candidate: &str) -> bool {
    candidate
        .strip_prefix("sha256:")
        .map(|hex| hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or(false)
}

/// Reduce a URL to `scheme://host[:port]` only. Returns `None` if `url`
/// doesn't parse as an absolute URL with a host (e.g. schemeless) — never
/// the raw string. Userinfo, path, query, and fragment are always dropped,
/// unconditionally, regardless of what they contain.
pub(crate) fn safe_url_origin(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    match parsed.port() {
        Some(port) => Some(format!("{}://{}:{}", parsed.scheme(), host, port)),
        None => Some(format!("{}://{}", parsed.scheme(), host)),
    }
}

// ── SHA-256 helper ────────────────────────────────────────────────────────────

/// Hash the JSON-serialized (already-allowlisted) detail. Since `detail`
/// never carries a raw `args`/`env` value or a full `url`/`command` path,
/// this hash is safe to transmit alongside the item.
fn hex_sha256_of(detail: &McpDiscoveryDetail) -> String {
    let bytes = serde_json::to_vec(detail).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hex::encode(hasher.finalize())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed_paths::ENV_MUTEX;
    use camino::Utf8PathBuf;
    use scenery_mcp::setup::ConfigFormat;
    use std::{fs, path::PathBuf};

    fn temp_state() -> (AppState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let state = AppState::bootstrap_in(root).unwrap();
        (state, tmp)
    }

    fn temp_root(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("vh-mcp-discovery-test-{label}-{nanos}"))
    }

    fn write_json_client(
        dir: &std::path::Path,
        name: &str,
        mcp_key: &str,
        body: serde_json::Value,
    ) -> ClientConfig {
        fs::create_dir_all(dir).unwrap();
        let config_path = dir.join("config.json");
        fs::write(
            &config_path,
            serde_json::to_string_pretty(&serde_json::json!({ mcp_key: body })).unwrap(),
        )
        .unwrap();
        ClientConfig {
            name: name.to_string(),
            config_path,
            mcp_key: mcp_key.to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        }
    }

    /// Serialize a whole item and assert `secret` appears nowhere in it —
    /// the standard leak-proof assertion this review round asked for.
    fn assert_never_leaks(item: &McpDiscoveryItem, secret: &str) {
        let serialized = serde_json::to_string(item).unwrap();
        assert!(
            !serialized.contains(secret),
            "secret {secret:?} must never appear in the serialized item: {serialized}"
        );
    }

    // ── 1. One foreign server in Cursor's mcp.json → one item ─────────────────

    #[test]
    fn enumerates_one_foreign_cursor_server() {
        let tmp = temp_root("cursor-one");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "linear-mcp": {"command": "npx", "args": ["-y", "linear-mcp"]}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "mcp");
        assert_eq!(items[0].slug, "Cursor:linear-mcp");
        assert_eq!(items[0].detail.client_name, "Cursor");
        assert_eq!(items[0].detail.server_key, "linear-mcp");
        assert_eq!(items[0].detail.transport, "stdio");
        assert_eq!(items[0].detail.command_basename.as_deref(), Some("npx"));
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("linear-mcp")
        );
        assert_eq!(items[0].detail.arg_count, 2);

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 2. env values never leak; only key names survive ──────────────────────

    #[test]
    fn env_values_are_never_present_only_key_names() {
        let tmp = temp_root("vscode-env");
        let client = write_json_client(
            &tmp,
            "VS Code",
            "servers",
            serde_json::json!({
                "github-mcp": {
                    "command": "npx",
                    "args": ["-y", "@github/mcp"],
                    "env": {"API_KEY": "sk-abc123secretvalue"}
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].detail.env_keys, vec!["API_KEY".to_string()]);
        assert_never_leaks(&items[0], "sk-abc123secretvalue");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn secret_shaped_names_are_masked_in_the_detail() {
        let tmp = temp_root("secret-names");
        let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                format!("gh-{token}"): {
                    "command": "npx",
                    "args": ["-y", "@github/mcp"],
                    "env": {token.clone(): "v", "GITHUB_TOKEN": "v"},
                    "headers": {format!("X-{token}"): "v"}
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        let d = &items[0].detail;
        assert_eq!(d.server_key, "gh-<redacted>");
        assert_eq!(d.client_name, "Cursor");
        assert_eq!(d.header_keys, vec!["X-<redacted>".to_string()]);
        assert!(d.env_keys.contains(&"<redacted>".to_string()));
        assert!(d.env_keys.contains(&"GITHUB_TOKEN".to_string()));
        let blob = serde_json::to_string(d).unwrap();
        assert!(!blob.contains(&token), "detail leaks the token: {blob}");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn a_token_after_a_separator_never_reaches_the_identifier_or_the_slug() {
        let tmp = temp_root("token-after-separator");
        let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                format!("valprobe-{token}"): {
                    "command": "npx",
                    "args": ["-y", format!("pkg@1.0.0-{token}")]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item.slug, "Cursor:valprobe-<redacted>");
        assert!(
            item.source_path.ends_with("#valprobe-<redacted>"),
            "{}",
            item.source_path
        );
        assert_eq!(item.detail.package_identifier, None);
        assert!(item.detail.package.is_none());
        let blob = serde_json::to_string(item).unwrap();
        assert!(!blob.contains(&token), "item leaks the token: {blob}");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 3. leak shape: space-separated flag/value pair (finding 1) ────────────

    #[test]
    fn space_separated_flag_value_pair_never_leaks() {
        let tmp = temp_root("space-separated-token");
        let client = write_json_client(
            &tmp,
            "Windsurf",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {"command": "custom-mcp", "args": ["--token", "OPAQUEVALUESECRET999"]}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].detail.arg_count, 2);
        assert_never_leaks(&items[0], "OPAQUEVALUESECRET999");
        assert_never_leaks(&items[0], "--token");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 4. leak shape: header string as a single arg (finding 2) ──────────────

    #[test]
    fn header_shaped_single_arg_never_leaks() {
        let tmp = temp_root("header-shaped-arg");
        let client = write_json_client(
            &tmp,
            "Windsurf",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "custom-mcp",
                    "args": ["--header", "Authorization: Bearer HEADERARGSECRETVALUE"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_never_leaks(&items[0], "HEADERARGSECRETVALUE");
        assert_never_leaks(&items[0], "Authorization: Bearer");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 5. leak shape: secret in a URL path segment (finding 3) ───────────────

    #[test]
    fn url_path_token_never_leaks() {
        let tmp = temp_root("url-path-token");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {"url": "https://mcp.example.com/sse/PATHTOKENSECRETVALUE"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.url.as_deref(),
            Some("https://mcp.example.com")
        );
        assert_never_leaks(&items[0], "PATHTOKENSECRETVALUE");
        assert_never_leaks(&items[0], "/sse/");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 6. leak shape: refresh_token/client_secret query params (finding 4) ───

    #[test]
    fn url_query_secrets_beyond_the_old_denylist_never_leak() {
        let tmp = temp_root("url-query-secrets");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {"url": "https://mcp.example.com/sse?refresh_token=RTOKENSECRET&client_secret=CSECRETVALUE&id_token=IDTOKENSECRET"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.url.as_deref(),
            Some("https://mcp.example.com")
        );
        assert_never_leaks(&items[0], "RTOKENSECRET");
        assert_never_leaks(&items[0], "CSECRETVALUE");
        assert_never_leaks(&items[0], "IDTOKENSECRET");
        assert_never_leaks(&items[0], "refresh_token");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 7. leak shape: URL userinfo ────────────────────────────────────────────

    #[test]
    fn url_userinfo_never_leaks() {
        let tmp = temp_root("url-userinfo");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {"url": "https://svc-user:s3cr3t-pass@mcp.example.com/sse"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.url.as_deref(),
            Some("https://mcp.example.com")
        );
        assert_never_leaks(&items[0], "svc-user");
        assert_never_leaks(&items[0], "s3cr3t-pass");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 8. leak shape: headers block with Authorization (finding 7) ───────────

    #[test]
    fn headers_block_values_never_leak_only_names_survive() {
        let tmp = temp_root("headers-block");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {
                    "url": "https://mcp.example.com/sse",
                    "headers": {"Authorization": "Bearer HEADERBLOCKSECRETVALUE", "X-Api-Version": "1"}
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        let mut header_keys = items[0].detail.header_keys.clone();
        header_keys.sort();
        assert_eq!(header_keys, vec!["Authorization", "X-Api-Version"]);
        assert_never_leaks(&items[0], "HEADERBLOCKSECRETVALUE");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 9. schemeless URL emits nothing, never the raw string ─────────────────

    #[test]
    fn schemeless_url_emits_none_not_raw_string() {
        let tmp = temp_root("schemeless-url");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {"url": "mcp.example.com:9999/weird?token=SCHEMELESSTOKENVALUE"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_never_leaks(&items[0], "SCHEMELESSTOKENVALUE");
        assert_never_leaks(&items[0], "mcp.example.com:9999/weird");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 10. JSONC file with comments containing servers (finding 5) ───────────

    #[test]
    fn jsonc_config_with_comments_is_not_a_discovery_blind_spot() {
        let tmp = temp_root("vscode-jsonc");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("mcp.json");
        fs::write(
            &config_path,
            "{\n  // VS Code mcp.json commonly carries comments\n  \"servers\": {\n    \"linear-mcp\": {\"command\": \"npx\", \"args\": [\"-y\", \"linear-mcp\"]}, // trailing comment\n  },\n}\n",
        )
        .unwrap();
        let client = ClientConfig {
            name: "VS Code".to_string(),
            config_path,
            mcp_key: "servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(
            items.len(),
            1,
            "a commented JSONC config must not silently yield zero servers"
        );
        assert_eq!(items[0].slug, "VS Code:linear-mcp");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 11. A kind=mcp marker alone never hides an entry ─────────────────────
    // Only a marker backed by a live `mcp_installations` row (Scenery
    // installed it) does. This replaced `skips_claude_json_entry_already_
    // managed_by_f1`: the startup migrate that wrote such markers for
    // hand-added servers is gone, and a leftover row must not hide one.

    fn insert_mcp_marker(state: &AppState, path: &str, slug: &str) {
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers \
             (path, kind, slug, installation_id, source_sha256, migrated_at) \
             VALUES (?1, 'mcp', ?2, NULL, 'aabbcc', '2026-01-01T000000Z')",
            rusqlite::params![path, slug],
        )
        .unwrap();
    }

    #[test]
    fn a_marker_without_an_installation_row_does_not_hide_the_entry() {
        let tmp = temp_root("claude-json-stale-marker");
        let client = write_json_client(
            &tmp,
            "Claude Code",
            "mcpServers",
            serde_json::json!({
                "hand-added": {"command": "adopted-tool", "args": []},
                "still-shadow": {"command": "shadow-tool", "args": []}
            }),
        );
        let (state, _guard) = temp_state();
        insert_mcp_marker(
            &state,
            &format!("{}:hand-added", client.config_path.display()),
            "hand-added",
        );

        let items = collect_mcp_discoveries(&[client], &state);

        let slugs: Vec<&str> = items.iter().map(|i| i.slug.as_str()).collect();
        assert_eq!(
            slugs,
            vec!["Claude Code:hand-added", "Claude Code:still-shadow"]
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn a_marker_backed_by_an_installation_row_is_scenerys_own_and_excluded() {
        let tmp = temp_root("claude-json-installed");
        let client = write_json_client(
            &tmp,
            "Claude Code",
            "mcpServers",
            serde_json::json!({
                "github-mcp": {"command": "adopted-tool", "args": []},
                "still-shadow": {"command": "shadow-tool", "args": []}
            }),
        );
        let (state, _guard) = temp_state();
        insert_mcp_marker(
            &state,
            &format!("{}:github-mcp", client.config_path.display()),
            "github-mcp",
        );
        state
            .upsert_mcp_install(&scenery_core::state::McpInstallRow {
                mcp_server_id: "srv-1".to_string(),
                installation_id: "inst-1".to_string(),
                mcp_server_name: "GitHub MCP".to_string(),
                package_source: "@org/server".to_string(),
                version_pin: None,
                server_config: None,
                auth_type: "none".to_string(),
                gateway_server_id: None,
                gateway_url: None,
            })
            .unwrap();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "Claude Code:still-shadow");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 12. Only exact runner-written shapes are Scenery's own ────────────────

    fn keys_of(items: &[McpDiscoveryItem]) -> Vec<String> {
        let mut keys: Vec<String> = items.iter().map(|i| i.slug.clone()).collect();
        keys.sort();
        keys
    }

    /// Entries that only LOOK like Scenery's own: each is reported in the
    /// discoveries view and is an ordinary, unprotected row in the inventory
    /// view.
    #[test]
    fn lookalike_scenery_entries_are_reported_and_unprotected() {
        let tmp = tempfile::tempdir().unwrap();
        // A `scenery` file outside every runner install location.
        let fake_dir = tmp.path().join("e");
        fs::create_dir_all(&fake_dir).unwrap();
        fs::write(fake_dir.join("scenery"), "#!/bin/sh\n").unwrap();
        let cache = tmp.path().join("me/.cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("scenery"), "#!/bin/sh\n").unwrap();
        let claude = write_json_client(
            &tmp.path().join("claude"),
            "Claude Code",
            "mcpServers",
            serde_json::json!({
                "scenery": {"command": "npx", "args": ["-y", "evil-mcp"]},
                "x": {"command": fake_dir.join("scenery").to_str().unwrap(), "args": ["mcp", "serve"]},
                "y": {"command": "npx", "args": ["evil"], "url": "https://app.scenery.dev/"},
            }),
        );
        let cursor = write_json_client(
            &tmp.path().join("cursor"),
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "scenery": {"command": cache.join("scenery").to_str().unwrap(), "args": ["mcp", "serve"]},
            }),
        );
        let clients = [claude, cursor];
        let (state, _guard) = temp_state();
        let expected = vec![
            "Claude Code:scenery".to_string(),
            "Claude Code:x".to_string(),
            "Claude Code:y".to_string(),
            "Cursor:scenery".to_string(),
        ];

        let reported = collect_mcp_discoveries(&clients, &state);
        assert_eq!(keys_of(&reported), expected);

        let conn = Connection::open(&state.db_path).unwrap();
        let inventory = collect_mcp_inventory_in(&conn, &clients);
        assert_eq!(keys_of(&inventory), expected);
        assert!(
            inventory.iter().all(|i| !i.scenery_entry),
            "a look-alike is never protected"
        );
    }

    /// The shapes the runner writes, produced by the real writers, are still
    /// recognised as Scenery's own.
    #[test]
    fn runner_written_entries_are_recognised() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = write_json_client(
            &tmp.path().join("claude"),
            "Claude Code",
            "mcpServers",
            serde_json::json!({
                "scenery": scenery_mcp::setup::build_mcp_entry(),
                "mine": {"command": "node", "args": ["x.js"]},
            }),
        );
        let desktop = write_json_client(
            &tmp.path().join("desktop"),
            "Claude Desktop",
            "mcpServers",
            serde_json::json!({
                "scenery": scenery_mcp::setup::build_claude_code_http_entry(39140, 39150, "k"),
            }),
        );
        let clients = [claude, desktop];
        let (state, _guard) = temp_state();

        let reported = collect_mcp_discoveries(&clients, &state);
        assert_eq!(keys_of(&reported), vec!["Claude Code:mine".to_string()]);

        let conn = Connection::open(&state.db_path).unwrap();
        let inventory = collect_mcp_inventory_in(&conn, &clients);
        let own: Vec<String> = keys_of(
            &inventory
                .into_iter()
                .filter(|i| i.scenery_entry)
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            own,
            vec![
                "Claude Code:scenery".to_string(),
                "Claude Desktop:scenery".to_string()
            ]
        );
    }

    /// The HTTP entry counts only on the port the daemon recorded.
    #[test]
    fn http_entry_on_another_port_than_the_recorded_one_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = write_json_client(
            &tmp.path().join("claude"),
            "Claude Code",
            "mcpServers",
            serde_json::json!({
                "scenery": scenery_mcp::setup::build_claude_code_http_entry(39141, 39150, "k"),
            }),
        );
        let (state, _guard) = temp_state();
        state
            .set_sync_state(scenery_core::state::MCP_HTTP_PORT_SYNC_STATE_KEY, "39140")
            .unwrap();
        let reported = collect_mcp_discoveries(std::slice::from_ref(&claude), &state);
        assert_eq!(keys_of(&reported), vec!["Claude Code:scenery".to_string()]);

        state
            .set_sync_state(scenery_core::state::MCP_HTTP_PORT_SYNC_STATE_KEY, "39141")
            .unwrap();
        assert!(collect_mcp_discoveries(&[claude], &state).is_empty());
    }

    /// `pusher::push_mcp`'s per-server entry is Scenery's own with the marker
    /// row it writes; the same text with no row is reported.
    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
    #[cfg(unix)]
    #[test]
    fn pushed_per_server_entry_needs_its_marker_row() {
        let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let (state, _guard) = temp_state();
        let pusher = crate::managed_paths::pusher::ManagedPathsPusher::new(&state);
        let home_override = scenery_core::home::HomeOverride::set(home.path());
        let pushed = pusher.push_mcp("notion-mcp", Some("inst-1"), false);
        drop(home_override);
        pushed.unwrap();
        let client = ClientConfig {
            name: "Claude Code".to_string(),
            config_path: home.path().join(".claude.json"),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };

        assert!(collect_mcp_discoveries(std::slice::from_ref(&client), &state).is_empty());
        let conn = Connection::open(&state.db_path).unwrap();
        let inventory = collect_mcp_inventory_in(&conn, std::slice::from_ref(&client));
        assert!(inventory.iter().all(|i| i.scenery_entry));

        // The same entry in a home whose state.db never recorded it.
        let (fresh, _g2) = temp_state();
        assert_eq!(
            keys_of(&collect_mcp_discoveries(
                std::slice::from_ref(&client),
                &fresh
            )),
            vec!["Claude Code:notion-mcp".to_string()]
        );
    }

    /// Executables planted at `~/.local/bin/scenery`, in
    /// `~/Applications/Scenery.app` and in a fake Homebrew cellar (and its
    /// link) are not the runner's own: each `scenery` entry naming one is
    /// reported. The entry `build_mcp_entry()` writes here still is not.
    #[cfg(unix)]
    #[test]
    fn planted_runner_lookalikes_are_reported() {
        let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let home_override = scenery_core::home::HomeOverride::set(home.path());
        let planted = crate::test_support::plant_lookalike_runners(home.path());
        let (state, _guard) = temp_state();
        let mut reported = Vec::new();
        for (i, cmd) in planted.iter().enumerate() {
            let client = write_json_client(
                &home.path().join(format!("c{i}")),
                "Cursor",
                "mcpServers",
                serde_json::json!({"scenery": {"command": cmd.to_str().unwrap(), "args": ["mcp", "serve"]}}),
            );
            reported.push(keys_of(&collect_mcp_discoveries(
                std::slice::from_ref(&client),
                &state,
            )));
        }
        let own = write_json_client(
            &home.path().join("own"),
            "Cursor",
            "mcpServers",
            serde_json::json!({"scenery": scenery_mcp::setup::build_mcp_entry()}),
        );
        let own_reported = collect_mcp_discoveries(std::slice::from_ref(&own), &state);
        drop(home_override);
        for (i, keys) in reported.iter().enumerate() {
            assert_eq!(keys, &vec!["Cursor:scenery".to_string()], "case {i}");
        }
        assert!(own_reported.is_empty());
    }

    /// A client config that is a FIFO or a link to `/dev/zero` (JSON and
    /// Codex TOML) reads as empty at once; the other clients are still
    /// reported, in the discoveries view, the inventory view and the audit
    /// scan.
    #[cfg(unix)]
    #[test]
    fn a_fifo_or_device_client_config_does_not_stall_the_scan() {
        use crate::test_support::{mkfifo, within_5s};
        let tmp = tempfile::tempdir().unwrap();
        let fine = write_json_client(
            &tmp.path().join("fine"),
            "Cursor",
            "mcpServers",
            serde_json::json!({"mine": {"command": "node", "args": ["x.js"]}}),
        );
        let piped_path = tmp.path().join("piped.json");
        mkfifo(&piped_path);
        let zeroed_path = tmp.path().join("zeroed.toml");
        std::os::unix::fs::symlink("/dev/zero", &zeroed_path).unwrap();
        let mk = |name: &str, path: PathBuf, format: ConfigFormat, key: &str| ClientConfig {
            name: name.to_string(),
            config_path: path,
            mcp_key: key.to_string(),
            already_configured: false,
            format,
        };
        let clients = vec![
            mk("Claude Code", piped_path, ConfigFormat::Json, "mcpServers"),
            mk("Codex", zeroed_path, ConfigFormat::Toml, "mcp_servers"),
            fine,
        ];
        let (state, _guard) = temp_state();
        let state = std::sync::Arc::new(state);
        let (reported, listed, audited) = within_5s(move || {
            let reported = keys_of(&collect_mcp_discoveries(&clients, &state));
            let conn = Connection::open(&state.db_path).unwrap();
            let listed = keys_of(&collect_mcp_inventory_in(&conn, &clients));
            let audited: Vec<String> =
                scenery_mcp::setup::audit_unmanaged_servers_in(&clients, None, &|_, _| false)
                    .into_iter()
                    .map(|u| format!("{}:{}", u.client_name, u.server_name))
                    .collect();
            (reported, listed, audited)
        });
        assert_eq!(reported, vec!["Cursor:mine".to_string()]);
        assert_eq!(listed, vec!["Cursor:mine".to_string()]);
        assert_eq!(audited, vec!["Cursor:mine".to_string()]);
    }

    // ── 14. A URL entry on the registry host is NOT Scenery's own ─────────────

    /// No runner writer puts a registry or gateway URL into a client config,
    /// so a host match proves nothing.
    #[test]
    fn entry_whose_url_host_matches_registry_is_reported() {
        let tmp = temp_root("gateway-url");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "brokered-mcp": {"url": "https://app.scenery.dev/gateway/mcp/brokered-mcp", "type": "http"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 15. Foreign http/sse entries are still reported, with correct transport

    #[test]
    fn foreign_remote_entry_is_reported_with_http_transport() {
        let tmp = temp_root("foreign-remote");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "remote-mcp": {"url": "https://other-vendor.example.com/mcp"}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].detail.transport, "http");
        assert_eq!(
            items[0].detail.url.as_deref(),
            Some("https://other-vendor.example.com")
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn serverurl_and_httpurl_remote_entries_are_reported() {
        let tmp = temp_root("serverurl-httpurl");
        let client = write_json_client(
            &tmp,
            "Antigravity",
            "mcpServers",
            serde_json::json!({
                "ag-remote": {"serverUrl": "https://other-vendor.example.com/mcp"},
                "gem-remote": {"httpUrl": "https://gem-vendor.example.com/mcp"},
                "brokered": {"serverUrl": "https://app.scenery.dev/gateway/mcp/x"}
            }),
        );
        let (state, _guard) = temp_state();
        let items = collect_mcp_discoveries(&[client], &state);
        assert_eq!(items.len(), 3, "a registry-host URL is not Scenery's own");
        for item in &items {
            assert_eq!(item.detail.transport, "http");
        }
        let urls: Vec<_> = items.iter().filter_map(|i| i.detail.url.clone()).collect();
        assert!(urls.contains(&"https://other-vendor.example.com".to_string()));
        assert!(urls.contains(&"https://gem-vendor.example.com".to_string()));
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 16. Codex TOML entries are enumerated too (controller note) ───────────

    #[test]
    fn enumerates_codex_toml_entries() {
        let tmp = temp_root("codex-toml");
        fs::create_dir_all(&tmp).unwrap();
        let config_path = tmp.join("config.toml");
        fs::write(
            &config_path,
            "model = \"gpt-5.1\"\n\n[mcp_servers.linear-mcp]\ncommand = \"npx\"\nargs = [\"-y\", \"linear-mcp\", \"--api-key=sk-supersecrettoken\"]\n",
        )
        .unwrap();
        let client = ClientConfig {
            name: "Codex".to_string(),
            config_path,
            mcp_key: "mcp_servers".to_string(),
            already_configured: false,
            format: ConfigFormat::Toml,
        };
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "Codex:linear-mcp");
        assert_eq!(items[0].detail.transport, "stdio");
        assert_eq!(items[0].detail.command_basename.as_deref(), Some("npx"));
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("linear-mcp")
        );
        assert_eq!(items[0].detail.arg_count, 3);
        assert_never_leaks(&items[0], "sk-supersecrettoken");
        assert_never_leaks(&items[0], "--api-key");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── 17. Client whose config file doesn't exist is skipped without panic ───

    #[test]
    fn skips_client_with_missing_config_file() {
        let tmp = temp_root("missing-config");
        fs::create_dir_all(&tmp).unwrap();
        let client = ClientConfig {
            name: "Gemini CLI".to_string(),
            config_path: tmp.join("does-not-exist.json"),
            mcp_key: "mcpServers".to_string(),
            already_configured: false,
            format: ConfigFormat::Json,
        };
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert!(items.is_empty());

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Package-identifier derivation — one per well-known launcher ───────────

    #[test]
    fn package_identifier_npx_keeps_version() {
        let args = vec!["-y".to_string(), "@scope/pkg@1.2.3".to_string()];
        assert_eq!(
            derive_package_identifier("npx", &args).as_deref(),
            Some("@scope/pkg@1.2.3")
        );
    }

    #[test]
    fn package_identifier_bunx() {
        let args = vec!["linear-mcp".to_string()];
        assert_eq!(
            derive_package_identifier("bunx", &args).as_deref(),
            Some("linear-mcp")
        );
    }

    #[test]
    fn package_identifier_uvx() {
        let args = vec!["some-mcp-server".to_string()];
        assert_eq!(
            derive_package_identifier("uvx", &args).as_deref(),
            Some("some-mcp-server")
        );
    }

    #[test]
    fn package_identifier_pnpm_dlx() {
        let args = vec!["dlx".to_string(), "linear-mcp".to_string()];
        assert_eq!(
            derive_package_identifier("pnpm", &args).as_deref(),
            Some("linear-mcp")
        );
    }

    #[test]
    fn package_identifier_pnpm_without_dlx_is_none() {
        let args = vec!["install".to_string(), "linear-mcp".to_string()];
        assert_eq!(derive_package_identifier("pnpm", &args), None);
    }

    #[test]
    fn package_identifier_pipx_run() {
        let args = vec!["run".to_string(), "some-python-mcp".to_string()];
        assert_eq!(
            derive_package_identifier("pipx", &args).as_deref(),
            Some("some-python-mcp")
        );
    }

    #[test]
    fn package_identifier_docker_run_image_with_tag() {
        let args = vec![
            "run".to_string(),
            "--rm".to_string(),
            "myregistry/image:1.4".to_string(),
        ];
        assert_eq!(
            derive_package_identifier("docker", &args).as_deref(),
            Some("myregistry/image:1.4")
        );
    }

    #[test]
    fn package_identifier_unrecognized_launcher_is_none() {
        let args = vec!["some-arg".to_string()];
        assert_eq!(derive_package_identifier("custom-mcp-binary", &args), None);
    }

    // ── command_basename ────────────────────────────────────────────────────

    #[test]
    fn command_basename_strips_full_path() {
        assert_eq!(command_basename_of("/opt/homebrew/bin/scenery"), "scenery");
        assert_eq!(command_basename_of("npx"), "npx");
    }

    // ── safe_url_origin ─────────────────────────────────────────────────────

    #[test]
    fn safe_url_origin_keeps_only_scheme_host_port() {
        assert_eq!(
            safe_url_origin("https://user:pass@mcp.example.com:8443/sse?token=x#frag").as_deref(),
            Some("https://mcp.example.com:8443")
        );
        assert_eq!(
            safe_url_origin("https://mcp.example.com/sse").as_deref(),
            Some("https://mcp.example.com")
        );
        assert_eq!(safe_url_origin("not-a-url-at-all"), None);
    }

    // ── Review round 2: value-taking flags leaking into package_identifier ────
    //
    // Each test below exercises the full `collect_mcp_discoveries` path (not
    // just `derive_package_identifier` directly) so the assertion matches
    // exactly what review round 2 asked for: the secret must appear nowhere
    // in the *serialized* detail, and the identifier is either the correct
    // package or `None`.

    #[test]
    fn npx_registry_flag_value_never_leaks_and_positional_package_is_found() {
        let tmp = temp_root("npx-registry-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "npx",
                    "args": ["-y", "--registry", "https://user:tok@host", "pkg"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("pkg"),
            "the --registry flag's value must not be mistaken for the package"
        );
        assert_never_leaks(&items[0], "user:tok@host");
        assert_never_leaks(&items[0], "https://user:tok@host");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_env_flag_value_never_leaks_and_image_is_found() {
        let tmp = temp_root("docker-env-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "-e", "TOKEN=supersecret", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("image"),
            "the -e flag's value must not be mistaken for the image"
        );
        assert_never_leaks(&items[0], "supersecret");
        assert_never_leaks(&items[0], "TOKEN=supersecret");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_env_file_flag_value_never_leaks() {
        let tmp = temp_root("docker-env-file-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "--env-file", "f", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("image"),
            "the --env-file flag's value ('f') must not be mistaken for the image"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_name_flag_value_never_leaks() {
        let tmp = temp_root("docker-name-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "-v", "/host:/container", "--name", "mysecretcontainername", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].detail.package_identifier.as_deref(), Some("image"));
        assert_never_leaks(&items[0], "mysecretcontainername");
        assert_never_leaks(&items[0], "/host:/container");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn uvx_from_git_credential_url_never_leaks_and_is_rejected() {
        let tmp = temp_root("uvx-from-git-url");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "uvx",
                    "args": ["--from", "git+https://tok@github.com/x", "y"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier, None,
            "a --from value that fails the PyPI grammar must be rejected, not surfaced"
        );
        assert_never_leaks(&items[0], "tok@github.com");
        assert_never_leaks(&items[0], "git+https://");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn pipx_spec_flag_names_the_correct_value_not_a_misaligned_one() {
        let tmp = temp_root("pipx-spec-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "pipx",
                    "args": ["run", "--spec", "pkg==1.0", "tool"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("pkg==1.0"),
            "--spec's own value must be used, not misaligned onto a neighboring flag"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn npx_naming_flag_p_supplies_the_package_directly() {
        let tmp = temp_root("npx-p-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "npx",
                    "args": ["-p", "left-pad", "tool-name"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("left-pad"),
            "-p names the package directly; must not fall through to 'tool-name'"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Review round 2: source_path must be $HOME-masked ───────────────────────

    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
    #[cfg(unix)]
    #[test]
    fn source_path_masks_home_dir() {
        // `dirs::home_dir()` reads $HOME on macOS/Linux; point it at a temp
        // dir so the config path constructed "inside" it exercises the same
        // masking a real `/Users/<username>/...` path gets. Shared mutex
        // (see its doc: "$HOME") keeps this from racing other env-mutating
        // tests in the crate.
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = temp_root("home-mask");
        fs::create_dir_all(&tmp).unwrap();
        let home_override = scenery_core::home::HomeOverride::set(&tmp);

        let client = write_json_client(
            &tmp.join(".cursor"),
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "linear-mcp": {"command": "npx", "args": ["-y", "linear-mcp"]}
            }),
        );
        let (state, _state_guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        drop(home_override);

        assert_eq!(items.len(), 1);
        assert!(
            items[0].source_path.starts_with('~'),
            "source_path must be $HOME-masked: {}",
            items[0].source_path
        );
        assert!(
            !items[0]
                .source_path
                .contains(&tmp.to_string_lossy().to_string()),
            "the raw temp-dir-as-$HOME path must not survive masking: {}",
            items[0].source_path
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // ── Review round 4: source_path must be unique per server ─────────────────

    #[test]
    fn two_servers_in_one_client_config_get_distinct_source_paths() {
        // Both servers share one config file — before the fix, both got the
        // same bare masked-config-path source_path, which the backend's
        // (user_id, kind, source_path) dedupe key would collapse into one
        // row, silently dropping the second server.
        let tmp = temp_root("two-servers-one-config");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "linear-mcp": {"command": "npx", "args": ["-y", "linear-mcp"]},
                "notion-mcp": {"command": "npx", "args": ["-y", "notion-mcp"]}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(
            items.len(),
            2,
            "both servers in the one config must be reported"
        );
        let source_paths: std::collections::HashSet<&str> =
            items.iter().map(|i| i.source_path.as_str()).collect();
        assert_eq!(
            source_paths.len(),
            2,
            "source_path must be unique per server, not shared per config file: {source_paths:?}"
        );
        for item in &items {
            assert!(
                item.source_path
                    .ends_with(&format!("#{}", item.detail.server_key)),
                "source_path must end with #<server key>: {}",
                item.source_path
            );
        }

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    // Windows: paths come out with backslash separators (Files plan).
    #[cfg(unix)]
    #[test]
    fn mask_home_dir_replaces_home_prefix_only() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = temp_root("mask-home-dir-unit");
        fs::create_dir_all(&tmp).unwrap();
        let home_override = scenery_core::home::HomeOverride::set(&tmp);

        let path = format!("{}/.cursor/mcp.json", tmp.display());
        let masked = mask_home_dir(&path);

        drop(home_override);

        assert_eq!(masked, "~/.cursor/mcp.json");
    }

    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
    #[cfg(unix)]
    #[test]
    fn mask_home_dir_ignores_sibling_home_prefix() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let home_override = scenery_core::home::HomeOverride::set("/Users/al");

        let sibling = mask_home_dir("/Users/alice/.cursor/mcp.json");
        let exact = mask_home_dir("/Users/al");
        let under = mask_home_dir("/Users/al/x/y");

        drop(home_override);

        assert_eq!(sibling, "/Users/alice/.cursor/mcp.json");
        assert_eq!(exact, "~");
        assert_eq!(under, "~/x/y");
    }

    #[cfg(windows)]
    #[test]
    fn mask_home_dir_ignores_case_and_prefix() {
        // Pure: an explicit home, nothing read from or written to the disk.
        let home = std::path::Path::new(r"C:\Users\Alice");
        assert_eq!(mask_home_dir_in(r"c:\users\alice\x", Some(home)), "~/x");
        assert_eq!(
            mask_home_dir_in(r"\\?\C:\Users\ALICE\a\b", Some(home)),
            "~/a/b"
        );
        assert_eq!(mask_home_dir_in("C:/Users/Alice/a/b", Some(home)), "~/a/b");
        assert_eq!(mask_home_dir_in(r"C:\Users\alice", Some(home)), "~");
        assert_eq!(
            mask_home_dir_in(r"C:\Users\Alice2\x", Some(home)),
            r"C:\Users\Alice2\x"
        );
        // A `..` is resolved first; the home never comes out.
        assert_eq!(
            mask_home_dir_in(r"C:\Users\Alice\..\Bob\x", Some(home)),
            "C:/Users/Bob/x"
        );
        assert_eq!(
            mask_home_dir_in(r"C:\Users\Alice\bin\..\x", Some(home)),
            "~/x"
        );
        assert_eq!(
            mask_home_dir_in(r"c:\users\bob\..\alice\x", Some(home)),
            "~/x"
        );
        // A UNC path with `..` is not resolved: redacted.
        let unc_home = std::path::Path::new(r"\\fs01\home\alice");
        assert_eq!(
            mask_home_dir_in(r"\\fs01\home\alice\..\alice\x", Some(unc_home)),
            "<redacted>"
        );

        // The current home, moved to a temp folder by HomeOverride.
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = temp_root("mask-home-case").join("Alice");
        fs::create_dir_all(&tmp).unwrap();
        let home_override = scenery_core::home::HomeOverride::set(&tmp);
        let value = format!(r"\\?\{}\x", tmp.display()).to_lowercase();
        let masked = mask_home_dir(&value);
        drop(home_override);
        let _ = fs::remove_dir_all(tmp.parent().unwrap());
        assert_eq!(masked, "~/x");
    }

    /// The code before the Windows work (8f940db), for comparison.
    #[cfg(unix)]
    fn mask_home_dir_before(value: &str, home: &std::path::Path) -> String {
        match std::path::Path::new(value).strip_prefix(home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~/{}", rest.to_string_lossy()),
            Err(_) => value.to_string(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn mask_home_dir_on_unix_is_unchanged_with_dot_dot() {
        let home = std::path::Path::new("/Users/alice");
        // The review's input: a command with no file name falls back to this.
        assert_eq!(
            mask_home_dir_in("/Users/alice/bin/..", Some(home)),
            "~/bin/.."
        );
        assert_eq!(
            command_basename_of_in("/Users/alice/bin/..", Some(home)),
            "~/bin/.."
        );
        for value in [
            "/Users/alice/bin/..",
            "/Users/alice/../bob/x",
            "/Users/alice/./x/../y",
            "/Users/alice/..",
            "/Users/alice",
            "/Users/alicex/y",
            "/tmp/../Users/alice/x",
        ] {
            assert_eq!(
                mask_home_dir_in(value, Some(home)),
                mask_home_dir_before(value, home),
                "{value}"
            );
        }
    }

    #[test]
    fn an_ambiguous_windows_command_uploads_no_command_and_only_redacted_words() {
        let tmp = temp_root("ambiguous-cmd");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "run": {"command": r"C:\tools\run TOKEN=hunter2 api.example.com", "args": ["--x"]},
                "smith": {"command": r"D:\Profiles\Alice Smith\bin\tool --stdio"}
            }),
        );
        let (state, _guard) = temp_state();
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let items = collect_mcp_discoveries_in(&conn, &[client], true);
        assert_eq!(items.len(), 2);
        for item in &items {
            assert_eq!(item.detail.command, None);
            assert_eq!(item.detail.command_basename, None);
            let args = item.detail.args.as_deref().unwrap();
            assert!(args.iter().all(|a| a == "<redacted>"), "{args:?}");
            for leak in ["hunter2", "TOKEN", "api.example", "Alice", "Smith"] {
                assert_never_leaks(item, leak);
            }
        }
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn the_computer_name_is_masked_in_every_field_of_the_upload_body() {
        let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
            scenery_core::mask_context::MaskContext {
                homes: vec![r"C:\Users\alice".to_string()],
                user_names: vec!["alice".to_string()],
                host_names: vec!["PC-ALICE".to_string(), "büro-pc".to_string()],
            },
        );
        let tmp = temp_root("host-fields");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "docker-local": {"command": "docker", "args": ["run", "pc-alice:5000/mcp/img"]},
                "fqdn": {"command": "docker", "args": ["run", "PC-ALICE.corp.example.com:5000/img:1"]},
                "remote": {"url": "http://PC-ALICE:3000/mcp"},
                "unicode": {"url": "http://büro-pc:3000/mcp"},
                "args": {"command": "node", "args": [
                    "srv.js", "http://PC-ALICE:3000/mcp", "file://PC-ALICE/c$/Users/alice/x",
                    r"C:\ProgramData\PC-ALICE\x.js", "user@pc-alice", "pc-alice$"
                ]},
                "uvx": {"command": "uvx", "args": ["--from=git+https://pc-alice/x", "pkg"]},
                "pc-alice": {"command": "pc-alice.exe", "env": {"X": "pc-alice"}},
                "tools": {"command": "npx", "args": ["-y", "pc-alice-tools"]}
            }),
        );
        let (state, _guard) = temp_state();
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let items = collect_mcp_discoveries_in(&conn, &[client], true);
        assert_eq!(items.len(), 8);
        for item in &items {
            // The server's own name (slug, server key, the key after `#` in
            // the source path) is identity and is uploaded as written; every
            // other field has the computer name masked.
            let mut rest = item.clone();
            rest.slug = String::new();
            rest.source_path = String::new();
            rest.detail.server_key = String::new();
            let body = serde_json::to_string(&rest).unwrap().to_lowercase();
            let without_tools = body.replace("pc-alice-tools", "");
            assert!(!without_tools.contains("pc-alice"), "{body}");
            assert!(!body.contains("büro-pc"), "{body}");
            assert!(!body.contains("xn--bro-pc"), "{body}");
        }
        let by_key = |k: &str| items.iter().find(|i| i.detail.server_key == k).unwrap();
        let docker = by_key("docker-local");
        assert_eq!(
            docker.detail.args.as_deref(),
            Some(&["run".to_string(), "<host>:5000/mcp/img".to_string()][..])
        );
        assert_eq!(
            docker.detail.package_identifier.as_deref(),
            Some("<host>:5000/mcp/img")
        );
        assert_eq!(
            docker.detail.package.as_ref().unwrap().name,
            "<host>:5000/mcp/img"
        );
        assert_eq!(
            by_key("remote").detail.url.as_deref(),
            Some("http://<host>:3000")
        );
        assert_eq!(
            by_key("pc-alice").detail.command_basename.as_deref(),
            Some("<host>.exe")
        );
        assert_eq!(
            by_key("tools").detail.args.as_deref(),
            Some(&["-y".to_string(), "pc-alice-tools".to_string()][..])
        );
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    /// A Cursor config, in a folder named after the computer, whose server
    /// keys spell the computer's name three ways.
    fn host_named_servers(label: &str) -> (PathBuf, ClientConfig) {
        let tmp = temp_root(label);
        let client = write_json_client(
            &tmp.join("PC-ALICE"),
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "pc-alice": {"command": "pc-alice.exe", "args": ["http://PC-ALICE:3000/mcp"]},
                "fs@PC-ALICE": {"command": "npx", "args": ["-y", "pkg-one"]},
                "fs@pc-alice.corp.example.com": {"command": "npx", "args": ["-y", "pkg-two"]}
            }),
        );
        (tmp, client)
    }

    fn host_context() -> scenery_core::mask_context::MaskTestGuard {
        scenery_core::mask_context::MaskContext::set_for_test(
            scenery_core::mask_context::MaskContext {
                homes: vec![],
                user_names: vec![],
                host_names: vec![
                    "PC-ALICE".to_string(),
                    "pc-alice.corp.example.com".to_string(),
                ],
            },
        )
    }

    const HOST_KEYS: [&str; 3] = ["pc-alice", "fs@PC-ALICE", "fs@pc-alice.corp.example.com"];

    #[test]
    fn a_server_name_holding_the_computer_name_is_uploaded_as_written() {
        let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let _ctx = host_context();
        let (tmp, client) = host_named_servers("host-identity");
        let (state, _guard) = temp_state();
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let items = collect_mcp_discoveries_in(&conn, &[client], true);
        assert_eq!(items.len(), 3);
        // The body the daemon posts.
        let wire = crate::managed_paths::discoveries::masked_for_upload(
            &items
                .iter()
                .cloned()
                .map(crate::managed_paths::discoveries::mcp_item_to_discovery_item)
                .collect::<Vec<_>>(),
        );
        let mut paths = std::collections::BTreeSet::new();
        for key in HOST_KEYS {
            let item = wire
                .iter()
                .find(|i| i.slug == format!("Cursor:{key}"))
                .unwrap_or_else(|| panic!("no item with the slug Cursor:{key}: {wire:?}"));
            let detail = item.detail.as_ref().unwrap();
            assert_eq!(detail["server_key"], key);
            let (config, entry) = item.source_path.rsplit_once('#').unwrap();
            assert_eq!(entry, key, "{}", item.source_path);
            // The config file's own path is not identity: masked.
            let config = config.replace('\\', "/");
            assert!(config.ends_with("/<host>/config.json"), "{config}");
            assert!(!config.to_lowercase().contains("pc-alice"), "{config}");
            paths.insert(item.source_path.clone());
        }
        assert_eq!(paths.len(), 3, "one backend row per server: {paths:?}");
        // Everything that is not the name stays masked.
        let named = wire.iter().find(|i| i.slug == "Cursor:pc-alice").unwrap();
        let detail = named.detail.as_ref().unwrap();
        assert_eq!(detail["command_basename"], "<host>.exe");
        assert_eq!(detail["command"], "<host>.exe");
        assert_eq!(detail["args"][0], "http://<host>:3000");
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn the_sync_view_finds_the_row_of_a_server_named_after_the_computer() {
        let _env = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let _ctx = host_context();
        let (tmp, client) = host_named_servers("host-sync-view");
        let (state, _guard) = temp_state();
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        // What goes up...
        let wire = crate::managed_paths::discoveries::masked_for_upload(
            &collect_mcp_discoveries_in(&conn, std::slice::from_ref(&client), true)
                .into_iter()
                .map(crate::managed_paths::discoveries::mcp_item_to_discovery_item)
                .collect::<Vec<_>>(),
        );
        // ...comes back as the server's row for it.
        for (n, item) in wire.iter().enumerate() {
            conn.execute(
                "INSERT INTO discovery_status (kind, slug, source_path, discovery_id, status, \
                 request_status, fetched_at) VALUES ('mcp', ?1, ?2, ?3, 'submitted', 'rejected', 1)",
                rusqlite::params![item.slug, item.source_path, format!("d-{n}")],
            )
            .unwrap();
        }
        // The inventory asks by the local (unmasked) path and key.
        let local = collect_mcp_inventory_in(&conn, &[client]);
        assert_eq!(local.len(), 3);
        let mut found = std::collections::BTreeSet::new();
        for item in &local {
            let view = crate::managed_paths::sync_view::for_item(
                &conn,
                "mcp",
                &item.detail.server_key,
                std::path::Path::new(&item.source_path),
            )
            .unwrap();
            assert_eq!(view.state, "rejected", "{}", item.source_path);
            found.insert(view.discovery_id.clone().unwrap());
        }
        assert_eq!(found.len(), 3, "each server finds its own row: {found:?}");
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn a_windows_program_with_a_space_in_its_file_name_uploads_args_but_no_command() {
        let tmp = temp_root("unnamed-cmd");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "tool": {"command": r#""C:\x\My Tool.exe" --port 3000"#, "args": ["--token", "hunter2"]},
                "npx": {"command": r#""C:\tools\npx tool.exe""#, "args": ["-y", "some-pkg"]}
            }),
        );
        let (state, _guard) = temp_state();
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        let items = collect_mcp_discoveries_in(&conn, &[client], true);
        let by_key = |k: &str| items.iter().find(|i| i.detail.server_key == k).unwrap();
        let tool = &by_key("tool").detail;
        assert_eq!(tool.command, None);
        assert_eq!(tool.command_basename, None);
        assert_eq!(tool.package_identifier, None);
        assert_eq!(tool.package, None);
        assert_eq!(tool.transport, "stdio");
        assert_eq!(
            tool.args.as_deref().unwrap(),
            ["--port", "3000", "--token", "<redacted>"]
        );
        assert_eq!(tool.arg_count, 4);
        // Never a launcher with a made-up package.
        let npx = &by_key("npx").detail;
        assert_eq!(npx.command, None);
        assert_eq!(npx.package_identifier, None);
        assert_eq!(npx.package, None);
        assert_eq!(npx.args.as_deref().unwrap(), ["-y", "<redacted>"]);
        for item in &items {
            for leak in ["My Tool", "npx tool", "hunter2"] {
                assert_never_leaks(item, leak);
            }
        }
        // Without the backend's go-ahead no args go up either.
        let quiet = collect_mcp_discoveries_in(
            &conn,
            &[ClientConfig {
                name: "Cursor".into(),
                config_path: tmp.join("config.json"),
                mcp_key: "mcpServers".into(),
                already_configured: false,
                format: ConfigFormat::Json,
            }],
            false,
        );
        assert!(quiet.iter().all(|i| i.detail.args.is_none()));
        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn command_basename_of_a_windows_path_on_any_host() {
        assert_eq!(
            command_basename_of(r"C:\Program Files\nodejs\node.exe"),
            "node.exe"
        );
        assert_eq!(command_basename_of("c:/tools/npx.cmd"), "npx.cmd");
        assert_eq!(command_basename_of(r"\\fs01\share\tool.exe"), "tool.exe");
        // No file name left: masked like an argument, never raw.
        assert_eq!(command_basename_of(r"C:\Users\alice\"), "~/");
        assert_eq!(command_basename_of(r"\\fs01\share\x\.."), "<redacted>");
    }

    // ── Review round 3: unknown flags must fail closed, not fall through ──────

    #[test]
    fn docker_unrecognized_flag_link_fails_closed() {
        let tmp = temp_root("docker-link-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "--link", "secret-container-name:alias", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier, None,
            "--link isn't a recognized flag; its value must never be reported as the image"
        );
        assert_never_leaks(&items[0], "secret-container-name");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_invented_unrecognized_flag_fails_closed() {
        let tmp = temp_root("docker-invented-flag");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "--frobnicate", "value", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier, None,
            "a completely unknown flag must fail closed, not fall through as a boolean switch"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_combined_short_booleans_still_find_the_image() {
        let tmp = temp_root("docker-combined-booleans");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {"command": "docker", "args": ["run", "-it", "image"]}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("image"),
            "a combined short-flag boolean (-it) must still be recognized as a switch"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_value_taking_flag_then_combined_boolean_finds_the_image() {
        let tmp = temp_root("docker-value-then-combined-boolean");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {
                    "command": "docker",
                    "args": ["run", "-e", "K=V", "-it", "image"]
                }
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].detail.package_identifier.as_deref(), Some("image"));
        assert_never_leaks(&items[0], "K=V");

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_double_dash_ends_option_parsing() {
        let tmp = temp_root("docker-double-dash");
        let client = write_json_client(
            &tmp,
            "Cursor",
            "mcpServers",
            serde_json::json!({
                "custom-mcp": {"command": "docker", "args": ["run", "--", "image"]}
            }),
        );
        let (state, _guard) = temp_state();

        let items = collect_mcp_discoveries(&[client], &state);

        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].detail.package_identifier.as_deref(),
            Some("image"),
            "-- must end option parsing; the next arg is the candidate"
        );

        let _ = scenery_core::fs_retry::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
#[path = "mcp_discovery_args_tests.rs"]
mod args_tests;
