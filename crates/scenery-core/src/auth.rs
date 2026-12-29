use crate::http::SendTrackedExt;
use crate::secret_file;
use crate::state::AppState;
use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

// ── Wire types ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default = "default_token_type")]
    pub token_type: String,
}

fn default_token_type() -> String {
    "bearer".to_string()
}

#[derive(Debug, Serialize)]
struct RefreshRequest {
    refresh_token: String,
}

/// Outcome of a token refresh attempt. Callers should treat `AuthFailed` as
/// terminal-until-reauth (drive an exponential backoff and surface a "needs
/// re-auth" state) but treat `Transport` and `ServerError` as transient and
/// retry on the normal interval.
#[derive(Debug)]
pub enum RefreshError {
    /// Server rejected the refresh token (401/403). The refresh token is
    /// almost certainly dead — back off and tell the user to re-login.
    AuthFailed { status: u16, body: String },
    /// 5xx or other non-auth HTTP failure — retry on the normal cadence.
    ServerError { status: u16, body: String },
    /// Could not reach the server (network down, DNS, TLS, etc.).
    Transport { source: anyhow::Error },
    /// Got a 2xx but the body wasn't a valid TokenResponse.
    Decode(anyhow::Error),
}

impl RefreshError {
    /// True when the server itself rejected the refresh token (401/403): the
    /// one classification of "the server said no" that every refresh path
    /// uses (the daemon's refresh loop, the SSE client, the MCP tools and the
    /// skills MCP). Everything else (no network, DNS, TLS, timeouts, 5xx, a
    /// body that would not decode) is transient: the tokens are kept and the
    /// refresh is tried again later.
    pub fn is_auth_failure(&self) -> bool {
        matches!(self, RefreshError::AuthFailed { .. })
    }

    /// True when the backend rejected the refresh because the USER was
    /// deleted or revoked (403 `user_revoked`) — terminal, no backoff retry.
    pub fn is_user_revoked(&self) -> bool {
        matches!(self, RefreshError::AuthFailed { body, .. } if is_user_revoked_body(body))
    }
}

/// `sync_state` key stamped when the backend reports the user was removed or
/// revoked. Cleared by [`save_tokens`] (any fresh login/pair).
pub const USER_REVOKED_KEY: &str = "user_revoked_at";

/// `sync_state` key set when the sign-in is cleared by anything other than a
/// deliberate sign-out (the server rejected the refresh token, revoked the
/// user, or any other failure that ends the session): see
/// [`clear_tokens_best_effort`]. Its value is the registry URL whose
/// sign-in ended. Cleared by every sign-in ([`save_tokens`]) and by a
/// deliberate sign-out ([`clear_tokens`], `scenery auth logout`). `scenery
/// status` reports it as `sign_in: "ended"` so the Mac app asks the user to
/// sign in again instead of treating the Mac as signed out on purpose.
pub const SESSION_ENDED_KEY: &str = "session_ended_registry";

/// A refresh token the server rejected (401/403, not `user_revoked`) this
/// many times in a row is a session that ended, though the daemon keeps the
/// row and backs off. One rejection may be a token-rotation race; the
/// daemon's second try comes 60 s later. Only server rejections count
/// ([`record_refresh_failure`]): a network failure in between neither adds
/// to the streak nor breaks it.
pub const REFRESH_REJECTIONS_ENDING_SESSION: i64 = 2;

/// `sync_state` key set by `AppState::mark_device_revoked` when IT revoked
/// this device (directly, or by revoking the user). Only `scenery auth pair`
/// clears it. `scenery status` reports it as `sign_in: "revoked"`.
pub const DEVICE_REVOKED_KEY: &str = "device_revoked_at";

/// Whether IT revoked this device ([`DEVICE_REVOKED_KEY`] is set).
/// Read-only; a missing `sync_state` table reads as "not revoked".
pub fn device_revoked(conn: &Connection) -> rusqlite::Result<bool> {
    match conn
        .query_row(
            "SELECT 1 FROM sync_state WHERE key = ?1",
            [DEVICE_REVOKED_KEY],
            |_| Ok(()),
        )
        .optional()
    {
        Ok(v) => Ok(v.is_some()),
        Err(e) if e.to_string().contains("no such table") => Ok(false),
        Err(e) => Err(e),
    }
}

/// What a one-off refresh made by an MCP tool call came to
/// ([`refresh_session`]).
#[derive(Debug, PartialEq, Eq)]
pub enum SessionRefresh {
    /// A usable access token: the rotated one, or one another refresh
    /// (the daemon's loop) stored while this one was in flight.
    Fresh(String),
    /// The server rejected the refresh token (or revoked the user): the
    /// session was cleared and marked ended.
    Ended,
    /// The server could not be reached or did not answer properly (network,
    /// DNS, timeout, 5xx). The session is kept; the message says to retry.
    Unavailable(String),
}

/// Refresh the session for `registry_url` once, for a tool call whose access
/// token was rejected. The tokens are cleared, and the session marked ended,
/// ONLY when the server itself rejects the refresh
/// ([`RefreshError::is_auth_failure`]); a transient failure keeps them, and
/// the daemon's refresh loop recovers on its own once the network is back.
/// A rejection of a refresh token that is no longer the stored one (the
/// daemon rotated it meanwhile) is not an ended session: the stored access
/// token is returned instead.
pub fn refresh_session(
    state: &AppState,
    registry_url: &str,
    refresh_token: &str,
) -> SessionRefresh {
    match AuthClient::new(registry_url).refresh_detailed(refresh_token) {
        Ok(new) => {
            if let Err(e) = save_tokens(state, registry_url, &new.access_token, &new.refresh_token)
            {
                debug!("failed to save refreshed tokens: {e}");
            }
            SessionRefresh::Fresh(new.access_token)
        }
        Err(e) if e.is_user_revoked() => {
            let _ = handle_user_revoked(state, registry_url);
            SessionRefresh::Ended
        }
        Err(e) if e.is_auth_failure() => {
            if let Ok(Some(now)) = load_tokens(state, registry_url) {
                if now.refresh_token != refresh_token && !now.access_token.is_empty() {
                    return SessionRefresh::Fresh(now.access_token);
                }
            }
            let _ = clear_tokens_best_effort(state, registry_url);
            SessionRefresh::Ended
        }
        Err(e) => SessionRefresh::Unavailable(format!(
            "Could not reach Scenery to refresh your sign-in, try again shortly: {e}"
        )),
    }
}

/// Whether this Mac's sign-in ended without a deliberate sign-out: with an
/// `auth_tokens` row, the newest row's refresh token was rejected
/// [`REFRESH_REJECTIONS_ENDING_SESSION`] times in a row; with no row, the
/// [`SESSION_ENDED_KEY`] marker is set. Read-only; a table or column an
/// older database lacks reads as "not ended".
pub fn session_ended(conn: &Connection) -> rusqlite::Result<bool> {
    let missing = |e: &rusqlite::Error| {
        let t = e.to_string();
        t.contains("no such table") || t.contains("no such column")
    };
    let newest = conn
        .query_row(
            "SELECT COALESCE(refresh_failures, 0), COALESCE(last_refresh_status, '') \
             FROM auth_tokens ORDER BY saved_at DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional();
    match newest {
        Ok(Some((failures, status))) => {
            return Ok(status == "auth_failed" && failures >= REFRESH_REJECTIONS_ENDING_SESSION)
        }
        Ok(None) => {}
        Err(e) if missing(&e) => {}
        Err(e) => return Err(e),
    }
    match conn
        .query_row(
            "SELECT 1 FROM sync_state WHERE key = ?1",
            [SESSION_ENDED_KEY],
            |_| Ok(()),
        )
        .optional()
    {
        Ok(v) => Ok(v.is_some()),
        Err(e) if missing(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Does a 403 body carry the `user_revoked` code? Tolerant of both shapes:
/// `{"detail":{"code":"user_revoked",...}}` (what the backend sends) and a
/// top-level `{"code":"user_revoked"}`.
pub fn is_user_revoked_body(body: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let is = |x: &serde_json::Value| x.get("code").and_then(|c| c.as_str()) == Some("user_revoked");
    v.get("detail").is_some_and(is) || is(&v)
}

/// Typed error for "the backend says this user was removed or revoked".
/// Callers downcast an `anyhow::Error` to it, then call
/// [`handle_user_revoked`].
#[derive(Debug)]
pub struct UserRevokedError;

impl std::fmt::Display for UserRevokedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "your Scenery account was removed or revoked by an admin")
    }
}

impl std::error::Error for UserRevokedError {}

/// True when `err` (or anything in its chain) is a [`UserRevokedError`].
pub fn is_user_revoked_error(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.is::<UserRevokedError>())
}

/// React to a `user_revoked` response from ANY bearer path: clear the stored
/// tokens for `registry_url` (secrets file/keychain + SQLite row) and the
/// local device session, and stamp [`USER_REVOKED_KEY`]. Nothing is
/// uninstalled. Always completes: the keychain delete is best effort
/// ([`clear_tokens_best_effort`]). Idempotent; returns `true` only the first
/// time (when the marker was not already set), so callers log once.
pub fn handle_user_revoked(state: &AppState, registry_url: &str) -> Result<bool> {
    let first = state.get_sync_state(USER_REVOKED_KEY)?.is_none();
    clear_tokens_best_effort(state, registry_url)?;
    state.discard_device_identity()?;
    if first {
        state.set_sync_state(USER_REVOKED_KEY, &crate::timefmt::now_rfc3339())?;
    }
    Ok(first)
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefreshError::AuthFailed { status, body } => {
                write!(
                    f,
                    "token refresh rejected by server (HTTP {status}): {body}"
                )
            }
            RefreshError::ServerError { status, body } => {
                write!(f, "token refresh server error (HTTP {status}): {body}")
            }
            RefreshError::Transport { source } => write!(f, "{source:#}"),
            RefreshError::Decode(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for RefreshError {}

#[derive(Debug, Deserialize)]
pub struct UserInfo {
    pub id: String,
    pub email: String,
    pub display_name: String,
    #[serde(default)]
    pub org_id: Option<String>,
    #[serde(default)]
    pub org_name: Option<String>,
}

/// `sync_state` key holding the cached sign-in identity (JSON), so
/// `scenery status` can name the user and org without a network call.
/// Cleared with the rest of the session by `AppState::clear_device_session`.
pub const ACCOUNT_IDENTITY_KEY: &str = "account_identity";

/// Cache who just signed in to `registry_url`. Call it where
/// [`AuthClient::me`] succeeds right after [`save_tokens`].
pub fn remember_identity(state: &AppState, registry_url: &str, user: &UserInfo) -> Result<()> {
    let value = serde_json::json!({
        "registry_url": registry_url,
        "email": user.email,
        "display_name": user.display_name,
        "org_name": user.org_name,
    });
    state.set_sync_state(ACCOUNT_IDENTITY_KEY, &value.to_string())
}

/// Drop the cached sign-in identity, and with it everything cached about the
/// previous identity's org: the auto-manage policy and the discoveries
/// upload memo. Runs on every sign-in ([`refresh_identity`] and the CLI
/// fallback) and on logout, so a new sign-in (possibly another org) never
/// trusts the old org's policy or skips an upload on the old memo.
pub fn forget_identity(state: &AppState) -> Result<()> {
    state.delete_sync_state(ACCOUNT_IDENTITY_KEY)?;
    state.delete_sync_state(crate::state::AUTO_MANAGE_POLICY_KEY)?;
    state.delete_sync_state(crate::state::DISCOVERIES_UPLOAD_MEMO_KEY)
}

/// Best effort, right after a sign-in saved `access_token` for
/// `registry_url` (pairing, Claude Code `/mcp` Authenticate, a
/// `SCENERY_TOKEN` PAT): clear the cached identity, ask the registry who the
/// token belongs to (`/portal/auth/me`) and cache that. Blocking (network).
///
/// A failed fetch leaves the cache cleared, never a previous user's
/// identity. Only the registry URL, email, display name and org name are cached, never a
/// token. If the saved session changed while the fetch ran (another sign-in),
/// nothing is cached.
pub fn refresh_identity(
    state: &AppState,
    registry_url: &str,
    access_token: &str,
) -> Result<UserInfo> {
    forget_identity(state).context("could not clear the cached identity")?;
    let user = AuthClient::new(registry_url)
        .me(access_token)
        .context("could not fetch who signed in")?;
    let current = load_tokens(state, registry_url)?.map(|t| t.access_token);
    if current.as_deref() != Some(access_token) {
        anyhow::bail!("the session changed while the identity was fetched; not cached");
    }
    remember_identity(state, registry_url, &user).context("could not cache the identity")?;
    Ok(user)
}

// ── OAuth flow types ─────────────────────────────────────────────────────────

/// The information needed to drive a browser-based OAuth login.
///
/// The caller opens `auth_url` in the user's browser. The daemon's OAuth
/// callback listener receives the redirect and the CLI exchanges the code.
#[derive(Debug)]
pub struct OAuthInitiation {
    /// URL to open in the user's browser.
    pub auth_url: String,
    /// PKCE code verifier — stored by the caller until the callback arrives.
    /// 32 random bytes encoded as base64url-no-padding (43 chars).
    pub code_verifier: String,
    /// PKCE code challenge — SHA-256(code_verifier) encoded as base64url-no-padding.
    pub code_challenge: String,
    /// State parameter for CSRF protection.
    pub state: String,
}

// ── JWT claims (minimal — only exp is read) ──────────────────────────────────

/// Minimal JWT claims struct used for expiry checking.
/// Only the `exp` claim is decoded; other fields are ignored.
#[derive(Debug, Deserialize)]
struct JwtClaims {
    exp: u64,
}

// ── Stored tokens ────────────────────────────────────────────────────────────

pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub registry_url: String,
    /// Consecutive 401/403 responses from /portal/auth/refresh (network
    /// failures never count; see [`record_refresh_failure`]). Resets to 0 on
    /// a successful refresh. Only meaningful while `last_refresh_status` is
    /// `auth_failed`: use [`StoredTokens::rejection_streak`].
    pub refresh_failures: u32,
    /// Unix timestamp (seconds) before which the daemon will not attempt
    /// another refresh. NULL/0 means "no backoff in effect".
    pub next_refresh_attempt_at: Option<i64>,
    /// Most recent refresh status: "ok", "auth_failed", "server_error",
    /// "transport_error". Used by the daemon's status surface so the CLI
    /// can show "needs re-auth" instead of "active" when appropriate.
    pub last_refresh_status: Option<String>,
}

impl StoredTokens {
    /// How many times in a row the server has rejected this refresh token
    /// (0 unless the last recorded answer was a rejection). Drives the
    /// rejection backoff; see [`record_refresh_failure`].
    pub fn rejection_streak(&self) -> u32 {
        if self.last_refresh_status.as_deref() == Some(REFRESH_STATUS_REJECTED) {
            self.refresh_failures
        } else {
            0
        }
    }
}

// ── PKCE helpers ─────────────────────────────────────────────────────────────

/// Generate a PKCE code verifier: 32 cryptographically random bytes encoded
/// as base64url-no-padding, yielding exactly 43 characters.
///
/// Per RFC 7636 §4.1, verifiers must be 43–128 characters from the
/// unreserved character set `[A-Z a-z 0-9 - . _ ~]`. Base64url-no-padding
/// over 32 bytes satisfies this requirement.
fn generate_code_verifier() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS RNG must be available");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Derive the PKCE code challenge from a verifier.
///
/// Per RFC 7636 §4.2, `code_challenge = BASE64URL(SHA256(ASCII(code_verifier)))`.
pub fn derive_code_challenge(code_verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(code_verifier.as_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    URL_SAFE_NO_PAD.encode(digest)
}

// ── AuthClient ───────────────────────────────────────────────────────────────

pub struct AuthClient {
    base_url: String,
    http: reqwest::blocking::Client,
}

impl AuthClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            http: crate::http::shared_blocking_client().expect("HTTP client should build"),
        }
    }

    /// Initiate an OAuth browser-based login flow with a specific redirect URI.
    ///
    /// Generates a proper PKCE code_verifier (32 random bytes, base64url encoded)
    /// and derives the code_challenge. Builds the authorization URL targeting
    /// `/portal/auth/cli/authorize`.
    pub fn initiate_oauth_flow_with_redirect(&self, redirect_uri: &str) -> Result<OAuthInitiation> {
        let state = uuid::Uuid::new_v4().to_string();
        let code_verifier = generate_code_verifier();
        let code_challenge = derive_code_challenge(&code_verifier);

        let base = self.base_url.trim_end_matches('/');
        let encoded_redirect = urlencoding::encode(redirect_uri);
        let auth_url = format!(
            "{base}/portal/auth/cli/authorize\
             ?response_type=code\
             &client_id=runner\
             &redirect_uri={encoded_redirect}\
             &code_challenge={code_challenge}\
             &code_challenge_method=S256\
             &state={state}"
        );

        debug!(auth_url, "OAuth PKCE flow initiated — open URL in browser");

        Ok(OAuthInitiation {
            auth_url,
            code_verifier,
            code_challenge,
            state,
        })
    }

    /// Initiate an OAuth browser-based login flow (legacy — no redirect URI).
    ///
    /// Kept for backwards compatibility with tests that do not need a
    /// daemon-provided redirect URI. Builds a URL targeting the CLI authorize
    /// endpoint with PKCE but without a `redirect_uri` parameter.
    pub fn initiate_oauth_flow(&self) -> Result<OAuthInitiation> {
        let state = uuid::Uuid::new_v4().to_string();
        let code_verifier = generate_code_verifier();
        let code_challenge = derive_code_challenge(&code_verifier);

        let base = self.base_url.trim_end_matches('/');
        let auth_url = format!(
            "{base}/portal/auth/cli/authorize\
             ?response_type=code\
             &client_id=runner\
             &code_challenge={code_challenge}\
             &code_challenge_method=S256\
             &state={state}"
        );

        debug!(
            auth_url,
            "OAuth flow initiated (no redirect_uri) — open URL in browser"
        );

        Ok(OAuthInitiation {
            auth_url,
            code_verifier,
            code_challenge,
            state,
        })
    }

    /// Exchange an OAuth authorization code for tokens via PKCE.
    ///
    /// POSTs form-urlencoded to `/portal/auth/cli/token` with the code,
    /// code_verifier, grant_type, and client_id.
    pub fn exchange_oauth_code(&self, code: &str, code_verifier: &str) -> Result<TokenResponse> {
        let url = format!(
            "{}/portal/auth/cli/token",
            self.base_url.trim_end_matches('/')
        );
        debug!(url, "exchanging OAuth code for tokens via PKCE");

        let resp = self
            .http
            .post(&url)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", code_verifier),
                ("client_id", "runner"),
            ])
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("OAuth token exchange failed (HTTP {status}): {body_text}");
        }

        resp.json()
            .context("failed to deserialize OAuth token response")
    }

    /// Refresh an access token using a refresh token.
    pub fn refresh(&self, refresh_token: &str) -> Result<TokenResponse> {
        match self.refresh_detailed(refresh_token) {
            Ok(t) => Ok(t),
            Err(e @ RefreshError::AuthFailed { .. }) if e.is_user_revoked() => {
                Err(anyhow::Error::new(UserRevokedError))
            }
            Err(RefreshError::AuthFailed { status, body }) => {
                anyhow::bail!("token refresh failed (HTTP {status}): {body}")
            }
            Err(RefreshError::Transport { source }) => Err(source),
            Err(RefreshError::ServerError { status, body }) => {
                anyhow::bail!("token refresh failed (HTTP {status}): {body}")
            }
            Err(RefreshError::Decode(e)) => Err(e),
        }
    }

    /// Refresh an access token, distinguishing auth failures (401/403) from
    /// transport / server errors. Callers use this to drive backoff: auth
    /// failures escalate the retry interval because the refresh token is
    /// almost certainly dead until the user re-authenticates; transport
    /// failures retry on the normal cadence.
    pub fn refresh_detailed(
        &self,
        refresh_token: &str,
    ) -> std::result::Result<TokenResponse, RefreshError> {
        let url = format!(
            "{}/portal/auth/refresh",
            self.base_url.trim_end_matches('/')
        );
        debug!(url, "refreshing token");

        let resp = self
            .http
            .post(&url)
            .json(&RefreshRequest {
                refresh_token: refresh_token.to_string(),
            })
            .send_tracked()
            .map_err(|e| RefreshError::Transport {
                source: anyhow::Error::new(e).context(format!("failed to reach registry at {url}")),
            })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                return Err(RefreshError::AuthFailed {
                    status: status.as_u16(),
                    body,
                });
            }
            return Err(RefreshError::ServerError {
                status: status.as_u16(),
                body,
            });
        }

        resp.json().map_err(|e| {
            RefreshError::Decode(
                anyhow::Error::new(e).context("failed to deserialize refresh response"),
            )
        })
    }

    /// Fetch the currently authenticated user's info.
    pub fn me(&self, access_token: &str) -> Result<UserInfo> {
        let url = format!("{}/portal/auth/me", self.base_url.trim_end_matches('/'));

        let resp = self
            .http
            .get(&url)
            .bearer_auth(access_token)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            if status == reqwest::StatusCode::FORBIDDEN && is_user_revoked_body(&body) {
                return Err(anyhow::Error::new(UserRevokedError));
            }
            anyhow::bail!("auth check failed (HTTP {status}): {body}");
        }

        resp.json().context("failed to deserialize user info")
    }

    /// Revoke the sign-in session `refresh_token` belongs to, server side:
    /// `POST /portal/auth/revoke`. `scope` is `"family"` (this session) or
    /// `"device"` (every session bound to its device). The backend answers
    /// 200 even for a dead token; any failure here is the caller's to treat
    /// as best-effort, since the local tokens are cleared regardless.
    pub fn revoke(&self, refresh_token: &str, scope: &str) -> Result<()> {
        let url = format!("{}/portal/auth/revoke", self.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "refresh_token": refresh_token, "scope": scope }))
            // Sign-out must not hang offline: best effort, a few seconds.
            .timeout(std::time::Duration::from_secs(5))
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("session revoke failed (HTTP {status}): {body}");
        }
        Ok(())
    }

    /// Offboard this device: `POST /api/devices/{device_id}/deprovision`.
    /// Revokes the device's sessions and brokered gateway grants and records
    /// the offboarding in IT's audit log, keeping the device row (unlike
    /// `DELETE /devices/{id}`). Repeat calls succeed.
    pub fn deprovision_device(&self, access_token: &str, device_id: &str) -> Result<()> {
        let url = format!(
            "{}/api/devices/{device_id}/deprovision",
            self.base_url.trim_end_matches('/')
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(access_token)
            .json(&serde_json::json!({ "reason": "scenery uninstall" }))
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("device deprovision failed (HTTP {status}): {body}");
        }
        Ok(())
    }

    /// Determine if the access token needs to be refreshed.
    ///
    /// Decodes the JWT payload without signature validation (we trust the
    /// daemon-stored token) and returns `true` if `exp - now() < 300s`.
    ///
    /// On any parse failure (malformed token, missing exp claim, clock error),
    /// returns `true` conservatively — it is safer to attempt a refresh than
    /// to use a potentially-expired token.
    pub fn needs_refresh(access_token: &str) -> bool {
        // PATs are long-lived credentials revoked via the portal — never expire via JWT mechanism.
        if access_token.starts_with("scn_pat_") {
            return false;
        }
        match decode_jwt_exp(access_token) {
            Some(exp) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                exp.saturating_sub(now) < 300
            }
            None => true,
        }
    }
}

/// Decode the raw JSON payload (second segment) of a JWT without verifying
/// the signature. Returns `None` on any parse error. The JWT is assumed to
/// be three segments separated by `.`; the payload segment may be
/// base64url-no-padding or standard-base64-padded.
///
/// This is intentionally unauthenticated: callers only ever use it to read
/// claims out of a token *this daemon itself already holds* (its own stored
/// portal access token), never to trust claims from an untrusted caller.
/// Untrusted bearer tokens (the MCP HTTP resource-server path) go through
/// full ES256/JWKS verification instead — see `scenery-daemon::mcp_http`.
fn decode_jwt_payload(token: &str) -> Option<serde_json::Value> {
    let parts: Vec<&str> = token.splitn(3, '.').collect();
    if parts.len() != 3 {
        return None;
    }
    // JWT payload may use standard base64 padding or no-padding.
    // Try URL_SAFE_NO_PAD first, then fall back to standard.
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(parts[1]))
        .ok()?;
    serde_json::from_slice(&payload_bytes).ok()
}

/// Decode the `exp` claim from a JWT without verifying the signature.
fn decode_jwt_exp(token: &str) -> Option<u64> {
    let claims: JwtClaims = serde_json::from_value(decode_jwt_payload(token)?).ok()?;
    Some(claims.exp)
}

/// Decode the `sub` claim from a JWT without verifying the signature.
///
/// Used only to read the user id out of this daemon's own stored portal
/// access token (an HS256 JWT this daemon trusts because it is the one that
/// saved it via [`save_tokens`]) — not for validating untrusted input.
pub fn decode_jwt_sub(token: &str) -> Option<String> {
    decode_jwt_payload(token)?
        .get("sub")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

// ── Token storage ────────────────────────────────────────────────────────────
//
// Token *secrets* (access_token, refresh_token — a PAT is stored as the
// access token) live in the OS keychain when one is usable (macOS Keychain,
// Windows Credential Manager) and otherwise in an owner-only file in the
// secrets store (`crate::secret_file`): always on Linux, and on headless or
// keychain-disabled macOS. Never in `state.db` — older builds kept them in
// the `auth_tokens` columns, and `move_legacy_secrets` moves them out.
//
// Backoff state (`refresh_failures`, `next_refresh_attempt_at`,
// `last_refresh_status`) ALWAYS lives in SQLite. It's not secret, it's
// structured, and the keychain isn't a great fit for non-secret metadata.
// We always insert a backoff-state row, with the secret columns empty, so
// `load_all_tokens` has something to iterate over.

#[cfg(any(target_os = "macos", target_os = "windows"))]
const KEYRING_SERVICE: &str = "com.scenery.agent";

/// Stable account name for a given registry URL inside the OS keychain.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn keyring_account(registry_url: &str) -> String {
    // The OS keychain is keyed by (service, account). We pick a stable,
    // human-readable account string so users can find the entry if they
    // ever inspect their keychain.
    format!("registry::{registry_url}")
}

/// Escape hatch — when `SCENERY_DISABLE_KEYCHAIN=1` is set the OS keychain
/// is treated as if it were unavailable, forcing the secrets-file fallback. Used
/// by the test suite (so tests don't pollute the real macOS Keychain) and
/// by users on shared boxes who prefer to keep tokens out of system stores.
/// Public so `scenery uninstall`'s keychain sweep honours it too.
pub fn keychain_disabled() -> bool {
    std::env::var("SCENERY_DISABLE_KEYCHAIN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// The stored secrets, in the keychain item and in the secrets file alike.
/// `saved_at` ([`next_stamp`], unix millis) tells which of two copies is
/// newer; a blob an older build wrote has none and counts as the oldest.
#[derive(Clone, Serialize, Deserialize)]
struct OwnedKeychainBlob {
    access_token: String,
    refresh_token: String,
    #[serde(default)]
    saved_at: u64,
}

impl OwnedKeychainBlob {
    /// A blob stamped now.
    fn new(access_token: &str, refresh_token: &str) -> Self {
        OwnedKeychainBlob {
            access_token: access_token.to_string(),
            refresh_token: refresh_token.to_string(),
            saved_at: next_stamp(),
        }
    }
}

/// Unix millis, strictly increasing within this process (a counter breaks
/// ties within one millisecond).
fn next_stamp() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut last = LAST.load(Ordering::SeqCst);
    loop {
        let next = now.max(last + 1);
        match LAST.compare_exchange(last, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return next,
            Err(seen) => last = seen,
        }
    }
}

/// Result of probing the OS keychain for an entry.
enum KeychainProbe {
    /// Keychain returned a value successfully.
    Found(OwnedKeychainBlob),
    /// Keychain is available but has no entry for this registry.
    NotFound,
    /// The item exists but macOS would have needed to show UI to let this
    /// binary read it (it was created by a differently signed build), or the
    /// user denied it. Never retried in a loop; see [`KeychainAccessRefused`].
    Refused,
    /// The login keychain is locked (Windows: Credential Manager failed).
    /// Temporary: no refusal is remembered, the next read tries again
    /// (silently, there is no UI).
    Locked,
    /// Keychain is unavailable on this system (headless, no D-Bus, etc.).
    Unavailable,
}

/// What a keychain read produced, before the JSON is parsed.
pub enum KeychainRead {
    Found(String),
    NotFound,
    Refused,
    Locked,
    Unavailable,
}

/// What a keychain write produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainWrite {
    Stored,
    /// An item exists that this build may not update (or macOS would have
    /// needed UI).
    Refused,
    /// The login keychain is locked (Windows: Credential Manager would not
    /// take the write).
    Locked,
    /// No usable keychain (headless and the like): the secrets file is the
    /// store.
    Unavailable,
    /// Windows: the sign-in is over Credential Manager's 2560-byte limit;
    /// nothing was written. The secrets file is the store, and any older
    /// copy in Credential Manager is deleted once the file is written.
    TooLarge,
}

/// The OS keychain, as far as the token store needs it. The real one is
/// [`SystemKeychain`]; tests register a fake with [`set_test_keychain`] so
/// no test touches a real keychain.
pub trait KeychainBackend: Send + Sync {
    /// Read the secret for `registry_url`. Must never show UI.
    fn read(&self, registry_url: &str) -> KeychainRead;
    /// Store the secret. Must never show UI.
    fn write(&self, registry_url: &str, blob: &str) -> KeychainWrite;
    /// Delete the item without needing read access to it.
    fn delete(&self, registry_url: &str);
}

/// A sign-in exists in the keychain but this build is not allowed to read it
/// without macOS showing a prompt. The runner treats the registry as not
/// signed in until the user signs in again.
#[derive(Debug)]
pub struct KeychainAccessRefused;

impl std::fmt::Display for KeychainAccessRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "keychain access refused: the saved sign-in can't be read on this Mac"
        )
    }
}

impl std::error::Error for KeychainAccessRefused {}

/// The login keychain is locked, so the saved sign-in can't be read right
/// now. Temporary; the runner does not ask the user to sign in again.
#[derive(Debug)]
pub struct KeychainLocked;

impl std::fmt::Display for KeychainLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if cfg!(target_os = "windows") {
            write!(f, "Windows Credential Manager could not be read")
        } else {
            write!(f, "the Mac's keychain is locked")
        }
    }
}

impl std::error::Error for KeychainLocked {}

/// The new sign-in could not be written to the keychain (refused or locked)
/// and is deliberately not written anywhere else.
#[derive(Debug)]
pub struct KeychainSaveFailed;

impl std::fmt::Display for KeychainSaveFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if cfg!(target_os = "windows") {
            write!(
                f,
                "Scenery could not save the sign-in to Windows Credential Manager"
            )
        } else {
            write!(
                f,
                "Scenery could not save the sign-in to the keychain on this Mac"
            )
        }
    }
}

impl std::error::Error for KeychainSaveFailed {}

/// Whether `err` is (or wraps) a [`KeychainLocked`].
pub fn is_keychain_locked(err: &anyhow::Error) -> bool {
    err.downcast_ref::<KeychainLocked>().is_some()
}

/// Whether `err` is (or wraps) a [`KeychainSaveFailed`].
pub fn is_keychain_save_failed(err: &anyhow::Error) -> bool {
    err.downcast_ref::<KeychainSaveFailed>().is_some()
}

/// Whether `err` is (or wraps) a [`KeychainAccessRefused`].
pub fn is_keychain_refused(err: &anyhow::Error) -> bool {
    err.downcast_ref::<KeychainAccessRefused>().is_some()
}

type TestKeychains =
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<dyn KeychainBackend>>>;

fn test_keychains() -> &'static TestKeychains {
    static T: std::sync::OnceLock<TestKeychains> = std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Test seam: use `backend` instead of the OS keychain for `registry_url`
/// (other registries are unaffected, so parallel tests don't collide).
/// Pass `None` to remove it. Not for production code.
#[doc(hidden)]
pub fn set_test_keychain(registry_url: &str, backend: Option<std::sync::Arc<dyn KeychainBackend>>) {
    if let Ok(mut m) = test_keychains().lock() {
        match backend {
            Some(b) => {
                m.insert(registry_url.to_string(), b);
            }
            None => {
                m.remove(registry_url);
            }
        }
    }
}

/// The keychain to use for `registry_url`: a registered test fake, else the
/// OS keychain unless it is disabled or the platform has none.
fn keychain_for(registry_url: &str) -> Option<std::sync::Arc<dyn KeychainBackend>> {
    if let Ok(m) = test_keychains().lock() {
        if let Some(b) = m.get(registry_url) {
            return Some(b.clone());
        }
    }
    if keychain_disabled() {
        return None;
    }
    system_keychain()
}

#[cfg(target_os = "macos")]
fn system_keychain() -> Option<std::sync::Arc<dyn KeychainBackend>> {
    Some(std::sync::Arc::new(SystemKeychain {}))
}

#[cfg(target_os = "windows")]
fn system_keychain() -> Option<std::sync::Arc<dyn KeychainBackend>> {
    Some(std::sync::Arc::new(SystemKeychain { target: None }))
}

/// Test seam: the real Windows Credential Manager backend, but every read,
/// write and delete uses the credential `target` instead of the one derived
/// from the registry URL, so a test touches only a credential it named.
/// Register it with [`set_test_keychain`]. Not for production code: debug
/// builds only (the Credential Manager integration tests), compiled out of
/// release builds.
#[cfg(all(target_os = "windows", debug_assertions))]
#[doc(hidden)]
pub fn credential_manager_with_target(target: &str) -> std::sync::Arc<dyn KeychainBackend> {
    std::sync::Arc::new(SystemKeychain {
        target: Some(target.to_string()),
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn system_keychain() -> Option<std::sync::Arc<dyn KeychainBackend>> {
    None
}

/// Make every keychain access in this process fail instead of showing UI.
/// Call once at process start (the runner's `main`); the guard lives for the
/// rest of the process. A no-op off macOS.
pub fn disable_keychain_prompts() {
    #[cfg(target_os = "macos")]
    {
        use security_framework::os::macos::keychain::{KeychainUserInteractionLock, SecKeychain};
        static LOCK: std::sync::OnceLock<KeychainUserInteractionLock> = std::sync::OnceLock::new();
        if let Ok(lock) = SecKeychain::disable_user_interaction() {
            let _ = LOCK.set(lock);
        } else {
            warn!("could not turn off keychain prompts for this process");
        }
    }
}

/// Whether a `SecKeychainGetStatus` answer means locked. A failure to ask
/// (`rc != 0`) counts as locked: that is temporary, not remembered and
/// deletes nothing, while "not locked" would treat the item as refused.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn locked_from_status(rc: i32, status: u32) -> bool {
    // kSecUnlockStateStatus: set while the keychain is unlocked.
    const UNLOCK_STATE: u32 = 1;
    rc != 0 || status & UNLOCK_STATE == 0
}

/// Why a macOS keychain write failed, from a read made right after it. Only
/// "no usable keychain" lets the caller use the secrets file; a locked
/// keychain is temporary; anything else (an item that is there, or not
/// there, but would not take the write) is a refused save, and nothing is
/// written to the file. (Windows maps the Credential Manager error itself,
/// [`credential_write_outcome`].)
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn write_failure_from_read(read: &KeychainRead) -> KeychainWrite {
    match read {
        KeychainRead::Unavailable => KeychainWrite::Unavailable,
        KeychainRead::Locked => KeychainWrite::Locked,
        KeychainRead::Found(_) | KeychainRead::NotFound | KeychainRead::Refused => {
            KeychainWrite::Refused
        }
    }
}

/// A Windows Credential Manager write, as the token store sees it. Only a
/// secret over the 2560-byte blob limit is `TooLarge` (the caller writes the
/// owner-only secrets file, then deletes any older copy). Any other failure
/// is `Locked`: temporary, the save fails with [`KeychainSaveFailed`],
/// nothing is deleted and nothing goes to the file. No side effects.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn credential_write_outcome(res: Result<(), crate::win_credential::CredError>) -> KeychainWrite {
    use crate::win_credential::CredError;
    match res {
        Ok(()) => KeychainWrite::Stored,
        Err(CredError::TooLarge) => KeychainWrite::TooLarge,
        Err(e @ CredError::Os(_)) => {
            // The error is a Windows error code, never the secret.
            warn!(error = %e, "Credential Manager would not save the sign-in");
            KeychainWrite::Locked
        }
    }
}

/// A Windows Credential Manager read, as the token store sees it: the bytes
/// as UTF-8 (a value that is not UTF-8 reads as not found, as one that is
/// not our JSON does), no credential as not found, and any other failure as
/// `Locked`: temporary, never a sign-out, never a fall back to the file. A
/// failure is logged at warn once per process (the error code only).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn credential_read_outcome(
    res: Result<Option<Vec<u8>>, crate::win_credential::CredError>,
) -> KeychainRead {
    match res {
        Ok(Some(bytes)) => match String::from_utf8(bytes) {
            Ok(s) => KeychainRead::Found(s),
            Err(e) => {
                wipe(e.into_bytes());
                KeychainRead::NotFound
            }
        },
        Ok(None) => KeychainRead::NotFound,
        Err(e) => {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                warn!(error = %e, "Credential Manager could not be read");
            } else {
                debug!(error = %e, "Credential Manager could not be read");
            }
            KeychainRead::Locked
        }
    }
}

/// Overwrite a buffer that held a secret before it is freed.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn wipe(mut bytes: Vec<u8>) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference into `bytes`;
        // a volatile write keeps the compiler from dropping the overwrite.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Whether the default (login) keychain is locked, per
/// `SecKeychainGetStatus(NULL, ..)` (NULL means the default keychain). See
/// [`locked_from_status`].
#[cfg(target_os = "macos")]
fn default_keychain_locked() -> bool {
    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainGetStatus(keychain: *const std::ffi::c_void, status: *mut u32) -> i32;
    }
    let mut status: u32 = 0;
    // SAFETY: a NULL keychain selects the default one; `status` is a valid
    // out pointer for the duration of the call.
    let rc = unsafe { SecKeychainGetStatus(std::ptr::null(), &mut status) };
    locked_from_status(rc, status)
}

/// The OS keychain. On macOS reads and deletes go through
/// `security-framework` directly (keyring cannot tell a refused read from
/// other errors, and its delete reads the item first); writes go through
/// `keyring`. On Windows everything goes through [`crate::win_credential`]
/// (local persistence, never roaming).
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct SystemKeychain {
    /// Windows: the credential target name to use instead of
    /// [`credential_target`] (tests only, see
    /// [`credential_manager_with_target`]).
    #[cfg(target_os = "windows")]
    target: Option<String>,
}

/// The Credential Manager target name for a registry's sign-in:
/// `registry::<url>.com.scenery.agent` (the name earlier builds used).
#[cfg(target_os = "windows")]
fn credential_target(registry_url: &str) -> String {
    format!("{}.{KEYRING_SERVICE}", keyring_account(registry_url))
}

#[cfg(target_os = "windows")]
impl SystemKeychain {
    /// The credential target for `registry_url`.
    fn target(&self, registry_url: &str) -> String {
        match &self.target {
            Some(t) => t.clone(),
            None => credential_target(registry_url),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl KeychainBackend for SystemKeychain {
    fn read(&self, registry_url: &str) -> KeychainRead {
        #[cfg(target_os = "macos")]
        {
            use security_framework::os::macos::passwords::find_generic_password;
            // errSecItemNotFound, errSecInteractionNotAllowed, errSecAuthFailed,
            // errSecUserCanceled.
            const NOT_FOUND: i32 = -25300;
            const INTERACTION_NOT_ALLOWED: i32 = -25308;
            const REFUSED: [i32; 2] = [-25293, -128];
            match find_generic_password(None, KEYRING_SERVICE, &keyring_account(registry_url)) {
                Ok((password, _item)) => match String::from_utf8(password.to_owned()) {
                    Ok(s) => KeychainRead::Found(s),
                    Err(_) => KeychainRead::NotFound,
                },
                Err(e) if e.code() == NOT_FOUND => KeychainRead::NotFound,
                // -25308 is both "an ACL prompt was suppressed" and "the
                // keychain is locked": tell them apart.
                Err(e) if e.code() == INTERACTION_NOT_ALLOWED => {
                    if default_keychain_locked() {
                        KeychainRead::Locked
                    } else {
                        KeychainRead::Refused
                    }
                }
                Err(e) if REFUSED.contains(&e.code()) => KeychainRead::Refused,
                Err(e) => {
                    debug!(error = %e, "keychain read failed; falling back to the secrets file");
                    KeychainRead::Unavailable
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            credential_read_outcome(crate::win_credential::read(&self.target(registry_url)))
        }
    }

    fn write(&self, registry_url: &str, blob: &str) -> KeychainWrite {
        #[cfg(target_os = "macos")]
        {
            let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &keyring_account(registry_url))
            else {
                return KeychainWrite::Unavailable;
            };
            match entry.set_password(blob) {
                Ok(()) => KeychainWrite::Stored,
                Err(e) => {
                    debug!(error = %e, "keychain set_password failed");
                    write_failure_from_read(&self.read(registry_url))
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            // The UTF-8 bytes, so up to 2560 of them fit.
            credential_write_outcome(crate::win_credential::write(
                &self.target(registry_url),
                &keyring_account(registry_url),
                blob.as_bytes(),
            ))
        }
    }

    fn delete(&self, registry_url: &str) {
        #[cfg(target_os = "macos")]
        {
            // SecItemDelete: no read of the item, so no prompt for an item a
            // differently signed build created.
            let _ = security_framework::passwords::delete_generic_password(
                KEYRING_SERVICE,
                &keyring_account(registry_url),
            );
        }
        #[cfg(target_os = "windows")]
        {
            // Checked by the caller with a read (`delete_keychain_item`).
            let _ = crate::win_credential::delete(&self.target(registry_url));
        }
    }
}

fn keychain_get(registry_url: &str) -> KeychainProbe {
    let Some(kc) = keychain_for(registry_url) else {
        return KeychainProbe::Unavailable;
    };
    match kc.read(registry_url) {
        KeychainRead::Found(json) => match serde_json::from_str::<OwnedKeychainBlob>(&json) {
            Ok(blob) => KeychainProbe::Found(blob),
            Err(e) => {
                debug!(error = %e, "keychain entry present but not JSON we wrote; treating as not found");
                KeychainProbe::NotFound
            }
        },
        KeychainRead::NotFound => KeychainProbe::NotFound,
        KeychainRead::Refused => KeychainProbe::Refused,
        KeychainRead::Locked => KeychainProbe::Locked,
        KeychainRead::Unavailable => KeychainProbe::Unavailable,
    }
}

/// Write the secrets to the OS keychain. An existing item this build cannot
/// update (a stale one from a differently signed build) is deleted and the
/// write retried, so the new item belongs to this binary. A locked keychain
/// fails at once: deleting would only lose the saved sign-in.
fn keychain_store(registry_url: &str, blob: &OwnedKeychainBlob) -> Result<KeychainWrite> {
    let Some(kc) = keychain_for(registry_url) else {
        return Ok(KeychainWrite::Unavailable);
    };
    let json = serde_json::to_string(blob).context("failed to serialize keychain blob")?;
    match kc.write(registry_url, &json) {
        KeychainWrite::Refused => {}
        other => return Ok(other),
    }
    kc.delete(registry_url);
    Ok(kc.write(registry_url, &json))
}

/// Whether the saved sign-in can be read right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainAccess {
    Readable,
    /// The item exists but this build may not read it.
    Refused,
    /// The login keychain is locked.
    Locked,
    /// The keychain has no item and there is no secrets file either.
    Missing,
}

/// A fresh, no-UI probe of the keychain item for `registry_url` (not the
/// cached result), with `root` the data folder holding the secrets file.
/// For `scenery doctor` and `auth logout`.
pub fn probe_keychain_access(root: &std::path::Path, registry_url: &str) -> KeychainAccess {
    match keychain_get(registry_url) {
        KeychainProbe::Refused => KeychainAccess::Refused,
        KeychainProbe::Locked => KeychainAccess::Locked,
        KeychainProbe::NotFound
            if matches!(
                secret_file::read(root, &token_secret_name(registry_url)),
                Ok(None)
            ) =>
        {
            KeychainAccess::Missing
        }
        _ => KeychainAccess::Readable,
    }
}

/// Secrets-store file name for a registry's tokens. Hashed, so any URL makes
/// a safe file name.
fn token_secret_name(registry_url: &str) -> String {
    let digest = hex::encode(Sha256::digest(registry_url.as_bytes()));
    format!("token-{}.json", &digest[..32])
}

// ── In-process secrets memo ──────────────────────────────────────────────────
//
// The daemon reads its token every minute (refresh check, gateway token
// handle) and on every sync tick; on macOS each read was a Keychain query.
// The secrets are remembered per (state db, registry) together with the
// `auth_tokens.saved_at` the row had when they were read: every save
// (`save_tokens`, from this process or another one, e.g. `scenery auth pair`)
// rewrites `saved_at`, and a logout deletes the row. A save from this process
// also drops the memo directly, and an entry is trusted for at most
// SECRETS_MEMO_TTL, so a missed change heals by itself.

const SECRETS_MEMO_TTL: std::time::Duration = std::time::Duration::from_secs(600);

struct MemoEntry {
    saved_at: String,
    read_at: std::time::Instant,
    blob: OwnedKeychainBlob,
}

type SecretsMemo = std::sync::Mutex<std::collections::HashMap<(String, String), MemoEntry>>;

fn secrets_memo() -> &'static SecretsMemo {
    static MEMO: std::sync::OnceLock<SecretsMemo> = std::sync::OnceLock::new();
    MEMO.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn memo_key(state: &AppState, registry_url: &str) -> (String, String) {
    (state.db_path.to_string(), registry_url.to_string())
}

fn forget_secrets(state: &AppState, registry_url: &str) {
    if let Ok(mut m) = secrets_memo().lock() {
        m.remove(&memo_key(state, registry_url));
    }
    forget_refusal(state, registry_url);
}

/// Registries whose keychain item this process was refused a read of, so the
/// read is not repeated (every repeat risks a prompt and a loop). Cleared by
/// a save or clear of that registry's tokens and by
/// [`forget_keychain_refusals`] (the "new sign-in" signal).
fn refusals() -> &'static std::sync::Mutex<std::collections::HashSet<(String, String)>> {
    static R: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<(String, String)>>> =
        std::sync::OnceLock::new();
    R.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn forget_refusal(state: &AppState, registry_url: &str) {
    if let Ok(mut r) = refusals().lock() {
        r.remove(&memo_key(state, registry_url));
    }
}

/// Whether this process was refused the keychain read for `registry_url`
/// (and has not been told of a new sign-in since).
pub fn keychain_access_refused(state: &AppState, registry_url: &str) -> bool {
    refusals()
        .lock()
        .map(|r| r.contains(&memo_key(state, registry_url)))
        .unwrap_or(false)
}

/// Forget every cached "keychain access refused", so the next read tries
/// once more. The daemon calls this when the app or CLI signals a new sign-in
/// (`auth/reload`).
pub fn forget_keychain_refusals() {
    if let Ok(mut r) = refusals().lock() {
        r.clear();
    }
}

/// One lock per (state db, registry), held by every read and write of that
/// registry's secrets in this process, so a read that started before a save
/// can't put the older secrets back into the memo after the save dropped it.
fn with_key_lock<T>(state: &AppState, registry_url: &str, f: impl FnOnce() -> T) -> T {
    type Locks = std::sync::Mutex<
        std::collections::HashMap<(String, String), std::sync::Arc<std::sync::Mutex<()>>>,
    >;
    static LOCKS: std::sync::OnceLock<Locks> = std::sync::OnceLock::new();
    let key = {
        let mut m = LOCKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        m.entry(memo_key(state, registry_url)).or_default().clone()
    };
    let _guard = key.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// [`secrets_get`], answered from the memo while the row's `saved_at` is the
/// one the secrets were read under (and the entry is fresh).
fn secrets_get_memo(
    state: &AppState,
    registry_url: &str,
    saved_at: Option<&str>,
) -> Result<Option<OwnedKeychainBlob>> {
    with_key_lock(state, registry_url, || {
        let Some(saved_at) = saved_at else {
            return secrets_get_locked(state, registry_url);
        };
        let key = memo_key(state, registry_url);
        if let Ok(m) = secrets_memo().lock() {
            if let Some(e) = m.get(&key) {
                if e.saved_at == saved_at && e.read_at.elapsed() < SECRETS_MEMO_TTL {
                    return Ok(Some(e.blob.clone()));
                }
            }
        }
        let fresh = secrets_get_locked(state, registry_url)?;
        if let Ok(mut m) = secrets_memo().lock() {
            match &fresh {
                Some(blob) => {
                    m.insert(
                        key,
                        MemoEntry {
                            saved_at: saved_at.to_string(),
                            read_at: std::time::Instant::now(),
                            blob: blob.clone(),
                        },
                    );
                }
                None => {
                    m.remove(&key);
                }
            }
        }
        Ok(fresh)
    })
}

/// A registry's secrets: the keychain (unless a refusal is remembered) and
/// the secrets file. A keychain item that is unreadable (refused or locked)
/// loses to the file. When both a readable item and a file exist, the newer
/// `saved_at` wins and the two are reconciled. With nothing in the file, a
/// refusal is an error ([`KeychainAccessRefused`], remembered for the
/// process so it is not retried, one WARN) and a locked keychain is an error
/// ([`KeychainLocked`], not remembered).
#[cfg(test)]
fn secrets_get(state: &AppState, registry_url: &str) -> Result<Option<OwnedKeychainBlob>> {
    with_key_lock(state, registry_url, || {
        secrets_get_locked(state, registry_url)
    })
}

/// [`secrets_get`]; the caller holds the key lock.
fn secrets_get_locked(state: &AppState, registry_url: &str) -> Result<Option<OwnedKeychainBlob>> {
    let key = memo_key(state, registry_url);
    let already_refused = refusals().lock().map(|r| r.contains(&key)).unwrap_or(false);
    let mut refused = already_refused;
    let mut locked = false;
    let mut from_keychain = None;
    if !already_refused {
        match keychain_get(registry_url) {
            KeychainProbe::Found(blob) => from_keychain = Some(blob),
            KeychainProbe::Refused => {
                refused = true;
                let first = refusals()
                    .lock()
                    .map(|mut r| r.insert(key))
                    .unwrap_or(false);
                if first {
                    warn!(
                        registry_url,
                        "the saved sign-in in the keychain can't be read without a prompt; \
                         treating this Mac as signed out until you sign in again"
                    );
                }
            }
            KeychainProbe::Locked => locked = true,
            KeychainProbe::NotFound | KeychainProbe::Unavailable => {}
        }
    }
    let root = state.root_dir.as_std_path();
    let name = token_secret_name(registry_url);
    let from_file: Option<OwnedKeychainBlob> = match secret_file::read(root, &name)
        .context("failed to read auth tokens from the secrets store")?
    {
        Some(j) => Some(serde_json::from_str(&j).context("auth tokens file is not valid JSON")?),
        None => None,
    };
    match (from_keychain, from_file) {
        (Some(kc), Some(file)) if file.saved_at > kc.saved_at => {
            // The keychain is readable, so it is the store: move the newer
            // copy into it and drop the file once that is verified.
            reconcile_into_keychain(state, registry_url, &file);
            Ok(Some(file))
        }
        (Some(kc), Some(_)) => {
            let _ = secret_file::remove(root, &name);
            Ok(Some(kc))
        }
        (Some(blob), None) | (None, Some(blob)) => Ok(Some(blob)),
        (None, None) if refused => Err(KeychainAccessRefused.into()),
        (None, None) if locked => Err(KeychainLocked.into()),
        (None, None) => Ok(None),
    }
}

/// Put `newer` (read from the secrets file) into the keychain and remove
/// the file, only once a read shows the keychain holds exactly that copy.
/// Otherwise both stay, and the newer keeps winning on every read.
fn reconcile_into_keychain(state: &AppState, registry_url: &str, newer: &OwnedKeychainBlob) {
    let Some(kc) = keychain_for(registry_url) else {
        return;
    };
    let Ok(json) = serde_json::to_string(newer) else {
        return;
    };
    if kc.write(registry_url, &json) != KeychainWrite::Stored {
        return;
    }
    let verified = matches!(
        keychain_get(registry_url),
        KeychainProbe::Found(b) if b.saved_at == newer.saved_at
            && b.access_token == newer.access_token
            && b.refresh_token == newer.refresh_token
    );
    if verified {
        let _ = secret_file::remove(
            state.root_dir.as_std_path(),
            &token_secret_name(registry_url),
        );
    }
}

/// Put the secrets in their store: the keychain, or the secrets file when
/// there is no usable keychain (or, on Windows, the sign-in is too large for
/// Credential Manager). On macOS and Windows a keychain that refuses (after
/// one delete-and-retry) or is locked (Windows: any Credential Manager
/// failure) fails with [`KeychainSaveFailed`] and nothing is written to the
/// file (a stale keychain item could otherwise shadow it). The caller holds
/// the key lock.
fn store_secrets(state: &AppState, registry_url: &str, blob: &OwnedKeychainBlob) -> Result<()> {
    let root = state.root_dir.as_std_path();
    let name = token_secret_name(registry_url);
    match keychain_store(registry_url, blob)? {
        KeychainWrite::Stored => {
            // A file copy from a time the keychain was unusable is now
            // stale. If this remove fails, `saved_at` still makes the
            // keychain copy win and the next read removes the file.
            let _ = secret_file::remove(root, &name);
            Ok(())
        }
        KeychainWrite::Refused | KeychainWrite::Locked
            if cfg!(any(target_os = "macos", target_os = "windows")) =>
        {
            Err(KeychainSaveFailed.into())
        }
        KeychainWrite::TooLarge => {
            // File first: an older keychain copy is only deleted once the
            // new sign-in is safely in the file. If the delete fails, the
            // file's newer `saved_at` wins over that copy on every read.
            let json = serde_json::to_string(blob).context("failed to serialize auth tokens")?;
            secret_file::write(root, &name, &json)
                .context("failed to write auth tokens to the secrets store")?;
            if let Some(kc) = keychain_for(registry_url) {
                kc.delete(registry_url);
            }
            warn!(
                "sign-in too large for Credential Manager; stored in the owner-only secrets folder"
            );
            Ok(())
        }
        _ => {
            // An older keychain copy loses to the file's newer `saved_at`.
            let json = serde_json::to_string(blob).context("failed to serialize auth tokens")?;
            secret_file::write(root, &name, &json)
                .context("failed to write auth tokens to the secrets store")
        }
    }
}

/// Called after the saved sign-in changed (saved, cleared or revoked) in this
/// process. The daemon and CLI install the hook that tells the Mac app; with
/// none installed (tests, library use) nothing happens. The hook must not
/// fail the sign-in change it reports.
static SIGN_IN_CHANGED_HOOK: std::sync::OnceLock<fn(&AppState)> = std::sync::OnceLock::new();

/// Install the sign-in-changed hook (first install wins).
pub fn set_sign_in_changed_hook(hook: fn(&AppState)) {
    let _ = SIGN_IN_CHANGED_HOOK.set(hook);
}

pub(crate) fn sign_in_changed(state: &AppState) {
    if let Some(hook) = SIGN_IN_CHANGED_HOOK.get() {
        hook(state);
    }
}

/// Write secrets to the keychain (when available) or the secrets file, then
/// update the SQLite backoff-state row so callers can iterate. A save that
/// failed writes and changes no row.
///
/// On a successful save the backoff counters reset — the new tokens are
/// presumed good until proven otherwise.
pub fn save_tokens(
    state: &AppState,
    registry_url: &str,
    access_token: &str,
    refresh_token: &str,
) -> Result<()> {
    let blob = OwnedKeychainBlob::new(access_token, refresh_token);
    with_key_lock(state, registry_url, || {
        store_secrets(state, registry_url, &blob)?;
        forget_secrets(state, registry_url);
        Ok::<_, anyhow::Error>(())
    })?;
    // A fresh session supersedes any earlier "account revoked" or "session
    // ended" marker.
    state.delete_sync_state(USER_REVOKED_KEY)?;
    state.delete_sync_state(SESSION_ENDED_KEY)?;

    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    conn.execute(
        "INSERT INTO auth_tokens (
             registry_url, access_token, refresh_token,
             refresh_failures, next_refresh_attempt_at, last_refresh_status
         )
         VALUES (?1, '', '', 0, NULL, 'ok')
         ON CONFLICT(registry_url) DO UPDATE SET
             access_token = '',
             refresh_token = '',
             refresh_failures = 0,
             next_refresh_attempt_at = NULL,
             last_refresh_status = 'ok',
             saved_at = CURRENT_TIMESTAMP",
        params![registry_url],
    )
    .context("failed to save auth tokens")?;
    drop(conn);
    sign_in_changed(state);
    Ok(())
}

/// The `auth_tokens` row's `saved_at` for `registry_url`, `None` when there
/// is no row (not signed in). Every successful save moves it on.
pub fn sign_in_saved_at(state: &AppState, registry_url: &str) -> Result<Option<String>> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    conn.query_row(
        "SELECT saved_at FROM auth_tokens WHERE registry_url = ?1",
        [registry_url],
        |r| r.get(0),
    )
    .optional()
    .context("failed to read auth_tokens")
}

/// The `last_refresh_status` of a refresh the server rejected.
pub const REFRESH_STATUS_REJECTED: &str = "auth_failed";

/// Record a refresh attempt's outcome on the auth_tokens row. Used by the
/// daemon refresh loop to drive backoff.
///
/// `refresh_failures` counts consecutive SERVER REJECTIONS only (status
/// [`REFRESH_STATUS_REJECTED`]): a rejection adds one to a running streak
/// (`last_refresh_status` already `auth_failed`) or starts a new one at 1.
/// Any other failure (no network, 5xx, a bad body) leaves the counter alone
/// and, during a streak, keeps `auth_failed` as the status, so being offline
/// neither ends a session nor hides one the server already rejected. A row
/// counted by an older runner (network failures included) restarts at 1 on
/// its first rejection, since its status is not `auth_failed`. No schema
/// change: the same three columns.
pub fn record_refresh_failure(
    state: &AppState,
    registry_url: &str,
    status: &str,
    next_attempt_at: Option<i64>,
) -> Result<()> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    conn.execute(
        "UPDATE auth_tokens
         SET refresh_failures = CASE
                 WHEN ?2 <> ?4 THEN refresh_failures
                 WHEN last_refresh_status = ?4 THEN refresh_failures + 1
                 ELSE 1 END,
             next_refresh_attempt_at = ?1,
             last_refresh_status = CASE
                 WHEN ?2 <> ?4 AND last_refresh_status = ?4 THEN last_refresh_status
                 ELSE ?2 END
         WHERE registry_url = ?3",
        params![
            next_attempt_at,
            status,
            registry_url,
            REFRESH_STATUS_REJECTED
        ],
    )
    .context("failed to record refresh failure")?;
    Ok(())
}

/// Row shape returned by the SQLite half of `load_tokens`.
/// `(legacy access_token, legacy refresh_token, refresh_failures,
///   next_refresh_attempt_at, last_refresh_status)`. The token columns are
/// empty except on a database `move_legacy_secrets` hasn't processed yet.
type SqliteAuthRow = (
    String,
    String,
    u32,
    Option<i64>,
    Option<String>,
    Option<String>,
);

/// Load tokens for a single registry: secrets from the keychain or secrets
/// file, backoff state from SQLite. A keychain item this build may not read
/// counts as not signed in (`Ok(None)`, logged once per process); callers
/// that must tell that apart use [`load_tokens_strict`].
pub fn load_tokens(state: &AppState, registry_url: &str) -> Result<Option<StoredTokens>> {
    match load_tokens_strict(state, registry_url) {
        Err(e) if is_keychain_refused(&e) || is_keychain_locked(&e) => Ok(None),
        other => other,
    }
}

/// [`load_tokens`], but a refused or locked keychain read is an `Err` that
/// [`is_keychain_refused`] / [`is_keychain_locked`] recognises.
pub fn load_tokens_strict(state: &AppState, registry_url: &str) -> Result<Option<StoredTokens>> {
    let out = load_tokens_inner(state, registry_url);
    match &out {
        Ok(Some(_)) => note_sign_in_outcome(registry_url, Some("ok")),
        Err(e) if is_keychain_refused(e) => note_sign_in_outcome(registry_url, Some("unreadable")),
        Err(e) if is_keychain_locked(e) => note_sign_in_outcome(registry_url, Some("locked")),
        // `Ok(None)` is noted where it is known (no row, or no secret).
        _ => {}
    }
    out
}

/// The latest outcome each registry's sign-in load had in this process:
/// `ok`, `unreadable` (keychain refused), `locked` or `missing` (a row with no
/// secret). A registry with no row has no entry. Recorded by the one token
/// loader, so reading it costs nothing; the daemon feeds it to the change
/// notification so ok to locked (and back) reaches the Mac app.
static SIGN_IN_OUTCOMES: std::sync::Mutex<std::collections::BTreeMap<String, &'static str>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn note_sign_in_outcome(registry_url: &str, what: Option<&'static str>) {
    let mut m = SIGN_IN_OUTCOMES.lock().unwrap_or_else(|e| e.into_inner());
    match what {
        Some(w) => m.insert(registry_url.to_string(), w),
        None => m.remove(registry_url),
    };
}

/// The recorded sign-in outcomes, one `(registry, outcome)` per registry.
pub fn observed_sign_in_outcomes() -> Vec<(String, String)> {
    SIGN_IN_OUTCOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(r, w)| (r.clone(), (*w).to_string()))
        .collect()
}

fn load_tokens_inner(state: &AppState, registry_url: &str) -> Result<Option<StoredTokens>> {
    let conn = crate::db_pass::open(&state.db_path).context("failed to open state DB")?;
    let row_query = |with_saved_at: bool| {
        let sql = format!(
            "SELECT access_token, refresh_token,
                    COALESCE(refresh_failures, 0),
                    next_refresh_attempt_at,
                    last_refresh_status,
                    {}
             FROM auth_tokens WHERE registry_url = ?1",
            if with_saved_at { "saved_at" } else { "NULL" }
        );
        conn.query_row(&sql, [registry_url], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get::<_, i64>(2)? as u32,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .optional()
    };
    // A table without `saved_at` (never created by this schema, but cheap to
    // tolerate) just bypasses the memo instead of losing the token.
    let sqlite_row: Option<SqliteAuthRow> = match row_query(true) {
        Ok(r) => r,
        Err(_) => row_query(false)?,
    };
    drop(conn);
    // The row is the sign-in: without it nothing the keychain or the file
    // still holds counts (a sign-out whose keychain delete failed, say).
    if sqlite_row.is_none() {
        note_sign_in_outcome(registry_url, None);
        return Ok(None);
    }

    let saved_at = sqlite_row.as_ref().and_then(|r| r.5.clone());
    let legacy = |row: &Option<SqliteAuthRow>| match row {
        Some(r) if !r.0.is_empty() && !r.1.is_empty() => Some((r.0.clone(), r.1.clone())),
        _ => None,
    };
    let secrets = match secrets_get_memo(state, registry_url, saved_at.as_deref()) {
        Ok(s) => s,
        // Tokens an older build left in state.db (not moved yet because the
        // keychain would not take them) still count.
        Err(e)
            if (is_keychain_refused(&e) || is_keychain_locked(&e))
                && legacy(&sqlite_row).is_some() =>
        {
            None
        }
        Err(e) => return Err(e),
    };
    let (access_token, refresh_token) = match secrets {
        Some(blob) => (blob.access_token, blob.refresh_token),
        // Not moved out of state.db yet (the move retries on every start).
        None => match &sqlite_row {
            Some(row) if !row.0.is_empty() && !row.1.is_empty() => (row.0.clone(), row.1.clone()),
            _ => {
                note_sign_in_outcome(registry_url, Some("missing"));
                return Ok(None);
            }
        },
    };

    let meta = sqlite_row.unwrap_or((String::new(), String::new(), 0, None, None, None));
    Ok(Some(StoredTokens {
        access_token,
        refresh_token,
        registry_url: registry_url.to_string(),
        refresh_failures: meta.2,
        next_refresh_attempt_at: meta.3,
        last_refresh_status: meta.4,
    }))
}

#[cfg(test)]
thread_local! {
    /// "Could not move the sign-in" warnings this thread emitted. A test seam:
    /// a scoped tracing subscriber misses events when another test registered
    /// the call site first, so tests count here instead.
    static UNMOVED_WARNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Move every secret older builds kept in `state.db` out of it: auth tokens
/// to the keychain or secrets file, the H3 local key to the secrets file.
/// Then blank the columns and VACUUM, so no copy survives on a free page —
/// every token refresh used to rewrite the row and leave the previous tokens
/// behind. Idempotent; `AppState::bootstrap_in` runs it until it returns
/// `Ok(true)` once. `Ok(false)`: a sign-in could not be moved yet (the
/// keychain refused it or is locked); its columns stay, it is retried at the
/// next bootstrap, and that is logged at most once per process.
pub fn move_legacy_secrets(state: &AppState) -> Result<bool> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    let mut stmt = conn.prepare(
        "SELECT registry_url, access_token, refresh_token FROM auth_tokens
         WHERE access_token != '' AND refresh_token != ''",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);

    // A row's legacy columns are blanked only once its tokens are verifiably
    // saved in the secrets store; otherwise they stay for the next start.
    let mut unsaved = 0usize;
    for (registry_url, access_token, refresh_token) in rows {
        // The columns stay the copy until a save works.
        let saved = with_key_lock(state, &registry_url, || {
            let store = || {
                let blob = OwnedKeychainBlob::new(&access_token, &refresh_token);
                let ok = store_secrets(state, &registry_url, &blob).is_ok();
                if ok {
                    forget_secrets(state, &registry_url);
                }
                ok
            };
            match secrets_get_locked(state, &registry_url) {
                Ok(Some(_)) => Ok(true),
                // Nothing stored, or an item this build can't read (a stale
                // one that the store deletes and replaces).
                Ok(None) => Ok(store()),
                Err(e) if is_keychain_refused(&e) => Ok(store()),
                // Locked: nothing to try until it is unlocked.
                Err(e) if is_keychain_locked(&e) => Ok(false),
                Err(e) => Err(e),
            }
        })?;
        if saved {
            conn.execute(
                "UPDATE auth_tokens SET access_token = '', refresh_token = ''
                 WHERE registry_url = ?1",
                params![registry_url],
            )
            .context("failed to blank legacy token columns")?;
            info!(registry_url, "moved auth tokens out of state.db");
        } else {
            unsaved += 1;
        }
    }
    state.move_legacy_local_mcp_key()?;
    if unsaved > 0 {
        // Every bootstrap (each short CLI command too) gets here while the
        // keychain refuses or is locked: say it once per process.
        static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
            std::sync::OnceLock::new();
        let first = WARNED
            .get_or_init(Default::default)
            .lock()
            .map(|mut w| w.insert(state.db_path.to_string()))
            .unwrap_or(false);
        if first {
            #[cfg(test)]
            UNMOVED_WARNS.with(|c| c.set(c.get() + 1));
            warn!(
                unsaved,
                "could not move the saved sign-in out of state.db yet (the keychain refused \
                 it or is locked); will retry on next start"
            );
        }
        return Ok(false);
    }
    conn.execute_batch("VACUUM")
        .context("failed to vacuum state.db")?;
    Ok(true)
}

/// Load all stored token rows. Used by the daemon refresh loop to check
/// every registry for near-expiry tokens. Walks the SQLite backoff-state
/// table and resolves each row's secrets via `load_tokens`.
pub fn load_all_tokens(state: &AppState) -> Result<Vec<StoredTokens>> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    let mut stmt = conn
        .prepare("SELECT registry_url FROM auth_tokens")
        .context("failed to prepare load_all_tokens query")?;
    let urls: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .context("failed to query auth_tokens")?
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("failed to collect auth_token rows")?;
    drop(stmt);
    drop(conn);

    let mut tokens = Vec::new();
    for url in urls {
        if let Some(t) = load_tokens(state, &url)? {
            tokens.push(t);
        }
    }
    Ok(tokens)
}

/// Clear tokens for a single registry: the keychain entry, the secrets file
/// and the SQLite row. Strict (for sign-out): the keychain delete is
/// verified first and nothing is cleared when it did not work: a locked
/// keychain is [`KeychainLocked`], an item still readable is an error. A
/// deliberate sign-out, so it also clears [`SESSION_ENDED_KEY`].
pub fn clear_tokens(state: &AppState, registry_url: &str) -> Result<()> {
    with_key_lock(state, registry_url, || {
        let deleted = delete_keychain_item(registry_url);
        // macOS: a locked keychain clears nothing (sign out again once it is
        // unlocked). Windows: the file copy goes even when the Credential
        // Manager delete could not be verified, so sign-out clears every
        // place it can; the error is still returned.
        if deleted.is_err() && !cfg!(target_os = "windows") {
            return deleted;
        }
        forget_secrets(state, registry_url);
        secret_file::remove(
            state.root_dir.as_std_path(),
            &token_secret_name(registry_url),
        )
        .context("failed to delete auth tokens from the secrets store")?;
        deleted
    })?;
    forget_session_ended(state)?;
    delete_sign_in_row(state, registry_url)
}

/// Drop the [`SESSION_ENDED_KEY`] marker: the user signed out on purpose.
pub fn forget_session_ended(state: &AppState) -> Result<()> {
    state.delete_sync_state(SESSION_ENDED_KEY)
}

/// [`clear_tokens`] that always deletes the `auth_tokens` row (which is the
/// sign-in: nothing loads without it). The keychain and file deletes are
/// best effort; their failure is logged and ignored. For revocation and for
/// cleaning up after a sign-in that stopped working, never for a deliberate
/// sign-out: it sets [`SESSION_ENDED_KEY`] first (best effort), so the Mac
/// app asks the user to sign in again. `Err` only when the row itself could
/// not be deleted.
pub fn clear_tokens_best_effort(state: &AppState, registry_url: &str) -> Result<()> {
    // Before the row goes, so nothing ever reads "no row, no marker" (a
    // deliberate sign-out) in between.
    if let Err(e) = state.set_sync_state(SESSION_ENDED_KEY, registry_url) {
        warn!(registry_url, error = %e, "could not record that the sign-in ended");
    }
    with_key_lock(state, registry_url, || {
        if let Err(e) = delete_keychain_item(registry_url) {
            warn!(registry_url, error = %e, "could not delete the saved sign-in from the keychain");
        }
        forget_secrets(state, registry_url);
        if let Err(e) = secret_file::remove(
            state.root_dir.as_std_path(),
            &token_secret_name(registry_url),
        ) {
            warn!(registry_url, error = %e, "could not delete the saved sign-in file");
        }
    });
    delete_sign_in_row(state, registry_url)
}

/// Delete the keychain item and check it is gone.
fn delete_keychain_item(registry_url: &str) -> Result<()> {
    let Some(kc) = keychain_for(registry_url) else {
        return Ok(());
    };
    kc.delete(registry_url);
    match kc.read(registry_url) {
        KeychainRead::NotFound | KeychainRead::Unavailable => Ok(()),
        // An item this build may not read and could not delete stays. It
        // cannot bring the sign-in back: loading requires the `auth_tokens`
        // row, and the next sign-in deletes and replaces the item.
        KeychainRead::Refused => Ok(()),
        KeychainRead::Locked => Err(KeychainLocked.into()),
        KeychainRead::Found(_) => {
            anyhow::bail!("could not delete the saved sign-in from the keychain")
        }
    }
}

fn delete_sign_in_row(state: &AppState, registry_url: &str) -> Result<()> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    // Zero the deleted row's bytes instead of leaving them on a free page.
    conn.execute_batch("PRAGMA secure_delete = ON;")
        .context("failed to enable secure_delete")?;
    conn.execute(
        "DELETE FROM auth_tokens WHERE registry_url = ?1",
        [registry_url],
    )
    .context("failed to clear auth tokens")?;
    drop(conn);
    sign_in_changed(state);
    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use camino::Utf8PathBuf;
    use mockito::Server;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> Utf8PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before unix epoch")
            .as_nanos();
        Utf8PathBuf::from_path_buf(
            std::env::temp_dir().join(format!("vh-auth-tests-{label}-{nanos}")),
        )
        .expect("temp path should be utf-8")
    }

    /// Build a minimal JWT with a given `exp` claim (no signature — for testing only).
    fn make_jwt_with_exp(exp: u64) -> String {
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
        let payload =
            URL_SAFE_NO_PAD.encode(format!("{{\"sub\":\"u1\",\"exp\":{exp}}}").as_bytes());
        // Signature segment is arbitrary — we don't validate it.
        format!("{header}.{payload}.fakesig")
    }

    // ── RFC 7636 test vector ──────────────────────────────────────────────────

    /// RFC 7636 Appendix B test vector.
    ///
    /// verifier:  dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
    /// challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
    #[test]
    fn code_challenge_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        let computed = derive_code_challenge(verifier);
        assert_eq!(
            computed, expected_challenge,
            "code_challenge derivation must match RFC 7636 Appendix B test vector"
        );
    }

    // ── needs_refresh tests ───────────────────────────────────────────────────

    #[test]
    fn needs_refresh_returns_true_within_5_min_of_expiry() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        // Expires in 4 minutes 59 seconds — should trigger refresh.
        let exp = now + 299;
        let token = make_jwt_with_exp(exp);
        assert!(
            AuthClient::needs_refresh(&token),
            "token expiring in <300s should need refresh"
        );
    }

    #[test]
    fn needs_refresh_returns_false_when_expiry_is_far() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        // Expires in 10 minutes — should NOT trigger refresh.
        let exp = now + 600;
        let token = make_jwt_with_exp(exp);
        assert!(
            !AuthClient::needs_refresh(&token),
            "token expiring in >300s should not need refresh"
        );
    }

    #[test]
    fn needs_refresh_returns_true_for_already_expired() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        let exp = now.saturating_sub(60);
        let token = make_jwt_with_exp(exp);
        assert!(
            AuthClient::needs_refresh(&token),
            "already-expired token should need refresh"
        );
    }

    #[test]
    fn needs_refresh_returns_true_for_malformed_jwt() {
        assert!(
            AuthClient::needs_refresh("not.a.jwt"),
            "malformed JWT should conservatively need refresh"
        );
        assert!(
            AuthClient::needs_refresh(""),
            "empty string should conservatively need refresh"
        );
        assert!(
            AuthClient::needs_refresh("only-one-segment"),
            "single-segment token should conservatively need refresh"
        );
    }

    #[test]
    fn decode_jwt_sub_returns_sub_claim() {
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
        let payload = URL_SAFE_NO_PAD.encode(b"{\"sub\":\"user-123\",\"exp\":9999999999}");
        let token = format!("{header}.{payload}.fakesig");
        assert_eq!(decode_jwt_sub(&token), Some("user-123".to_string()));
    }

    #[test]
    fn decode_jwt_sub_returns_none_for_malformed_or_missing() {
        assert_eq!(decode_jwt_sub("not.a.jwt"), None);
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\"}");
        let payload = URL_SAFE_NO_PAD.encode(b"{\"exp\":1}");
        let token = format!("{header}.{payload}.fakesig");
        assert_eq!(decode_jwt_sub(&token), None, "payload has no sub claim");
    }

    #[test]
    fn needs_refresh_returns_true_for_missing_exp_claim() {
        // Payload has no `exp` field.
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\"}");
        let payload = URL_SAFE_NO_PAD.encode(b"{\"sub\":\"u1\"}");
        let token = format!("{header}.{payload}.fakesig");
        assert!(
            AuthClient::needs_refresh(&token),
            "JWT without exp claim should conservatively need refresh"
        );
    }

    // ── exchange_oauth_code tests ─────────────────────────────────────────────

    #[test]
    fn exchange_oauth_code_posts_form_to_cli_token_endpoint() {
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/auth/cli/token")
            .match_header(
                "content-type",
                mockito::Matcher::Regex("application/x-www-form-urlencoded".to_string()),
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"access_token":"new_acc","refresh_token":"new_ref","token_type":"bearer"}"#,
            )
            .create();

        let client = AuthClient::new(server.url());
        let resp = client
            .exchange_oauth_code("test-code", "test-verifier")
            .expect("exchange should succeed");
        assert_eq!(resp.access_token, "new_acc");
        assert_eq!(resp.refresh_token, "new_ref");
        mock.assert();
    }

    #[test]
    fn exchange_oauth_code_fails_on_non_200() {
        let mut server = Server::new();
        let _mock = server
            .mock("POST", "/portal/auth/cli/token")
            .with_status(400)
            .with_body(r#"{"error":"invalid_grant"}"#)
            .create();

        let client = AuthClient::new(server.url());
        let result = client.exchange_oauth_code("bad-code", "verifier");
        assert!(result.is_err(), "non-200 response should return Err");
    }

    // ── initiate_oauth_flow_with_redirect tests ───────────────────────────────

    #[test]
    fn initiate_oauth_flow_with_redirect_builds_correct_url() {
        let client = AuthClient::new("https://app.scenery.dev");
        let redirect = "http://127.0.0.1:39127/oauth/cli/callback";
        let init = client
            .initiate_oauth_flow_with_redirect(redirect)
            .expect("should initiate");

        assert!(
            init.auth_url.contains("/portal/auth/cli/authorize"),
            "URL must target /portal/auth/cli/authorize: {}",
            init.auth_url
        );
        assert!(
            init.auth_url.contains("code_challenge_method=S256"),
            "URL must include S256 method: {}",
            init.auth_url
        );
        assert!(
            init.auth_url.contains(&init.state),
            "URL must include state parameter"
        );
        assert!(
            init.auth_url.contains(&init.code_challenge),
            "URL must include code_challenge"
        );
        // code_verifier must not appear in the URL (only challenge goes to server).
        assert!(
            !init.auth_url.contains(&init.code_verifier),
            "URL must NOT expose code_verifier"
        );
    }

    #[test]
    fn code_verifier_and_challenge_are_correct_length() {
        let client = AuthClient::new("https://app.scenery.dev");
        let init = client
            .initiate_oauth_flow_with_redirect("http://127.0.0.1:39127/oauth/cli/callback")
            .expect("should initiate");
        // base64url-no-padding of 32 bytes = 43 chars.
        assert_eq!(
            init.code_verifier.len(),
            43,
            "code_verifier must be 43 chars"
        );
        assert_eq!(
            init.code_challenge.len(),
            43,
            "code_challenge must be 43 chars"
        );
    }

    #[test]
    fn code_challenge_is_sha256_of_verifier() {
        let client = AuthClient::new("https://app.scenery.dev");
        let init = client
            .initiate_oauth_flow_with_redirect("http://127.0.0.1:39127/oauth/cli/callback")
            .expect("should initiate");
        let expected = derive_code_challenge(&init.code_verifier);
        assert_eq!(
            init.code_challenge, expected,
            "code_challenge must equal derive_code_challenge(code_verifier)"
        );
    }

    // ── Legacy initiate_oauth_flow tests ─────────────────────────────────────

    #[test]
    fn oauth_initiation_produces_auth_url_with_state() {
        let client = AuthClient::new("https://app.scenery.dev");
        let init = client.initiate_oauth_flow().expect("should initiate");
        assert!(
            init.auth_url.contains("authorize"),
            "auth_url should contain 'authorize': {}",
            init.auth_url
        );
        assert!(
            init.auth_url.contains(&init.state),
            "auth_url should contain the state parameter"
        );
        assert!(
            !init.code_verifier.is_empty(),
            "code_verifier should not be empty"
        );
    }

    // ── Refresh + me tests ────────────────────────────────────────────────────

    #[test]
    fn refresh_returns_new_tokens() {
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/auth/refresh")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"access_token":"new_acc","refresh_token":"new_ref","token_type":"bearer"}"#,
            )
            .create();

        let client = AuthClient::new(server.url());
        let resp = client.refresh("old_ref").expect("refresh should succeed");
        assert_eq!(resp.access_token, "new_acc");
        mock.assert();
    }

    #[test]
    fn me_returns_user_info() {
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/portal/auth/me")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"id":"u1","email":"test@example.com","display_name":"Test User"}"#)
            .create();

        let client = AuthClient::new(server.url());
        let info = client.me("tok123").expect("me should succeed");
        assert_eq!(info.email, "test@example.com");
        mock.assert();
    }

    // ── Token storage tests ───────────────────────────────────────────────────
    //
    // These tests run with SCENERY_DISABLE_KEYCHAIN=1 so they exercise the
    // SQLite fallback path without touching the real macOS Keychain.
    //
    // `load_tokens` calls `keychain_get` unconditionally on *every* call —
    // not just when a caller happens to have saved something — so this is
    // not an opt-in nicety: any test anywhere in this crate's test binary
    // that reaches `load_tokens`/`save_tokens`/`clear_tokens` touches the
    // real OS keychain unless the flag is set first. A past incident (a
    // keychain access popup firing on a developer's actual Mac during `cargo
    // test`) showed that per-test opt-in guards are not sufficient — it's
    // too easy to add a new test that forgets one. `disable_real_keychain_for_tests`
    // below is the actual backstop: it runs once, automatically, before any
    // `#[test]` in this binary even starts, via `ctor`. The per-test
    // `KeychainOff` guard below is kept for local clarity/documentation at
    // each call site and because it's still useful for the mutex-serialized
    // "concurrent set/clear" story if `ctor` is ever dropped, but the ctor
    // function is what actually provides the guarantee.
    #[ctor::ctor]
    fn disable_real_keychain_for_tests() {
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    }

    /// Regression guard for the safety net itself: if `#[ctor]` support
    /// ever breaks (stripped by a linker config, crate removed, etc.) this
    /// fails loudly instead of silently letting every other test fall back
    /// to touching the real keychain.
    #[test]
    fn real_keychain_is_disabled_for_this_test_binary() {
        assert_eq!(
            std::env::var("SCENERY_DISABLE_KEYCHAIN").as_deref(),
            Ok("1"),
            "disable_real_keychain_for_tests' #[ctor] must run before any test in this binary"
        );
    }

    /// RAII guard that (re-)asserts `SCENERY_DISABLE_KEYCHAIN=1` for the
    /// duration of a test. Holds a global mutex so concurrent tests can't
    /// interleave their set/clear of the process-global env var.
    ///
    /// Drop deliberately re-sets the flag rather than removing it:
    /// `disable_real_keychain_for_tests` above sets it once for the whole
    /// process and nothing in this binary should ever be allowed to turn it
    /// back off, even transiently, while other threads may be mid-test.
    struct KeychainOff {
        _g: std::sync::MutexGuard<'static, ()>,
    }
    static KEYCHAIN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    impl KeychainOff {
        fn enable() -> Self {
            let _g = KEYCHAIN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
            KeychainOff { _g }
        }
    }
    impl Drop for KeychainOff {
        fn drop(&mut self) {
            std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
        }
    }

    #[test]
    fn revoke_posts_the_refresh_token_and_scope() {
        let mut server = Server::new();
        let m = server
            .mock("POST", "/portal/auth/revoke")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "refresh_token": "rt-1",
                "scope": "family"
            })))
            .with_status(200)
            .with_body(r#"{"revoked":true,"families_revoked":1,"device_id":null}"#)
            .create();
        AuthClient::new(server.url())
            .revoke("rt-1", "family")
            .unwrap();
        m.assert();
    }

    #[test]
    fn deprovision_device_posts_with_bearer_and_reports_failure() {
        let mut server = Server::new();
        let ok = server
            .mock("POST", "/api/devices/dev-1/deprovision")
            .match_header("authorization", "Bearer acc-1")
            .with_status(200)
            .with_body("{}")
            .create();
        let client = AuthClient::new(server.url());
        client.deprovision_device("acc-1", "dev-1").unwrap();
        ok.assert();

        server
            .mock("POST", "/api/devices/dev-2/deprovision")
            .with_status(404)
            .create();
        assert!(client.deprovision_device("acc-1", "dev-2").is_err());
    }

    #[test]
    fn save_and_load_tokens_roundtrip() {
        let _guard = KeychainOff::enable();
        let root = temp_root("token-roundtrip");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(&state, "http://localhost:8000", "acc", "ref").expect("save tokens");
        let loaded = load_tokens(&state, "http://localhost:8000")
            .expect("load tokens")
            .expect("tokens should exist");
        assert_eq!(loaded.access_token, "acc");
        assert_eq!(loaded.refresh_token, "ref");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn user_info_parses_org_fields() {
        let u: UserInfo = serde_json::from_str(
            r#"{"id":"u1","email":"a@b.c","display_name":"A","org_id":"o1","org_name":"Acme"}"#,
        )
        .unwrap();
        assert_eq!(u.org_name.as_deref(), Some("Acme"));
        // Older backends omit the org fields.
        let u: UserInfo =
            serde_json::from_str(r#"{"id":"u1","email":"a@b.c","display_name":"A"}"#).unwrap();
        assert!(u.org_id.is_none() && u.org_name.is_none());
    }

    #[test]
    fn remember_identity_round_trips_and_logout_clears_it() {
        let _guard = KeychainOff::enable();
        let root = temp_root("identity-cache");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let user = UserInfo {
            id: "u1".into(),
            email: "a@b.c".into(),
            display_name: "A".into(),
            org_id: Some("o1".into()),
            org_name: Some("Acme".into()),
        };
        remember_identity(&state, "https://r.example", &user).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&state.get_sync_state(ACCOUNT_IDENTITY_KEY).unwrap().unwrap())
                .unwrap();
        assert_eq!(v["registry_url"], "https://r.example");
        assert_eq!(v["email"], "a@b.c");
        assert_eq!(v["display_name"], "A");
        assert_eq!(v["org_name"], "Acme");
        state
            .cache_auto_manage_policy(&crate::state::AutoManagePolicy {
                auto_manage_skills: false,
                auto_submit_mcp: true,
            })
            .unwrap();
        state.clear_device_session().unwrap();
        assert_eq!(state.get_sync_state(ACCOUNT_IDENTITY_KEY).unwrap(), None);
        assert!(state.cached_auto_manage_policy().is_none());
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn forget_identity_clears_the_cached_policy_and_upload_memo() {
        let _guard = KeychainOff::enable();
        let root = temp_root("forget-policy");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        state
            .cache_auto_manage_policy(&crate::state::AutoManagePolicy {
                auto_manage_skills: false,
                auto_submit_mcp: true,
            })
            .unwrap();
        state
            .set_sync_state(crate::state::DISCOVERIES_UPLOAD_MEMO_KEY, "{}")
            .unwrap();
        assert!(state.cached_auto_manage_policy().is_some());
        forget_identity(&state).unwrap();
        assert!(state.cached_auto_manage_policy().is_none());
        assert_eq!(
            state
                .get_sync_state(crate::state::DISCOVERIES_UPLOAD_MEMO_KEY)
                .unwrap(),
            None
        );
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// After a sign-in, the identity is fetched and cached; a failed fetch
    /// leaves the cache cleared (never the previous user's), and no token is
    /// ever written into the cache.
    #[test]
    fn refresh_identity_caches_or_clears() {
        let _guard = KeychainOff::enable();
        let root = temp_root("identity-refresh");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let mut server = mockito::Server::new();
        let url = server.url();
        let ok = server
            .mock("GET", "/portal/auth/me")
            .match_header("authorization", "Bearer tok-new")
            .with_status(200)
            .with_body(r#"{"id":"u2","email":"new@b.c","display_name":"N","org_name":"Acme"}"#)
            .create();
        let old = UserInfo {
            id: "u1".into(),
            email: "old@b.c".into(),
            display_name: "O".into(),
            org_id: None,
            org_name: None,
        };
        remember_identity(&state, &url, &old).unwrap();
        save_tokens(&state, &url, "tok-new", "ref-new").unwrap();
        let user = refresh_identity(&state, &url, "tok-new").unwrap();
        ok.assert();
        assert_eq!(user.email, "new@b.c");
        let raw = state.get_sync_state(ACCOUNT_IDENTITY_KEY).unwrap().unwrap();
        assert!(
            !raw.contains("tok-new") && !raw.contains("ref-new"),
            "{raw}"
        );
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["email"], "new@b.c");
        assert_eq!(v["org_name"], "Acme");

        // A failed fetch for the next sign-in clears the old identity.
        server
            .mock("GET", "/portal/auth/me")
            .match_header("authorization", "Bearer tok-bad")
            .with_status(500)
            .create();
        save_tokens(&state, &url, "tok-bad", "ref-bad").unwrap();
        assert!(refresh_identity(&state, &url, "tok-bad").is_err());
        assert_eq!(state.get_sync_state(ACCOUNT_IDENTITY_KEY).unwrap(), None);

        // A session replaced while the fetch ran is not cached.
        assert!(refresh_identity(&state, &url, "tok-new").is_err());
        assert_eq!(state.get_sync_state(ACCOUNT_IDENTITY_KEY).unwrap(), None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn clear_tokens_removes_entry() {
        let _guard = KeychainOff::enable();
        let root = temp_root("token-clear");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(&state, "http://localhost:8000", "acc", "ref").expect("save tokens");
        clear_tokens(&state, "http://localhost:8000").expect("clear tokens");
        let loaded = load_tokens(&state, "http://localhost:8000").expect("load tokens");
        assert!(loaded.is_none(), "tokens should be cleared");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn ended(state: &AppState) -> bool {
        session_ended(&Connection::open(&state.db_path).unwrap()).unwrap()
    }

    /// A sign-in cleared by anything but a deliberate sign-out leaves the
    /// ended-session marker (naming the server); the next sign-in and a
    /// deliberate sign-out drop it. A user revoke ends the session too.
    #[test]
    fn a_session_cleared_without_sign_out_is_marked_ended() {
        let _guard = KeychainOff::enable();
        let root = temp_root("session-ended");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let url = "https://ended.example";
        assert!(!ended(&state), "never signed in is not ended");

        save_tokens(&state, url, "acc", "ref").unwrap();
        assert!(!ended(&state));
        clear_tokens_best_effort(&state, url).unwrap();
        assert_eq!(
            state.get_sync_state(SESSION_ENDED_KEY).unwrap().as_deref(),
            Some(url)
        );
        assert!(ended(&state));

        // Signing in again clears it.
        save_tokens(&state, url, "acc", "ref").unwrap();
        assert_eq!(state.get_sync_state(SESSION_ENDED_KEY).unwrap(), None);
        assert!(!ended(&state));

        // A user revoke ends the session.
        handle_user_revoked(&state, url).unwrap();
        assert!(ended(&state));

        // A deliberate sign-out with no session left drops the marker.
        forget_session_ended(&state).unwrap();
        assert!(!ended(&state));

        // A deliberate sign-out of a live session never marks it.
        save_tokens(&state, url, "acc", "ref").unwrap();
        state.set_sync_state(SESSION_ENDED_KEY, url).unwrap();
        clear_tokens(&state, url).unwrap();
        assert_eq!(state.get_sync_state(SESSION_ENDED_KEY).unwrap(), None);
        assert!(!ended(&state));

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// A refresh token the server rejected twice in a row ends the session
    /// while the row stays; one rejection, or another failure, does not. A
    /// fresh sign-in resets it.
    #[test]
    fn a_refresh_token_rejected_twice_is_an_ended_session() {
        let _guard = KeychainOff::enable();
        let root = temp_root("session-rejected");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let url = "https://rejected.example";
        save_tokens(&state, url, "acc", "ref").unwrap();
        record_refresh_failure(&state, url, "server_error", None).unwrap();
        record_refresh_failure(&state, url, "transport_error", None).unwrap();
        assert!(!ended(&state), "not an auth failure");
        save_tokens(&state, url, "acc", "ref").unwrap();
        record_refresh_failure(&state, url, "auth_failed", Some(1)).unwrap();
        assert!(!ended(&state), "one rejection");
        record_refresh_failure(&state, url, "auth_failed", Some(1)).unwrap();
        assert!(ended(&state));
        save_tokens(&state, url, "acc", "ref").unwrap();
        assert!(!ended(&state));

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn row(state: &AppState, url: &str) -> StoredTokens {
        load_tokens(state, url).unwrap().expect("row")
    }

    /// Offline never ends a session: network failures do not count towards
    /// the rejection streak, before a rejection or between two of them.
    #[test]
    fn only_consecutive_server_rejections_end_a_session() {
        let _guard = KeychainOff::enable();
        let root = temp_root("session-offline");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let url = "https://offline.example";
        save_tokens(&state, url, "acc", "ref").unwrap();

        // Many offline failures, then one rejection: one rejection.
        for _ in 0..5 {
            record_refresh_failure(&state, url, "transport_error", None).unwrap();
        }
        assert_eq!(row(&state, url).refresh_failures, 0);
        assert_eq!(row(&state, url).rejection_streak(), 0);
        assert!(!ended(&state), "offline is not ended");
        record_refresh_failure(&state, url, "auth_failed", Some(1)).unwrap();
        assert_eq!(row(&state, url).rejection_streak(), 1);
        assert!(
            !ended(&state),
            "one offline failure plus one 401 is not ended"
        );

        // An offline failure inside a streak neither breaks nor extends it.
        record_refresh_failure(&state, url, "transport_error", None).unwrap();
        record_refresh_failure(&state, url, "server_error", None).unwrap();
        assert_eq!(row(&state, url).rejection_streak(), 1);
        assert!(!ended(&state));
        record_refresh_failure(&state, url, "auth_failed", Some(1)).unwrap();
        assert_eq!(row(&state, url).rejection_streak(), 2);
        assert!(ended(&state), "two server rejections in a row");

        // A row an older runner counted (network failures included) restarts
        // at 1 on its first rejection.
        save_tokens(&state, url, "acc", "ref").unwrap();
        Connection::open(&state.db_path)
            .unwrap()
            .execute(
                "UPDATE auth_tokens SET refresh_failures = 7, \
                 last_refresh_status = 'transport_error'",
                [],
            )
            .unwrap();
        assert_eq!(row(&state, url).rejection_streak(), 0);
        record_refresh_failure(&state, url, "auth_failed", Some(1)).unwrap();
        assert_eq!(row(&state, url).refresh_failures, 1);
        assert!(!ended(&state));

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn device_revoked_reads_the_marker() {
        let _guard = KeychainOff::enable();
        let root = temp_root("device-revoked");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let conn = || Connection::open(&state.db_path).unwrap();
        assert!(!device_revoked(&conn()).unwrap());
        state.mark_device_revoked().unwrap();
        assert!(device_revoked(&conn()).unwrap());
        state.clear_device_revoked().unwrap();
        assert!(!device_revoked(&conn()).unwrap());
        assert!(!device_revoked(&Connection::open_in_memory().unwrap()).unwrap());
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// `refresh_session` (the MCP tools' refresh): offline keeps the
    /// session; a server rejection clears it and marks it ended; a rejection
    /// of a refresh token the daemon has since rotated keeps it.
    #[test]
    fn refresh_session_clears_only_on_a_server_rejection() {
        let _guard = KeychainOff::enable();
        let root = temp_root("refresh-session");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        // Offline: nothing listens on this port.
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        save_tokens(&state, &dead, "acc", "ref").unwrap();
        assert!(matches!(
            refresh_session(&state, &dead, "ref"),
            SessionRefresh::Unavailable(_)
        ));
        assert_eq!(row(&state, &dead).access_token, "acc", "kept offline");
        assert_eq!(state.get_sync_state(SESSION_ENDED_KEY).unwrap(), None);

        // 5xx: kept.
        let mut server = mockito::Server::new();
        let url = server.url();
        save_tokens(&state, &url, "acc", "ref").unwrap();
        let m = server
            .mock("POST", "/portal/auth/refresh")
            .with_status(503)
            .create();
        assert!(matches!(
            refresh_session(&state, &url, "ref"),
            SessionRefresh::Unavailable(_)
        ));
        assert!(load_tokens(&state, &url).unwrap().is_some());
        m.remove();

        // 401 for a refresh token that was rotated meanwhile: kept.
        let m = server
            .mock("POST", "/portal/auth/refresh")
            .with_status(401)
            .create();
        save_tokens(&state, &url, "rotated-acc", "rotated-ref").unwrap();
        assert_eq!(
            refresh_session(&state, &url, "ref"),
            SessionRefresh::Fresh("rotated-acc".into())
        );
        // 401 for the stored refresh token: cleared and ended.
        assert_eq!(
            refresh_session(&state, &url, "rotated-ref"),
            SessionRefresh::Ended
        );
        m.remove();
        assert!(load_tokens(&state, &url).unwrap().is_none());
        assert_eq!(
            state.get_sync_state(SESSION_ENDED_KEY).unwrap().as_deref(),
            Some(url.as_str())
        );

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn clear_tokens_leaves_no_token_bytes_in_the_db_file() {
        let _guard = KeychainOff::enable();
        let root = temp_root("token-scrub");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(
            &state,
            "http://localhost:8000",
            "ACCESS-SENTINEL-7f3a",
            "REFRESH-SENTINEL-7f3a",
        )
        .expect("save tokens");
        clear_tokens(&state, "http://localhost:8000").expect("clear tokens");

        let bytes = std::fs::read(&state.db_path).expect("read db");
        let needle = b"SENTINEL-7f3a";
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle),
            "a cleared token must not survive on a free page"
        );
    }

    #[test]
    fn load_all_tokens_returns_all_rows() {
        let _guard = KeychainOff::enable();
        let root = temp_root("load-all");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(&state, "http://localhost:8000", "acc1", "ref1").expect("save");
        save_tokens(&state, "http://localhost:9000", "acc2", "ref2").expect("save");

        let all = load_all_tokens(&state).expect("load all");
        assert_eq!(all.len(), 2, "should return both token rows");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn db_contains(state: &AppState, needle: &[u8]) -> bool {
        let bytes = std::fs::read(&state.db_path).expect("read db");
        bytes.windows(needle.len()).any(|w| w == needle)
    }

    /// With the keychain unusable (Linux, headless macOS) the secrets go to
    /// an owner-only file and never into state.db.
    #[test]
    fn save_writes_to_the_secrets_file_not_sqlite_when_keychain_disabled() {
        let _guard = KeychainOff::enable();
        let root = temp_root("file-fallback");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(
            &state,
            "http://localhost:8000",
            "FILE-ACC-91c2",
            "FILE-REF-91c2",
        )
        .expect("save");

        assert!(!db_contains(&state, b"91c2"), "no token bytes in state.db");
        let file = secret_file::read(
            state.root_dir.as_std_path(),
            &token_secret_name("http://localhost:8000"),
        )
        .expect("read secrets file")
        .expect("secrets file written");
        assert!(file.contains("FILE-ACC-91c2") && file.contains("FILE-REF-91c2"));

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// A state.db from an older build — tokens in the auth_tokens columns,
    /// the H3 key in sync_state, stale copies of earlier tokens on free
    /// pages — comes out of the next bootstrap with no secret bytes left in
    /// it and every secret still readable.
    #[test]
    fn bootstrap_moves_legacy_secrets_out_of_state_db() {
        let _guard = KeychainOff::enable();
        let root = temp_root("legacy-move");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        {
            let conn = Connection::open(&state.db_path).unwrap();
            // An older build's refresh: a token row rewritten in place,
            // leaving the earlier token on a free page.
            conn.execute(
                "INSERT INTO auth_tokens (registry_url, access_token, refresh_token)
                 VALUES ('https://r.example', 'OLDACC-5e8d', 'OLDREF-5e8d')",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE auth_tokens SET access_token = 'NEWACC-5e8d', refresh_token = 'NEWREF-5e8d'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sync_state (key, value) VALUES ('mcp_local_key', 'LOCALKEY-5e8d')",
                [],
            )
            .unwrap();
            conn.execute(
                "DELETE FROM sync_state WHERE key = 'legacy_secrets_moved'",
                [],
            )
            .unwrap();
        }
        assert!(db_contains(&state, b"5e8d"), "fixture must plant the bytes");

        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap again");

        assert!(
            !db_contains(&state, b"5e8d"),
            "no secret bytes left in state.db"
        );
        let tokens = load_tokens(&state, "https://r.example")
            .unwrap()
            .expect("tokens still there");
        assert_eq!(tokens.access_token, "NEWACC-5e8d");
        assert_eq!(tokens.refresh_token, "NEWREF-5e8d");
        assert_eq!(state.local_mcp_key().unwrap(), "LOCALKEY-5e8d");

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn clear_tokens_removes_the_secrets_file() {
        let _guard = KeychainOff::enable();
        let root = temp_root("clear-file");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(&state, "http://localhost:8000", "acc", "ref").expect("save");
        clear_tokens(&state, "http://localhost:8000").expect("clear");
        assert_eq!(
            secret_file::read(
                state.root_dir.as_std_path(),
                &token_secret_name("http://localhost:8000"),
            )
            .unwrap(),
            None
        );

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Backoff state (refresh_failures, next_refresh_attempt_at,
    /// last_refresh_status) lives in SQLite even when secrets are in the
    /// keychain. A successful save must reset these.
    #[test]
    fn save_resets_backoff_state() {
        let _guard = KeychainOff::enable();
        let root = temp_root("backoff-reset");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

        save_tokens(&state, "http://localhost:8000", "acc", "ref").expect("save");
        record_refresh_failure(&state, "http://localhost:8000", "auth_failed", Some(99999))
            .expect("record failure");

        // A subsequent save (e.g. user re-login) must wipe the backoff.
        save_tokens(&state, "http://localhost:8000", "acc2", "ref2").expect("save");
        let loaded = load_tokens(&state, "http://localhost:8000")
            .expect("load")
            .expect("present");
        assert_eq!(loaded.refresh_failures, 0);
        assert_eq!(loaded.next_refresh_attempt_at, None);
        assert_eq!(loaded.last_refresh_status.as_deref(), Some("ok"));

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn user_revoked_body_accepts_nested_and_top_level_code() {
        assert!(is_user_revoked_body(
            r#"{"detail":{"code":"user_revoked","detail":"x"}}"#
        ));
        assert!(is_user_revoked_body(r#"{"code":"user_revoked"}"#));
        assert!(!is_user_revoked_body(
            r#"{"detail":{"code":"device_revoked"}}"#
        ));
        assert!(!is_user_revoked_body(r#"{"detail":"nope"}"#));
        assert!(!is_user_revoked_body("not json"));
    }

    /// A fake OS keychain. A `stale` item is one a differently signed build
    /// created: reads and updates are refused until it is deleted. `locked`
    /// models a locked login keychain; `delete_ok = false` a delete that
    /// does nothing.
    struct FakeKeychain {
        item: std::sync::Mutex<Option<String>>,
        stale: std::sync::atomic::AtomicBool,
        locked: std::sync::atomic::AtomicBool,
        delete_ok: std::sync::atomic::AtomicBool,
        /// Every write answers `TooLarge` (Windows' over-limit sign-in).
        too_large: std::sync::atomic::AtomicBool,
        reads: std::sync::atomic::AtomicUsize,
        deletes: std::sync::atomic::AtomicUsize,
        writes: std::sync::atomic::AtomicUsize,
    }

    impl FakeKeychain {
        fn new(item: Option<&str>, stale: bool) -> std::sync::Arc<Self> {
            std::sync::Arc::new(FakeKeychain {
                item: std::sync::Mutex::new(item.map(str::to_string)),
                stale: std::sync::atomic::AtomicBool::new(stale),
                locked: Default::default(),
                delete_ok: std::sync::atomic::AtomicBool::new(true),
                too_large: Default::default(),
                reads: Default::default(),
                deletes: Default::default(),
                writes: Default::default(),
            })
        }
        #[cfg(target_os = "macos")]
        fn writes(&self) -> usize {
            self.writes.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn item(&self) -> Option<String> {
            self.item.lock().unwrap().clone()
        }
        fn stale_item() -> std::sync::Arc<Self> {
            Self::new(Some("{}"), true)
        }
        fn set(&self, flag: &std::sync::atomic::AtomicBool, v: bool) {
            flag.store(v, std::sync::atomic::Ordering::SeqCst);
        }
        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn deletes(&self) -> usize {
            self.deletes.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn has_item(&self) -> bool {
            self.item.lock().unwrap().is_some()
        }
        fn is(&self, flag: &std::sync::atomic::AtomicBool) -> bool {
            flag.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl KeychainBackend for FakeKeychain {
        fn read(&self, _: &str) -> KeychainRead {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.is(&self.locked) {
                return KeychainRead::Locked;
            }
            let Some(item) = self.item.lock().unwrap().clone() else {
                return KeychainRead::NotFound;
            };
            if self.is(&self.stale) {
                return KeychainRead::Refused;
            }
            KeychainRead::Found(item)
        }
        fn write(&self, _: &str, blob: &str) -> KeychainWrite {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.is(&self.locked) {
                return KeychainWrite::Locked;
            }
            if self.is(&self.too_large) {
                return KeychainWrite::TooLarge;
            }
            let mut item = self.item.lock().unwrap();
            if item.is_some() && self.is(&self.stale) {
                return KeychainWrite::Refused; // item this build does not own
            }
            *item = Some(blob.to_string());
            KeychainWrite::Stored
        }
        fn delete(&self, _: &str) {
            self.deletes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.is(&self.delete_ok) {
                *self.item.lock().unwrap() = None;
                self.stale.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    fn state_with_row(root: &Utf8PathBuf, url: &str) -> AppState {
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
            [url],
        )
        .unwrap();
        state
    }

    /// A refused read is "not signed in" and is attempted once, not on every
    /// tick; the strict reader still tells the two apart.
    #[test]
    fn refused_keychain_read_is_not_signed_in_and_is_not_retried() {
        let url = "https://refused-read.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("refused-read");
        let state = state_with_row(&root, url);

        for _ in 0..5 {
            assert!(load_tokens(&state, url).unwrap().is_none());
        }
        assert_eq!(
            kc.reads(),
            1,
            "the keychain must be read once, not per tick"
        );
        assert!(keychain_access_refused(&state, url));
        let err = load_tokens_strict(&state, url).err().expect("refused");
        assert!(is_keychain_refused(&err), "{err:#}");
        assert!(load_all_tokens(&state).unwrap().is_empty());
        assert_eq!(kc.reads(), 1);

        // A new sign-in signal clears the cached refusal: one new attempt.
        forget_keychain_refusals();
        assert!(load_tokens(&state, url).unwrap().is_none());
        assert_eq!(kc.reads(), 2);

        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// The token loader records the sign-in outcome the daemon later hands to
    /// the change notification: unreadable, then ok after a new sign-in, and no
    /// entry once the row is gone.
    #[test]
    fn the_loader_records_the_sign_in_outcome() {
        let url = "https://outcome-record.example";
        let outcome = || {
            observed_sign_in_outcomes()
                .into_iter()
                .find(|(r, _)| r == url)
                .map(|(_, w)| w)
        };
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("outcome-record");
        let state = state_with_row(&root, url);
        assert!(load_tokens(&state, url).unwrap().is_none());
        assert_eq!(outcome().as_deref(), Some("unreadable"));

        save_tokens(&state, url, "acc", "ref").unwrap();
        assert!(load_tokens(&state, url).unwrap().is_some());
        assert_eq!(outcome().as_deref(), Some("ok"));

        clear_tokens_best_effort(&state, url).unwrap();
        assert!(load_tokens(&state, url).unwrap().is_none());
        assert_eq!(outcome(), None);

        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Signing in over a stale unreadable item deletes it first, so the new
    /// item belongs to this binary and reads back.
    #[test]
    fn save_tokens_replaces_a_stale_unreadable_item() {
        let url = "https://stale-save.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("stale-save");
        let state = state_with_row(&root, url);
        assert!(load_tokens(&state, url).unwrap().is_none()); // refused, cached

        save_tokens(&state, url, "new-acc", "new-ref").unwrap();

        assert_eq!(kc.deletes(), 1);
        let t = load_tokens(&state, url).unwrap().expect("signed in again");
        assert_eq!(t.access_token, "new-acc");
        assert!(!keychain_access_refused(&state, url));

        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Clearing tokens deletes the item even though it cannot be read.
    #[test]
    fn clear_tokens_deletes_an_unreadable_item() {
        let url = "https://stale-clear.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("stale-clear");
        let state = state_with_row(&root, url);
        assert!(load_tokens(&state, url).unwrap().is_none());

        clear_tokens(&state, url).unwrap();

        assert!(!kc.has_item());
        assert!(!keychain_access_refused(&state, url));
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// The doctor probe tells a locked keychain from a refused item and from
    /// a sign-in that is missing altogether.
    #[test]
    fn probe_distinguishes_locked_from_refused() {
        let url = "https://probe.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("probe");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        let dir = state.root_dir.as_std_path();
        assert_eq!(probe_keychain_access(dir, url), KeychainAccess::Refused);
        kc.set(&kc.locked, true);
        assert_eq!(probe_keychain_access(dir, url), KeychainAccess::Locked);
        kc.set(&kc.locked, false);
        kc.set(&kc.stale, false);
        *kc.item.lock().unwrap() = Some(blob_json("kc", Some(1)));
        assert_eq!(probe_keychain_access(dir, url), KeychainAccess::Readable);
        // No item and no secrets file: the sign-in is missing.
        *kc.item.lock().unwrap() = None;
        assert_eq!(probe_keychain_access(dir, url), KeychainAccess::Missing);
        write_file(&state, url, &blob_json("file", Some(1)));
        assert_eq!(probe_keychain_access(dir, url), KeychainAccess::Readable);
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn secrets_file_exists(state: &AppState, url: &str) -> bool {
        secret_file::read(state.root_dir.as_std_path(), &token_secret_name(url))
            .unwrap()
            .is_some()
    }

    fn has_row(state: &AppState, url: &str) -> bool {
        sign_in_saved_at(state, url).unwrap().is_some()
    }

    /// On macOS and Windows a write refused even after the delete-and-retry
    /// is `KeychainSaveFailed`: no secrets file, and a first-time save that
    /// failed creates no `auth_tokens` row. On Linux (no keychain of its own)
    /// the same failure of a registered keychain falls back to the file.
    #[test]
    fn refused_save_after_delete_retry_fails_on_macos_and_uses_the_file_elsewhere() {
        let url = "https://nofile-save.example";
        let kc = FakeKeychain::stale_item();
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("nofile-save");
        let state = AppState::bootstrap_in(root.clone()).unwrap();

        let res = save_tokens(&state, url, "new-acc", "new-ref");

        assert_eq!(kc.deletes(), 1, "one delete-and-retry");
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            let err = res.unwrap_err();
            assert!(is_keychain_save_failed(&err), "{err:#}");
            assert_eq!(
                err.to_string(),
                if cfg!(target_os = "windows") {
                    "Scenery could not save the sign-in to Windows Credential Manager"
                } else {
                    "Scenery could not save the sign-in to the keychain on this Mac"
                }
            );
            assert!(!secrets_file_exists(&state, url), "no plaintext fallback");
            assert!(!has_row(&state, url), "a failed save writes no row");
        } else {
            res.unwrap();
            assert!(secrets_file_exists(&state, url));
            assert!(has_row(&state, url));
        }
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Revocation always completes: with the keychain locked, or with an
    /// item whose delete did not work, the row is gone, the device identity
    /// discarded and the marker set, and no error is returned.
    #[test]
    fn user_revocation_completes_whatever_the_keychain_does() {
        for (label, locked) in [("revoke-locked", true), ("revoke-readable", false)] {
            let url = format!("https://{label}.example");
            let kc = FakeKeychain::new(None, false);
            set_test_keychain(&url, Some(kc.clone()));
            let root = temp_root(label);
            let state = AppState::bootstrap_in(root.clone()).unwrap();
            save_tokens(&state, &url, "acc", "ref").unwrap();
            state.set_sync_state("device_uuid", "uuid-1").unwrap();
            kc.set(&kc.delete_ok, false);
            kc.set(&kc.locked, locked);

            assert!(handle_user_revoked(&state, &url).unwrap(), "{label}");

            assert!(!has_row(&state, &url), "{label}");
            assert_eq!(state.get_sync_state("device_uuid").unwrap(), None);
            assert!(state.get_sync_state(USER_REVOKED_KEY).unwrap().is_some());
            kc.set(&kc.locked, false);
            assert!(kc.has_item(), "{label}: the item stayed, harmlessly");
            assert!(load_tokens_strict(&state, &url).unwrap().is_none());
            set_test_keychain(&url, None);
            let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
        }
    }

    /// Tokens in the secrets file win over a keychain item that can't be read.
    #[test]
    fn file_tokens_win_over_an_unreadable_keychain_item() {
        let url = "https://file-wins.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("file-wins");
        let state = state_with_row(&root, url);
        secret_file::write(
            state.root_dir.as_std_path(),
            &token_secret_name(url),
            r#"{"access_token":"file-acc","refresh_token":"file-ref"}"#,
        )
        .unwrap();

        let t = load_tokens_strict(&state, url)
            .unwrap()
            .expect("file tokens");

        assert_eq!(t.access_token, "file-acc");
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// A locked keychain is temporary: nothing is remembered, every load
    /// asks again, and the sign-in is picked up once it is unlocked.
    #[test]
    fn locked_keychain_is_not_cached_and_recovers_when_unlocked() {
        let url = "https://locked.example";
        let kc = FakeKeychain::new(
            Some(r#"{"access_token":"acc","refresh_token":"ref"}"#),
            false,
        );
        kc.set(&kc.locked, true);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("locked");
        let state = state_with_row(&root, url);

        assert!(load_tokens(&state, url).unwrap().is_none());
        assert!(load_tokens(&state, url).unwrap().is_none());
        assert_eq!(kc.reads(), 2, "locked is not cached: two loads, two reads");
        assert!(!keychain_access_refused(&state, url));
        let err = load_tokens_strict(&state, url).err().expect("locked");
        assert!(is_keychain_locked(&err), "{err:#}");
        assert!(!is_keychain_refused(&err));

        kc.set(&kc.locked, false);
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "acc"
        );
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn plant_legacy_tokens(state: &AppState, url: &str) {
        let conn = Connection::open(&state.db_path).unwrap();
        conn.execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token)
             VALUES (?1, 'LEGACYACC-77a1', 'LEGACYREF-77a1')",
            [url],
        )
        .unwrap();
    }

    /// Moving legacy tokens out of state.db with a refused keychain read
    /// replaces the stale item, so the tokens end up readable and gone from
    /// the database.
    #[test]
    fn move_legacy_replaces_a_refused_item_and_loses_nothing() {
        let url = "https://legacy-replace.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("legacy-replace");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        plant_legacy_tokens(&state, url);

        move_legacy_secrets(&state).unwrap();

        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "LEGACYACC-77a1"
        );
        assert!(!db_contains(&state, b"77a1"));
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// If the stale item can't be replaced either, the legacy columns stay
    /// (tokens are still loadable) and the move is retried at next start.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn move_legacy_keeps_the_columns_when_the_save_fails() {
        let url = "https://legacy-keep.example";
        let kc = FakeKeychain::stale_item();
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("legacy-keep");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        plant_legacy_tokens(&state, url);

        assert!(
            !move_legacy_secrets(&state).unwrap(),
            "retried at next start"
        );

        assert!(db_contains(&state, b"77a1"), "legacy columns must stay");
        assert!(!secrets_file_exists(&state, url));
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "LEGACYACC-77a1"
        );
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// `me()` maps a 403 user_revoked to the typed error, and
    /// `handle_user_revoked` clears the session exactly once.
    #[test]
    fn me_user_revoked_then_handle_clears_session_once() {
        let _guard = KeychainOff::enable();
        let root = temp_root("me-revoked");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let mut server = mockito::Server::new();
        let url = server.url();
        let _m = server
            .mock("GET", "/portal/auth/me")
            .with_status(403)
            .with_body(r#"{"detail":{"code":"user_revoked"}}"#)
            .create();
        save_tokens(&state, &url, "acc", "ref").unwrap();
        state.set_sync_state("device_uuid", "uuid-1").unwrap();

        let err = AuthClient::new(&url).me("acc").unwrap_err();
        assert!(is_user_revoked_error(&err));

        assert!(handle_user_revoked(&state, &url).unwrap(), "first call");
        assert!(!handle_user_revoked(&state, &url).unwrap(), "second call");
        assert_eq!(
            state.get_sync_state("device_uuid").unwrap(),
            None,
            "a revoked user discards the device identity so re-pairing is a new device"
        );
        assert!(load_tokens(&state, &url).unwrap().is_none());
        assert!(state.get_sync_state(USER_REVOKED_KEY).unwrap().is_some());
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    fn blob_json(access: &str, saved_at: Option<u64>) -> String {
        match saved_at {
            Some(t) => format!(
                r#"{{"access_token":"{access}","refresh_token":"r-{access}","saved_at":{t}}}"#
            ),
            None => format!(r#"{{"access_token":"{access}","refresh_token":"r-{access}"}}"#),
        }
    }

    fn write_file(state: &AppState, url: &str, json: &str) {
        secret_file::write(state.root_dir.as_std_path(), &token_secret_name(url), json).unwrap();
    }

    /// After a failed `set_password` on macOS, only a read that finds no
    /// usable keychain may send tokens to the file.
    #[test]
    fn write_failure_maps_every_read_outcome() {
        assert_eq!(
            write_failure_from_read(&KeychainRead::Unavailable),
            KeychainWrite::Unavailable
        );
        assert_eq!(
            write_failure_from_read(&KeychainRead::Locked),
            KeychainWrite::Locked
        );
        assert_eq!(
            write_failure_from_read(&KeychainRead::Refused),
            KeychainWrite::Refused
        );
        assert_eq!(
            write_failure_from_read(&KeychainRead::Found("{}".into())),
            KeychainWrite::Refused
        );
        assert_eq!(
            write_failure_from_read(&KeychainRead::NotFound),
            KeychainWrite::Refused
        );
    }

    /// Windows Credential Manager outcomes: only an over-limit secret goes
    /// to the file; every other failure is a temporary error.
    #[test]
    fn credential_manager_errors_map_to_the_token_store() {
        use crate::win_credential::{CredError, ERROR_NO_SUCH_LOGON_SESSION};
        assert_eq!(credential_write_outcome(Ok(())), KeychainWrite::Stored);
        assert_eq!(
            credential_write_outcome(Err(CredError::TooLarge)),
            KeychainWrite::TooLarge
        );
        assert_eq!(
            credential_write_outcome(Err(CredError::Os(ERROR_NO_SUCH_LOGON_SESSION))),
            KeychainWrite::Locked
        );
        assert_eq!(
            credential_write_outcome(Err(CredError::Os(5))),
            KeychainWrite::Locked
        );

        assert!(matches!(
            credential_read_outcome(Ok(Some(b"{}".to_vec()))),
            KeychainRead::Found(s) if s == "{}"
        ));
        assert!(matches!(
            credential_read_outcome(Ok(Some(vec![0xff, 0xfe]))),
            KeychainRead::NotFound
        ));
        assert!(matches!(
            credential_read_outcome(Ok(None)),
            KeychainRead::NotFound
        ));
        assert!(matches!(
            credential_read_outcome(Err(CredError::Os(5))),
            KeychainRead::Locked
        ));
    }

    /// A sign-in too large for the keychain is written to the file first;
    /// the older keychain copy is deleted only after that, so a failed file
    /// write leaves it in place.
    #[test]
    fn too_large_save_writes_the_file_before_deleting_the_older_copy() {
        let url = "https://too-large-order.example";
        let kc = FakeKeychain::new(Some(&blob_json("kept", Some(1))), false);
        kc.set(&kc.too_large, true);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("too-large-order");
        let state = state_with_row(&root, url);
        // A file where the secrets folder should be: the file write fails.
        let secrets = secret_file::secrets_dir(root.as_std_path());
        let _ = crate::fs_retry::remove_dir_all(&secrets);
        std::fs::write(&secrets, b"not a folder").unwrap();

        assert!(save_tokens(&state, url, "big", "big-ref").is_err());
        assert_eq!(
            kc.deletes(),
            0,
            "nothing deleted before the file is written"
        );
        assert!(kc.item().unwrap().contains("kept"));

        std::fs::remove_file(&secrets).unwrap();
        save_tokens(&state, url, "big", "big-ref").unwrap();
        assert!(secrets_file_exists(&state, url));
        assert_eq!(kc.deletes(), 1, "the older copy goes after the file");
        assert!(!kc.has_item());
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "big"
        );
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Moving a newer, too-large file copy into the keychain changes
    /// nothing: no delete, the file stays and wins.
    #[test]
    fn reconcile_of_a_too_large_file_copy_has_no_side_effects() {
        let url = "https://too-large-reconcile.example";
        let kc = FakeKeychain::new(Some(&blob_json("older", Some(1))), false);
        kc.set(&kc.too_large, true);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("too-large-reconcile");
        let state = state_with_row(&root, url);
        write_file(&state, url, &blob_json("newer", Some(u64::MAX / 2)));

        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "newer"
        );
        assert_eq!(kc.deletes(), 0);
        assert!(secrets_file_exists(&state, url));
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Sign-out when the keychain delete cannot be verified: on Windows the
    /// file copy is still removed (and the error returned); on macOS
    /// nothing is cleared, as before.
    #[test]
    fn sign_out_with_an_unverified_keychain_delete() {
        let url = "https://unverified-delete.example";
        let kc = FakeKeychain::new(Some(&blob_json("kc", Some(1))), false);
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("unverified-delete");
        let state = state_with_row(&root, url);
        write_file(&state, url, &blob_json("file", Some(2)));

        assert!(clear_tokens(&state, url).is_err());
        assert_eq!(
            secrets_file_exists(&state, url),
            !cfg!(target_os = "windows"),
            "Windows clears the file copy even so"
        );
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// On Windows a Credential Manager failure fails the save; nothing goes
    /// to the secrets file and the saved sign-in is not deleted.
    #[cfg(target_os = "windows")]
    #[test]
    fn credential_manager_failure_is_an_error_not_a_file() {
        let url = "https://cm-fail-save.example";
        let kc = FakeKeychain::new(Some(&blob_json("kept", Some(1))), false);
        kc.set(&kc.locked, true);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("cm-fail-save");
        let state = state_with_row(&root, url);

        let err = save_tokens(&state, url, "new", "new-ref").unwrap_err();

        assert!(is_keychain_save_failed(&err));
        assert_eq!(
            err.to_string(),
            "Scenery could not save the sign-in to Windows Credential Manager"
        );
        assert!(!secrets_file_exists(&state, url), "no file fallback");
        assert_eq!(kc.deletes(), 0);
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 3: a newer file beats an older keychain item, and the keychain is
    /// brought up to date (then the file goes).
    #[test]
    fn newer_file_wins_over_a_stale_keychain_item_and_is_moved_in() {
        let url = "https://newer-file.example";
        let kc = FakeKeychain::new(Some(&blob_json("kc-old", Some(100))), false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("newer-file");
        let state = state_with_row(&root, url);
        write_file(&state, url, &blob_json("file-new", Some(200)));

        let t = load_tokens(&state, url).unwrap().unwrap();

        assert_eq!(t.access_token, "file-new");
        assert!(kc.item().unwrap().contains("file-new"), "keychain updated");
        assert!(
            !secrets_file_exists(&state, url),
            "file removed once verified"
        );
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 3: a newer keychain item beats a stale file (one an older build
    /// wrote, with no `saved_at`), and the file is removed.
    #[test]
    fn newer_keychain_item_wins_over_a_stale_file_which_is_removed() {
        let url = "https://newer-kc.example";
        let kc = FakeKeychain::new(Some(&blob_json("kc-new", Some(200))), false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("newer-kc");
        let state = state_with_row(&root, url);
        write_file(&state, url, &blob_json("file-old", None));

        let t = secrets_get(&state, url).unwrap().unwrap();

        assert_eq!(t.access_token, "kc-new");
        assert!(!secrets_file_exists(&state, url));
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 4b: without the `auth_tokens` row nothing loads, whatever the
    /// keychain or the file still holds.
    #[test]
    fn tokens_do_not_load_without_the_row() {
        let url = "https://no-row.example";
        let kc = FakeKeychain::new(Some(&blob_json("kc", Some(1))), false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("no-row");
        let state = AppState::bootstrap_in(root.clone()).unwrap();

        assert!(load_tokens_strict(&state, url).unwrap().is_none());
        assert!(load_tokens(&state, url).unwrap().is_none());
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 4c: a keychain delete that did not work is an error and nothing
    /// local is cleared; locked is told apart.
    #[test]
    fn clear_tokens_verifies_the_keychain_delete() {
        let url = "https://clear-verify.example";
        let kc = FakeKeychain::new(None, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("clear-verify");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        save_tokens(&state, url, "acc", "ref").unwrap();

        kc.set(&kc.delete_ok, false);
        assert!(clear_tokens(&state, url).is_err(), "item still readable");
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "acc"
        );

        kc.set(&kc.locked, true);
        let err = clear_tokens(&state, url).unwrap_err();
        assert!(is_keychain_locked(&err), "{err:#}");
        kc.set(&kc.locked, false);
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().access_token,
            "acc"
        );

        // An item this build can't read nor delete: the sign-out completes,
        // and with the row gone the item never signs the user back in.
        kc.set(&kc.stale, true);
        clear_tokens(&state, url).unwrap();
        kc.set(&kc.stale, false);
        assert!(kc.has_item());
        assert!(load_tokens_strict(&state, url).unwrap().is_none());
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 5: a locked keychain fails the save at once; the saved sign-in is
    /// not deleted.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn locked_keychain_save_does_not_delete_the_item() {
        let url = "https://locked-save.example";
        let kc = FakeKeychain::new(Some(&blob_json("kept", Some(1))), false);
        kc.set(&kc.locked, true);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("locked-save");
        let state = state_with_row(&root, url);

        let err = save_tokens(&state, url, "new", "new-ref").unwrap_err();

        assert!(is_keychain_save_failed(&err));
        assert_eq!(kc.deletes(), 0);
        assert!(kc.item().unwrap().contains("kept"));
        set_test_keychain(url, None);
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Fix 6: failing to ask for the keychain status counts as locked.
    #[test]
    fn keychain_status_failure_counts_as_locked() {
        assert!(!locked_from_status(0, 1), "unlocked");
        assert!(locked_from_status(0, 0), "locked");
        assert!(locked_from_status(-25291, 1), "status call failed");
    }

    /// Fix 7: with the keychain locked the legacy move does not try to write
    /// and warns once per process however often it runs; refused, it tries
    /// and still warns once.
    #[cfg(target_os = "macos")]
    #[test]
    fn move_legacy_warns_once_and_skips_writes_while_locked() {
        for (label, locked) in [("legacy-warn-locked", true), ("legacy-warn-refused", false)] {
            let url = format!("https://{label}.example");
            let kc = FakeKeychain::stale_item();
            kc.set(&kc.delete_ok, false);
            kc.set(&kc.locked, locked);
            set_test_keychain(&url, Some(kc.clone()));
            let root = temp_root(label);
            let state = AppState::bootstrap_in(root.clone()).unwrap();
            plant_legacy_tokens(&state, &url);

            let count = || UNMOVED_WARNS.with(|c| c.get());
            let before = count();
            assert!(!move_legacy_secrets(&state).unwrap());
            let first = count() - before;
            for _ in 0..3 {
                assert!(!move_legacy_secrets(&state).unwrap());
            }
            let total = count() - before;

            assert_eq!(first, 1, "{label}");
            assert_eq!(total, first, "{label}: no WARN on later runs");
            if locked {
                assert_eq!(kc.writes(), 0, "nothing to try while locked");
            }
            assert!(db_contains(&state, b"77a1"), "legacy columns stay");
            set_test_keychain(&url, None);
            let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
        }
    }
}

#[cfg(test)]
#[path = "auth_memo_tests.rs"]
mod memo_tests;
