use crate::secret_file;
use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use rusqlite::Connection;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// `sync_state` key the local MCP HTTP resource server's bound port
/// (Zero-CLI Phase 2, §8) is persisted under. Shared between
/// `scenery-daemon::mcp_http` (which writes it once, on first bind) and
/// `scenery-cli`'s `mcp setup` (which reads it back to build Claude
/// Code's HTTP+OAuth entry URL) so both sides read the exact same key.
pub const MCP_HTTP_PORT_SYNC_STATE_KEY: &str = "mcp_http_port";

/// `sync_state` key the local MCP HTTP resource server caches its resolved
/// bound-user-id under (the `sub` of the MCP access token this daemon is
/// currently bound to). Shared between `scenery-daemon::mcp_http` (which
/// reads/writes it) and [`AppState::clear_device_session`] (M6 — which must
/// clear it alongside `device_id`/`device_uuid` on logout/revocation so a
/// different user logging in afterward never gets rejected as a stale
/// `sub_mismatch`).
pub const MCP_USER_ID_SYNC_STATE_KEY: &str = "mcp_user_id";

/// `sync_state` key older builds kept the H3 local MCP key under. It now
/// lives in the secrets store as [`LOCAL_MCP_KEY_SECRET`]; bootstrap moves
/// any value still here and deletes the row.
const LEGACY_LOCAL_MCP_KEY_SYNC_STATE_KEY: &str = "mcp_local_key";

/// Secrets-store name ([`crate::secret_file`]) of the per-user key for the
/// local MCP HTTP resource server's `X-Scenery-Local-Key` header (H3 —
/// defeats another OS user on this machine from reaching
/// `127.0.0.1:<mcp_http_port>`, which has no same-user ACL the way the Unix
/// socket does). `scenery-daemon::mcp_http` checks it on every request
/// and `scenery-cli`'s `mcp setup` writes it into Claude Code's HTTP
/// entry headers; both read the same file, so neither side ever needs to
/// ask the other for the value.
pub const LOCAL_MCP_KEY_SECRET: &str = "mcp_local_key";

/// `sync_state` marker set once [`crate::auth::move_legacy_secrets`] has
/// moved every secret out of `state.db` and vacuumed it.
const LEGACY_SECRETS_MOVED_SYNC_STATE_KEY: &str = "legacy_secrets_moved";

/// Env var that lets the local MCP HTTP resource server (and `mcp setup`'s
/// decision to write a Claude Code HTTP+OAuth entry) accept a non-`https://`
/// issuer/registry URL (M9). Loud, dev-only: every call site that honors
/// this logs a warning when it does. Tests exercise the HTTP RS against a
/// `mockito` `http://` server with this set; production registries are
/// always `https://`.
pub const MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV: &str = "SCENERY_MCP_HTTP_ALLOW_INSECURE_ISSUER";

/// M9: whether the local MCP HTTP resource server may be started — or its
/// Claude Code config entry written — against `registry_url` as the OAuth
/// issuer. `true` for `https://`, or for anything when
/// [`MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV`] is exactly `"1"`. Pure/no I/O
/// besides the env read, so both `scenery-daemon::mcp_http::start_listener`
/// and `scenery-cli`'s `resolve_mcp_http_port` can call it and always
/// agree. Callers are responsible for logging loudly when the override is
/// what let an insecure issuer through — this function itself stays silent.
pub fn mcp_http_issuer_allowed(registry_url: &str) -> bool {
    registry_url.starts_with("https://")
        || std::env::var(MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV).as_deref() == Ok("1")
}

/// Bootstrapped application state: root directory and SQLite path.
///
/// The root directory is `~/Library/Application Support/Scenery/` on macOS
/// and `$XDG_DATA_HOME/scenery/` (defaulting to `~/.local/share/scenery/`)
/// on Linux. The daemon owns this state; the CLI reads it directly for now (M1
/// will decide whether CLI goes through the socket or reads SQLite directly).
#[derive(Clone)]
pub struct AppState {
    pub root_dir: Utf8PathBuf,
    pub db_path: Utf8PathBuf,
    /// Live-flippable kill switch for third-party (non-Scenery-brokered)
    /// inference calls. Seeded from `sync_state` on startup via
    /// `seed_block_third_party_from_sync_state`; later tasks flip it in
    /// response to remote policy pushes without a daemon restart.
    pub block_third_party_inference: Arc<AtomicBool>,
}

impl AppState {
    /// Resolve the platform-appropriate data directory (`<data_dir>/Scenery`)
    /// without bootstrapping SQLite or creating any subdirectories.
    ///
    /// `<data_dir>` is:
    /// - macOS: `~/Library/Application Support` (`dirs::data_dir()`)
    /// - Linux: `$XDG_DATA_HOME` or `~/.local/share` (`dirs::data_dir()`)
    /// - Windows: `%LOCALAPPDATA%` (`dirs::data_local_dir()`), never Roaming
    ///
    /// Debug builds: [`scenery_ipc::test_data_dir_override`]
    /// (`SCENERY_TEST_DATA_DIR`) wins over all of these, so a test daemon
    /// gets its own data dir and, through it, its own endpoint.
    ///
    /// Exposed standalone (not just via `bootstrap()`) for call sites that
    /// need `root_dir` — e.g. the restore journal — without paying for a
    /// full SQLite bootstrap.
    pub fn resolve_root_dir() -> Result<Utf8PathBuf> {
        let root = match scenery_ipc::test_data_dir_override() {
            Some(root) => root,
            None => {
                #[cfg(windows)]
                let base = dirs::data_local_dir();
                #[cfg(not(windows))]
                let base = dirs::data_dir();
                base.context("failed to resolve platform data directory (HOME not set?)")?
                    .join("Scenery")
            }
        };
        Utf8PathBuf::from_path_buf(root)
            .map_err(|p| anyhow::anyhow!("non-UTF-8 data dir path: {}", p.display()))
    }

    /// Resolve the platform-appropriate data directory and bootstrap.
    pub fn bootstrap() -> Result<Self> {
        Self::bootstrap_in(Self::resolve_root_dir()?)
    }

    /// Bootstrap state in a specific directory. Useful for tests and
    /// the daemon's `--state-dir` override flag (planned for M2).
    pub fn bootstrap_in(root_dir: Utf8PathBuf) -> Result<Self> {
        prepare_root_dir(&root_dir)?;
        // Windows: executable bits are kept in THIS state.db (no-op elsewhere).
        crate::exec_bit::note_root(root_dir.as_std_path());
        fs::create_dir_all(root_dir.join("skills"))
            .with_context(|| format!("failed to create skills dir under {root_dir}"))?;
        fs::create_dir_all(root_dir.join("cache"))
            .with_context(|| format!("failed to create cache dir under {root_dir}"))?;
        fs::create_dir_all(root_dir.join("logs"))
            .with_context(|| format!("failed to create logs dir under {root_dir}"))?;
        fs::create_dir_all(root_dir.join("policy"))
            .with_context(|| format!("failed to create policy dir under {root_dir}"))?;
        fs::create_dir_all(root_dir.join("tmp"))
            .with_context(|| format!("failed to create tmp dir under {root_dir}"))?;

        let db_path = root_dir.join("state.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("failed to open SQLite at {db_path}"))?;
        apply_schema(&conn)?;
        drop(conn);

        restrict_to_owner(&root_dir, &db_path);

        let state = Self {
            root_dir,
            db_path,
            block_third_party_inference: Arc::new(AtomicBool::new(false)),
        };
        state.move_legacy_secrets_once();
        Ok(state)
    }

    /// Run [`crate::auth::move_legacy_secrets`] until it has succeeded once.
    /// A failure (another process holding the database during the VACUUM,
    /// say) never blocks startup; the next bootstrap tries again.
    fn move_legacy_secrets_once(&self) {
        if matches!(
            self.get_sync_state(LEGACY_SECRETS_MOVED_SYNC_STATE_KEY),
            Ok(Some(_))
        ) {
            return;
        }
        match crate::auth::move_legacy_secrets(self) {
            Ok(true) => {
                let _ = self.set_sync_state(LEGACY_SECRETS_MOVED_SYNC_STATE_KEY, "1");
            }
            // Logged (once per process) by `move_legacy_secrets`.
            Ok(false) => {}
            Err(e) => tracing::warn!(
                error = %e,
                "could not move secrets out of state.db yet; will retry on next start"
            ),
        }
    }

    /// Move an H3 local key older builds kept in `sync_state` into the
    /// secrets store, keeping its value so Claude Code's entry stays valid,
    /// and delete the row. Part of [`crate::auth::move_legacy_secrets`].
    pub(crate) fn move_legacy_local_mcp_key(&self) -> Result<()> {
        if let Some(old) = self.get_sync_state(LEGACY_LOCAL_MCP_KEY_SYNC_STATE_KEY)? {
            let root = self.root_dir.as_std_path();
            if !old.is_empty() && secret_file::read(root, LOCAL_MCP_KEY_SECRET)?.is_none() {
                secret_file::write(root, LOCAL_MCP_KEY_SECRET, &old)
                    .context("failed to move the local MCP key to the secrets store")?;
            }
            self.delete_sync_state(LEGACY_LOCAL_MCP_KEY_SYNC_STATE_KEY)?;
        }
        Ok(())
    }

    /// Return all skill IDs currently tracked in `installed_skills`.
    ///
    /// Used by the daemon sync loop to determine which skills to pass to
    /// `check_skill_status`. Returns an empty vec if no skills are installed.
    /// Write the current Unix timestamp to the `meta` table as `last_sync_at`.
    pub fn record_sync_time(&self) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('last_sync_at', ?1)",
            rusqlite::params![now.to_string()],
        )
        .context("failed to record sync time")?;
        Ok(())
    }

    pub fn list_installed_skill_ids(&self) -> Result<Vec<String>> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        let mut stmt = conn
            .prepare("SELECT skill_id FROM installed_skills")
            .context("failed to prepare skill id query")?;
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .context("failed to query installed skills")?
            .collect::<rusqlite::Result<_>>()
            .context("failed to collect skill ids")?;
        Ok(ids)
    }

    /// Return `(skill_id, install_root, active_version)` for every active
    /// install. Used by the F2 self-heal pass on startup
    /// (`managed_paths::pusher::push_missing_active_skills`) to re-push any
    /// active skill whose canonical `~/.agents/skills/<slug>/` directory has
    /// gone missing, which also re-points its `~/.claude/skills/<slug>` link.
    pub fn list_active_installed_skills(&self) -> Result<Vec<(String, String, String)>> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        let mut stmt = conn
            .prepare(
                "SELECT skill_id, install_root, active_version \
                 FROM installed_skills \
                 WHERE current_status = 'active'",
            )
            .context("failed to prepare active skills query")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .context("failed to query active installed skills")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect active installed skills")?;
        Ok(rows)
    }

    /// The daemon's endpoint for this data dir (`scenery_ipc`'s single
    /// derivation; see [`scenery_ipc::Endpoint::in_data_dir`]).
    pub fn ipc_endpoint(&self) -> std::io::Result<scenery_ipc::Endpoint> {
        endpoint_in(&self.root_dir)
    }
}

/// The lookups of one pass (a snapshot diff, an update check, a ratings
/// flush) on ONE connection to `state.db`, instead of a connection per lookup
/// (each open re-reads the file and re-parses the schema, which is most of an
/// idle sync cycle on Windows).
///
/// Never kept across passes, and never inside a transaction: every lookup is
/// its own read, so it sees whatever was committed before it, including a
/// mapping written earlier in the same pass on this or any other
/// connection. The connection is opened at the pass's first lookup (a pass
/// that needs none opens nothing). It keeps the busy timeout every
/// connection opens with (5 s), so a lookup that meets another connection's
/// commit waits for it as a per-call open did; a pass that runs on a blocking
/// thread sets it explicitly with [`PassReader::wait_for_writers`]. A pass
/// whose open failed answers every lookup as a failed per-call open did (the
/// registry id itself, no mapping, no folders); a lookup that still meets a
/// lock after the timeout answers as that lookup's per-call form answers an
/// error.
///
/// [`crate::db_pass`] does the same through a thread-local scope (the sync
/// tick, the reconciler's trust and revocation checks); a `PassReader` pass
/// does not enter one.
pub struct PassReader {
    db_path: Utf8PathBuf,
    conn: std::cell::OnceCell<rusqlite::Result<Connection>>,
}

impl PassReader {
    /// How long a lookup of a pass that runs on a blocking thread waits for
    /// another connection's commit: the 5 s the per-call opens of the outbox
    /// helpers set (`own_uninstall_outbox`, `device_uninstall_outbox`).
    pub const WRITER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Set [`Self::WRITER_WAIT`] on the pass's connection (opening it), so an
    /// uninstall guard read never answers from a lock it could have waited
    /// out. Only for a pass on a blocking thread.
    pub fn wait_for_writers(&self) -> std::result::Result<&Connection, &rusqlite::Error> {
        let conn = self.conn()?;
        // Setting a busy timeout cannot fail on an open connection; if it
        // ever did, the 5 s every connection opens with stays.
        let _ = conn.busy_timeout(Self::WRITER_WAIT);
        Ok(conn)
    }

    /// The pass's connection, or why it could not be opened.
    pub fn conn(&self) -> std::result::Result<&Connection, &rusqlite::Error> {
        self.conn
            .get_or_init(|| Connection::open(&self.db_path))
            .as_ref()
    }

    /// [`AppState::skill_local_name`] on this pass's connection.
    pub fn skill_local_name(&self, registry_id: &str) -> String {
        match self.conn() {
            Ok(conn) => skill_local_name_on(conn, registry_id),
            Err(_) => registry_id.to_string(),
        }
    }

    /// [`AppState::registry_name_for_local`] on this pass's connection.
    pub fn registry_name_for_local(&self, local_slug: &str) -> Option<String> {
        self.conn()
            .ok()
            .and_then(|conn| registry_name_for_local_on(conn, local_slug))
    }

    /// [`AppState::installed_folders_for_installation`] on this pass's
    /// connection.
    pub fn installed_folders_for_installation(
        &self,
        installation_id: &str,
    ) -> Vec<(String, String)> {
        match self.conn() {
            Ok(conn) => installed_folders_for_installation_on(conn, installation_id),
            Err(_) => Vec::new(),
        }
    }

    /// [`AppState::record_skill_local_name`] on this pass's connection, so
    /// the pass's later lookups see it at once.
    pub fn record_skill_local_name(&self, registry_id: &str, local_slug: &str) -> Result<()> {
        match self.conn() {
            Ok(conn) => record_skill_local_name_on(conn, registry_id, local_slug),
            Err(e) => Err(anyhow::anyhow!("failed to open state DB: {e}")),
        }
    }
}

fn record_skill_local_name_on(
    conn: &Connection,
    registry_id: &str,
    local_slug: &str,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    // Every snapshot names the mapping again: one already recorded is not
    // written again (no write transaction).
    let recorded = conn
        .prepare_cached("SELECT local_slug FROM skill_local_names WHERE registry_id = ?1")
        .and_then(|mut st| {
            st.query_row([registry_id], |row| row.get::<_, String>(0))
                .optional()
        })
        .ok()
        .flatten();
    if recorded.as_deref() == Some(local_slug) {
        return Ok(());
    }
    conn.prepare_cached(
        "INSERT INTO skill_local_names (registry_id, local_slug) VALUES (?1, ?2) \
         ON CONFLICT(registry_id) DO UPDATE SET local_slug = excluded.local_slug",
    )
    .and_then(|mut st| st.execute(rusqlite::params![registry_id, local_slug]))
    .context("failed to record skill local name")?;
    Ok(())
}

fn skill_local_name_on(conn: &Connection, registry_id: &str) -> String {
    use rusqlite::OptionalExtension;
    conn.prepare_cached("SELECT local_slug FROM skill_local_names WHERE registry_id = ?1")
        .and_then(|mut st| {
            st.query_row([registry_id], |row| row.get::<_, String>(0))
                .optional()
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| registry_id.to_string())
}

/// [`AppState::registry_name_for_local`] on `conn`.
pub fn registry_name_for_local_on(conn: &Connection, local_slug: &str) -> Option<String> {
    use rusqlite::OptionalExtension;
    conn.prepare_cached(
        "SELECT registry_id FROM skill_local_names WHERE local_slug = ?1 \
         ORDER BY registry_id LIMIT 1",
    )
    .and_then(|mut st| {
        st.query_row([local_slug], |row| row.get::<_, String>(0))
            .optional()
    })
    .ok()
    .flatten()
    .filter(|r| r != local_slug)
}

fn installed_folders_for_installation_on(
    conn: &Connection,
    installation_id: &str,
) -> Vec<(String, String)> {
    let Ok(mut stmt) = conn.prepare_cached(
        "SELECT skill_id, install_root FROM installed_skills WHERE installation_id = ?1 ORDER BY skill_id",
    ) else {
        return Vec::new();
    };
    let rows = stmt.query_map([installation_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    });
    match rows {
        Ok(rows) => rows.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

/// The daemon's endpoint for a data dir `root` (the `.../Scenery` folder):
/// [`scenery_ipc::Endpoint::in_data_dir`], the one derivation. Unix: the
/// socket path. Windows: the pipe name (the default data dir gives
/// `\\.\pipe\scenery-agent-<SID>`, any other its own name). A caller that
/// gets `Err` treats the daemon as not running.
pub fn endpoint_in(root: &Utf8Path) -> std::io::Result<scenery_ipc::Endpoint> {
    scenery_ipc::Endpoint::in_data_dir(root.as_std_path())
}

/// Where the daemon socket is for a data dir `root`, as a path (for the
/// install and doctor code that shows or polls it). Pure: reads only
/// `$XDG_RUNTIME_DIR` on Linux. Delegates to
/// [`scenery_ipc::Endpoint::in_data_dir`], the one derivation. Code that
/// talks to the daemon uses [`endpoint_in`] instead.
#[cfg(unix)]
pub fn socket_path_in(root: &Utf8Path) -> Utf8PathBuf {
    match scenery_ipc::Endpoint::in_data_dir(root.as_std_path()) {
        // `in_data_dir` only leaves a UTF-8 `root` for a UTF-8
        // `XDG_RUNTIME_DIR`, so the lossy branch is never taken in practice.
        Ok(endpoint) => Utf8PathBuf::from_path_buf(endpoint.as_path().to_path_buf())
            .unwrap_or_else(|p| Utf8PathBuf::from(p.to_string_lossy().into_owned())),
        // Unreachable on Unix (`in_data_dir` cannot fail there); the data
        // dir itself is still the right place to look.
        Err(_) => root.join("agent.sock"),
    }
}

// ── Sync state helpers (RUN2) ─────────────────────────────────────────────────

impl AppState {
    /// Read a key from the `sync_state` key/value table.
    ///
    /// Returns `None` if the key does not exist or the table was not yet created.
    /// Remember that the registry knows the skill in local folder
    /// `local_slug` as `registry_id`. This happens when another user's
    /// private skill already held the folder name, so this user's adopted
    /// copy was registered under its own name.
    pub fn record_skill_local_name(&self, registry_id: &str, local_slug: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        record_skill_local_name_on(&conn, registry_id, local_slug)
    }

    /// The local folder name for a registry skill name: the recorded mapping
    /// if there is one, otherwise the registry name itself.
    pub fn skill_local_name(&self, registry_id: &str) -> String {
        match crate::db_pass::open(&self.db_path) {
            Ok(conn) => skill_local_name_on(&conn, registry_id),
            Err(_) => registry_id.to_string(),
        }
    }

    /// One connection for the lookups of a whole pass (a snapshot diff, an
    /// update check): see [`PassReader`].
    pub fn pass_reader(&self) -> PassReader {
        PassReader {
            db_path: self.db_path.clone(),
            conn: std::cell::OnceCell::new(),
        }
    }

    /// The local folder a computer's install row sits under, found by the
    /// installation id the backend keeps for it. The backend may name an edit
    /// by another id than the one the tool was installed under (the author's
    /// private original instead of the share copy installed from My tools);
    /// the installation id is the same for both.
    ///
    /// `installation_id` is not unique in the table: every row that carries it
    /// is returned as `(skill_id, install_root)`, ordered by `skill_id`, so the
    /// caller can pick by the record's own stored path.
    pub fn installed_folders_for_installation(
        &self,
        installation_id: &str,
    ) -> Vec<(String, String)> {
        match crate::db_pass::open(&self.db_path) {
            Ok(conn) => installed_folders_for_installation_on(&conn, installation_id),
            Err(_) => Vec::new(),
        }
    }

    /// The registry skill id recorded for local folder `local_slug`, if the
    /// folder holds a skill registered under a different name (an auto-managed
    /// private skill `<owner>~<slug>` lives in folder `<slug>`). `None` when
    /// the folder name is the registry name.
    pub fn registry_name_for_local(&self, local_slug: &str) -> Option<String> {
        crate::db_pass::open(&self.db_path)
            .ok()
            .and_then(|conn| registry_name_for_local_on(&conn, local_slug))
    }

    /// The last `policy` object a discovery upload returned
    /// (`auto_manage_skills`, `auto_submit_mcp`). `None` until a backend that
    /// sends one has answered. Defaults are NOT applied here: callers decide
    /// what "never told" means.
    pub fn cached_auto_manage_policy(&self) -> Option<AutoManagePolicy> {
        let raw = self.get_sync_state(AUTO_MANAGE_POLICY_KEY).ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    /// Persist the backend's latest auto-manage policy.
    pub fn cache_auto_manage_policy(&self, policy: &AutoManagePolicy) -> Result<()> {
        let raw = serde_json::to_string(policy).context("serialise auto-manage policy")?;
        self.set_sync_state(AUTO_MANAGE_POLICY_KEY, &raw)
    }

    /// Record this daemon's version under [`META_DAEMON_VERSION`]. The daemon
    /// calls it at every start; `scenery status` reads it back read-only.
    pub fn record_daemon_version(&self, version: &str) -> Result<()> {
        self.meta_set(META_DAEMON_VERSION, version)
    }

    /// Read a value from the generic `meta` key/value table.
    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .context("failed to read meta")
    }

    /// Upsert a value into the generic `meta` key/value table.
    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![key, value],
        )
        .context("failed to write meta")?;
        Ok(())
    }

    pub fn get_sync_state(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        let result = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                [key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .context("failed to read sync_state")?;
        Ok(result)
    }

    /// Write a key/value pair to the `sync_state` table (upsert).
    pub fn set_sync_state(&self, key: &str, value: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        conn.execute(
            "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )
        .context("failed to write sync_state")?;
        Ok(())
    }

    /// Remove a key from the `sync_state` table. No-op (not an error) if
    /// the key doesn't exist.
    pub fn delete_sync_state(&self, key: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        conn.execute("DELETE FROM sync_state WHERE key = ?1", [key])
            .context("failed to delete sync_state key")?;
        Ok(())
    }

    /// Whether the local MCP HTTP resource server (Zero-CLI Phase 2 — see
    /// `context/2026-10-13-zero-cli-http-mcp-oauth-design.md`) is enabled
    /// for this daemon.
    ///
    /// `SCENERY_MCP_HTTP=0`/`false` (env, checked first so it always wins
    /// for an operator debugging a specific run) or
    /// `sync_state["mcp_http_enabled"]` set to `0`/`false` disables it.
    /// Default: **on**. Shared by `scenery-daemon::mcp_http` (which
    /// actually starts the listener) and `scenery-cli`'s `mcp setup`
    /// (which reads it back, via [`Self::get_sync_state`] on
    /// [`MCP_HTTP_PORT_SYNC_STATE_KEY`], to decide whether Claude Code gets
    /// the HTTP+OAuth entry) so both sides of that decision can never
    /// disagree about whether the feature is on.
    pub fn mcp_http_enabled(&self) -> bool {
        if let Ok(v) = std::env::var("SCENERY_MCP_HTTP") {
            return !(v == "0" || v.eq_ignore_ascii_case("false"));
        }
        match self.get_sync_state("mcp_http_enabled") {
            Ok(Some(v)) => !(v == "0" || v.eq_ignore_ascii_case("false")),
            _ => true,
        }
    }

    /// The per-user local key for the MCP HTTP resource server's
    /// `X-Scenery-Local-Key` header (H3), generating and persisting one on
    /// first use. Stable across calls/processes — the daemon and `mcp setup`
    /// read the same [`LOCAL_MCP_KEY_SECRET`] file, so they always agree
    /// without an extra IPC round trip, and `mcp setup` re-running keeps the
    /// existing key rather than silently invalidating Claude Code's config.
    ///
    /// 256 bits from the OS CSPRNG (`getrandom`, same source
    /// [`generate_code_verifier`](crate::auth) already uses for PKCE
    /// verifiers), hex-encoded so it's a plain header-safe ASCII string with
    /// no base64 padding/URL-safety edge cases to get wrong in a header
    /// value.
    pub fn local_mcp_key(&self) -> Result<String> {
        if let Some(existing) = secret_file::read(self.root_dir.as_std_path(), LOCAL_MCP_KEY_SECRET)
            .context("failed to read the local MCP key")?
        {
            if !existing.is_empty() {
                return Ok(existing);
            }
        }
        self.rotate_local_mcp_key()
    }

    /// Generate a fresh local key and persist it, overwriting any existing
    /// value — `scenery mcp setup --rotate-local-key`. Any client config
    /// written with the previous key stops working against this daemon
    /// until it's rewritten with the new one.
    pub fn rotate_local_mcp_key(&self) -> Result<String> {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).map_err(|e| {
            anyhow::anyhow!("failed to generate local MCP key (OS RNG unavailable): {e}")
        })?;
        let key = hex::encode(bytes);
        secret_file::write(self.root_dir.as_std_path(), LOCAL_MCP_KEY_SECRET, &key)
            .context("failed to save the local MCP key")?;
        Ok(key)
    }

    /// Delete the local key, so the next [`Self::local_mcp_key`] generates a
    /// new one. Used by `scenery uninstall`.
    pub fn clear_local_mcp_key(&self) -> Result<()> {
        secret_file::remove(self.root_dir.as_std_path(), LOCAL_MCP_KEY_SECRET)
            .context("failed to delete the local MCP key")
    }

    /// Clear this daemon's device/user session: `device_id`, the cached
    /// sign-in identity and [`MCP_USER_ID_SYNC_STATE_KEY`] (the local MCP HTTP
    /// resource server's cached bound-user-id). Keeps `device_uuid`, the
    /// Mac's stable identity the backend matches on, so signing in again
    /// reconnects to the same device row; see
    /// [`AppState::discard_device_identity`] for revocation.
    ///
    /// M6: called by both `scenery auth logout` and
    /// [`AppState::mark_device_revoked`]. Without clearing `mcp_user_id` too,
    /// a user who logs out and a *different* user who logs in afterward
    /// would have their valid MCP access token rejected as `sub_mismatch`
    /// against the first user's stale cached id — the daemon never asks to
    /// re-resolve it once cached. Idempotent: clearing an already-clear key
    /// is a no-op, never an error.
    pub fn clear_device_session(&self) -> Result<()> {
        self.delete_sync_state("device_id")?;
        self.delete_sync_state(MCP_USER_ID_SYNC_STATE_KEY)?;
        self.delete_sync_state(crate::auth::ACCOUNT_IDENTITY_KEY)?;
        // The previous org's cached answers must not outlive the sign-in
        // (see `auth::forget_identity`, which does the same on sign-in).
        self.delete_sync_state(AUTO_MANAGE_POLICY_KEY)?;
        self.delete_sync_state(DISCOVERIES_UPLOAD_MEMO_KEY)?;
        Ok(())
    }

    /// [`AppState::clear_device_session`] plus the stable `device_uuid`. Only
    /// for REVOKED devices/users: the backend matches a device on
    /// `(user, device_uuid)`, so discarding it is what makes the next
    /// pairing a brand-new device (revocation-model-decisions).
    pub fn discard_device_identity(&self) -> Result<()> {
        self.clear_device_session()?;
        self.delete_sync_state("device_uuid")
    }

    /// Record that the backend revoked THIS device (device-revocation-v2):
    /// clears the local `device_uuid`/`device_id` identity and stamps
    /// `device_revoked_at` for `scenery auth status`/`doctor` to
    /// surface to the user.
    ///
    /// Deliberately does NOT itself trigger a new registration. Clearing
    /// `device_uuid` means the daemon's own unattended register-on-startup
    /// path (`register_device` in scenery-daemon) has nothing cached
    /// to resend — callers of THAT function are responsible for refusing
    /// to auto-generate and register a fresh identity on their own once
    /// `device_revoked_at` is set (see its doc comment), so a revoked
    /// device can only come back through a deliberate `scenery auth
    /// pair`, which is the only code path that both generates a new
    /// `device_uuid` AND calls [`AppState::clear_device_revoked`].
    ///
    /// Idempotent — calling this repeatedly (e.g. a 403 on every sync tick
    /// before the task notices it should stop) is harmless.
    ///
    /// M6: also clears `mcp_user_id` via [`AppState::clear_device_session`] —
    /// a revoked device/user must not leave a stale bound-user-id behind
    /// that a subsequent re-pair as a *different* user could collide with.
    pub fn mark_device_revoked(&self) -> Result<()> {
        self.discard_device_identity()?;
        self.set_sync_state(
            crate::auth::DEVICE_REVOKED_KEY,
            &crate::timefmt::now_rfc3339(),
        )?;
        // `scenery status` now reads `revoked`: tell the Mac app.
        crate::auth::sign_in_changed(self);
        Ok(())
    }

    /// Clear the `device_revoked_at` marker set by [`AppState::mark_device_revoked`].
    /// Called once a fresh `scenery auth pair` has established a new
    /// device identity, so `auth status`/`doctor` stop reporting the old
    /// revocation against the (now different) device.
    pub fn clear_device_revoked(&self) -> Result<()> {
        self.delete_sync_state(crate::auth::DEVICE_REVOKED_KEY)?;
        crate::auth::sign_in_changed(self);
        Ok(())
    }

    /// Return a clone of the shared handle for the "block third-party
    /// inference" kill switch. Cheap (`Arc` clone) — safe to call per
    /// request/session; all clones observe flips made through any handle.
    pub fn block_third_party_handle(&self) -> Arc<AtomicBool> {
        self.block_third_party_inference.clone()
    }

    /// Seed the in-memory kill switch from the persisted `sync_state` value,
    /// e.g. on daemon startup after a registry policy sync. Any string other
    /// than exactly `"true"` (including missing/unset) is treated as off.
    pub fn seed_block_third_party_from_sync_state(&self) {
        let on = self
            .get_sync_state("block_third_party_inference")
            .ok()
            .flatten()
            .as_deref()
            == Some("true");
        self.block_third_party_inference
            .store(on, Ordering::Relaxed);
    }

    /// Apply an org-policy snapshot fragment (as carried by the `org_policy`
    /// key of `GET /api/sync/snapshot` / the SSE `snapshot` event) to
    /// persisted `sync_state` and any live atomic it gates.
    ///
    /// Each parameter is `None` when the snapshot omits that field — an
    /// older backend, or a policy nobody has touched yet — and "no change"
    /// is the correct behavior: leave the existing persisted/live value
    /// alone, don't reset it to a default. A `Some` value is applied
    /// unconditionally, exactly like the corresponding live SSE delta
    /// (`managed_paths_policy_update` / `inference_policy_update`) would.
    ///
    /// This is what lets a daemon that was offline (or a one-shot
    /// `scenery mcp sync`) during an admin toggle converge immediately on
    /// reconnect/next tick, instead of staying stale until the next live
    /// toggle or a restart (Card 3 — org-policy snapshot reconcile).
    pub fn apply_org_policy_snapshot(
        &self,
        managed_paths_mode: Option<&str>,
        block_third_party_inference: Option<bool>,
    ) {
        if let Some(mode) = managed_paths_mode {
            if let Err(e) = self.set_sync_state("managed_paths_mode", mode) {
                tracing::warn!(
                    error = %e,
                    mode,
                    "org policy snapshot: failed to persist managed_paths_mode"
                );
            }
        }

        if let Some(enabled) = block_third_party_inference {
            let v = if enabled { "true" } else { "false" };
            if let Err(e) = self.set_sync_state("block_third_party_inference", v) {
                tracing::warn!(
                    error = %e,
                    "org policy snapshot: failed to persist block_third_party_inference"
                );
            }
            // Flip the live atomic directly — the snapshot must take effect
            // immediately, not just on the next seed-from-sync_state (which
            // today only happens at daemon startup).
            self.block_third_party_inference
                .store(enabled, Ordering::Relaxed);
        }
    }

    /// Return the slugs of every MCP server that has been F2-pushed to
    /// `~/.claude.json` (i.e. it has a `managed_path_markers` row with
    /// `kind='mcp'`).
    ///
    /// Used by the aggregator to filter out tools whose backend is already
    /// surfaced as a per-server entry in Claude Code — otherwise the AI
    /// client sees the same tool both natively (under its own server name)
    /// and nested under the `scenery` aggregator.
    pub fn list_managed_mcp_slugs(&self) -> Result<Vec<String>> {
        let conn = crate::db_pass::open(&self.db_path).context("failed to open state DB")?;
        let mut stmt = conn
            .prepare("SELECT slug FROM managed_path_markers WHERE kind = 'mcp'")
            .context("failed to prepare managed mcp slug query")?;
        let slugs = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .context("failed to query managed_path_markers")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect managed mcp slugs")?;
        Ok(slugs)
    }
}

// ── MCP installation state (G3) ──────────────────────────────────────────────

/// One row in the `mcp_installations` table.
#[derive(Debug, Clone)]
pub struct McpInstallRow {
    pub mcp_server_id: String,
    pub installation_id: String,
    pub mcp_server_name: String,
    pub package_source: String,
    pub version_pin: Option<String>,
    /// Raw JSON string from the `server_config` column.
    pub server_config: Option<String>,
    pub auth_type: String,
    pub gateway_server_id: Option<String>,
    /// Full gateway proxy URL for credential-brokered servers. When present the
    /// daemon connects here with its portal JWT instead of using `server_config`.
    pub gateway_url: Option<String>,
}

impl AppState {
    /// Upsert one MCP installation row.
    ///
    /// On conflict (same `mcp_server_id`) the row is fully replaced so that a
    /// re-install with a new `installation_id` or updated config is idempotent.
    pub fn upsert_mcp_install(&self, row: &McpInstallRow) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp_installations upsert")?;
        conn.execute(
            "INSERT INTO mcp_installations \
             (mcp_server_id, installation_id, mcp_server_name, package_source, \
              version_pin, server_config, auth_type, gateway_server_id, gateway_url) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(mcp_server_id) DO UPDATE SET \
               installation_id  = excluded.installation_id, \
               mcp_server_name  = excluded.mcp_server_name, \
               package_source   = excluded.package_source, \
               version_pin      = excluded.version_pin, \
               server_config    = excluded.server_config, \
               auth_type        = excluded.auth_type, \
               gateway_server_id = excluded.gateway_server_id, \
               gateway_url      = excluded.gateway_url",
            rusqlite::params![
                row.mcp_server_id,
                row.installation_id,
                row.mcp_server_name,
                row.package_source,
                row.version_pin,
                row.server_config,
                row.auth_type,
                row.gateway_server_id,
                row.gateway_url,
            ],
        )
        .context("failed to upsert mcp_installations row")?;
        Ok(())
    }

    /// Upsert a row and its approval bookkeeping in one transaction.
    ///
    /// `approval_state` is `None` for every row since 2.2.1 (no device
    /// prompt); only a 2.2.0 runner wrote `Some("pending")`, which startup
    /// clears. `signed_envelope` is the verified envelope JSON, kept so a
    /// snapshot can tell a changed statement from a redelivery.
    pub fn upsert_mcp_install_gated(
        &self,
        row: &McpInstallRow,
        approval_hash: Option<&str>,
        approval_state: Option<&str>,
        signed_envelope: Option<&str>,
    ) -> Result<()> {
        self.upsert_mcp_install(row)?;
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp approval update")?;
        conn.execute(
            "UPDATE mcp_installations SET approval_hash = ?2, approval_state = ?3, \
             signed_envelope = ?4 WHERE mcp_server_id = ?1",
            rusqlite::params![
                row.mcp_server_id,
                approval_hash,
                approval_state,
                signed_envelope
            ],
        )
        .context("failed to record mcp approval state")?;
        Ok(())
    }

    /// Set only the approval columns of an existing row.
    pub fn set_mcp_approval(
        &self,
        mcp_server_id: &str,
        approval_hash: Option<&str>,
        approval_state: Option<&str>,
    ) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp approval update")?;
        conn.execute(
            "UPDATE mcp_installations SET approval_hash = ?2, approval_state = ?3 \
             WHERE mcp_server_id = ?1",
            rusqlite::params![mcp_server_id, approval_hash, approval_state],
        )
        .context("failed to set mcp approval state")?;
        Ok(())
    }

    /// `(approval_hash, approval_state, signed_envelope)` per `mcp_server_id`.
    #[allow(clippy::type_complexity)]
    pub fn mcp_approval_rows(
        &self,
    ) -> Result<std::collections::HashMap<String, (Option<String>, Option<String>, Option<String>)>>
    {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp approval rows")?;
        let mut stmt = conn
            .prepare(
                "SELECT mcp_server_id, approval_hash, approval_state, signed_envelope \
                 FROM mcp_installations",
            )
            .context("failed to prepare mcp approval rows query")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
            })
            .context("failed to query mcp approval rows")?
            .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()
            .context("failed to collect mcp approval rows")?;
        Ok(rows)
    }

    /// Delete one MCP installation row by `mcp_server_id`.
    ///
    /// No-ops if the row does not exist.
    pub fn delete_mcp_install(&self, mcp_server_id: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp_installations delete")?;
        conn.execute(
            "DELETE FROM mcp_installations WHERE mcp_server_id = ?1",
            rusqlite::params![mcp_server_id],
        )
        .context("failed to delete mcp_installations row")?;
        Ok(())
    }

    /// Return all rows in `mcp_installations`.
    pub fn list_mcp_installs(&self) -> Result<Vec<McpInstallRow>> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for mcp_installations list")?;
        let mut stmt = conn
            .prepare(
                "SELECT mcp_server_id, installation_id, mcp_server_name, package_source, \
                 version_pin, server_config, auth_type, gateway_server_id, gateway_url \
                 FROM mcp_installations",
            )
            .context("failed to prepare mcp_installations list query")?;

        let rows = stmt
            .query_map([], |row| {
                Ok(McpInstallRow {
                    mcp_server_id: row.get(0)?,
                    installation_id: row.get(1)?,
                    mcp_server_name: row.get(2)?,
                    package_source: row.get(3)?,
                    version_pin: row.get(4)?,
                    server_config: row.get(5)?,
                    auth_type: row.get(6)?,
                    gateway_server_id: row.get(7)?,
                    gateway_url: row.get(8)?,
                })
            })
            .context("failed to query mcp_installations")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect mcp_installations rows")?;

        Ok(rows)
    }
}

/// `(origin, skill_id, skill_uuid)` recorded with a pending takeover.
pub type PendingProvenance = (String, Option<String>, Option<String>);

// ── Auto-manage policy cache ─────────────────────────────────────────────────

/// `sync_state` key holding the last policy a discovery upload returned.
pub const AUTO_MANAGE_POLICY_KEY: &str = "auto_manage_policy";

/// `sync_state` key holding the discoveries unchanged-upload memo (owned by
/// the daemon's `discoveries` module; named here so sign-in/sign-out can
/// forget it).
pub const DISCOVERIES_UPLOAD_MEMO_KEY: &str = "discoveries_upload_memo";

/// The org's auto-manage switches, as delivered with a discovery upload
/// response. Both default to `true` on the backend; a field missing from a
/// response deserializes as `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AutoManagePolicy {
    #[serde(default = "policy_default_true")]
    pub auto_manage_skills: bool,
    #[serde(default = "policy_default_true")]
    pub auto_submit_mcp: bool,
}

fn policy_default_true() -> bool {
    true
}

// ── Adopt-publish takeover tracking ──────────────────────────────────────────

impl AppState {
    /// Record that `slug` has a discovered `source_path` awaiting removal
    /// ("takeover") once a real Scenery-managed install for that slug is
    /// confirmed present on disk.
    ///
    /// Upsert — safe to call repeatedly for the same slug (e.g. on SSE
    /// redelivery of `discovery_adopted`, or a retried adopt). The most
    /// recently reported `source_path` wins.
    pub fn record_pending_adopt_takeover(&self, slug: &str, source_path: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for pending-takeover upsert")?;
        conn.execute(
            "INSERT INTO adopt_pending_takeovers (slug, source_path) VALUES (?1, ?2) \
             ON CONFLICT(slug) DO UPDATE SET source_path = excluded.source_path, \
                 origin = NULL, skill_id = NULL, skill_uuid = NULL",
            rusqlite::params![
                slug,
                crate::path_key::stored(std::path::Path::new(source_path))
            ],
        )
        .context("failed to upsert adopt_pending_takeovers row")?;
        Ok(())
    }

    /// Return the discovered `source_path` pending takeover for `slug`, if any.
    ///
    /// `None` means there is nothing to take over — either `slug` was never
    /// adopted from local discovery, or its takeover already completed.
    pub fn pending_adopt_takeover_source(&self, slug: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for pending-takeover lookup")?;
        let result = conn
            .query_row(
                "SELECT source_path FROM adopt_pending_takeovers WHERE slug = ?1",
                [slug],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .context("failed to read adopt_pending_takeovers")?;
        Ok(result)
    }

    /// Record a pending takeover that carries the auto-manage provenance the
    /// marker must be stamped with when the managed copy lands (`origin`,
    /// registry `skill_id`, stable `skill_uuid`). Same upsert semantics as
    /// [`record_pending_adopt_takeover`](Self::record_pending_adopt_takeover).
    pub fn record_pending_auto_managed_takeover(
        &self,
        slug: &str,
        source_path: &str,
        skill_id: &str,
        skill_uuid: &str,
    ) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for pending-takeover upsert")?;
        conn.execute(
            "INSERT INTO adopt_pending_takeovers \
                 (slug, source_path, origin, skill_id, skill_uuid) \
             VALUES (?1, ?2, 'auto_managed', ?3, ?4) \
             ON CONFLICT(slug) DO UPDATE SET source_path = excluded.source_path, \
                 origin = excluded.origin, skill_id = excluded.skill_id, \
                 skill_uuid = excluded.skill_uuid",
            rusqlite::params![
                slug,
                crate::path_key::stored(std::path::Path::new(source_path)),
                skill_id,
                skill_uuid
            ],
        )
        .context("failed to upsert adopt_pending_takeovers row")?;
        Ok(())
    }

    /// The auto-manage provenance recorded with `slug`'s pending takeover:
    /// `(origin, skill_id, skill_uuid)`. `None` when nothing is pending or the
    /// takeover came from the legacy adopt flow (no `origin`).
    pub fn pending_takeover_provenance(&self, slug: &str) -> Result<Option<PendingProvenance>> {
        use rusqlite::OptionalExtension;
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for pending-takeover lookup")?;
        let row = conn
            .query_row(
                "SELECT origin, skill_id, skill_uuid FROM adopt_pending_takeovers \
                 WHERE slug = ?1",
                [slug],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .context("failed to read adopt_pending_takeovers")?;
        Ok(row.and_then(|(origin, id, uuid)| origin.map(|o| (o, id, uuid))))
    }

    /// Clear the pending-takeover record for `slug`, e.g. after its
    /// `source_path` has been removed. No-ops if no row exists.
    pub fn clear_pending_adopt_takeover(&self, slug: &str) -> Result<()> {
        let conn = crate::db_pass::open(&self.db_path)
            .context("failed to open state DB for pending-takeover clear")?;
        conn.execute(
            "DELETE FROM adopt_pending_takeovers WHERE slug = ?1",
            rusqlite::params![slug],
        )
        .context("failed to delete adopt_pending_takeovers row")?;
        Ok(())
    }
}

/// The text to bind for `path` in `table.column` (one of the path columns
/// listed in [`crate::path_key`]): the stored text of a row that already
/// names the same place, else [`crate::path_key::stored`]`(path)`.
///
/// Unix: always `Ok(stored(path))` (the identity), with no query. Windows: the
/// exact stored text first; when no row holds it, the first row (lowest
/// `rowid`) that is [`same_stored_entry`] as `path` (two spellings that
/// differ only in the case of a name). A table that does not exist yet has no
/// rows; any other failed query is returned, never read as "no row" (a wrong
/// miss would make the caller write a second spelling of one place).
/// `table` and `column` must be constants, never user text.
pub fn path_row_key(
    conn: &Connection,
    table: &str,
    column: &str,
    path: &str,
) -> rusqlite::Result<String> {
    let key = stored_entry(path);
    #[cfg(windows)]
    {
        match same_place_row(conn, table, column, &key) {
            Ok(Some(found)) => return Ok(found),
            Ok(None) => {}
            Err(e) if e.to_string().contains("no such table") => {}
            Err(e) => return Err(e),
        }
    }
    #[cfg(not(windows))]
    let _ = (conn, table, column);
    Ok(key)
}

/// Do two stored path texts name the same row? A text may be a place or, for
/// an MCP marker, `<config path>:<key>`: the writer joins the config file's
/// path and the JSON key with `:`. Windows: a file name never holds a `:`, so
/// the first `:` after the drive letter is that join; the paths are compared with
/// [`crate::path_key::same_place`] and the keys byte for byte (JSON keys are
/// case-sensitive), and a text with a key never matches one without. Unix:
/// byte equality.
pub fn same_stored_entry(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        let (pa, ka) = split_entry(a);
        let (pb, kb) = split_entry(b);
        ka == kb && crate::path_key::same_place(std::path::Path::new(pa), std::path::Path::new(pb))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// The stored text for `text`: [`crate::path_key::stored`] of the path, and
/// for an MCP marker `<config path>:<key>` (Windows) of the config path part
/// only, the JSON key kept byte for byte (it may hold `/`, `\`, `..` or end
/// in a separator).
fn stored_entry(text: &str) -> String {
    #[cfg(windows)]
    if let (p, Some(k)) = split_entry(text) {
        return format!("{}:{k}", crate::path_key::stored(std::path::Path::new(p)));
    }
    crate::path_key::stored(std::path::Path::new(text))
}

/// `(path, Some(key))` for `<config path>:<key>`, else `(text, None)`.
#[cfg(windows)]
fn split_entry(text: &str) -> (&str, Option<&str>) {
    // Only a drive letter's colon can be part of a path (after a `\\?\` or
    // `\\.\` prefix in a path not yet stored), so the first other `:` is
    // the join; the key after it may hold any character, `:` and `\`
    // included.
    let b = text.as_bytes();
    let drive_at = |i: usize| b.len() >= i + 2 && b[i].is_ascii_alphabetic() && b[i + 1] == b':';
    let skip = if drive_at(0) {
        2
    } else if (text.starts_with("\\\\?\\") || text.starts_with("\\\\.\\")) && drive_at(4) {
        6
    } else {
        0
    };
    match text[skip..].find(':') {
        Some(i) => (&text[..skip + i], Some(&text[skip + i + 1..])),
        None => (text, None),
    }
}

#[cfg(windows)]
fn same_place_row(
    conn: &Connection,
    table: &str,
    column: &str,
    key: &str,
) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    let exact = conn
        .query_row(
            &format!("SELECT {column} FROM {table} WHERE {column} = ?1 LIMIT 1"),
            [key],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    if exact.is_some() {
        return Ok(None);
    }
    let mut stmt = conn.prepare(&format!("SELECT {column} FROM {table} ORDER BY rowid"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let p: String = row.get(0)?;
        if same_stored_entry(&p, key) {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Apply the full schema (base tables plus every additive migration) to
/// `conn`. Shared by [`AppState::bootstrap_in`] and
/// [`ephemeral_schema_connection`] so both see the same tables.
fn apply_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_SQL)
        .context("failed to apply database schema")?;

    // Idempotent column additions — these fail silently if the column
    // already exists (SQLITE_ERROR extended code 1 from the "duplicate column"
    // error). Any other error is a real problem and propagates.
    //
    // Legacy tables retired with the local-DB shrink:
    //   - execution_history: per-run telemetry, never uploaded
    //   - policy_cache:      moved to <root>/policy-cache.json
    // Opportunistically dropped here so upgraded daemons free the disk
    // space; brand-new installs never see them since they're not in
    // SCHEMA_SQL anymore.
    let _ = conn.execute_batch("DROP TABLE IF EXISTS execution_history");
    let _ = conn.execute_batch("DROP TABLE IF EXISTS policy_cache");

    // RUN2: desired-state reconciler columns on installed_skills.
    add_column_if_missing(
        conn,
        "ALTER TABLE installed_skills ADD COLUMN installation_id TEXT",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE installed_skills ADD COLUMN source TEXT DEFAULT 'local'",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE installed_skills ADD COLUMN deactivated INTEGER DEFAULT 0",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE installed_skills ADD COLUMN deactivated_at TEXT",
    )?;

    // RUN2: SSE resume state and device registration.
    conn.execute_batch(SCHEMA_RUN2_SQL)
        .context("failed to apply RUN2 schema additions")?;

    // AUTH-BACKOFF: track refresh-token failure backoff state per registry.
    // When the daemon repeatedly hits 401 on /portal/auth/refresh (e.g.
    // user revoked their session), we escalate the retry interval instead
    // of hammering the endpoint every 60s. Columns are nullable so any
    // legacy row is treated as "fresh, no backoff".
    add_column_if_missing(
        conn,
        "ALTER TABLE auth_tokens ADD COLUMN refresh_failures INTEGER NOT NULL DEFAULT 0",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE auth_tokens ADD COLUMN next_refresh_attempt_at INTEGER",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE auth_tokens ADD COLUMN last_refresh_status TEXT",
    )?;

    // G3: MCP installation desired-state table.
    conn.execute_batch(SCHEMA_G3_SQL)
        .context("failed to apply G3 schema additions")?;
    // Gateway-brokered remote servers: proxy URL the daemon connects to
    // with its own portal JWT. Nullable → legacy rows route via server_config.
    add_column_if_missing(
        conn,
        "ALTER TABLE mcp_installations ADD COLUMN gateway_url TEXT",
    )?;

    // Runner signing (2.2.0): trust pins, device stdio approvals, per-subject
    // sequence high-water marks, and the approval/envelope columns on
    // mcp_installations. All additive.
    conn.execute_batch(SCHEMA_SIGNING_SQL)
        .context("failed to apply signing schema additions")?;
    add_column_if_missing(
        conn,
        "ALTER TABLE mcp_installations ADD COLUMN approval_hash TEXT",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE mcp_installations ADD COLUMN approval_state TEXT",
    )?;
    add_column_if_missing(
        conn,
        "ALTER TABLE mcp_installations ADD COLUMN signed_envelope TEXT",
    )?;

    // F1: managed-paths reconciler marker table.
    conn.execute_batch(SCHEMA_F1_SQL)
        .context("failed to apply F1 schema additions")?;

    // Adopt-publish auto-upload takeover tracking.
    conn.execute_batch(SCHEMA_ADOPT_SQL)
        .context("failed to apply adopt-takeover schema additions")?;

    // Auto-manage (2.3.0): provenance on markers and pending takeovers,
    // tracked-in-place skills, neutralization ledger, attempt backoff.
    // All additive; rows written by older runners read as `origin = NULL`
    // (legacy), which every consumer treats as "not auto-managed".
    for sql in [
        "ALTER TABLE managed_path_markers ADD COLUMN origin TEXT",
        "ALTER TABLE managed_path_markers ADD COLUMN skill_id TEXT",
        "ALTER TABLE managed_path_markers ADD COLUMN skill_uuid TEXT",
        "ALTER TABLE managed_path_markers ADD COLUMN tree_hash TEXT",
        "ALTER TABLE managed_path_markers ADD COLUMN hash_version INTEGER",
        "ALTER TABLE adopt_pending_takeovers ADD COLUMN origin TEXT",
        "ALTER TABLE adopt_pending_takeovers ADD COLUMN skill_id TEXT",
        "ALTER TABLE adopt_pending_takeovers ADD COLUMN skill_uuid TEXT",
    ] {
        add_column_if_missing(conn, sql)?;
    }
    conn.execute_batch(SCHEMA_AUTO_MANAGE_SQL)
        .context("failed to apply auto-manage schema additions")?;
    // A state.db made by a dev build before these columns existed.
    for sql in [
        "ALTER TABLE device_uninstall_outbox ADD COLUMN generation TEXT",
        "ALTER TABLE device_uninstall_outbox ADD COLUMN device_id TEXT",
        "ALTER TABLE device_uninstall_outbox ADD COLUMN verified INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE device_uninstall_outbox ADD COLUMN confirmed_at INTEGER",
        "ALTER TABLE own_uninstall_outbox ADD COLUMN confirmed_at INTEGER",
    ] {
        add_column_if_missing(conn, sql)?;
    }

    // Broadcast-model artifact revocation: durable local cache of the
    // backend's revocation list, reconciled on every snapshot/connect.
    conn.execute_batch(SCHEMA_REVOKE_SQL)
        .context("failed to apply artifact-revocation schema additions")?;

    // Free mode (`scenery local`): what it did to each item.
    conn.execute_batch(SCHEMA_LOCAL_ITEMS_SQL)
        .context("failed to apply free-mode schema additions")?;

    // Windows executable bits (`crate::exec_bit`). Created on every
    // platform; only Windows reads or writes it.
    conn.execute_batch(SCHEMA_EXEC_BITS_SQL)
        .context("failed to apply exec-bit schema additions")?;
    Ok(())
}

/// An in-memory SQLite connection carrying the full state schema and no
/// rows. For `scenery scan --once`, which runs the discovery collectors
/// without a state dir: nothing is ever written to disk.
pub fn ephemeral_schema_connection() -> Result<Connection> {
    let conn = Connection::open_in_memory().context("failed to open in-memory SQLite")?;
    apply_schema(&conn)?;
    Ok(conn)
}

/// `meta` key holding the version of the daemon that last started on this
/// state. Daemons older than the free-mode hand-over release never write it.
pub const META_DAEMON_VERSION: &str = "daemon_version";

/// Open `path` read-only AND immutable (`file:…?immutable=1`): SQLite takes
/// no file lock and never creates a journal, `-wal` or `-shm` file beside
/// it. For callers whose contract is to change nothing on disk (`scenery
/// scan`). A read racing a writer may misread or fail; callers treat a
/// failure as the safe answer. Errors on a path that is not valid UTF-8.
pub fn open_read_only_immutable(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let uri = immutable_uri(path)?;
    Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
            | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
}

/// The `file:` URI [`open_read_only_immutable`] opens. Every byte outside
/// `[A-Za-z0-9/._~-]` is percent-encoded. Windows: the path is first brought
/// to [`crate::path_key::normalize`] form (no `\\?\` prefix) with `\` as
/// `/`; a drive path becomes `file:///C:/...` (the drive's `:` is not
/// encoded) and a UNC path `file:////srv/share/...` (empty authority).
fn immutable_uri(path: &std::path::Path) -> rusqlite::Result<String> {
    #[cfg(windows)]
    let owned = crate::path_key::normalize(path)
        .to_str()
        .map(|s| s.replace('\\', "/"));
    #[cfg(windows)]
    let s = owned
        .as_deref()
        .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    #[cfg(not(windows))]
    let s = path
        .to_str()
        .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;

    // `head` is copied as it is; `rest` is percent-encoded.
    #[cfg(windows)]
    let (head, rest) = {
        let b = s.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
            (format!("file:///{}", &s[..2]), &s[2..])
        } else if s.starts_with("//") {
            ("file://".to_string(), s)
        } else {
            ("file:".to_string(), s)
        }
    };
    #[cfg(not(windows))]
    let (head, rest) = ("file:".to_string(), s);
    let mut uri = head;
    for b in rest.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(b as char)
            }
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

/// Open `state.db` read-only for a reader that must create no file beside
/// it while a daemon may be writing it (`scenery status`, `scenery scan`'s
/// presence check):
///
/// - a rollback-journal database (Scenery's default): plain read-only with a
///   100 ms busy timeout. A read-only reader never creates a journal; it
///   honors the writer's lock, so it never reads a half-written page.
/// - a WAL database whose `-wal` and `-shm` files exist (a daemon is or was
///   writing): plain read-only with a 100 ms busy timeout. The WAL files
///   already exist, so nothing is created, and committed data in the `-wal`
///   is read.
/// - otherwise (a WAL database with no `-wal`, or a header that cannot be
///   read): immutable ([`open_read_only_immutable`]), because a plain open
///   would create `-wal` and `-shm`.
///
/// So the open is immutable only when no `-wal` file exists.
pub fn open_read_only_no_new_files(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let sibling = |suffix: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        std::path::PathBuf::from(p)
    };
    let plain = match sqlite_header_mode(path) {
        Some(JournalKind::Rollback) => true,
        Some(JournalKind::Wal) => sibling("-wal").is_file() && sibling("-shm").is_file(),
        None => false,
    };
    if !plain {
        return open_read_only_immutable(path);
    }
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_millis(100))?;
    Ok(conn)
}

enum JournalKind {
    Rollback,
    Wal,
}

/// The journal mode recorded in a SQLite file header (bytes 18 and 19: 1 =
/// rollback journal, 2 = WAL). `None` when the header cannot be read.
fn sqlite_header_mode(path: &std::path::Path) -> Option<JournalKind> {
    use std::io::Read;
    let mut header = [0u8; 20];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    if &header[..16] != b"SQLite format 3\0" {
        return None;
    }
    match (header[18], header[19]) {
        (1, 1) => Some(JournalKind::Rollback),
        (2, 2) => Some(JournalKind::Wal),
        _ => None,
    }
}

// ── Schema helpers ────────────────────────────────────────────────────────────

/// Execute an `ALTER TABLE … ADD COLUMN …` statement, ignoring the error if
/// the column already exists.
///
/// SQLite surfaces duplicate-column errors as `SQLITE_ERROR` (extended code 1)
/// with message text containing "duplicate column name". We check the extended
/// code and swallow exactly that case; all other errors propagate.
fn add_column_if_missing(conn: &Connection, sql: &str) -> Result<()> {
    match conn.execute(sql, []) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(err, _)) if err.extended_code == 1 => {
            // Extended code 1 = SQLITE_ERROR, which SQLite emits for
            // "duplicate column name: <col>". Safe to ignore.
            Ok(())
        }
        Err(e) => Err(e).with_context(|| format!("failed to execute: {sql}")),
    }
}

// ── SQLite schema ─────────────────────────────────────────────────────────────

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS installed_skills (
    skill_id TEXT PRIMARY KEY,
    active_version TEXT NOT NULL,
    install_root TEXT NOT NULL,
    channel TEXT,
    current_status TEXT NOT NULL DEFAULT 'active',
    installed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS skill_versions (
    skill_id TEXT NOT NULL,
    version TEXT NOT NULL,
    install_path TEXT NOT NULL,
    source_type TEXT NOT NULL,
    installed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY(skill_id, version)
);

CREATE TABLE IF NOT EXISTS auth_tokens (
    registry_url TEXT PRIMARY KEY,
    access_token TEXT NOT NULL,
    refresh_token TEXT NOT NULL,
    saved_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS audit_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    uploaded INTEGER NOT NULL DEFAULT 0
);

-- GAP-05: per-skill rating storage (synced flag controls registry upload).
CREATE TABLE IF NOT EXISTS skill_ratings (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    skill_id TEXT NOT NULL,
    version  TEXT NOT NULL,
    rating   TEXT NOT NULL CHECK (rating IN ('up', 'down')),
    rated_at INTEGER NOT NULL,
    synced   INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_skill_ratings_one_per_version
    ON skill_ratings (skill_id, version);

-- GAP-05: per-skill execution counts used for rating-prompt schedule and stats upload.
CREATE TABLE IF NOT EXISTS skill_execution_counts (
    skill_id        TEXT NOT NULL,
    version         TEXT NOT NULL,
    count           INTEGER NOT NULL DEFAULT 0,
    total_runs      INTEGER NOT NULL DEFAULT 0,
    successful_runs INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (skill_id, version)
);

-- Generic key/value store for daemon metadata (e.g. last_sync_at).
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// Additive schema applied on top of SCHEMA_SQL.  All statements are
/// idempotent (`IF NOT EXISTS`) so they are safe to run on every startup.
const SCHEMA_RUN2_SQL: &str = r#"
-- RUN2: SSE resume / device-registration state.
CREATE TABLE IF NOT EXISTS sync_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// G3: MCP server desired-state table.
///
/// Rows are upserted on `install_mcp` events and deleted on `deactivate_mcp`.
/// The daemon regenerates `managed-mcp.json` from this table on every change.
const SCHEMA_G3_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS mcp_installations (
    mcp_server_id    TEXT PRIMARY KEY,
    installation_id  TEXT NOT NULL,
    mcp_server_name  TEXT NOT NULL,
    package_source   TEXT NOT NULL,
    version_pin      TEXT,
    server_config    TEXT,
    auth_type        TEXT NOT NULL,
    gateway_server_id TEXT,
    gateway_url      TEXT,
    installed_at     TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
"#;

/// Signing and device-approval tables (design 2026-11-08 §2, §3).
///
/// `trusted_keys` is written only by the CLI (`scenery trust pin`). The
/// daemon never writes it. `stdio_approvals` was written by `scenery approve`
/// in 2.2.0; it is unused since 2.2.1 and kept so the schema stays additive.
const SCHEMA_SIGNING_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS trusted_keys (
    origin    TEXT NOT NULL,
    kid       TEXT NOT NULL,
    pubkey    BLOB NOT NULL,
    pinned_at TEXT NOT NULL,
    PRIMARY KEY (origin, kid)
);
CREATE TABLE IF NOT EXISTS stdio_approvals (
    approval_hash     TEXT PRIMARY KEY,
    command           TEXT NOT NULL,
    args_json         TEXT NOT NULL,
    env_keys_json     TEXT NOT NULL,
    first_server_name TEXT NOT NULL,
    approved_at       TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS signed_seq (
    sub     TEXT PRIMARY KEY,
    max_seq INTEGER NOT NULL
);
"#;

/// F1: managed-paths reconciler marker table.
///
/// Tracks every skill, plugin, and MCP entry that has been migrated into
/// Scenery ownership.  The `path` column is the absolute filesystem path
/// (or `<path>:<key>` virtual key for MCP entries) and serves as the
/// idempotency key so re-runs are no-ops.
const SCHEMA_LOCAL_ITEMS_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS local_items (
    id             TEXT PRIMARY KEY,
    kind           TEXT NOT NULL,
    slug           TEXT NOT NULL,
    state          TEXT NOT NULL,
    canonical_path TEXT,
    original_paths TEXT NOT NULL,
    prev_value     TEXT,
    changed_at     TEXT NOT NULL
);
"#;

const SCHEMA_F1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS managed_path_markers (
    path            TEXT NOT NULL,
    kind            TEXT NOT NULL,
    slug            TEXT NOT NULL,
    installation_id TEXT,
    source_sha256   TEXT NOT NULL,
    migrated_at     TEXT NOT NULL,
    PRIMARY KEY (path)
);
CREATE TABLE IF NOT EXISTS skill_local_names (
    registry_id TEXT PRIMARY KEY,
    local_slug  TEXT NOT NULL
);
"#;

/// Adopt-publish auto-upload takeover tracking.
///
/// Records skills adopted from local discovery whose original `source_path`
/// (e.g. `~/.agents/skills/<slug>`) has not yet been removed because a real
/// Scenery-managed install was not confirmed present on disk at adopt
/// time (outcome was `pending_review`, or the immediate publish+install had
/// not yet completed). The row is deleted once takeover (source removal)
/// completes — see `managed_paths::takeover` in the daemon crate.
const SCHEMA_ADOPT_SQL: &str = r#"
-- Real directories Scenery materialised at a client's skills path (copy
-- mode: a symlink could not be made). Ownership of such a directory is this
-- row, never a marker file inside it (any skill author can ship one).
CREATE TABLE IF NOT EXISTS skill_link_copies (
    path        TEXT PRIMARY KEY,
    canonical   TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS adopt_pending_takeovers (
    slug        TEXT PRIMARY KEY,
    source_path TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
"#;

/// Auto-manage (2.3.0) runner state.
///
/// - `tracked_skills`: skills governed in place (dev symlinks, git trees,
///   other installers' skills). Never converted, never marked. `path` is the
///   discovered path. `neutralized*` record the kill switch.
/// - `tracked_neutralizations`: one row per filesystem action the kill
///   switch took, so unrevoke and `scenery uninstall` can reverse it exactly.
/// - `auto_manage_attempts`: per (slug, source_path) backoff and "unchanged
///   since the last terminal answer" bookkeeping so a failing or refused
///   skill does not hit the backend every tick. `status` is one of
///   `managed|tracked|held|blocked|revoked|skipped|failed`.
const SCHEMA_AUTO_MANAGE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS tracked_skills (
    path               TEXT PRIMARY KEY,
    slug               TEXT NOT NULL,
    reason             TEXT NOT NULL,
    skill_id           TEXT,
    skill_uuid         TEXT,
    version            TEXT,
    last_tree_hash     TEXT,
    last_upload_at     TEXT,
    neutralized        INTEGER NOT NULL DEFAULT 0,
    neutralized_reason TEXT,
    neutralized_at     TEXT,
    created_at         TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS tracked_neutralizations (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    tracked_path  TEXT NOT NULL,
    entry_path    TEXT NOT NULL,
    action        TEXT NOT NULL,
    link_target   TEXT,
    backup_path   TEXT,
    renamed_to    TEXT,
    created_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS auto_manage_attempts (
    slug         TEXT NOT NULL,
    source_path  TEXT NOT NULL,
    last_hash    TEXT,
    status       TEXT NOT NULL,
    reason       TEXT,
    fail_count   INTEGER NOT NULL DEFAULT 0,
    last_try     TEXT NOT NULL,
    next_try_at  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (slug, source_path)
);
-- A user-uninstalled own skill the backend has not yet confirmed archived and
-- deactivated. The reconciler never reinstalls these and the daemon retries the
-- backend call until it is confirmed. See `own_uninstall_outbox`.
CREATE TABLE IF NOT EXISTS own_uninstall_outbox (
    skill_id        TEXT PRIMARY KEY,
    local_slug      TEXT NOT NULL,
    installation_id TEXT,
    local_edits     INTEGER NOT NULL DEFAULT 0,
    registry_url    TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_try_at     INTEGER NOT NULL DEFAULT 0
);
-- A catalog skill or MCP server the user removed from this device (Teams
-- Remove, `scenery skill uninstall`) whose `deactivated` PATCH the backend has
-- not confirmed yet. The reconciler never reinstalls these and the daemon
-- retries the PATCH until it is confirmed. See `device_uninstall_outbox`.
CREATE TABLE IF NOT EXISTS device_uninstall_outbox (
    kind            TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    ref_id          TEXT NOT NULL,
    local_name      TEXT NOT NULL,
    registry_url    TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_try_at     INTEGER NOT NULL DEFAULT 0,
    -- The backend `desired_at` of the installation the user removed (from the
    -- last snapshot), NULL when unknown: a snapshot record re-desired after
    -- it is a portal reinstall.
    generation      TEXT,
    -- `sync_state.device_id` when recorded: a row of an earlier pairing is
    -- dropped.
    device_id       TEXT,
    -- 1 once a snapshot applied after the removal did not show a reinstall:
    -- only then is the PATCH sent.
    verified        INTEGER NOT NULL DEFAULT 0,
    -- When the backend confirmed the PATCH: the row stays as a tombstone until
    -- a later snapshot shows the installation inactive (or a day passes).
    confirmed_at    INTEGER,
    PRIMARY KEY (kind, installation_id)
);
-- The backend `desired_at` of each installation of this device, from the
-- last snapshot (forgotten on a live install). See `device_uninstall_outbox`.
CREATE TABLE IF NOT EXISTS install_generations (
    kind            TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    desired_at      TEXT NOT NULL,
    PRIMARY KEY (kind, installation_id)
);
-- A catalog plugin installed on this device through Scenery: the backend's
-- installation id for this device (what Teams Remove deactivates). Written
-- when the runner installs it, backfilled from the sync snapshot. See
-- `governed_plugins`.
CREATE TABLE IF NOT EXISTS governed_plugins (
    plugin_slug     TEXT PRIMARY KEY,
    installation_id TEXT NOT NULL,
    version         TEXT NOT NULL,
    recorded_at     TEXT NOT NULL
);
-- The backend's `source` of each MCP installation of this device
-- (`plugin:<slug>` for a plugin's MCP server), keyed by server id so it does
-- not depend on when the `mcp_installations` row is written.
CREATE TABLE IF NOT EXISTS mcp_install_sources (
    mcp_server_id TEXT PRIMARY KEY,
    source        TEXT NOT NULL
);
-- Phase 9a: who owns each managed skill (the snapshot's `authorship`) and the
-- local-edit state the runner reports: the version the tree is based on, the
-- last uploaded private version, and the branch state. One row per registry id.
CREATE TABLE IF NOT EXISTS skill_local_state (
    skill_id          TEXT PRIMARY KEY,
    authorship        TEXT,
    branch_state      TEXT NOT NULL DEFAULT 'none',
    base_version      TEXT,
    local_version     TEXT,
    local_version_id  TEXT,
    uploaded_tree     TEXT,
    held_tree         TEXT,
    updated_at        INTEGER NOT NULL DEFAULT 0
);
-- The server's status for each of this Mac's discoveries (Teams mode), cached
-- by the discoveries tick so the Mac app can show "Awaiting approval" etc.
-- Replaced whole on every successful read; never cleared by a failed one.
CREATE TABLE IF NOT EXISTS discovery_status (
    kind            TEXT NOT NULL,
    slug            TEXT NOT NULL,
    source_path     TEXT NOT NULL,
    discovery_id    TEXT,
    status          TEXT,
    tracked_reason  TEXT,
    blocked_reason  TEXT,
    skill_id        TEXT,
    share_status    TEXT,
    request_id      TEXT,
    request_status  TEXT,
    request_decision TEXT,
    fetched_at      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, slug, source_path)
);
"#;

/// Broadcast-model artifact revocation cache (see `crate::revocation`).
///
/// One row per revoked artifact (or artifact+version). `version` is the
/// empty string `''` as the sentinel for "whole artifact, every version" —
/// never NULL, so the `(artifact_type, artifact_key, version)` primary key
/// stays a clean idempotency target for upserts (NULL would never collide
/// with NULL in a unique index the way we need for "revoke again is a
/// no-op").
///
/// Populated two ways, both converging on the same table:
/// - the live `revoke` SSE event (`revocation::upsert_revocation`) — fast
///   path for an online daemon;
/// - a full-replace from the `revocations` key of a `snapshot` event or the
///   `GET /sync/snapshot` poll (`revocation::replace_all`) — the durable
///   path for a daemon that was offline when the live event fired, and the
///   same mechanism that lets an admin "unblock" clear the row (an entry
///   dropped from the snapshot's list is dropped here too).
const SCHEMA_REVOKE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS artifact_revocations (
    artifact_type TEXT NOT NULL,
    artifact_key  TEXT NOT NULL,
    version       TEXT NOT NULL DEFAULT '',
    revoked_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (artifact_type, artifact_key, version)
);
"#;

/// Executable bits of files on Windows, where the file system keeps none
/// (`crate::exec_bit`). `path` is `path_key::stored` of the file; a row
/// exists only where the bit differs from the `#!` rule. Never read or
/// written on macOS and Linux.
const SCHEMA_EXEC_BITS_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS exec_bits (path TEXT PRIMARY KEY, executable INTEGER NOT NULL);
"#;

/// Windows: create the data folder and make it owner-only (see
/// [`crate::owner_only`]) before anything is created inside it, so no file of
/// Scenery's (logs, `state.db`) ever exists with the profile's inherited
/// access list. A folder that cannot be restricted is an error: the caller
/// creates nothing else. Unix: nothing (the folder keeps the existing
/// after-the-fact restriction in `bootstrap_in`).
#[cfg(windows)]
pub fn prepare_root_dir(root_dir: &camino::Utf8Path) -> Result<()> {
    use crate::owner_only::{restrict, Protect};
    fs::create_dir_all(root_dir)
        .with_context(|| format!("could not create Scenery's data folder {root_dir}"))?;
    let restricted = if restrict_forced_to_fail() {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    } else {
        restrict(root_dir.as_std_path(), Protect::Dir)
    };
    restricted.with_context(|| {
        format!(
            "could not limit Scenery's data folder {root_dir} to this account, so Scenery \
             did not start and created nothing in it. Check that this account owns the \
             folder and may change its permissions"
        )
    })
}

/// Tests only: make the next [`prepare_root_dir`] calls fail as if the
/// folder's permissions could not be changed (an elevated Administrator can
/// always change them, so a real failure cannot be set up on the test box).
#[cfg(all(windows, test))]
pub(crate) static FORCE_RESTRICT_FAILURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Env var of the same seam for the CLI's integration tests; debug builds
/// only, compiled out of release builds like `SCENERY_TEST_DATA_DIR`.
#[cfg(windows)]
pub const TEST_FAIL_RESTRICT_ENV: &str = "SCENERY_TEST_FAIL_DATA_DIR_RESTRICT";

#[cfg(windows)]
fn restrict_forced_to_fail() -> bool {
    #[cfg(test)]
    if FORCE_RESTRICT_FAILURE.load(std::sync::atomic::Ordering::SeqCst) {
        return true;
    }
    #[cfg(debug_assertions)]
    if std::env::var_os(TEST_FAIL_RESTRICT_ENV).is_some_and(|v| v == "1") {
        return true;
    }
    false
}

/// Unix: nothing; see the Windows variant.
#[cfg(not(windows))]
pub fn prepare_root_dir(_root_dir: &camino::Utf8Path) -> Result<()> {
    Ok(())
}

/// Make the data directory and `state.db` owner-only. Defence in depth now
/// that secrets live elsewhere: the database still describes what is
/// installed and where, and older builds created both world-readable.
/// SQLite gives its journal files the database's mode (Unix); on Windows
/// they inherit the folder's owner-only entries. Best effort — a failure is
/// logged, never fatal.
fn restrict_to_owner(root_dir: &camino::Utf8Path, db_path: &camino::Utf8Path) {
    use crate::owner_only::{restrict, Protect};
    for (path, what) in [(root_dir, Protect::Dir), (db_path, Protect::File)] {
        if let Err(e) = restrict(path.as_std_path(), what) {
            tracing::warn!(path = %path, error = %e, "could not restrict permissions");
        }
    }
}

#[cfg(test)]
mod tests {
    /// A path as `state.db` keeps it (`path_key::stored`; Unix: as given).
    fn sp(p: &str) -> String {
        crate::path_key::stored(std::path::Path::new(p))
    }

    use super::*;
    use camino::Utf8Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> Utf8PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before UNIX epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("vh-state-tests-{label}-{nanos}"));
        Utf8PathBuf::from_path_buf(path).expect("temp path should be UTF-8")
    }

    fn cleanup(path: &Utf8Path) {
        let _ = crate::fs_retry::remove_dir_all(path.as_std_path());
    }

    /// A `managed_path_markers`-shaped table with `rows` inserted in order.
    fn rows_db(rows: &[&str]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (path TEXT PRIMARY KEY)")
            .unwrap();
        for r in rows {
            conn.execute("INSERT INTO t (path) VALUES (?1)", [r])
                .unwrap();
        }
        conn
    }

    /// Windows: an MCP row `<config path>:<key>` is found for the same file
    /// spelled in another case, but never for a key in another case (JSON
    /// keys are case-sensitive).
    #[cfg(windows)]
    #[test]
    fn path_row_key_matches_an_mcp_row_by_place_and_exact_key() {
        let row = r"C:\Users\u\.claude.json:Foo";
        let conn = rows_db(&[row]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(k(r"c:\Users\u\.CLAUDE.json:Foo"), row);
        assert_eq!(
            k(r"C:\Users\u\.claude.json:foo"),
            r"C:\Users\u\.claude.json:foo"
        );
        assert_eq!(k(r"C:\Users\u\.claude.json"), r"C:\Users\u\.claude.json");
        // A key holding a `:` or a `\` is still compared exactly.
        let conn = rows_db(&[r"C:\u\.claude.json:a:B\c"]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(k(r"c:\U\.claude.json:a:B\c"), r"C:\u\.claude.json:a:B\c");
        assert_eq!(k(r"C:\u\.claude.json:a:b\c"), r"C:\u\.claude.json:a:b\c");
    }

    /// Windows: only the config path part of an MCP marker text is put in
    /// the stored form; the JSON key after it is kept as written, a `/`, a
    /// trailing separator and `..` included, from any spelling of the path.
    #[cfg(windows)]
    #[test]
    fn path_row_key_keeps_an_mcp_key_verbatim() {
        let conn = rows_db(&[]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(k(r"c:/u/.claude.json:acme/x"), r"C:\u\.claude.json:acme/x");
        assert_eq!(k(r"C:\u\.claude.json:x/"), r"C:\u\.claude.json:x/");
        assert_eq!(k(r"C:\u\.claude.json:x\"), r"C:\u\.claude.json:x\");
        assert_eq!(k(r"C:\u\.claude.json:.."), r"C:\u\.claude.json:..");
        assert_eq!(
            k(r"\\?\C:\u\.claude.json:a/../b"),
            r"C:\u\.claude.json:a/../b"
        );
        // A row written that way is found again by another spelling of the
        // file, with the key exact.
        let conn = rows_db(&[r"C:\u\.claude.json:acme/x"]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(k(r"c:\U\.CLAUDE.json:acme/x"), r"C:\u\.claude.json:acme/x");
        let conn = rows_db(&[r"C:\u\.claude.json:.."]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(k(r"c:\U\.CLAUDE.json:.."), r"C:\u\.claude.json:..");
    }

    /// Windows: a row for one place is never matched for another place.
    #[cfg(windows)]
    #[test]
    fn path_row_key_does_not_match_a_different_place() {
        let row = r"C:\Users\u\.claude\skills\x";
        let conn = rows_db(&[row]);
        let k = |p: &str| path_row_key(&conn, "t", "path", p).unwrap();
        assert_eq!(
            k(r"C:\Users\u\.claude\skills\x2"),
            r"C:\Users\u\.claude\skills\x2"
        );
        assert_eq!(
            k(r"C:\Users\u\.claude\skills\y"),
            r"C:\Users\u\.claude\skills\y"
        );
        assert_eq!(
            k(r"C:\Users\u\.agents\skills\X"),
            r"C:\Users\u\.agents\skills\X"
        );
        assert_eq!(k(r"c:\users\U\.CLAUDE\skills\X"), row);
    }

    /// Windows: of several rows naming one place, the oldest (lowest rowid)
    /// answers, whatever order the table's index keeps.
    #[cfg(windows)]
    #[test]
    fn path_row_key_fallback_answers_the_lowest_rowid() {
        let conn = rows_db(&[r"C:\s\b\X", r"C:\s\B\x"]);
        assert_eq!(
            path_row_key(&conn, "t", "path", r"c:\S\b\x").unwrap(),
            r"C:\s\b\X"
        );
        let conn = rows_db(&[r"C:\s\B\x", r"C:\s\b\X"]);
        assert_eq!(
            path_row_key(&conn, "t", "path", r"c:\S\b\x").unwrap(),
            r"C:\s\B\x"
        );
    }

    /// Windows: a failed query is an error, never "no row". A table not
    /// created yet has no rows.
    #[cfg(windows)]
    #[test]
    fn path_row_key_reports_a_failed_query() {
        let conn = rows_db(&[]);
        assert!(path_row_key(&conn, "t", "no_such_column", r"C:\a").is_err());
        assert_eq!(
            path_row_key(&conn, "missing", "path", r"C:\a").unwrap(),
            r"C:\a"
        );
    }

    /// Unix: the text as given, with no query (a bad column is never read).
    #[cfg(unix)]
    #[test]
    fn path_row_key_is_the_identity_on_unix() {
        let conn = rows_db(&["/h/.claude.json:Foo", "/h/skills/X"]);
        let k = |p: &str| path_row_key(&conn, "t", "no_such_column", p).unwrap();
        assert_eq!(k("/h/.claude.json:foo"), "/h/.claude.json:foo");
        assert_eq!(k("/h/skills/x"), "/h/skills/x");
        assert_eq!(k("/h/skills/X/"), "/h/skills/X/");
        assert!(!same_stored_entry("/h/skills/X", "/h/skills/x"));
        assert!(same_stored_entry("/h/a:K", "/h/a:K"));
    }

    /// A data folder that cannot be restricted: bootstrap fails before
    /// anything is created in it, `state.db` and `logs` included.
    #[cfg(windows)]
    #[test]
    fn bootstrap_refuses_a_root_it_cannot_restrict_and_creates_nothing() {
        use std::sync::atomic::Ordering;
        let parent = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(parent.path().join("data")).unwrap();
        FORCE_RESTRICT_FAILURE.store(true, Ordering::SeqCst);
        let result = AppState::bootstrap_in(root.clone());
        FORCE_RESTRICT_FAILURE.store(false, Ordering::SeqCst);

        let Err(err) = result else {
            panic!("bootstrap succeeded on a folder it could not restrict");
        };
        assert!(
            format!("{err:#}").contains("could not limit Scenery's data folder"),
            "{err:#}"
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn bootstrap_in_creates_expected_directories_and_tables() {
        let root = temp_root("bootstrap");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");

        assert_eq!(state.root_dir, root);
        assert!(state.root_dir.join("skills").exists());
        assert!(state.root_dir.join("cache").exists());
        assert!(state.root_dir.join("logs").exists());
        assert!(state.root_dir.join("policy").exists());
        assert!(state.root_dir.join("tmp").exists());
        assert!(state.db_path.exists());

        let conn = Connection::open(&state.db_path).expect("db should open");
        let table_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN \
                 ('installed_skills','skill_versions','auth_tokens',\
                  'audit_events','skill_ratings','skill_execution_counts',\
                  'sync_state','mcp_installations','managed_path_markers',\
                  'adopt_pending_takeovers','artifact_revocations','local_items')",
                [],
                |row| row.get(0),
            )
            .expect("should query sqlite_master");
        assert_eq!(
            table_count, 12,
            "all twelve tables should exist (execution_history + policy_cache were retired)"
        );

        cleanup(&state.root_dir);
    }

    #[test]
    fn bootstrap_in_is_idempotent() {
        let root = temp_root("idempotent");
        AppState::bootstrap_in(root.clone()).expect("first bootstrap should succeed");
        AppState::bootstrap_in(root.clone()).expect("second bootstrap should also succeed");
        cleanup(&root);
    }

    // ── block_third_party_inference kill switch ──────────────────────────────

    #[test]
    fn seed_block_third_party_reads_sync_state() {
        let root = temp_root("block-third-party-seed");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        assert!(
            !state.block_third_party_handle().load(Ordering::Relaxed),
            "should default to off before seeding"
        );

        state
            .set_sync_state("block_third_party_inference", "true")
            .expect("set_sync_state should succeed");
        state.seed_block_third_party_from_sync_state();

        assert!(
            state.block_third_party_handle().load(Ordering::Relaxed),
            "handle should observe true after seeding from sync_state"
        );

        cleanup(&root);
    }

    #[test]
    fn seed_block_third_party_defaults_off_when_unset() {
        let root = temp_root("block-third-party-unset");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state.seed_block_third_party_from_sync_state();

        assert!(
            !state.block_third_party_handle().load(Ordering::Relaxed),
            "missing sync_state key should seed to off"
        );

        cleanup(&root);
    }

    // ── org-policy snapshot reconcile (Card 3) ───────────────────────────────

    #[test]
    fn apply_org_policy_snapshot_persists_and_flips_the_live_atomic() {
        let root = temp_root("org-policy-snapshot-both-set");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        assert!(!state.block_third_party_handle().load(Ordering::Relaxed));

        state.apply_org_policy_snapshot(Some("enforced"), Some(true));

        assert_eq!(
            state
                .get_sync_state("managed_paths_mode")
                .unwrap()
                .as_deref(),
            Some("enforced")
        );
        assert_eq!(
            state
                .get_sync_state("block_third_party_inference")
                .unwrap()
                .as_deref(),
            Some("true")
        );
        assert!(
            state.block_third_party_handle().load(Ordering::Relaxed),
            "the live atomic must flip immediately, not just the persisted value"
        );

        cleanup(&root);
    }

    #[test]
    fn apply_org_policy_snapshot_absent_key_means_no_change() {
        let root = temp_root("org-policy-snapshot-absent");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        // Simulate a prior live toggle that already set the policy on.
        state
            .set_sync_state("block_third_party_inference", "true")
            .unwrap();
        state.seed_block_third_party_from_sync_state();
        assert!(state.block_third_party_handle().load(Ordering::Relaxed));

        // A snapshot that omits org_policy entirely (older backend, or simply
        // nothing changed) must leave both the persisted value and the live
        // atomic untouched — `None` means "no change", not "reset to false".
        state.apply_org_policy_snapshot(None, None);

        assert_eq!(
            state
                .get_sync_state("block_third_party_inference")
                .unwrap()
                .as_deref(),
            Some("true"),
            "absent field must not overwrite the persisted value"
        );
        assert!(
            state.block_third_party_handle().load(Ordering::Relaxed),
            "absent field must not reset the live atomic"
        );

        cleanup(&root);
    }

    #[test]
    fn apply_org_policy_snapshot_can_flip_the_flag_back_off() {
        let root = temp_root("org-policy-snapshot-off");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state.apply_org_policy_snapshot(None, Some(true));
        assert!(state.block_third_party_handle().load(Ordering::Relaxed));

        state.apply_org_policy_snapshot(None, Some(false));
        assert!(
            !state.block_third_party_handle().load(Ordering::Relaxed),
            "an explicit false must flip the switch back off (reversibility)"
        );
        assert_eq!(
            state
                .get_sync_state("block_third_party_inference")
                .unwrap()
                .as_deref(),
            Some("false")
        );

        cleanup(&root);
    }

    // macOS uses `~/Library/Application Support/Scenery/agent.sock`; Linux
    // uses `$XDG_RUNTIME_DIR/scenery/agent.sock` which is NOT under the data
    // root the test creates. Gate this assertion to macOS only — the equivalent
    // Linux assertion would have to introspect XDG_RUNTIME_DIR.
    #[cfg(target_os = "macos")]
    #[test]
    fn socket_path_is_inside_root_on_macos() {
        let root = temp_root("socket");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let sock = state.ipc_endpoint().unwrap().to_string();
        assert!(
            sock.contains("Scenery") || sock.contains("vh-state-tests"),
            "socket path should be under the data dir: {sock}"
        );
        cleanup(&root);
    }

    // ── Adopt-publish takeover tracking ──────────────────────────────────────

    #[test]
    fn pending_adopt_takeover_roundtrips() {
        let root = temp_root("adopt-takeover-roundtrip");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        assert_eq!(
            state
                .pending_adopt_takeover_source("hello-world")
                .expect("lookup should not error"),
            None,
            "no record until one is written"
        );

        state
            .record_pending_adopt_takeover("hello-world", "/home/user/.agents/skills/hello-world")
            .expect("record should succeed");

        assert_eq!(
            state
                .pending_adopt_takeover_source("hello-world")
                .expect("lookup should succeed"),
            Some(sp("/home/user/.agents/skills/hello-world"))
        );

        state
            .clear_pending_adopt_takeover("hello-world")
            .expect("clear should succeed");

        assert_eq!(
            state
                .pending_adopt_takeover_source("hello-world")
                .expect("lookup after clear should succeed"),
            None,
            "record should be gone after clear"
        );

        cleanup(&root);
    }

    #[test]
    fn auto_managed_takeover_carries_provenance_and_a_legacy_upsert_clears_it() {
        let root = temp_root("pending-prov");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        assert!(state.pending_takeover_provenance("pdf").unwrap().is_none());

        state
            .record_pending_auto_managed_takeover("pdf", "/p", "adam~pdf", "uuid-1")
            .unwrap();
        assert_eq!(
            state.pending_takeover_provenance("pdf").unwrap(),
            Some((
                "auto_managed".to_string(),
                Some("adam~pdf".to_string()),
                Some("uuid-1".to_string())
            ))
        );
        assert_eq!(
            state
                .pending_adopt_takeover_source("pdf")
                .unwrap()
                .as_deref(),
            Some(sp("/p").as_str())
        );

        // The legacy adopt flow re-records the slug: no auto-manage provenance.
        state.record_pending_adopt_takeover("pdf", "/q").unwrap();
        assert!(state.pending_takeover_provenance("pdf").unwrap().is_none());
        cleanup(&state.root_dir);
    }

    #[test]
    fn registry_name_lookup_is_the_reverse_of_the_local_name_mapping() {
        let root = temp_root("reg-name");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        assert_eq!(state.registry_name_for_local("pdf"), None);
        state.record_skill_local_name("adam~pdf", "pdf").unwrap();
        assert_eq!(
            state.registry_name_for_local("pdf").as_deref(),
            Some("adam~pdf")
        );
        assert_eq!(state.skill_local_name("adam~pdf"), "pdf");
        // Identity mappings do not count as "registered under another name".
        state.record_skill_local_name("same", "same").unwrap();
        assert_eq!(state.registry_name_for_local("same"), None);
        cleanup(&state.root_dir);
    }

    #[test]
    fn auto_manage_policy_cache_roundtrips_and_defaults_missing_fields_to_true() {
        let root = temp_root("policy");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        assert!(state.cached_auto_manage_policy().is_none());
        state
            .cache_auto_manage_policy(&AutoManagePolicy {
                auto_manage_skills: false,
                auto_submit_mcp: true,
            })
            .unwrap();
        assert_eq!(
            state.cached_auto_manage_policy(),
            Some(AutoManagePolicy {
                auto_manage_skills: false,
                auto_submit_mcp: true
            })
        );
        let p: AutoManagePolicy = serde_json::from_str("{}").unwrap();
        assert!(p.auto_manage_skills && p.auto_submit_mcp);
        cleanup(&state.root_dir);
    }

    #[test]
    fn record_pending_adopt_takeover_upserts_latest_source_path() {
        let root = temp_root("adopt-takeover-upsert");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state
            .record_pending_adopt_takeover("hello-world", "/first/path")
            .expect("first record should succeed");
        state
            .record_pending_adopt_takeover("hello-world", "/second/path")
            .expect("re-recording the same slug should upsert, not error");

        assert_eq!(
            state
                .pending_adopt_takeover_source("hello-world")
                .expect("lookup should succeed"),
            Some(sp("/second/path")),
            "the most recently recorded source_path should win"
        );

        cleanup(&root);
    }

    #[test]
    fn clear_pending_adopt_takeover_is_idempotent_when_absent() {
        let root = temp_root("adopt-takeover-clear-absent");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        // No row was ever recorded for this slug — clearing must not error.
        state
            .clear_pending_adopt_takeover("never-recorded")
            .expect("clearing an absent record should be a no-op, not an error");

        cleanup(&root);
    }

    #[test]
    fn delete_sync_state_removes_the_key_and_is_idempotent() {
        let root = temp_root("delete-sync-state");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state.set_sync_state("foo", "bar").expect("set");
        assert_eq!(
            state.get_sync_state("foo").unwrap(),
            Some("bar".to_string())
        );

        state.delete_sync_state("foo").expect("first delete");
        assert_eq!(state.get_sync_state("foo").unwrap(), None);

        // Deleting an already-absent key must not error.
        state
            .delete_sync_state("foo")
            .expect("second delete (no-op)");

        cleanup(&root);
    }

    #[test]
    fn mark_device_revoked_clears_identity_and_stamps_marker() {
        let root = temp_root("mark-device-revoked");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state
            .set_sync_state("device_uuid", "uuid-1")
            .expect("set uuid");
        state.set_sync_state("device_id", "id-1").expect("set id");
        state
            .set_sync_state(MCP_USER_ID_SYNC_STATE_KEY, "user-1")
            .expect("set mcp_user_id");

        state.mark_device_revoked().expect("mark revoked");

        assert_eq!(state.get_sync_state("device_uuid").unwrap(), None);
        assert_eq!(state.get_sync_state("device_id").unwrap(), None);
        assert_eq!(
            state.get_sync_state(MCP_USER_ID_SYNC_STATE_KEY).unwrap(),
            None,
            "M6: mark_device_revoked must also clear the cached mcp_user_id, \
             or a different user re-pairing afterward could hit a stale sub_mismatch"
        );
        assert!(
            state.get_sync_state("device_revoked_at").unwrap().is_some(),
            "device_revoked_at must be stamped"
        );

        cleanup(&root);
    }

    #[test]
    fn clear_device_session_keeps_device_uuid_and_is_idempotent() {
        let root = temp_root("clear-device-session");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state.set_sync_state("device_id", "id-1").expect("set id");
        state
            .set_sync_state("device_uuid", "uuid-1")
            .expect("set uuid");
        state
            .set_sync_state(MCP_USER_ID_SYNC_STATE_KEY, "user-1")
            .expect("set mcp_user_id");

        state.clear_device_session().expect("clear session");

        assert_eq!(state.get_sync_state("device_id").unwrap(), None);
        assert_eq!(
            state.get_sync_state("device_uuid").unwrap().as_deref(),
            Some("uuid-1"),
            "a plain sign-out keeps the Mac's stable device identity"
        );
        assert_eq!(
            state.get_sync_state(MCP_USER_ID_SYNC_STATE_KEY).unwrap(),
            None
        );

        // Idempotent: clearing an already-clear session must not error.
        state.clear_device_session().expect("clear again (no-op)");

        cleanup(&root);
    }

    #[test]
    fn discard_device_identity_also_drops_device_uuid() {
        let root = temp_root("discard-device-identity");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        state.set_sync_state("device_id", "id-1").unwrap();
        state.set_sync_state("device_uuid", "uuid-1").unwrap();

        state.discard_device_identity().expect("discard");

        assert_eq!(state.get_sync_state("device_id").unwrap(), None);
        assert_eq!(state.get_sync_state("device_uuid").unwrap(), None);
        state.discard_device_identity().expect("again (no-op)");
        cleanup(&root);
    }

    #[test]
    fn meta_roundtrip() {
        let root = temp_root("meta-roundtrip");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        assert_eq!(state.meta_get("k").unwrap(), None);
        state.meta_set("k", "v1").unwrap();
        assert_eq!(state.meta_get("k").unwrap().as_deref(), Some("v1"));
        state.meta_set("k", "v2").unwrap();
        assert_eq!(state.meta_get("k").unwrap().as_deref(), Some("v2"));
        cleanup(&root);
    }

    #[test]
    fn local_mcp_key_is_generated_once_and_stable_across_calls() {
        let root = temp_root("local-mcp-key-stable");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        let first = state.local_mcp_key().expect("generate key");
        assert_eq!(first.len(), 64, "256 bits hex-encoded is 64 chars");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));

        let second = state.local_mcp_key().expect("read back same key");
        assert_eq!(first, second, "local_mcp_key must be stable once generated");

        // A second AppState handle onto the same state.db (mirrors the
        // daemon and `mcp setup` being separate processes against the same
        // state.db) must observe the exact same key, with no IPC required.
        let other_handle = AppState::bootstrap_in(root.clone()).expect("bootstrap again");
        assert_eq!(
            other_handle.local_mcp_key().expect("read via other handle"),
            first
        );

        cleanup(&root);
    }

    #[test]
    fn rotate_local_mcp_key_changes_the_persisted_value() {
        let root = temp_root("local-mcp-key-rotate");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        let original = state.local_mcp_key().expect("generate key");
        let rotated = state.rotate_local_mcp_key().expect("rotate key");

        assert_ne!(original, rotated, "rotation must produce a new key");
        assert_eq!(
            state.local_mcp_key().expect("read back"),
            rotated,
            "local_mcp_key must read back the rotated value, not the original"
        );

        cleanup(&root);
    }

    /// Serializes tests in this module that mutate process-global env
    /// vars (`SCENERY_MCP_HTTP_ALLOW_INSECURE_ISSUER`,
    /// `SCENERY_TEST_DATA_DIR`). The crate-wide lock, shared with the home
    /// tests (a home override moves the data dir on Windows).
    use crate::home::TEST_ENV_LOCK as ENV_MUTEX;

    /// Sets or removes one env var for one test and restores it on drop.
    /// Holds [`ENV_MUTEX`] for its whole life.
    struct EnvGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        name: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> EnvGuard {
            let guard = EnvGuard::remove(name);
            std::env::set_var(name, value);
            guard
        }

        fn remove(name: &'static str) -> EnvGuard {
            let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
            let previous = std::env::var_os(name);
            std::env::remove_var(name);
            EnvGuard {
                _lock: lock,
                name,
                previous,
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(v) => std::env::set_var(self.name, v),
                None => std::env::remove_var(self.name),
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn default_root_is_local_not_roaming() {
        let _g = EnvGuard::remove("SCENERY_TEST_DATA_DIR");
        let root = AppState::resolve_root_dir().unwrap();
        assert_eq!(
            root.as_std_path(),
            dirs::data_local_dir().unwrap().join("Scenery")
        );
        assert_ne!(
            root.as_std_path(),
            dirs::data_dir().unwrap().join("Scenery")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn default_root_is_the_data_dir() {
        let _g = EnvGuard::remove("SCENERY_TEST_DATA_DIR");
        let root = AppState::resolve_root_dir().unwrap();
        assert_eq!(
            root.as_std_path(),
            dirs::data_dir().unwrap().join("Scenery")
        );
    }

    #[test]
    fn test_override_redirects_the_root() {
        let t = tempfile::tempdir().unwrap();
        let _g = EnvGuard::set("SCENERY_TEST_DATA_DIR", t.path());
        assert_eq!(
            AppState::resolve_root_dir().unwrap().as_std_path(),
            t.path()
        );
    }

    /// bootstrap_in on a temp root needs no env change.
    #[cfg(windows)]
    #[test]
    fn bootstrap_in_restricts_root_and_state_db() {
        let t = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(t.path().join("Scenery")).unwrap();
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        assert!(!crate::owner_only::readable_by_others(root.as_std_path()).unwrap());
        assert!(!crate::owner_only::readable_by_others(state.db_path.as_std_path()).unwrap());
        let (protected, _) = crate::owner_only::read_dacl(root.as_std_path()).unwrap();
        assert!(
            protected,
            "the data folder must not rely on the profile's defaults"
        );
    }

    #[test]
    fn mcp_http_issuer_allowed_requires_https_unless_override_env_set() {
        let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var(MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV);

        assert!(mcp_http_issuer_allowed("https://dev.scenery.dev"));
        assert!(!mcp_http_issuer_allowed("http://dev.scenery.dev"));
        assert!(!mcp_http_issuer_allowed("http://127.0.0.1:1234"));

        std::env::set_var(MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV, "1");
        assert!(
            mcp_http_issuer_allowed("http://127.0.0.1:1234"),
            "the explicit dev override must allow a non-https issuer"
        );

        std::env::remove_var(MCP_HTTP_ALLOW_INSECURE_ISSUER_ENV);
        assert!(!mcp_http_issuer_allowed("http://127.0.0.1:1234"));
    }

    #[test]
    fn clear_device_revoked_removes_the_marker() {
        let root = temp_root("clear-device-revoked");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        state.mark_device_revoked().expect("mark revoked");
        assert!(state.get_sync_state("device_revoked_at").unwrap().is_some());

        state.clear_device_revoked().expect("clear");
        assert_eq!(state.get_sync_state("device_revoked_at").unwrap(), None);

        // Clearing when nothing is set must not error.
        state.clear_device_revoked().expect("clear again (no-op)");

        cleanup(&root);
    }

    fn read_only_opens_work_in(dir: &std::path::Path) {
        let db = dir.join("state.db");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("create table t(x)")
            .unwrap();
        for c in [
            open_read_only_immutable(&db).unwrap(),
            open_read_only_no_new_files(&db).unwrap(),
        ] {
            assert_eq!(
                c.query_row("select count(*) from t", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        assert!(!dir.join("state.db-wal").exists());
        assert!(!dir.join("state.db-journal").exists());
    }

    #[cfg(windows)]
    #[test]
    fn read_only_opens_work_on_a_drive_letter_path() {
        let t = tempfile::tempdir().unwrap();
        read_only_opens_work_in(t.path());
    }

    #[cfg(windows)]
    #[test]
    fn read_only_opens_work_with_a_space_and_hash_in_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("a b#c%d");
        std::fs::create_dir(&dir).unwrap();
        read_only_opens_work_in(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn immutable_uri_on_windows_drops_the_prefix_and_keeps_the_drive_colon() {
        assert_eq!(
            immutable_uri(std::path::Path::new(r"\\?\c:\x y\state.db")).unwrap(),
            "file:///C:/x%20y/state.db?immutable=1"
        );
        assert_eq!(
            immutable_uri(std::path::Path::new(r"\\srv\sh\state.db")).unwrap(),
            "file:////srv/sh/state.db?immutable=1"
        );
    }

    #[cfg(windows)]
    #[test]
    fn immutable_uri_refuses_a_path_that_is_not_unicode() {
        use std::os::windows::ffi::OsStringExt;
        let mut w: Vec<u16> = r"C:\x".encode_utf16().collect();
        w.push(0xD800);
        let p = std::path::PathBuf::from(std::ffi::OsString::from_wide(&w));
        assert!(matches!(
            immutable_uri(&p),
            Err(rusqlite::Error::InvalidPath(_))
        ));
    }

    #[test]
    fn read_only_opens_work_on_a_temp_path() {
        let t = tempfile::tempdir().unwrap();
        read_only_opens_work_in(t.path());
    }

    /// The text the URI builder produced before Windows support: unchanged.
    #[cfg(unix)]
    #[test]
    fn immutable_uri_on_unix_is_unchanged() {
        assert_eq!(
            immutable_uri(std::path::Path::new("/var/x/state.db")).unwrap(),
            "file:/var/x/state.db?immutable=1"
        );
        assert_eq!(
            immutable_uri(std::path::Path::new("/a b/#c?%d:e/state.db")).unwrap(),
            "file:/a%20b/%23c%3F%25d%3Ae/state.db?immutable=1"
        );
    }
}
