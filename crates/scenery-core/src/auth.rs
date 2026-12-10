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
    /// True when the refresh token is dead and a backoff should be applied.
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
/// uninstalled. Idempotent; returns `true` only the first time (when the
/// marker was not already set), so callers log once.
pub fn handle_user_revoked(state: &AppState, registry_url: &str) -> Result<bool> {
    let first = state.get_sync_state(USER_REVOKED_KEY)?.is_none();
    clear_tokens(state, registry_url)?;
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
/// identity. Only the registry URL, email and org name are cached, never a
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
    /// Consecutive 401/403 responses from /portal/auth/refresh. Resets to 0
    /// on a successful refresh.
    pub refresh_failures: u32,
    /// Unix timestamp (seconds) before which the daemon will not attempt
    /// another refresh. NULL/0 means "no backoff in effect".
    pub next_refresh_attempt_at: Option<i64>,
    /// Most recent refresh status: "ok", "auth_failed", "server_error",
    /// "transport_error". Used by the daemon's status surface so the CLI
    /// can show "needs re-auth" instead of "active" when appropriate.
    pub last_refresh_status: Option<String>,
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
            http: crate::http::blocking_client_builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("HTTP client should build"),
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
    /// The login keychain is locked. Temporary: no refusal is remembered, the
    /// next read tries again (silently, there is no UI).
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
    /// The login keychain is locked.
    Locked,
    /// No usable keychain (headless and the like): the secrets file is the
    /// store.
    Unavailable,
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
        write!(f, "the Mac's keychain is locked")
    }
}

impl std::error::Error for KeychainLocked {}

/// The new sign-in could not be written to the keychain (refused or locked)
/// and is deliberately not written anywhere else.
#[derive(Debug)]
pub struct KeychainSaveFailed;

impl std::fmt::Display for KeychainSaveFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Scenery could not save the sign-in to the keychain on this Mac"
        )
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

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn system_keychain() -> Option<std::sync::Arc<dyn KeychainBackend>> {
    Some(std::sync::Arc::new(SystemKeychain))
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

/// Why a keychain write failed, from a read made right after it. Only "no
/// usable keychain" lets the caller use the secrets file; a locked keychain
/// is temporary; anything else (an item that is there, or not there, but
/// would not take the write) is a refused save: the tokens stay in memory
/// and nothing is written to the file.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn write_failure_from_read(read: &KeychainRead) -> KeychainWrite {
    match read {
        KeychainRead::Unavailable => KeychainWrite::Unavailable,
        KeychainRead::Locked => KeychainWrite::Locked,
        KeychainRead::Found(_) | KeychainRead::NotFound | KeychainRead::Refused => {
            KeychainWrite::Refused
        }
    }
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

/// The OS keychain. Reads and deletes go through `security-framework`
/// directly on macOS (keyring cannot tell a refused read from other errors,
/// and its delete reads the item first); writes go through `keyring`.
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct SystemKeychain;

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
        #[cfg(not(target_os = "macos"))]
        {
            let entry = match keyring::Entry::new(KEYRING_SERVICE, &keyring_account(registry_url)) {
                Ok(e) => e,
                Err(_) => return KeychainRead::Unavailable,
            };
            match entry.get_password() {
                Ok(s) => KeychainRead::Found(s),
                Err(keyring::Error::NoEntry) => KeychainRead::NotFound,
                Err(_) => KeychainRead::Unavailable,
            }
        }
    }

    fn write(&self, registry_url: &str, blob: &str) -> KeychainWrite {
        let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &keyring_account(registry_url)) else {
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
        #[cfg(not(target_os = "macos"))]
        {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &keyring_account(registry_url))
            {
                let _ = entry.delete_credential();
            }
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
/// fails at once: deleting would only lose the saved sign-in. `Unavailable`
/// means there is no usable keychain and the caller may use the secrets
/// file; `Refused`/`Locked` mean the keychain is the store but it did not
/// take the write, and nothing may be written elsewhere.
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

fn keychain_delete(registry_url: &str) {
    if let Some(kc) = keychain_for(registry_url) {
        kc.delete(registry_url);
    }
}

/// Whether the saved sign-in can be read right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainAccess {
    Readable,
    /// The item exists but this build may not read it.
    Refused,
    /// The login keychain is locked.
    Locked,
}

/// A fresh, no-UI probe of the keychain item for `registry_url` (not the
/// cached result). For `scenery doctor`.
pub fn probe_keychain_access(registry_url: &str) -> KeychainAccess {
    match keychain_get(registry_url) {
        KeychainProbe::Refused => KeychainAccess::Refused,
        KeychainProbe::Locked => KeychainAccess::Locked,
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
/// registry's secrets in this process: "read the pending tokens, store
/// them, drop them from pending" can never interleave with a newer
/// `secrets_set` or a `clear_tokens`, so an older token never overwrites or
/// evicts a newer one (a rotated-away refresh token in the keychain gets the
/// user signed out by the server's reuse detection).
fn key_lock(state: &AppState, registry_url: &str) -> std::sync::Arc<KeyLock> {
    type Locks =
        std::sync::Mutex<std::collections::HashMap<(String, String), std::sync::Arc<KeyLock>>>;
    static LOCKS: std::sync::OnceLock<Locks> = std::sync::OnceLock::new();
    let locks = LOCKS.get_or_init(Default::default);
    let mut m = locks.lock().unwrap_or_else(|e| e.into_inner());
    m.entry(memo_key(state, registry_url)).or_default().clone()
}

#[derive(Default)]
struct KeyLock {
    lock: std::sync::Mutex<()>,
    /// Threads waiting for this lock, so a test can drive an interleaving
    /// without sleeping.
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

/// Run `f` holding the registry's [`key_lock`].
fn with_key_lock<T>(state: &AppState, registry_url: &str, f: impl FnOnce() -> T) -> T {
    let key = key_lock(state, registry_url);
    #[cfg(test)]
    key.waiters
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let guard = key.lock.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    key.waiters
        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    let out = f();
    drop(guard);
    out
}

/// [`secrets_get`], answered from the memo while the row's `saved_at` is the
/// one the secrets were read under (and the entry is fresh).
fn secrets_get_memo(
    state: &AppState,
    registry_url: &str,
    saved_at: Option<&str>,
) -> Result<Option<OwnedKeychainBlob>> {
    // The memo is filled under the key lock too, so a save that drops it
    // can't be undone by a read that started before the save.
    with_key_lock(state, registry_url, || {
        secrets_get_memo_locked(state, registry_url, saved_at)
    })
}

fn secrets_get_memo_locked(
    state: &AppState,
    registry_url: &str,
    saved_at: Option<&str>,
) -> Result<Option<OwnedKeychainBlob>> {
    let Some(saved_at) = saved_at else {
        return secrets_get_locked(state, registry_url);
    };
    // Tokens held in memory after a failed save are read (and the save
    // retried) every time, never memoised.
    if pending_get(state, registry_url).is_some() {
        return secrets_get_locked(state, registry_url);
    }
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
}

/// A registry's secrets. Order: (1) tokens held in memory because a save
/// failed (each read retries that save, unless a newer copy was saved since,
/// by another process); (2) the keychain, unless a refusal is remembered,
/// and the secrets file. A keychain item that is unreadable (refused or
/// locked) loses to the file. When both a readable item and a file exist
/// (a delete after a save failed), the newer `saved_at` wins and the two are
/// reconciled. With nothing in the file, a refusal is an error
/// ([`KeychainAccessRefused`], remembered for the process so it is not
/// retried, one WARN) and a locked keychain is an error ([`KeychainLocked`],
/// not remembered).
#[cfg(test)]
fn secrets_get(state: &AppState, registry_url: &str) -> Result<Option<OwnedKeychainBlob>> {
    with_key_lock(state, registry_url, || {
        secrets_get_locked(state, registry_url)
    })
}

/// [`secrets_get`]; the caller holds the [`key_lock`].
fn secrets_get_locked(state: &AppState, registry_url: &str) -> Result<Option<OwnedKeychainBlob>> {
    if let Some(blob) = pending_get(state, registry_url) {
        // Another process (a new sign-in) saved a newer copy: that one wins
        // and these tokens are dropped, never written over it.
        if let KeychainProbe::Found(saved) = keychain_get(registry_url) {
            if saved.saved_at > blob.saved_at {
                pending_remove(state, registry_url);
                return Ok(Some(saved));
            }
        }
        if store_secrets(state, registry_url, &blob).is_ok() {
            pending_remove(state, registry_url);
            forget_secrets(state, registry_url);
        }
        return Ok(Some(blob));
    }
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

/// Tokens that could not be saved (refused or locked keychain), kept in
/// memory so the process keeps working with them; every read retries the
/// save. Keyed like the memo. Never written to a file.
fn pending_saves(
) -> &'static std::sync::Mutex<std::collections::HashMap<(String, String), OwnedKeychainBlob>> {
    static P: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(String, String), OwnedKeychainBlob>>,
    > = std::sync::OnceLock::new();
    P.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn pending_get(state: &AppState, registry_url: &str) -> Option<OwnedKeychainBlob> {
    pending_saves()
        .lock()
        .ok()
        .and_then(|p| p.get(&memo_key(state, registry_url)).cloned())
}

/// Drop the in-memory tokens and the [`KEYCHAIN_SAVE_PENDING_KEY`] marker.
fn pending_remove(state: &AppState, registry_url: &str) {
    let had = pending_saves()
        .lock()
        .map(|mut p| p.remove(&memo_key(state, registry_url)).is_some())
        .unwrap_or(false);
    if had {
        let _ = state.delete_sync_state(KEYCHAIN_SAVE_PENDING_KEY);
    }
}

/// `sync_state` key set (to the registry URL, never a token) while a
/// process holds a sign-in only in memory because the keychain would not
/// take it, so `scenery doctor` (another process) can say so. Cleared when
/// the save succeeds, on sign-out and at daemon start (a new process holds
/// nothing in memory).
pub const KEYCHAIN_SAVE_PENDING_KEY: &str = "keychain_save_pending";

/// Forget a [`KEYCHAIN_SAVE_PENDING_KEY`] left by an earlier process. The
/// daemon calls this at start.
pub fn forget_unsaved_sign_in_marker(state: &AppState) {
    let _ = state.delete_sync_state(KEYCHAIN_SAVE_PENDING_KEY);
}

/// Put the secrets in their store: the keychain, or the secrets file only
/// when there is no usable keychain. A keychain that refuses or is locked
/// fails with [`KeychainSaveFailed`] and nothing is written to the file (a
/// stale keychain item could otherwise shadow it). The caller holds the
/// [`key_lock`].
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
        KeychainWrite::Refused | KeychainWrite::Locked => Err(KeychainSaveFailed.into()),
        KeychainWrite::Unavailable => {
            let json = serde_json::to_string(blob).context("failed to serialize auth tokens")?;
            secret_file::write(root, &name, &json)
                .context("failed to write auth tokens to the secrets store")?;
            // An older keychain copy must not shadow the file; if this
            // delete fails, the file's newer `saved_at` wins.
            keychain_delete(registry_url);
            Ok(())
        }
    }
}

/// [`store_secrets`], remembering the tokens in memory when the keychain
/// would not take them (one WARN), so the caller can keep working.
fn secrets_set(
    state: &AppState,
    registry_url: &str,
    access_token: &str,
    refresh_token: &str,
) -> Result<()> {
    let blob = OwnedKeychainBlob::new(access_token, refresh_token);
    with_key_lock(state, registry_url, || {
        forget_secrets(state, registry_url);
        match store_secrets(state, registry_url, &blob) {
            Ok(()) => {
                pending_remove(state, registry_url);
                Ok(())
            }
            Err(e) if is_keychain_save_failed(&e) => {
                let first = pending_saves()
                    .lock()
                    .map(|mut p| {
                        p.insert(memo_key(state, registry_url), blob.clone())
                            .is_none()
                    })
                    .unwrap_or(false);
                if first {
                    let _ = state.set_sync_state(KEYCHAIN_SAVE_PENDING_KEY, registry_url);
                    warn!(
                        registry_url,
                        "could not save the sign-in to the keychain; keeping it in memory and \
                         retrying"
                    );
                }
                Err(e)
            }
            Err(e) => Err(e),
        }
    })
}

/// Write secrets to the keychain (when available) or the secrets file, and
/// always update the SQLite backoff-state row so callers can iterate.
///
/// The backoff counters reset — the new tokens are presumed good until
/// proven otherwise. That holds also when the keychain would not take them
/// ([`KeychainSaveFailed`]): they are in use from memory, the sign-in or
/// refresh itself succeeded, and the row (which loading requires) is
/// written; the error is still returned.
pub fn save_tokens(
    state: &AppState,
    registry_url: &str,
    access_token: &str,
    refresh_token: &str,
) -> Result<()> {
    let saved = secrets_set(state, registry_url, access_token, refresh_token);
    if let Err(e) = &saved {
        if !is_keychain_save_failed(e) {
            return saved;
        }
    }
    // A fresh session supersedes any earlier "account revoked" marker.
    state.delete_sync_state(USER_REVOKED_KEY)?;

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
    saved
}

/// Record a refresh attempt's outcome on the auth_tokens row. Used by the
/// daemon refresh loop to drive backoff.
pub fn record_refresh_failure(
    state: &AppState,
    registry_url: &str,
    status: &str,
    next_attempt_at: Option<i64>,
) -> Result<()> {
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    conn.execute(
        "UPDATE auth_tokens
         SET refresh_failures = refresh_failures + 1,
             next_refresh_attempt_at = ?1,
             last_refresh_status = ?2
         WHERE registry_url = ?3",
        params![next_attempt_at, status, registry_url],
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
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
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
            _ => return Ok(None),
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
        // Stored directly, never parked in memory: the columns stay the
        // copy until a save works.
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

/// Clear tokens for a single registry. Removes the keychain entry, the
/// secrets file and the SQLite row. The keychain delete is verified first
/// and nothing is cleared when it did not work: a locked keychain is
/// [`KeychainLocked`], an item still readable is an error.
pub fn clear_tokens(state: &AppState, registry_url: &str) -> Result<()> {
    with_key_lock(state, registry_url, || {
        clear_tokens_locked(state, registry_url)
    })
}

fn clear_tokens_locked(state: &AppState, registry_url: &str) -> Result<()> {
    if let Some(kc) = keychain_for(registry_url) {
        kc.delete(registry_url);
        match kc.read(registry_url) {
            KeychainRead::NotFound | KeychainRead::Unavailable => {}
            // An item this build may not read and could not delete stays.
            // It cannot bring the sign-in back: loading requires the
            // `auth_tokens` row deleted below, and the next sign-in deletes
            // and replaces the item.
            KeychainRead::Refused => {}
            KeychainRead::Locked => return Err(KeychainLocked.into()),
            KeychainRead::Found(_) => {
                anyhow::bail!("could not delete the saved sign-in from the keychain")
            }
        }
    }
    forget_secrets(state, registry_url);
    pending_remove(state, registry_url);
    secret_file::remove(
        state.root_dir.as_std_path(),
        &token_secret_name(registry_url),
    )
    .context("failed to delete auth tokens from the secrets store")?;
    let conn = Connection::open(&state.db_path).context("failed to open state DB")?;
    // Zero the deleted row's bytes instead of leaving them on a free page.
    conn.execute_batch("PRAGMA secure_delete = ON;")
        .context("failed to enable secure_delete")?;
    conn.execute(
        "DELETE FROM auth_tokens WHERE registry_url = ?1",
        [registry_url],
    )
    .context("failed to clear auth tokens")?;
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

        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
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
        reads: std::sync::atomic::AtomicUsize,
        deletes: std::sync::atomic::AtomicUsize,
        writes: std::sync::atomic::AtomicUsize,
        /// Runs once, at the start of the next `write` (before the item is
        /// touched), to drive an interleaving from inside a save.
        on_write: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl FakeKeychain {
        fn new(item: Option<&str>, stale: bool) -> std::sync::Arc<Self> {
            std::sync::Arc::new(FakeKeychain {
                item: std::sync::Mutex::new(item.map(str::to_string)),
                stale: std::sync::atomic::AtomicBool::new(stale),
                locked: Default::default(),
                delete_ok: std::sync::atomic::AtomicBool::new(true),
                reads: Default::default(),
                deletes: Default::default(),
                writes: Default::default(),
                on_write: Default::default(),
            })
        }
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
            let hook = self.on_write.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            if self.is(&self.locked) {
                return KeychainWrite::Locked;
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The doctor probe tells a locked keychain from a refused item.
    #[test]
    fn probe_distinguishes_locked_from_refused() {
        let url = "https://probe.example";
        let kc = FakeKeychain::stale_item();
        set_test_keychain(url, Some(kc.clone()));
        assert_eq!(probe_keychain_access(url), KeychainAccess::Refused);
        kc.set(&kc.locked, true);
        assert_eq!(probe_keychain_access(url), KeychainAccess::Locked);
        kc.set(&kc.locked, false);
        kc.set(&kc.stale, false);
        assert_eq!(probe_keychain_access(url), KeychainAccess::Readable);
        set_test_keychain(url, None);
    }

    fn secrets_file_exists(state: &AppState, url: &str) -> bool {
        secret_file::read(state.root_dir.as_std_path(), &token_secret_name(url))
            .unwrap()
            .is_some()
    }

    /// A refused write whose delete also fails is an error, and the tokens
    /// are NOT written to the secrets file (a stale keychain item could
    /// shadow it later).
    #[test]
    fn refused_write_with_failed_delete_errors_and_writes_no_file() {
        let url = "https://nofile-save.example";
        let kc = FakeKeychain::stale_item();
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("nofile-save");
        let state = state_with_row(&root, url);

        let err = save_tokens(&state, url, "new-acc", "new-ref").unwrap_err();

        assert!(is_keychain_save_failed(&err), "{err:#}");
        assert_eq!(
            err.to_string(),
            "Scenery could not save the sign-in to the keychain on this Mac"
        );
        assert!(!secrets_file_exists(&state, url), "no plaintext fallback");
        set_test_keychain(url, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tokens whose save failed stay usable in memory; every read retries
    /// the save, and once it works they are in the keychain.
    #[test]
    fn failed_save_keeps_tokens_in_memory_and_saves_on_a_later_read() {
        let url = "https://pending-save.example";
        let kc = FakeKeychain::stale_item();
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("pending-save");
        let state = state_with_row(&root, url);
        assert!(save_tokens(&state, url, "new-acc", "new-ref").is_err());

        let t = load_tokens(&state, url).unwrap().expect("in-memory tokens");
        assert_eq!(
            (t.access_token.as_str(), t.refresh_token.as_str()),
            ("new-acc", "new-ref")
        );
        assert!(!secrets_file_exists(&state, url));

        kc.set(&kc.delete_ok, true); // the keychain works again
        let t = load_tokens(&state, url).unwrap().expect("tokens");
        assert_eq!(t.access_token, "new-acc");
        assert!(kc
            .item
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains("new-acc"));
        assert!(
            pending_get(&state, url).is_none(),
            "saved, so no longer pending"
        );

        set_test_keychain(url, None);
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
    }

    /// If the stale item can't be replaced either, the legacy columns stay
    /// (tokens are still loadable) and the move is retried at next start.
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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

    /// Fix 1: a retry of pending tokens P1 that races a newer save of P2
    /// never leaves P1 in the keychain or drops P2. The competing save runs
    /// from inside the keychain write of the retry; the test waits (without
    /// sleeping) until it has finished or is queued behind the retry.
    #[test]
    fn pending_retry_never_overwrites_a_newer_save() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let url: &'static str = "https://race.example";
        let kc = FakeKeychain::new(None, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("race");
        let state = state_with_row(&root, url);
        kc.set(&kc.locked, true);
        assert!(save_tokens(&state, url, "p1-acc", "p1-ref").is_err());
        assert!(pending_get(&state, url).is_some());
        kc.set(&kc.locked, false);

        let done = std::sync::Arc::new(AtomicBool::new(false));
        let competing: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>> =
            Default::default();
        {
            let (state2, done2, competing2) = (state.clone(), done.clone(), competing.clone());
            *kc.on_write.lock().unwrap() = Some(Box::new(move || {
                let (st, d) = (state2.clone(), done2.clone());
                let h = std::thread::spawn(move || {
                    secrets_set(&st, url, "p2-acc", "p2-ref").unwrap();
                    d.store(true, Ordering::SeqCst);
                });
                let lock = key_lock(&state2, url);
                while !done2.load(Ordering::SeqCst) && lock.waiters.load(Ordering::SeqCst) == 0 {
                    std::thread::yield_now();
                }
                *competing2.lock().unwrap() = Some(h);
            }));
        }

        // This read retries the save of P1; P2 is saved meanwhile.
        load_tokens(&state, url).unwrap().expect("tokens");
        competing.lock().unwrap().take().unwrap().join().unwrap();

        assert!(
            kc.item().unwrap().contains("p2-acc"),
            "the keychain must hold the newer tokens, got {:?}",
            kc.item()
        );
        assert!(pending_get(&state, url).is_none());
        assert_eq!(
            load_tokens(&state, url).unwrap().unwrap().refresh_token,
            "p2-ref"
        );
        set_test_keychain(url, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fix 2: after a failed `set_password`, only a read that finds no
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fix 5: a locked keychain fails the save at once; the saved sign-in is
    /// not deleted.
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
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fix 6: failing to ask for the keychain status counts as locked.
    #[test]
    fn keychain_status_failure_counts_as_locked() {
        assert!(!locked_from_status(0, 1), "unlocked");
        assert!(locked_from_status(0, 0), "locked");
        assert!(locked_from_status(-25291, 1), "status call failed");
    }

    /// Counts WARN events on this thread.
    struct WarnCounter(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl tracing::Subscriber for WarnCounter {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, e: &tracing::Event<'_>) {
            if *e.metadata().level() == tracing::Level::WARN {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Fix 7: with the keychain locked the legacy move does not try to write
    /// and warns once per process however often it runs; refused, it tries
    /// and still warns once.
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

            let warns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = || warns.load(std::sync::atomic::Ordering::SeqCst);
            let (first, total) =
                tracing::subscriber::with_default(WarnCounter(warns.clone()), || {
                    assert!(!move_legacy_secrets(&state).unwrap());
                    let first = count();
                    for _ in 0..3 {
                        assert!(!move_legacy_secrets(&state).unwrap());
                    }
                    (first, count())
                });

            // Refused also logs the (once per process) "can't be read"
            // notice of the read itself; the move adds one WARN, once.
            assert_eq!(first, if locked { 1 } else { 2 }, "{label}");
            assert_eq!(total, first, "{label}: no WARN on later runs");
            if locked {
                assert_eq!(kc.writes(), 0, "nothing to try while locked");
            }
            assert!(db_contains(&state, b"77a1"), "legacy columns stay");
            set_test_keychain(&url, None);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Fix 8: a refresh whose tokens the keychain would not take still
    /// resets the backoff bookkeeping (the refresh itself succeeded).
    #[test]
    fn failed_keychain_save_still_resets_backoff() {
        let url = "https://backoff-pending.example";
        let kc = FakeKeychain::new(None, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("backoff-pending");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        save_tokens(&state, url, "acc", "ref").unwrap();
        record_refresh_failure(&state, url, "auth_failed", Some(99999)).unwrap();

        kc.set(&kc.stale, true);
        kc.set(&kc.delete_ok, false);
        assert!(save_tokens(&state, url, "acc2", "ref2").is_err());

        let t = load_tokens(&state, url).unwrap().unwrap();
        assert_eq!(t.access_token, "acc2");
        assert_eq!(t.refresh_failures, 0);
        assert_eq!(t.next_refresh_attempt_at, None);
        assert_eq!(t.last_refresh_status.as_deref(), Some("ok"));
        set_test_keychain(url, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Fix 9: tokens parked in memory are flagged in `sync_state` (the URL,
    /// never a token) for `scenery doctor`, and the flag goes once saved.
    #[test]
    fn parked_tokens_are_flagged_until_saved() {
        let url = "https://flag-pending.example";
        let kc = FakeKeychain::stale_item();
        kc.set(&kc.delete_ok, false);
        set_test_keychain(url, Some(kc.clone()));
        let root = temp_root("flag-pending");
        let state = state_with_row(&root, url);

        assert!(save_tokens(&state, url, "SECRET-acc", "SECRET-ref").is_err());
        assert_eq!(
            state
                .get_sync_state(KEYCHAIN_SAVE_PENDING_KEY)
                .unwrap()
                .as_deref(),
            Some(url)
        );

        kc.set(&kc.delete_ok, true);
        load_tokens(&state, url).unwrap().unwrap();
        assert_eq!(
            state.get_sync_state(KEYCHAIN_SAVE_PENDING_KEY).unwrap(),
            None
        );
        set_test_keychain(url, None);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
#[path = "auth_memo_tests.rs"]
mod memo_tests;
