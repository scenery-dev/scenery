use crate::http::SendTrackedExt;
use crate::upload_guard::GuardedJsonExt;
use crate::{
    importer::ImportOutcome,
    policy::{Policy, PolicyClient, PolicyStatus},
    state::AppState,
};
use anyhow::{Context, Result};
use camino::Utf8Path;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tracing::{debug, warn};

// ── Registry wire types ───────────────────────────────────────────────────────

/// Wire format returned by `GET /skills/{id}/policy`.
#[derive(Debug, Deserialize, Serialize)]
struct PolicyApiResponse {
    skill_id: String,
    /// "active" | "blocked"
    status: String,
    channel: Option<String>,
    target_version: Option<String>,
    minimum_allowed_version: Option<String>,
    blocked_message: Option<String>,
    policy_ttl_seconds: Option<u64>,
}

/// Wire format returned by `GET /skills/{id}/versions/{version}`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ArtifactMetadata {
    pub skill_id: String,
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: Option<u64>,
    /// Signed `skill_artifact.v1` statement. The runner takes `sha256` and
    /// `size_bytes` from its verified payload, never from the unsigned fields.
    #[serde(default)]
    pub signed: Option<crate::signed::Envelope>,
}

/// Hard cap on a downloaded skill artifact, whatever the metadata claims.
pub const MAX_ARTIFACT_BYTES: u64 = 50 * 1024 * 1024;

/// A single skill result from `GET /portal/skills?search=<query>`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SearchResult {
    pub skill_id: String,
    pub name: String,
    pub latest_version: Option<String>,
    pub publisher_name: Option<String>,
    pub description: Option<String>,
}

/// Wire format returned by the search endpoint.
#[derive(Debug, Deserialize)]
struct SearchApiResponse {
    items: Vec<SearchResult>,
}

/// Entry returned per skill by `POST /skills/status`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SkillStatusEntry {
    pub status: String,
    pub latest_version: Option<String>,
}

/// Response from `POST /skills/status`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SkillStatusResponse {
    pub statuses: std::collections::HashMap<String, SkillStatusEntry>,
    #[serde(default)]
    pub unknown: Vec<String>,
}

/// Frontmatter summary returned by `POST /portal/skills/compile`.
#[derive(Debug, Deserialize, Clone)]
pub struct CompileFrontmatterSummary {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub publisher: Option<String>,
}

/// A single field-level error from a 422 compile response.
#[derive(Debug, Deserialize, Clone)]
pub struct CompileErrorDetail {
    pub path: String,
    pub message: String,
}

/// Success response from `POST /portal/skills/compile?publish=true`.
#[derive(Debug, Deserialize, Clone)]
pub struct CompilePublishResponse {
    pub content_hash: String,
    pub size_bytes: u64,
    pub frontmatter: CompileFrontmatterSummary,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub compiled_artifact_key: String,
    pub source_artifact_key: String,
    pub download_url: String,
}

// ── Auto-manage (2.3.0) ──────────────────────────────────────────────────────

/// Client timeout for `POST /runner/skills/auto-manage`. The backend compiles
/// and scans up to 5 MB of skill before it answers, far past the 30 s default.
pub const AUTO_MANAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// `outcome` of a successful auto-manage call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoManageOutcomeKind {
    Managed,
    Blocked,
    Revoked,
}

/// Scan result carried by an auto-manage response.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AutoManageScan {
    #[serde(default)]
    pub verdict: Option<String>,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub findings: serde_json::Value,
}

/// Body of a 200 from `POST /runner/skills/auto-manage`.
///
/// `skill_id` is the registry text id `<owner_namespace>~<slug>` (artifact
/// URLs, snapshot rows, revocation matching); `skill_uuid` is the stable
/// identity. In manage mode the install row is `state=desired` with the real
/// `version`; in track mode there is no install row (`installation_id` is
/// absent).
#[derive(Debug, Clone, Deserialize)]
pub struct AutoManageResponse {
    pub outcome: AutoManageOutcomeKind,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub skill_uuid: Option<String>,
    #[serde(default)]
    pub owner_namespace: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub installation_id: Option<String>,
    #[serde(default)]
    pub installation_state: Option<String>,
    #[serde(default)]
    pub idempotent: bool,
    /// Server time (RFC 3339) the version was stored. `None` from an older backend.
    #[serde(default)]
    pub stored_at: Option<String>,
    #[serde(default)]
    pub scan: AutoManageScan,
    #[serde(default)]
    pub errors: Vec<serde_json::Value>,
    #[serde(default)]
    pub files: Vec<serde_json::Value>,
}

/// A non-200 answer that is a protocol outcome rather than a failure to
/// reach the backend: 401, 403 (`api_key_not_allowed`, `auto_manage_disabled`),
/// 404 (`device_not_found`, `discovery_not_found`), 409 (`held`,
/// `mode_mismatch`, `already_shared`). Anything else non-2xx (5xx, an
/// unexpected 4xx) is an `Err` so the caller retries with backoff.
#[derive(Debug, Clone)]
pub struct AutoManageRefusal {
    pub status: u16,
    /// The `detail.code` (or a bare string `detail`); empty when absent.
    pub code: String,
    pub message: String,
}

/// Result of [`RegistryClient::auto_manage`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AutoManageReply {
    Done(AutoManageResponse),
    Refused(AutoManageRefusal),
}

/// Fields of one auto-manage upload.
#[derive(Debug, Clone)]
pub struct AutoManageRequest<'a> {
    pub tar_gz: Vec<u8>,
    pub slug: &'a str,
    pub tree_hash: &'a str,
    pub device_id: &'a str,
    pub source_path: &'a str,
    /// `"manage"` or `"track"`.
    pub mode: &'a str,
    pub discovery_id: Option<&'a str>,
}

/// Fields of one `POST /runner/skills/register` upload (Authoring with
/// Scenery). `mode` is `"manage"` (also creates this device's install row) or
/// `"track"` (a new private version only, used by Share).
#[derive(Debug, Clone)]
pub struct RegisterSkillRequest<'a> {
    pub tar_gz: Vec<u8>,
    pub slug: &'a str,
    pub tree_hash: &'a str,
    pub device_id: &'a str,
    pub mode: &'a str,
}

/// Fields of one `POST /runner/skills/{skill_id}/versions/local` upload (local
/// edits as versions, runner >= 2.5.0).
#[derive(Debug, Clone)]
pub struct LocalVersionRequest<'a> {
    pub tar_gz: Vec<u8>,
    pub skill_id: &'a str,
    pub tree_hash: &'a str,
    pub device_id: &'a str,
    /// The version the edit started from (the marker's), if known.
    pub base_version: Option<&'a str>,
}

/// Body of a 200 from `POST /runner/skills/{skill_id}/versions/local`.
/// `outcome` is `stored` | `blocked` | `revoked`; `authorship` is the server's
/// call (`own` | `catalog`) and `branch_state` what the install row now reports
/// (`own` | `branch` | `none`). `conflict` and `update_available` are advisory.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LocalVersionResponse {
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub authorship: String,
    #[serde(default)]
    pub branch_state: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub head_version: Option<String>,
    #[serde(default)]
    pub conflict: bool,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub idempotent: bool,
    /// Server time (RFC 3339) the version was stored; `None` from an older backend.
    #[serde(default)]
    pub stored_at: Option<String>,
    #[serde(default)]
    pub scan: AutoManageScan,
    #[serde(default)]
    pub files: Vec<serde_json::Value>,
}

/// Branch fields of `PATCH /api/installations/{id}` (runner >= 2.5.0).
#[derive(Debug, Clone, Default)]
pub struct BranchReport<'a> {
    /// `none` | `own` | `branch`.
    pub branch_state: &'a str,
    pub base_version: Option<&'a str>,
    pub local_version_id: Option<&'a str>,
}

/// Body of a 200 from `POST /runner/skills/preview-scan`: what the scan and the
/// org's gate would say about a tree. Nothing is stored as a skill or version.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PreviewScan {
    #[serde(default)]
    pub verdict: String,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub requires_review: bool,
    #[serde(default)]
    pub findings: serde_json::Value,
    /// File NAMES only.
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub name_clash: bool,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

/// One file of a `GET /runner/skills/{id}/merge-preview` answer (Phase 9b).
/// `conflict` is `None` for a clean file, else `text` (conflict markers are in
/// `content`), `binary`, `delete_modify` or `add_add` (the path holds MINE, a
/// `sidecar` entry `<path>.theirs` holds THEIRS).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MergeFileEntry {
    pub path: String,
    #[serde(default)]
    pub executable: bool,
    /// `utf8` | `base64`.
    #[serde(default)]
    pub encoding: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub conflict: Option<String>,
    #[serde(default)]
    pub sidecar: bool,
}

/// Body of a 200 from `GET /runner/skills/{id}/merge-preview` (runner >= 2.6.0):
/// the server's three-way merge of this device's branch onto the catalog head.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MergePreview {
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub base_version: Option<String>,
    #[serde(default)]
    pub head_version: Option<String>,
    #[serde(default)]
    pub branch_version_id: Option<String>,
    #[serde(default)]
    pub branch_version: Option<String>,
    #[serde(default)]
    pub clean: bool,
    #[serde(default)]
    pub up_to_date: bool,
    #[serde(default)]
    pub files: Vec<MergeFileEntry>,
}

/// A change request as the registry returns it (the fields the CLI shows).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChangeRequestReply {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub base_version: String,
    #[serde(default)]
    pub head_version: Option<String>,
}

/// One entry of a skill's version history for the signed-in user.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HistoryEntry {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub lineage: String,
    #[serde(default)]
    pub is_published: bool,
    #[serde(default)]
    pub installable: bool,
    #[serde(default)]
    pub is_head: bool,
    #[serde(default)]
    pub base_version: Option<String>,
    #[serde(default)]
    pub installed_on: Vec<String>,
}

/// Body of `GET /runner/skills/{id}/history`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkillHistory {
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub authorship: String,
    #[serde(default)]
    pub head_version: Option<String>,
    #[serde(default)]
    pub versions: Vec<HistoryEntry>,
}

/// Body of `POST /runner/skills/{id}/rollback`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RollbackReply {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub devices: Vec<String>,
}

/// A protocol-level refusal from one of the authoring endpoints (401, 403,
/// 404, 409, 422, 426, 503). Anything else non-2xx is an `Err`.
#[derive(Debug, Clone, Default)]
pub struct AuthoringRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub suggestions: Vec<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AuthoringReply<T> {
    Done(T),
    Refused(AuthoringRefusal),
}

/// Body of a 200 from `POST /portal/custom-tools/skill/{id}/publish`.
#[derive(Debug, Clone, Deserialize)]
pub struct SharedSkill {
    #[serde(default)]
    pub adoption_status: String,
    #[serde(default)]
    pub visibility: String,
    #[serde(default)]
    pub shared_skill_id: Option<String>,
    #[serde(default)]
    pub shared_skill_uuid: Option<String>,
}

/// Like [`error_code_and_message`], plus the `suggestions` and `files` lists
/// some refusals carry.
fn authoring_refusal(status: u16, body: &str) -> AuthoringRefusal {
    let (code, message) = error_code_and_message(body);
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let detail = v.get("detail").unwrap_or(&v);
    let list = |key: &str| -> Vec<String> {
        detail
            .get(key)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|e| e.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    // The 426 body is top-level `{code, min}` rather than under `detail`.
    let code = if code.is_empty() {
        v.get("code")
            .and_then(|c| c.as_str())
            .unwrap_or_default()
            .to_string()
    } else {
        code
    };
    // The authoring endpoints put the text under `detail.detail`.
    let message = detail
        .get("detail")
        .and_then(|m| m.as_str())
        .map(str::to_string)
        .unwrap_or(message);
    AuthoringRefusal {
        status,
        code,
        message,
        suggestions: list("suggestions"),
        files: list("files"),
    }
}

/// Pull `(code, message)` out of a FastAPI error body: `detail` is either an
/// object with `code`/`message`, or a bare string.
fn error_code_and_message(body: &str) -> (String, String) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return (String::new(), body.chars().take(200).collect());
    };
    let detail = v.get("detail").unwrap_or(&v);
    if let Some(s) = detail.as_str() {
        return (s.to_string(), s.to_string());
    }
    let code = detail
        .get("code")
        .or_else(|| detail.get("error"))
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();
    let message = detail
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or(code.as_str())
        .to_string();
    (code, message)
}

/// Does an HTTP 403 body carry the backend's `artifact_revoked` code
/// (`{"detail": {"code": "artifact_revoked", "message": ...}}`)? Returns the
/// message when it does.
pub fn artifact_revoked_message(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let detail = v.get("detail")?;
    if detail.get("code").and_then(|c| c.as_str()) != Some("artifact_revoked") {
        return None;
    }
    Some(
        detail
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("artifact revoked by administrator")
            .to_string(),
    )
}

/// Skill detail returned by `GET /portal/skills/{skill_id}`.
#[derive(Debug, Deserialize, Clone)]
pub struct SkillDetail {
    pub skill_id: String,
    pub name: String,
    pub latest_version: Option<String>,
    pub publisher_name: Option<String>,
    pub description: Option<String>,
}

// ── Preinstall governance wire types ─────────────────────────────────────────

/// Publisher identity returned inside `PreinstallGovernance`.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallPublisher {
    pub id: String,
    pub name: String,
    pub verified: bool,
    pub verified_at: Option<String>,
}

/// Org-scoped policy status for the skill.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallPolicy {
    /// "approved" | "pending" | "blocked"
    pub status: String,
    pub org_id: Option<String>,
    pub message: Option<String>,
}

/// A single scope (permission) the skill requests.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallScope {
    pub name: String,
    pub description: Option<String>,
    pub risk_level: Option<String>,
}

/// Static-analysis scan result.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallScan {
    /// "clean" | "flagged" | "unknown"
    pub verdict: String,
    pub scanner: Option<String>,
    pub scanned_at: Option<String>,
    pub findings_count: Option<u32>,
}

/// Last-audit metadata.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallAudit {
    pub last_audited_at: Option<String>,
    pub auditor: Option<String>,
}

/// Aggregated pre-install governance data returned by `GET /skills/{id}/preinstall`.
#[derive(Debug, Deserialize, Clone)]
pub struct PreinstallGovernance {
    pub publisher: PreinstallPublisher,
    pub policy: PreinstallPolicy,
    #[serde(default)]
    pub scopes_requested: Vec<PreinstallScope>,
    pub scan: Option<PreinstallScan>,
    pub audit: Option<PreinstallAudit>,
}

// ── Import preview / submit wire types ───────────────────────────────────────

/// Classification result from `POST /runner/import/preview`.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ImportPreview {
    /// "github_url" | "raw_skill_md" | "npx_command" | "mcp_json" | "generic_ref"
    pub input_type: String,
    pub description: String,
    pub raw_input: String,
    pub server_name: Option<String>,
    pub proposed_name: Option<String>,
}

/// Wire response from `POST /runner/import/submit`.
#[derive(Debug, Deserialize)]
struct ImportSubmitResponse {
    /// "skill_scaffolded" | "mcp_server_requested" | "skill_submitted"
    pub outcome_type: String,
    pub bundle_path: Option<String>,
    pub server_name: Option<String>,
    pub submission_id: Option<String>,
    pub status: Option<String>,
}

/// A single approved MCP server entry returned by the registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovedServerEntry {
    /// Stable identifier used for tool namespacing (e.g. `"github"`).
    pub server_id: String,
    /// Human-readable display name.
    pub name: String,
    /// Transport variant: `"http"`, `"gateway"`, or `"stdio"`.
    pub transport_type: String,
    /// Base URL for HTTP/gateway backends; `None` for stdio.
    pub url: Option<String>,
    /// Priority for tool budget allocation (higher = served first).
    pub priority: u8,
}

/// Response from the approved-servers endpoint.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApprovedServersResponse {
    pub servers: Vec<ApprovedServerEntry>,
}

/// What the backend did with an audit batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditUpload {
    Accepted,
    /// Refused for its content (HTTP 400, 413 or 422): sending the same rows
    /// again can never succeed.
    Rejected(u16),
}

/// A single audit event ready for upload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEventPayload {
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

/// A multipart name field (a skill's slug or catalog name) as it is sent:
/// [`form_text`], but a name the guard had to cut is refused rather than
/// sent, so the backend never creates a skill named after the cut text. The
/// upload stays held and is tried again later.
fn form_name(what: &'static str, text: &str) -> Result<String> {
    let sent = form_text(what, text);
    if sent == crate::upload_guard::CUT_TEXT && text != crate::upload_guard::CUT_TEXT {
        anyhow::bail!("{what}: the name still names this computer's user, so it was not sent");
    }
    Ok(sent)
}

/// One multipart text field as it is sent: on Windows masked and guarded
/// (`upload_guard::guard_path_text`) as the last step; on macOS and Linux
/// exactly `text`. The `file` part (the skill tarball) is the user's files
/// and is never rewritten.
fn form_text(what: &'static str, text: &str) -> String {
    #[cfg(windows)]
    {
        crate::upload_guard::guard_path_text(
            what,
            text,
            &crate::mask_context::MaskContext::current(),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = what;
        text.to_string()
    }
}

/// Copy of `events` with local user names masked in every payload string.
pub fn mask_audit_batch(events: &[AuditEventPayload]) -> Vec<AuditEventPayload> {
    let mut out = events.to_vec();
    for e in &mut out {
        crate::path_mask::mask_json(&mut e.payload);
    }
    out
}

// ── RegistryClient (HTTP implementation) ─────────────────────────────────────

/// HTTP client for the Scenery registry.
///
/// Handles policy lookup, artifact metadata, package downloads, and audit
/// upload. Has no local state — use [`HttpPolicyClient`] for cached policy.
///
/// `auth_token` and `device_id` are interior-mutable (`Mutex<Option<String>>`)
/// so the daemon's sync loop can update them on a shared `Arc<RegistryClient>`
/// without needing exclusive ownership.  Contention is negligible: both fields
/// are read only by HTTP call sites (one at a time in the blocking sync thread)
/// and written only by the sync/refresh loops.
pub struct RegistryClient {
    pub base_url: String,
    pub http: reqwest::blocking::Client,
    auth_token: Mutex<Option<String>>,
    /// Backend-assigned device UUID stored in `sync_state` under key
    /// `"device_id"`.  Sent as `X-Device-ID` on audit uploads so the backend
    /// can attribute events to an org even when the Bearer token is scoped to
    /// a user rather than a device.
    device_id: Mutex<Option<String>>,
}

/// Copy `resp` to `dest`, aborting past `max_bytes`; returns the hex SHA-256.
fn stream_to_file(
    resp: &mut reqwest::blocking::Response,
    dest: &Utf8Path,
    max_bytes: u64,
) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut out =
        std::fs::File::create(dest).with_context(|| format!("failed to create {dest}"))?;
    let mut buf = [0u8; 65536];
    let mut total: u64 = 0;
    loop {
        let n = resp
            .read(&mut buf)
            .context("error reading download stream")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max_bytes {
            anyhow::bail!("artifact exceeded the {max_bytes}-byte limit");
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .context("error writing download to disk")?;
    }
    Ok(hex::encode(hasher.finalize()))
}

impl RegistryClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            // The shared client: every RegistryClient reuses one connection
            // pool (same 5 s connect / 30 s total timeouts as before).
            http: crate::http::shared_blocking_client().expect("HTTP client should build"),
            auth_token: Mutex::new(None),
            device_id: Mutex::new(None),
        }
    }

    /// Set the Bearer auth token for authenticated requests (consuming).
    pub fn with_auth(self, token: impl Into<String>) -> Self {
        if let Ok(mut guard) = self.auth_token.lock() {
            *guard = Some(token.into());
        }
        self
    }

    /// Install the stored access token for this client's registry, if the
    /// user is logged in (consuming). Not logged in, or a token-store error,
    /// leaves the client anonymous so calls the backend still allows
    /// anonymously keep working.
    pub fn with_stored_auth(self, state: &AppState) -> Self {
        match crate::auth::load_tokens(state, &self.base_url) {
            Ok(Some(tokens)) if !tokens.access_token.is_empty() => {
                self.with_auth(tokens.access_token)
            }
            Ok(_) => self,
            Err(e) => {
                debug!(error = %e, "could not load stored auth token; continuing anonymously");
                self
            }
        }
    }

    /// Set the auth token on an existing client.
    ///
    /// Safe to call from any thread even when the client is behind `Arc<…>`.
    pub fn set_auth(&self, token: impl Into<String>) {
        if let Ok(mut guard) = self.auth_token.lock() {
            *guard = Some(token.into());
        }
    }

    /// Clear the stored auth token (e.g. on logout or token expiry).
    pub fn clear_auth(&self) {
        if let Ok(mut guard) = self.auth_token.lock() {
            *guard = None;
        }
    }

    /// Set the backend device UUID used as `X-Device-ID` on audit uploads.
    ///
    /// This is the UUID the backend assigned at device registration and stored
    /// in `sync_state` under key `"device_id"`.  It must be set by the daemon
    /// sync loop so audit events are attributed to the correct org.
    pub fn set_device_id(&self, id: impl Into<String>) {
        if let Ok(mut guard) = self.device_id.lock() {
            *guard = Some(id.into());
        }
    }

    /// Return a clone of the stored auth token, if any.
    fn get_auth_token(&self) -> Option<String> {
        self.auth_token.lock().ok().and_then(|g| g.clone())
    }

    /// Return a clone of the stored device ID, if any.
    fn get_device_id(&self) -> Option<String> {
        self.device_id.lock().ok().and_then(|g| g.clone())
    }

    /// Fetch the list of approved backend MCP servers for this device.
    pub fn fetch_approved_servers(&self) -> Result<ApprovedServersResponse> {
        let url = format!(
            "{}/api/runner/approved-servers",
            self.base_url.trim_end_matches('/')
        );
        debug!(url, "fetching approved servers");

        let mut req = self.http.get(&url);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            if status == reqwest::StatusCode::FORBIDDEN && crate::auth::is_user_revoked_body(&body)
            {
                return Err(anyhow::Error::new(crate::auth::UserRevokedError));
            }
            anyhow::bail!("registry returned HTTP {status} for approved servers: {body}");
        }

        resp.json()
            .context("failed to deserialize approved servers response")
    }

    /// Fetch policy from the registry.
    ///
    /// Returns the parsed `Policy` and the TTL in seconds to use for caching.
    pub fn fetch_policy_remote(&self, skill_id: &str) -> Result<(Policy, u64)> {
        let url = format!(
            "{}/skills/{}/policy",
            self.base_url.trim_end_matches('/'),
            skill_id
        );
        debug!(url, "fetching policy from registry");

        let resp = self
            .http
            .get(&url)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for policy {skill_id}: {body}");
        }

        let wire: PolicyApiResponse = resp
            .json()
            .context("failed to deserialize policy response")?;

        let ttl = wire.policy_ttl_seconds.unwrap_or(86400);
        let policy = policy_from_wire(wire)?;
        Ok((policy, ttl))
    }

    /// Fetch the current policy for a specific skill (no-cache, single call).
    pub fn fetch_skill_policy(&self, skill_id: &str) -> Result<SkillPolicyResponse> {
        let url = format!(
            "{}/skills/{}/policy",
            self.base_url.trim_end_matches('/'),
            skill_id
        );
        let resp = self
            .http
            .get(&url)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for skill policy {skill_id}: {body}");
        }

        let wire: PolicyApiResponse = resp
            .json()
            .context("failed to deserialize skill policy response")?;

        Ok(SkillPolicyResponse {
            skill_id: wire.skill_id,
            status: wire.status,
            minimum_allowed_version: wire.minimum_allowed_version,
            blocked_message: wire.blocked_message,
        })
    }

    /// Report an audit batch to the registry.
    ///
    /// Sends the device Bearer token if one has been set via [`set_auth`].
    /// The backend requires authentication on `POST /api/runner/audit`; if no
    /// token is present the request is sent unauthenticated and will be
    /// rejected with 401 once the backend enables auth enforcement.
    /// `POST /api/runner/audit`. `Ok(Rejected)` for a 400, 413 or 422 (the
    /// same bytes can never succeed, so the caller splits or drops the
    /// batch); a network failure, 401, 5xx or any other status is `Err`, so
    /// the rows stay queued.
    pub fn upload_audit_batch(&self, events: &[AuditEventPayload]) -> Result<AuditUpload> {
        if events.is_empty() {
            return Ok(AuditUpload::Accepted);
        }

        let url = format!("{}/api/runner/audit", self.base_url.trim_end_matches('/'));
        debug!(url, count = events.len(), "uploading audit batch");

        // Mask local user names at the upload boundary; the buffered rows in
        // state.db stay as written.
        let masked = mask_audit_batch(events);
        let mut req = self.http.post(&url).guarded_json("audit upload", &masked);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }
        // X-Device-ID enables the backend to attribute audit events to an org.
        // Without it, events persist but are invisible in the admin Activity Log
        // because the org FK is null.  The value is the backend-assigned device
        // UUID stored in sync_state under "device_id".
        if let Some(id) = self.get_device_id() {
            req = req.header("X-Device-ID", id);
        }

        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();
        if status.is_success() {
            return Ok(AuditUpload::Accepted);
        }
        if matches!(status.as_u16(), 400 | 413 | 422) {
            return Ok(AuditUpload::Rejected(status.as_u16()));
        }
        let body = resp.text().unwrap_or_default();
        anyhow::bail!("audit upload failed (HTTP {status}): {body}");
    }

    /// Upload crash records (`POST /api/sync/crash-reports`, at most 10).
    ///
    /// Needs the device Bearer token and `X-Device-ID`, like the snapshot.
    /// Returns `Ok` when the backend took the batch, and also for a 400/413/422
    /// rejection (retrying the same bytes can never succeed, so the caller
    /// should drop them). Auth failures (401/403/404), 429 and 5xx are `Err`
    /// so the records stay queued.
    pub fn upload_crash_reports(&self, reports: &[crate::crash::CrashRecord]) -> Result<()> {
        let url = format!(
            "{}/api/sync/crash-reports",
            self.base_url.trim_end_matches('/')
        );
        let token = self
            .get_auth_token()
            .context("no auth token set; cannot upload crash reports")?;
        let device_id = self
            .get_device_id()
            .context("no device_id set; cannot upload crash reports")?;
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .header("X-Device-ID", device_id)
            .guarded_json(
                "crash report upload",
                &serde_json::json!({ "reports": reports }),
            )
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        if matches!(status.as_u16(), 400 | 413 | 422) {
            warn!(%status, "registry rejected crash reports; dropping them");
            return Ok(());
        }
        anyhow::bail!("registry returned HTTP {status} for crash reports")
    }

    /// Fetch the full desired-state snapshot: `{"installations": [...],
    /// "mcp_installations": [...]}`, byte-identical to the SSE `snapshot`
    /// event's payload.
    ///
    /// This is the periodic-tick safety net for a dropped SSE delta (see
    /// `run_sync_tick` in `scenery-daemon`): the SSE stream only
    /// re-converges on reconnect, so a single lost event while the
    /// connection stays healthy would otherwise sit un-reconciled
    /// indefinitely. Callers deserialize the returned JSON body into a
    /// `SyncEvent::Snapshot` and feed it through the same reconciler diff
    /// path the SSE snapshot event uses.
    ///
    /// Requires both a Bearer token ([`set_auth`](Self::set_auth)) and a
    /// device ID ([`set_device_id`](Self::set_device_id)) to be set — the
    /// backend 400s without `X-Device-ID` and 404s for a device the caller
    /// doesn't own.
    pub fn fetch_sync_snapshot(&self) -> Result<String> {
        let url = format!("{}/api/sync/snapshot", self.base_url.trim_end_matches('/'));
        debug!(url, "fetching desired-state snapshot (periodic reconcile)");

        let token = self
            .get_auth_token()
            .context("no auth token set — cannot fetch sync snapshot")?;
        let device_id = self
            .get_device_id()
            .context("no device_id set — cannot fetch sync snapshot")?;

        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .header("X-Device-ID", device_id)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for sync snapshot: {body}");
        }

        resp.text()
            .context("failed to read sync snapshot response body")
    }

    /// Health check — returns `Ok(true)` if the registry is reachable.
    pub fn health_check(&self) -> Result<bool> {
        let url = format!("{}/health", self.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .get(&url)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        Ok(resp.status().is_success())
    }

    /// Fetch artifact metadata for a specific skill version.
    pub fn fetch_artifact_metadata(
        &self,
        skill_id: &str,
        version: &str,
    ) -> Result<ArtifactMetadata> {
        let url = format!(
            "{}/skills/{}/versions/{}",
            self.base_url.trim_end_matches('/'),
            crate::safe_path::encode_segment(skill_id),
            crate::safe_path::encode_segment(version)
        );
        debug!(url, "fetching artifact metadata");

        // Identify ourselves: a private (adopted) skill is only served to the
        // user who owns it. Catalog skills are served either way.
        let mut req = self.http.get(&url);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!(
                "registry returned HTTP {status} for artifact {skill_id}@{version}: {body}"
            );
        }

        resp.json()
            .context("failed to deserialize artifact metadata")
    }

    /// Download an artifact to `dest`, verifying its SHA-256 hash.
    ///
    /// `download_url` must be on the registry's own origin (proxy mode; this
    /// also keeps the bearer token from ever leaving it, L3), redirects are
    /// not followed, and at most `max_bytes` are read. The file at `dest` is
    /// created (or overwritten) and removed again on any failure.
    pub fn download_artifact(
        &self,
        download_url: &str,
        expected_sha256: &str,
        max_bytes: u64,
        dest: &Utf8Path,
    ) -> Result<()> {
        debug!(url = download_url, dest = %dest, "downloading artifact");
        anyhow::ensure!(
            crate::registry_url::same_origin(download_url, &self.base_url),
            "artifact download_url is not on the registry origin"
        );
        let max_bytes = max_bytes.min(MAX_ARTIFACT_BYTES);

        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build download client")?;
        let mut req = http.get(download_url);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }
        let mut resp = req
            .send_tracked()
            .with_context(|| format!("failed to download artifact from {download_url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            anyhow::bail!("artifact download returned HTTP {status}");
        }
        if resp.content_length().is_some_and(|n| n > max_bytes) {
            anyhow::bail!("artifact larger than the {max_bytes}-byte limit");
        }

        let result = stream_to_file(&mut resp, dest, max_bytes);
        let actual = match result {
            Ok(h) => h,
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                return Err(e);
            }
        };
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            let _ = std::fs::remove_file(dest);
            anyhow::bail!("artifact hash mismatch: expected {expected_sha256}, got {actual}");
        }

        debug!("artifact hash verified");
        Ok(())
    }

    /// Search the registry for skills matching `query`.
    ///
    /// Requires a Bearer token ([`set_auth`](Self::set_auth)) — the backend's
    /// `GET /portal/skills` requires an authenticated portal user and 401s
    /// without one.
    pub fn search_skills(&self, query: &str) -> Result<Vec<SearchResult>> {
        let url = format!(
            "{}/portal/skills?search={}",
            self.base_url.trim_end_matches('/'),
            urlencoding::encode(query)
        );
        debug!(url, "searching skills");

        let token = self
            .get_auth_token()
            .context("no auth token set — cannot search skills")?;

        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for search: {body}");
        }

        let wire: SearchApiResponse = resp
            .json()
            .context("failed to deserialize search response")?;
        Ok(wire.items)
    }

    /// Fetch skill detail including latest version info.
    pub fn fetch_skill_detail(&self, skill_id: &str) -> Result<SkillDetail> {
        let url = format!(
            "{}/portal/skills/{}",
            self.base_url.trim_end_matches('/'),
            skill_id
        );
        debug!(url, "fetching skill detail");

        // The backend strips detail fields for anonymous callers, so identify
        // ourselves when logged in. Still callable anonymously.
        let mut req = self.http.get(&url);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for skill {skill_id}: {body}");
        }

        resp.json()
            .context("failed to deserialize skill detail response")
    }

    /// Check the lifecycle status of a batch of skills.
    ///
    /// Calls `POST /skills/status`. Returns an error if unreachable or non-success.
    /// Callers should handle errors by skipping lifecycle checks.
    pub fn check_skill_status(&self, skill_ids: &[String]) -> Result<SkillStatusResponse> {
        if skill_ids.is_empty() {
            return Ok(SkillStatusResponse {
                statuses: std::collections::HashMap::new(),
                unknown: vec![],
            });
        }

        let url = format!("{}/skills/status", self.base_url.trim_end_matches('/'));
        let body = serde_json::json!({ "skill_ids": skill_ids });
        debug!(url, "checking skill lifecycle status");

        let resp = self
            .http
            .post(&url)
            .guarded_json("skill status check", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for skill status check: {body}");
        }

        resp.json()
            .context("failed to deserialize skill status response")
    }

    /// Upload a SKILL.md source tree to the registry compile endpoint and publish.
    ///
    /// Posts a gzipped tar to `POST /portal/skills/compile` with `publish=true`.
    /// Requires auth token to be set via [`with_auth`].
    ///
    /// When `publish_from_discovery_id` is `Some`, the form field
    /// `publish_from_discovery_id` is attached so the backend can auto-fill
    /// missing frontmatter (`version`, `publisher`) from the catalog Skill stub
    /// that the adopt flow created.  Pass `None` for CLI-driven publishes where
    /// the SKILL.md is already complete.
    pub fn compile_and_publish(
        &self,
        source_tar_gz_bytes: Vec<u8>,
        publish_from_discovery_id: Option<&str>,
        duplicate_resolution: Option<&str>,
    ) -> Result<CompilePublishResponse> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;

        let base = self.base_url.trim_end_matches('/');
        let url = format!("{base}/portal/skills/compile");
        debug!(
            url,
            size_bytes = source_tar_gz_bytes.len(),
            discovery_id = publish_from_discovery_id,
            "uploading SKILL.md tree"
        );

        let file_part = reqwest::blocking::multipart::Part::bytes(source_tar_gz_bytes)
            .file_name("skill-source.tar.gz")
            .mime_str("application/gzip")
            .context("invalid MIME type for source upload")?;

        let mut form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part)
            .text("publish", "true");

        if let Some(discovery_id) = publish_from_discovery_id {
            form = form.text(
                "publish_from_discovery_id",
                form_text("skill publish discovery_id", discovery_id),
            );
        }
        if let Some(resolution) = duplicate_resolution {
            form = form.text(
                "duplicate_resolution",
                form_text("skill publish duplicate_resolution", resolution),
            );
        }

        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .multipart(form)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();

        if status == reqwest::StatusCode::CONFLICT {
            // Duplicate detected and no resolution supplied — surface the
            // report so the CLI can print it and prompt for --on-duplicate.
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("DUPLICATE_CONFLICT: {body}");
        }

        if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
            let body = resp.text().unwrap_or_default();
            let errors_msg = parse_compile_errors(&body);
            anyhow::bail!("publish rejected (422): {errors_msg}");
        }

        if status == reqwest::StatusCode::ACCEPTED {
            return resp
                .json()
                .context("failed to deserialize 202 compile response");
        }

        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("compile/publish failed (HTTP {status}): {body}");
        }

        resp.json()
            .context("failed to deserialize compile publish response")
    }

    /// Upload a skill tree to `POST /runner/skills/auto-manage` (user bearer
    /// only). Multipart fields: `file` (tar.gz from [`crate::pack`]), `slug`,
    /// `tree_hash`, `device_id`, `source_path`, `mode`, and `discovery_id`
    /// when known. A retry with the same (user, device, tree_hash) returns
    /// `idempotent: true`.
    ///
    /// Uses its own client with [`AUTO_MANAGE_TIMEOUT`]: the backend compiles
    /// and scans before answering.
    pub fn auto_manage(&self, req: AutoManageRequest<'_>) -> Result<AutoManageReply> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;
        let url = format!(
            "{}/runner/skills/auto-manage",
            self.base_url.trim_end_matches('/')
        );
        debug!(
            url,
            size_bytes = req.tar_gz.len(),
            slug = req.slug,
            mode = req.mode,
            "auto-manage: uploading skill"
        );
        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(AUTO_MANAGE_TIMEOUT)
            .build()
            .context("failed to build the auto-manage HTTP client")?;

        let file_part = reqwest::blocking::multipart::Part::bytes(req.tar_gz)
            .file_name("skill-source.tar.gz")
            .mime_str("application/gzip")
            .context("invalid MIME type for auto-manage upload")?;
        let mut form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part)
            .text("slug", form_name("auto-manage slug", req.slug)?)
            .text(
                "tree_hash",
                form_text("auto-manage tree_hash", req.tree_hash),
            )
            .text(
                "device_id",
                form_text("auto-manage device_id", req.device_id),
            )
            .text(
                "source_path",
                form_text(
                    "auto-manage source_path",
                    &crate::path_mask::mask_user_paths(req.source_path),
                ),
            )
            .text("mode", form_text("auto-manage mode", req.mode));
        if let Some(id) = req.discovery_id {
            form = form.text("discovery_id", form_text("auto-manage discovery_id", id));
        }

        let resp = http
            .post(&url)
            .bearer_auth(token)
            .multipart(form)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            let parsed: AutoManageResponse = resp
                .json()
                .context("failed to deserialize auto-manage response")?;
            return Ok(AutoManageReply::Done(parsed));
        }
        let code = status.as_u16();
        let body = resp.text().unwrap_or_default();
        if matches!(code, 401 | 403 | 404 | 409) {
            let (c, message) = error_code_and_message(&body);
            return Ok(AutoManageReply::Refused(AutoManageRefusal {
                status: code,
                code: c,
                message,
            }));
        }
        anyhow::bail!("auto-manage failed (HTTP {status}): {body}")
    }

    /// Register a freshly scaffolded skill (`POST /runner/skills/register`,
    /// user bearer): same private ingest as [`Self::auto_manage`] but needs no
    /// discovery row. Idempotent per (owner, slug, tree hash).
    pub fn register_skill(
        &self,
        req: RegisterSkillRequest<'_>,
    ) -> Result<AuthoringReply<AutoManageResponse>> {
        let file_part = reqwest::blocking::multipart::Part::bytes(req.tar_gz)
            .file_name("skill-source.tar.gz")
            .mime_str("application/gzip")
            .context("invalid MIME type for register upload")?;
        let form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part)
            .text("slug", form_name("skill register slug", req.slug)?)
            .text(
                "tree_hash",
                form_text("skill register tree_hash", req.tree_hash),
            )
            .text(
                "device_id",
                form_text("skill register device_id", req.device_id),
            )
            .text("mode", form_text("skill register mode", req.mode));
        self.authoring_post("/runner/skills/register", form)
    }

    /// Upload the edited tree of a managed skill as a private version (own
    /// skill) or a branch (catalog skill), `POST /runner/skills/{id}/versions/local`.
    /// The server scans it and alerts; it never blocks.
    pub fn upload_local_version(
        &self,
        req: LocalVersionRequest<'_>,
    ) -> Result<AuthoringReply<LocalVersionResponse>> {
        let file_part = reqwest::blocking::multipart::Part::bytes(req.tar_gz)
            .file_name("skill-source.tar.gz")
            .mime_str("application/gzip")
            .context("invalid MIME type for local-version upload")?;
        let mut form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part)
            .text(
                "tree_hash",
                form_text("local version tree_hash", req.tree_hash),
            )
            .text(
                "device_id",
                form_text("local version device_id", req.device_id),
            );
        if let Some(b) = req.base_version {
            form = form.text("base_version", form_text("local version base_version", b));
        }
        let encoded: String = req
            .skill_id
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        self.authoring_post(&format!("/runner/skills/{encoded}/versions/local"), form)
    }

    /// Report the local-edit state of an install (`PATCH /api/installations/{id}`
    /// with `state: installed` plus the branch fields). A pure branch report:
    /// the backend does not treat it as an install. Best effort for callers.
    pub fn report_branch_state(
        &self,
        installation_id: &str,
        report: &BranchReport<'_>,
    ) -> Result<()> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; cannot tell the registry"))?;
        let url = format!(
            "{}/api/installations/{}",
            self.base_url.trim_end_matches('/'),
            installation_id
        );
        let mut body = serde_json::json!({
            "state": "installed",
            "branch_state": report.branch_state,
        });
        if let Some(b) = report.base_version {
            body["base_version"] = serde_json::json!(b);
        }
        if let Some(l) = report.local_version_id {
            body["local_version_id"] = serde_json::json!(l);
        }
        let resp = self
            .http
            .patch(&url)
            .bearer_auth(token)
            .guarded_json("branch report", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        anyhow::bail!("branch report failed (HTTP {status})")
    }

    /// Percent-encode a skill id for a path segment.
    fn encode_segment(id: &str) -> String {
        id.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    }

    /// One runner-authenticated request answering JSON (Phase 9b endpoints).
    fn runner_json<T: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<AuthoringReply<T>> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;
        let url = format!("{}{path}", self.base_url.trim_end_matches('/'));
        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(AUTO_MANAGE_TIMEOUT)
            .build()
            .context("failed to build the registry HTTP client")?;
        let mut req = http.request(method, &url).bearer_auth(token);
        if let Some(b) = body {
            req = req.guarded_json("authoring request", &b);
        }
        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(AuthoringReply::Done(resp.json().with_context(|| {
                format!("failed to deserialize the response of {path}")
            })?));
        }
        let code = status.as_u16();
        let text = resp.text().unwrap_or_default();
        if matches!(code, 401 | 403 | 404 | 409 | 422 | 426 | 503) {
            return Ok(AuthoringReply::Refused(authoring_refusal(code, &text)));
        }
        anyhow::bail!("{path} failed (HTTP {status}): {text}")
    }

    /// The server's merge of this device's branch onto the catalog head
    /// (`GET /runner/skills/{id}/merge-preview`, runner >= 2.6.0).
    pub fn merge_preview(
        &self,
        skill_id: &str,
        device_id: &str,
    ) -> Result<AuthoringReply<MergePreview>> {
        self.runner_json(
            reqwest::Method::GET,
            &format!(
                "/runner/skills/{}/merge-preview?device_id={}",
                Self::encode_segment(skill_id),
                Self::encode_segment(device_id)
            ),
            None,
        )
    }

    /// Download the tree of one of the user's own local versions as a gzip tar
    /// (`GET /runner/skills/{id}/local-versions/{version_id}/source`).
    pub fn download_local_version_source(
        &self,
        skill_id: &str,
        version_id: &str,
    ) -> Result<AuthoringReply<Vec<u8>>> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;
        let path = format!(
            "/runner/skills/{}/local-versions/{}/source",
            Self::encode_segment(skill_id),
            Self::encode_segment(version_id)
        );
        let url = format!("{}{path}", self.base_url.trim_end_matches('/'));
        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(AUTO_MANAGE_TIMEOUT)
            .build()
            .context("failed to build the registry HTTP client")?;
        let resp = http
            .get(&url)
            .bearer_auth(token)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            let bytes = resp.bytes().context("failed to read the version source")?;
            return Ok(AuthoringReply::Done(bytes.to_vec()));
        }
        let code = status.as_u16();
        let text = resp.text().unwrap_or_default();
        if matches!(code, 401 | 403 | 404 | 409 | 422 | 426 | 503) {
            return Ok(AuthoringReply::Refused(authoring_refusal(code, &text)));
        }
        anyhow::bail!("{path} failed (HTTP {status}): {text}")
    }

    /// Submit this device's branch of a catalog skill for IT review
    /// (`POST /runner/skills/{id}/change-requests`). 409 `needs_rebase` when the
    /// catalog head moved on: merge first.
    pub fn submit_change_request(
        &self,
        skill_id: &str,
        device_id: &str,
        notes: Option<&str>,
    ) -> Result<AuthoringReply<ChangeRequestReply>> {
        let mut body = serde_json::json!({ "device_id": device_id });
        if let Some(n) = notes {
            body["notes"] = serde_json::json!(n);
        }
        self.runner_json(
            reqwest::Method::POST,
            &format!(
                "/runner/skills/{}/change-requests",
                Self::encode_segment(skill_id)
            ),
            Some(body),
        )
    }

    /// Version history for the signed-in user (`GET /runner/skills/{id}/history`).
    pub fn skill_history(&self, skill_id: &str) -> Result<AuthoringReply<SkillHistory>> {
        self.runner_json(
            reqwest::Method::GET,
            &format!("/runner/skills/{}/history", Self::encode_segment(skill_id)),
            None,
        )
    }

    /// Re-pin this user's device(s) to an earlier version
    /// (`POST /runner/skills/{id}/rollback`).
    pub fn skill_rollback(
        &self,
        skill_id: &str,
        version: &str,
        device_id: Option<&str>,
    ) -> Result<AuthoringReply<RollbackReply>> {
        let mut body = serde_json::json!({ "version": version });
        if let Some(d) = device_id {
            body["device_id"] = serde_json::json!(d);
        }
        self.runner_json(
            reqwest::Method::POST,
            &format!("/runner/skills/{}/rollback", Self::encode_segment(skill_id)),
            Some(body),
        )
    }

    /// Scan preview of a tree (`POST /runner/skills/preview-scan`): verdict,
    /// gate decision and redacted findings. Stores nothing.
    pub fn preview_scan(
        &self,
        tar_gz: Vec<u8>,
        slug: &str,
        catalog_name: Option<&str>,
    ) -> Result<AuthoringReply<PreviewScan>> {
        let file_part = reqwest::blocking::multipart::Part::bytes(tar_gz)
            .file_name("skill-source.tar.gz")
            .mime_str("application/gzip")
            .context("invalid MIME type for preview-scan upload")?;
        let mut form = reqwest::blocking::multipart::Form::new()
            .part("file", file_part)
            .text("slug", form_name("skill preview-scan slug", slug)?);
        if let Some(n) = catalog_name {
            form = form.text(
                "catalog_name",
                form_name("skill preview-scan catalog_name", n)?,
            );
        }
        self.authoring_post("/runner/skills/preview-scan", form)
    }

    fn authoring_post<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        form: reqwest::blocking::multipart::Form,
    ) -> Result<AuthoringReply<T>> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;
        let url = format!("{}{path}", self.base_url.trim_end_matches('/'));
        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(AUTO_MANAGE_TIMEOUT)
            .build()
            .context("failed to build the authoring HTTP client")?;
        let resp = http
            .post(&url)
            .bearer_auth(token)
            .multipart(form)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(AuthoringReply::Done(resp.json().with_context(|| {
                format!("failed to deserialize the response of {path}")
            })?));
        }
        let code = status.as_u16();
        let body = resp.text().unwrap_or_default();
        if matches!(code, 401 | 403 | 404 | 409 | 422 | 426 | 503) {
            return Ok(AuthoringReply::Refused(authoring_refusal(code, &body)));
        }
        anyhow::bail!("{path} failed (HTTP {status}): {body}")
    }

    /// Share the user's own private skill to the org catalog
    /// (`POST /portal/custom-tools/skill/{uuid}/publish`, user bearer). The
    /// backend publishes a derived catalog copy through the normal scan gate;
    /// `catalog_name` is the name to publish under, `version` the private
    /// version the user previewed.
    pub fn share_private_skill(
        &self,
        skill_uuid: &str,
        catalog_name: &str,
        version: &str,
        group_ids: &[String],
        force_review: bool,
    ) -> Result<AuthoringReply<SharedSkill>> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; run `scenery auth login` first"))?;
        let url = format!(
            "{}/portal/custom-tools/skill/{skill_uuid}/publish",
            self.base_url.trim_end_matches('/')
        );
        let mut body = serde_json::json!({ "catalog_name": catalog_name, "version": version });
        if !group_ids.is_empty() {
            body["group_ids"] = serde_json::json!(group_ids);
        }
        if force_review {
            body["force_review"] = serde_json::json!(true);
        }
        let http = crate::http::blocking_client_builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(AUTO_MANAGE_TIMEOUT)
            .build()
            .context("failed to build the share HTTP client")?;
        let resp = http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("skill share", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(AuthoringReply::Done(
                resp.json()
                    .context("failed to deserialize the share response")?,
            ));
        }
        let code = status.as_u16();
        let text = resp.text().unwrap_or_default();
        if matches!(code, 401 | 403 | 404 | 409 | 422 | 503) {
            return Ok(AuthoringReply::Refused(authoring_refusal(code, &text)));
        }
        anyhow::bail!("share failed (HTTP {status}): {text}")
    }

    /// Tell the registry the user uninstalled their OWN auto-managed skill
    /// (`POST /runner/skills/user-uninstall`, user bearer) so it archives the
    /// private copy (not revoke; the portal can reinstall it). Best effort for
    /// callers: a shared catalog skill is never archived server-side.
    /// `Ok(true)` = archived, `Ok(false)` = the backend left it alone (or the
    /// backend predates the call).
    pub fn notify_own_skill_uninstalled(&self, skill_id: &str, local_edits: bool) -> Result<bool> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; cannot tell the registry"))?;
        let url = format!(
            "{}/runner/skills/user-uninstall",
            self.base_url.trim_end_matches('/')
        );
        let mut body = serde_json::json!({ "skill_id": skill_id, "local_edits": local_edits });
        if let Some(d) = self.get_device_id() {
            body["device_id"] = serde_json::Value::String(d);
        }
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("own skill uninstall", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        let status = resp.status();
        if status.is_success() {
            let v: serde_json::Value = resp.json().unwrap_or_default();
            return Ok(v.get("archived").and_then(|a| a.as_bool()).unwrap_or(false));
        }
        if matches!(status.as_u16(), 404 | 405 | 426) {
            return Ok(false);
        }
        anyhow::bail!("user-uninstall failed (HTTP {status})")
    }

    /// `PATCH /api/installations/{id}` `state: deactivated` (user bearer), so the
    /// backend stops listing the install as desired. A 404, 422 or 403 means
    /// there is nothing left to tell ([`nothing_left_to_tell`]).
    pub fn deactivate_installation(&self, installation_id: &str) -> Result<()> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; cannot tell the registry"))?;
        let url = format!(
            "{}/api/installations/{}",
            self.base_url.trim_end_matches('/'),
            installation_id
        );
        let resp = self
            .http
            .patch(&url)
            .bearer_auth(token)
            .guarded_json(
                "deactivation",
                &serde_json::json!({ "state": "deactivated" }),
            )
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        if nothing_left_to_tell(resp.status()) {
            return Ok(());
        }
        anyhow::bail!("deactivate installation failed (HTTP {})", resp.status())
    }

    /// Tell the registry this device no longer has MCP installation
    /// `installation_id` (`PATCH /api/mcp-installations/{id}`, `deactivated`,
    /// the state the daemon reports after an IT deactivation). A 404 (the row
    /// is gone), a 422 (the row is already in the terminal `removed` state)
    /// and a 403 all mean there is nothing left to tell.
    pub fn deactivate_mcp_installation(&self, installation_id: &str) -> Result<()> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; cannot tell the registry"))?;
        let url = format!(
            "{}/api/mcp-installations/{}",
            self.base_url.trim_end_matches('/'),
            installation_id
        );
        let resp = self
            .http
            .patch(&url)
            .bearer_auth(token)
            .guarded_json(
                "deactivation",
                &serde_json::json!({ "state": "deactivated" }),
            )
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        if nothing_left_to_tell(resp.status()) {
            return Ok(());
        }
        anyhow::bail!(
            "deactivate MCP installation failed (HTTP {})",
            resp.status()
        )
    }

    /// Tell the registry this device no longer has plugin installation
    /// `installation_id` (`PATCH /api/plugin-installations/{id}/state`,
    /// `deactivated`). The backend deactivates the plugin's child skill and
    /// MCP rows of this device with it. A 404, 422 or 403 means there is
    /// nothing left to tell ([`nothing_left_to_tell`]).
    pub fn deactivate_plugin_installation(&self, installation_id: &str) -> Result<()> {
        let token = self
            .get_auth_token()
            .ok_or_else(|| anyhow::anyhow!("not authenticated; cannot tell the registry"))?;
        let url = format!(
            "{}/api/plugin-installations/{}/state",
            self.base_url.trim_end_matches('/'),
            installation_id
        );
        let resp = self
            .http
            .patch(&url)
            .bearer_auth(token)
            .guarded_json(
                "deactivation",
                &serde_json::json!({ "state": "deactivated" }),
            )
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;
        if nothing_left_to_tell(resp.status()) {
            return Ok(());
        }
        anyhow::bail!(
            "deactivate plugin installation failed (HTTP {})",
            resp.status()
        )
    }

    /// Fetch aggregated pre-install governance data for a skill.
    ///
    /// Deliberately sends NO `Authorization` header. The backend guards this
    /// route with `_optional_api_key`, which treats a missing header as
    /// "anonymous" but 401s on any Bearer token that isn't `sk_`-prefixed.
    /// `self.auth_token` is the portal OAuth JWT (or a `scn_pat_...` PAT) set
    /// by `auth login` — never an `sk_` key — so attaching it here always
    /// broke this call for a logged-in user. The response itself doesn't
    /// vary by caller identity (see backend `routers/runner.py::get_skill_preinstall`,
    /// which never reads the resolved `api_key`), so anonymous is correct,
    /// not just a workaround.
    pub fn fetch_preinstall_governance(&self, skill_id: &str) -> Result<PreinstallGovernance> {
        let url = format!(
            "{}/skills/{}/preinstall",
            self.base_url.trim_end_matches('/'),
            skill_id
        );
        debug!(url, "fetching preinstall governance");

        let resp = self
            .http
            .get(&url)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            anyhow::bail!("skill '{skill_id}' not found in registry");
        }

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!(
                "registry returned HTTP {status} for preinstall governance of '{skill_id}': {body}"
            );
        }

        resp.json()
            .context("failed to deserialize preinstall governance response")
    }

    /// Ask the registry to classify `raw_input` and return an import preview.
    ///
    /// Calls `POST /runner/import/preview` with Bearer auth.
    /// Requires that `auth_token` be set.
    pub fn runner_import_preview(&self, raw_input: &str) -> Result<ImportPreview> {
        let token = self.get_auth_token().ok_or_else(|| {
            anyhow::anyhow!(
                "not authenticated; run `scenery auth login` before using registry import"
            )
        })?;

        let base = self.base_url.trim_end_matches('/');
        let url = format!("{base}/runner/import/preview");
        debug!(url, "requesting import preview from registry");

        let body = serde_json::json!({ "raw_input": raw_input });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("registry import preview", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();

        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!(
                "registry returned 401 Unauthorized — your session has expired; \
                 run `scenery auth login` to refresh"
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            anyhow::bail!(
                "registry returned 403 Forbidden — your account may be inactive or \
                 lack permission for import; contact your IT administrator"
            );
        }
        if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("registry could not classify input (422): {body_text}");
        }
        if !status.is_success() {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for import preview: {body_text}");
        }

        resp.json()
            .context("failed to deserialize import preview response")
    }

    /// Submit a previously-previewed import to the registry.
    ///
    /// Calls `POST /runner/import/submit` with Bearer auth.
    /// Requires that `auth_token` be set.
    pub fn runner_import_submit(&self, preview: &ImportPreview) -> Result<ImportOutcome> {
        let token = self.get_auth_token().ok_or_else(|| {
            anyhow::anyhow!(
                "not authenticated; run `scenery auth login` before using registry import"
            )
        })?;

        let base = self.base_url.trim_end_matches('/');
        let url = format!("{base}/runner/import/submit");
        debug!(url, input_type = %preview.input_type, "submitting import to registry");

        let body = serde_json::json!({ "raw_input": preview.raw_input });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("registry import submit", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();

        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!(
                "registry returned 401 Unauthorized — your session has expired; \
                 run `scenery auth login` to refresh"
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            anyhow::bail!(
                "registry returned 403 Forbidden — your account may be inactive or \
                 lack permission for import; contact your IT administrator"
            );
        }
        if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("registry rejected import submission (422): {body_text}");
        }
        if !status.is_success() {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("registry returned HTTP {status} for import submit: {body_text}");
        }

        let wire: ImportSubmitResponse = resp
            .json()
            .context("failed to deserialize import submit response")?;

        map_submit_response_to_outcome(wire)
    }

    /// Preview an external import (skill or MCP server) via the portal endpoint.
    ///
    /// Calls `POST /portal/import/preview` with the auth token. Returns the raw
    /// JSON response as `serde_json::Value` — the discriminated-union shape
    /// (skill / mcp_server / plugin) is forwarded as-is to callers.
    ///
    /// Requires that `auth_token` be set.
    pub fn import_preview(&self, input: &str) -> Result<serde_json::Value> {
        let token = self.get_auth_token().ok_or_else(|| {
            anyhow::anyhow!(
                "not authenticated; run `scenery auth login` before using import preview"
            )
        })?;

        let base = self.base_url.trim_end_matches('/');
        let url = format!("{base}/portal/import/preview");
        debug!(url, "requesting import preview");

        let body = serde_json::json!({ "url": input });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("import preview", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();

        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!(
                "registry returned 401 Unauthorized — your session has expired; \
                 run `scenery auth login` to refresh"
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            anyhow::bail!(
                "registry returned 403 Forbidden — your account may lack permission \
                 for import; contact your IT administrator"
            );
        }
        if !status.is_success() {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("import preview failed (HTTP {status}): {body_text}");
        }

        resp.json()
            .context("failed to deserialize import preview response")
    }

    /// Submit an external import for org approval via the portal endpoint.
    ///
    /// Calls `POST /portal/import/submit` with the auth token. Returns the raw
    /// JSON response — the shape depends on `type`: skill, mcp_server, or plugin.
    ///
    /// Requires that `auth_token` be set.
    pub fn import_submit(&self, input: &str) -> Result<serde_json::Value> {
        let token = self.get_auth_token().ok_or_else(|| {
            anyhow::anyhow!(
                "not authenticated; run `scenery auth login` before using import submit"
            )
        })?;

        let base = self.base_url.trim_end_matches('/');
        let url = format!("{base}/portal/import/submit");
        debug!(url, "submitting import");

        let body = serde_json::json!({ "url": input });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .guarded_json("import submit", &body)
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        let status = resp.status();

        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!(
                "registry returned 401 Unauthorized — your session has expired; \
                 run `scenery auth login` to refresh"
            );
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            anyhow::bail!(
                "registry returned 403 Forbidden — your account may lack permission \
                 for import; contact your IT administrator"
            );
        }
        if !status.is_success() {
            let body_text = resp.text().unwrap_or_default();
            anyhow::bail!("import submit failed (HTTP {status}): {body_text}");
        }

        resp.json()
            .context("failed to deserialize import submit response")
    }

    /// Upload a batch of unsynced skill ratings to the registry.
    ///
    /// Calls `POST /api/runner/skill-ratings`. Best-effort: callers should log
    /// on error and continue; the rows remain in SQLite for the next tick.
    ///
    /// TODO(registry): add matching POST /api/runner/skill-ratings endpoint.
    pub fn upload_skill_ratings(&self, ratings: &[crate::ratings::LocalRating]) -> Result<()> {
        if ratings.is_empty() {
            return Ok(());
        }

        let url = format!(
            "{}/api/runner/skill-ratings",
            self.base_url.trim_end_matches('/')
        );
        debug!(url, count = ratings.len(), "uploading skill ratings");

        let payload: Vec<serde_json::Value> = ratings
            .iter()
            .map(|r| {
                serde_json::json!({
                    "skill_id":  r.skill_id,
                    "version":   r.version,
                    "rating":    r.rating,
                    "rated_at":  r.rated_at,
                })
            })
            .collect();

        let mut req = self
            .http
            .post(&url)
            .guarded_json("skill ratings upload", &payload);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }

        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("skill ratings upload failed (HTTP {status}): {body}");
        }

        Ok(())
    }

    /// Upload execution statistics for all tracked skills to the registry.
    ///
    /// Calls `POST /api/runner/execution-stats`. Best-effort: callers should log
    /// on error and continue.
    ///
    /// TODO(registry): add matching POST /api/runner/execution-stats endpoint.
    pub fn upload_execution_stats(&self, stats: &[crate::ratings::ExecutionStats]) -> Result<()> {
        if stats.is_empty() {
            return Ok(());
        }

        let url = format!(
            "{}/api/runner/execution-stats",
            self.base_url.trim_end_matches('/')
        );
        debug!(url, count = stats.len(), "uploading execution stats");

        let mut req = self
            .http
            .post(&url)
            .guarded_json("execution stats upload", stats);
        if let Some(token) = self.get_auth_token() {
            req = req.bearer_auth(token);
        }

        let resp = req
            .send_tracked()
            .with_context(|| format!("failed to reach registry at {url}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("execution stats upload failed (HTTP {status}): {body}");
        }

        Ok(())
    }
}

// ── Compatibility: SkillPolicyResponse used by tests / M0 consumers ──────────

/// Policy for a single skill as returned by the raw policy endpoint.
#[derive(Debug, Serialize, Deserialize)]
pub struct SkillPolicyResponse {
    pub skill_id: String,
    /// `"active"` or `"blocked"`.
    pub status: String,
    pub minimum_allowed_version: Option<String>,
    pub blocked_message: Option<String>,
}

// ── MockRegistryClient ────────────────────────────────────────────────────────

/// A registry client that returns canned responses. Used in tests and by any
/// code path that doesn't have a live registry connection.
pub struct MockRegistryClient {
    pub base_url: String,
}

impl MockRegistryClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
        }
    }

    /// Convenience delegates matching the trait surface so tests can use either.
    pub fn fetch_approved_servers(&self) -> Result<ApprovedServersResponse> {
        Ok(ApprovedServersResponse { servers: vec![] })
    }

    pub fn fetch_skill_policy(&self, skill_id: &str) -> Result<SkillPolicyResponse> {
        Ok(SkillPolicyResponse {
            skill_id: skill_id.to_string(),
            status: "active".to_string(),
            minimum_allowed_version: None,
            blocked_message: None,
        })
    }

    pub fn upload_audit_batch(&self, _events: &[AuditEventPayload]) -> Result<AuditUpload> {
        Ok(AuditUpload::Accepted)
    }

    pub fn health_check(&self) -> Result<bool> {
        Ok(false)
    }

    pub fn fetch_skill_detail(&self, skill_id: &str) -> Result<SkillDetail> {
        Ok(SkillDetail {
            skill_id: skill_id.to_string(),
            name: skill_id.to_string(),
            latest_version: None,
            publisher_name: None,
            description: None,
        })
    }

    pub fn fetch_artifact_metadata(
        &self,
        skill_id: &str,
        version: &str,
    ) -> Result<ArtifactMetadata> {
        anyhow::bail!(
            "MockRegistryClient.fetch_artifact_metadata not implemented for {skill_id}@{version}"
        )
    }

    pub fn download_artifact(
        &self,
        download_url: &str,
        _expected_sha256: &str,
        _max_bytes: u64,
        _dest: &Utf8Path,
    ) -> Result<()> {
        anyhow::bail!("MockRegistryClient.download_artifact not implemented for {download_url}")
    }

    pub fn check_skill_status(&self, _skill_ids: &[String]) -> Result<SkillStatusResponse> {
        Ok(SkillStatusResponse {
            statuses: std::collections::HashMap::new(),
            unknown: vec![],
        })
    }

    pub fn import_preview(&self, _input: &str) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "type": "mcp_server",
            "package_name": "mock-package",
            "already_in_catalog": false,
            "approval_mode": "trust"
        }))
    }

    pub fn import_submit(&self, _input: &str) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "type": "mcp_server",
            "server_name": "mock-server",
            "package_source": "mock-package",
            "status": "approved"
        }))
    }

    pub fn upload_skill_ratings(&self, _ratings: &[crate::ratings::LocalRating]) -> Result<()> {
        Ok(())
    }

    pub fn upload_execution_stats(&self, _stats: &[crate::ratings::ExecutionStats]) -> Result<()> {
        Ok(())
    }
}

// ── HttpPolicyClient ──────────────────────────────────────────────────────────

/// A `PolicyClient` that fetches from the registry and caches results in a
/// single JSON file at `<root>/policy-cache.json`. Replaced the previous
/// SQLite `policy_cache` table as part of the local-DB shrink.
///
/// On network failure it falls back to the cached policy if one exists,
/// implementing the spec's 7-day offline grace window.
pub struct HttpPolicyClient {
    registry: RegistryClient,
    cache_path: camino::Utf8PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
struct CachedPolicyEntry {
    policy_json: String,
    expires_at: u64,
    fetched_at: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Default, Debug)]
struct PolicyCacheFile {
    entries: std::collections::HashMap<String, CachedPolicyEntry>,
}

fn policy_cache_path(root_dir: &camino::Utf8Path) -> camino::Utf8PathBuf {
    root_dir.join("policy-cache.json")
}

fn read_policy_cache(path: &camino::Utf8Path) -> PolicyCacheFile {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => PolicyCacheFile::default(),
    }
}

/// Write the cache file atomically: serialize to a sibling `.tmp` file and
/// rename into place. The rename is atomic on POSIX filesystems, so a
/// concurrent reader either sees the old contents or the new ones, never a
/// torn write.
fn write_policy_cache(path: &camino::Utf8Path, file: &PolicyCacheFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string(file).context("failed to serialize policy cache")?;
    std::fs::write(&tmp, body)
        .with_context(|| format!("failed to write policy cache tmp file: {tmp}"))?;
    crate::fs_retry::rename(tmp.as_std_path(), path.as_std_path())
        .with_context(|| format!("failed to rename policy cache into place: {path}"))?;
    Ok(())
}

impl HttpPolicyClient {
    pub fn new(registry: RegistryClient, state: &AppState) -> Self {
        Self {
            registry,
            cache_path: policy_cache_path(&state.root_dir),
        }
    }

    /// Drop the cached entry for `skill_id` so the next `fetch_policy` call
    /// re-fetches from the registry. Best-effort: callers should ignore errors.
    pub fn invalidate(&self, skill_id: &str) -> Result<()> {
        let mut file = read_policy_cache(&self.cache_path);
        if file.entries.remove(skill_id).is_some() {
            write_policy_cache(&self.cache_path, &file)?;
        }
        Ok(())
    }
}

impl PolicyClient for HttpPolicyClient {
    fn fetch_policy(&self, skill_id: &str) -> Result<Policy> {
        let now = unix_now();

        // Always try registry first so policy changes take effect immediately.
        match self.registry.fetch_policy_remote(skill_id) {
            Ok((policy, ttl)) => {
                let wire = policy_to_wire(&policy, ttl);
                let json = serde_json::to_string(&wire).context("failed to serialize policy")?;
                let expires_at = now + ttl;

                let mut file = read_policy_cache(&self.cache_path);
                file.entries.insert(
                    skill_id.to_string(),
                    CachedPolicyEntry {
                        policy_json: json,
                        expires_at,
                        fetched_at: now,
                    },
                );
                if let Err(e) = write_policy_cache(&self.cache_path, &file) {
                    warn!(skill_id, error = %e, "failed to persist policy cache; continuing");
                }

                Ok(policy)
            }
            Err(fetch_err) => {
                // Fallback: use cached policy within 7-day offline grace window.
                let file = read_policy_cache(&self.cache_path);
                if let Some(entry) = file.entries.get(skill_id) {
                    const GRACE_SECONDS: u64 = 7 * 86400;
                    let within_grace = now < entry.fetched_at + GRACE_SECONDS;

                    if within_grace {
                        warn!(
                            skill_id,
                            error = %fetch_err,
                            "policy fetch failed; using stale cache within 7-day grace window"
                        );
                        let wire: PolicyApiResponse = serde_json::from_str(&entry.policy_json)
                            .context("failed to deserialize stale cached policy")?;
                        return policy_from_wire(wire);
                    }
                }

                Err(fetch_err.context(format!("failed to fetch policy for '{skill_id}'")))
            }
        }
    }
}

// ── Helper functions ──────────────────────────────────────────────────────────

fn policy_from_wire(wire: PolicyApiResponse) -> Result<Policy> {
    let status = match wire.status.as_str() {
        "active" => PolicyStatus::Active,
        "blocked" => PolicyStatus::Blocked,
        other => anyhow::bail!("unknown policy status '{other}'"),
    };

    let target_version = wire
        .target_version
        .as_deref()
        .map(Version::parse)
        .transpose()
        .with_context(|| format!("invalid target_version in policy for '{}'", wire.skill_id))?;

    let minimum_allowed_version = wire
        .minimum_allowed_version
        .as_deref()
        .map(Version::parse)
        .transpose()
        .with_context(|| {
            format!(
                "invalid minimum_allowed_version in policy for '{}'",
                wire.skill_id
            )
        })?;

    Ok(Policy {
        skill_id: wire.skill_id,
        status,
        target_version,
        minimum_allowed_version,
        blocked_message: wire.blocked_message,
    })
}

fn policy_to_wire(policy: &Policy, ttl: u64) -> PolicyApiResponse {
    PolicyApiResponse {
        skill_id: policy.skill_id.clone(),
        status: match policy.status {
            PolicyStatus::Active => "active".to_string(),
            PolicyStatus::Blocked => "blocked".to_string(),
        },
        channel: None,
        target_version: policy.target_version.as_ref().map(|v| v.to_string()),
        minimum_allowed_version: policy
            .minimum_allowed_version
            .as_ref()
            .map(|v| v.to_string()),
        blocked_message: policy.blocked_message.clone(),
        policy_ttl_seconds: Some(ttl),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after Unix epoch")
        .as_secs()
}

fn map_submit_response_to_outcome(wire: ImportSubmitResponse) -> Result<ImportOutcome> {
    match wire.outcome_type.as_str() {
        "skill_scaffolded" => {
            let path = wire
                .bundle_path
                .ok_or_else(|| anyhow::anyhow!("skill_scaffolded outcome missing bundle_path"))?;
            Ok(ImportOutcome::SkillScaffolded {
                bundle: camino::Utf8PathBuf::from(path),
            })
        }
        "mcp_server_requested" => {
            let server_name = wire.server_name.ok_or_else(|| {
                anyhow::anyhow!("mcp_server_requested outcome missing server_name")
            })?;
            Ok(ImportOutcome::McpServerRequested {
                server_name,
                status: wire.status.unwrap_or_else(|| "pending".to_string()),
            })
        }
        "skill_submitted" => {
            let submission_id = wire
                .submission_id
                .ok_or_else(|| anyhow::anyhow!("skill_submitted outcome missing submission_id"))?;
            Ok(ImportOutcome::SkillSubmitted {
                submission_id,
                status: wire.status.unwrap_or_else(|| "pending".to_string()),
            })
        }
        other => anyhow::bail!("unknown import outcome type from registry: '{other}'"),
    }
}

/// Parse a 422 compile response body into a human-readable error string.
fn parse_compile_errors(body: &str) -> String {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return body.to_string();
    };

    let detail = &val["detail"];
    let top_msg = detail["message"].as_str().unwrap_or("validation failed");

    let errors = detail["errors"].as_array();
    let Some(errors) = errors else {
        return detail.as_str().unwrap_or(body).to_string();
    };

    if errors.is_empty() {
        return top_msg.to_string();
    }

    let mut lines = vec![top_msg.to_string()];
    for e in errors {
        let path = e["path"].as_str().unwrap_or("<root>");
        let msg = e["message"].as_str().unwrap_or("unknown error");
        lines.push(format!("  {path}: {msg}"));
    }
    lines.join("\n")
}

/// The answer to a `deactivated` PATCH after which retrying cannot help: 2xx,
/// 404 (the row is gone), 422 (the row is in the terminal `removed` state,
/// e.g. after a re-pair) or 403 (the row is not this account's any more).
fn nothing_left_to_tell(status: reqwest::StatusCode) -> bool {
    status.is_success()
        || status == reqwest::StatusCode::NOT_FOUND
        || status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
        || status == reqwest::StatusCode::FORBIDDEN
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use camino::Utf8PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> Utf8PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Utf8PathBuf::from_path_buf(
            std::env::temp_dir().join(format!("vh-tests-registry-{label}-{nanos}")),
        )
        .unwrap()
    }

    #[test]
    fn mock_registry_returns_empty_approved_servers() {
        let client = MockRegistryClient::new("http://localhost:8000");
        let resp = client.fetch_approved_servers().unwrap();
        assert!(resp.servers.is_empty());
    }

    #[test]
    fn mock_registry_returns_active_skill_policy() {
        let client = MockRegistryClient::new("http://localhost:8000");
        let policy = client.fetch_skill_policy("test-skill").unwrap();
        assert_eq!(policy.skill_id, "test-skill");
        assert_eq!(policy.status, "active");
    }

    #[test]
    fn mock_registry_upload_audit_batch_succeeds() {
        let client = MockRegistryClient::new("http://localhost:8000");
        let events = vec![AuditEventPayload {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({"tool": "github__create_issue"}),
            created_at: 1_700_000_000,
        }];
        assert!(client.upload_audit_batch(&events).is_ok());
    }

    #[test]
    fn mock_registry_health_check_returns_false() {
        let client = MockRegistryClient::new("http://localhost:8000");
        assert!(!client.health_check().unwrap());
    }

    // ── RegistryClient: fetch_policy_remote ────────────────────────────────

    #[test]
    fn fetch_policy_remote_parses_active_policy() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/my-skill/policy")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "skill_id": "my-skill",
                    "status": "active",
                    "target_version": "1.2.0",
                    "minimum_allowed_version": "1.0.0",
                    "policy_ttl_seconds": 3600
                }"#,
            )
            .create();

        let client = RegistryClient::new(server.url());
        let (policy, ttl) = client.fetch_policy_remote("my-skill").unwrap();

        assert_eq!(policy.skill_id, "my-skill");
        assert_eq!(policy.status, PolicyStatus::Active);
        assert_eq!(
            policy.target_version,
            Some(Version::parse("1.2.0").unwrap())
        );
        assert_eq!(
            policy.minimum_allowed_version,
            Some(Version::parse("1.0.0").unwrap())
        );
        assert_eq!(ttl, 3600);
        mock.assert();
    }

    #[test]
    fn fetch_policy_remote_parses_blocked_policy() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/bad-skill/policy")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "skill_id": "bad-skill",
                    "status": "blocked",
                    "blocked_message": "security vulnerability"
                }"#,
            )
            .create();

        let client = RegistryClient::new(server.url());
        let (policy, ttl) = client.fetch_policy_remote("bad-skill").unwrap();

        assert_eq!(policy.status, PolicyStatus::Blocked);
        assert_eq!(
            policy.blocked_message.as_deref(),
            Some("security vulnerability")
        );
        assert_eq!(ttl, 86400); // default TTL
        mock.assert();
    }

    // ── RegistryClient: fetch_preinstall_governance ────────────────────────

    /// Wire body shared by the preinstall tests below — mirrors
    /// `PreinstallGovernance`'s required fields with everything else
    /// defaulted/omitted.
    const PREINSTALL_BODY: &str = r#"{
        "publisher": {
            "id": "pub-1",
            "name": "Acme Corp",
            "verified": true,
            "verified_at": null
        },
        "policy": {
            "status": "approved",
            "org_id": null,
            "message": null
        },
        "scopes_requested": [],
        "scan": null,
        "audit": null
    }"#;

    /// The backend's `/skills/{id}/preinstall` route is guarded by
    /// `_optional_api_key`, which 401s on any Bearer token that isn't
    /// `sk_`-prefixed. The runner's stored `auth_token` is the portal
    /// OAuth JWT (or a `scn_pat_...` token) — never an `sk_` key — so
    /// attaching it here must not happen; the call must be unauthenticated.
    #[test]
    fn fetch_preinstall_governance_sends_no_authorization_header_when_logged_in() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/my-skill/preinstall")
            .match_header("authorization", Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(PREINSTALL_BODY)
            .create();

        let client = RegistryClient::new(server.url());
        // Simulates a logged-in runner: a portal JWT is stored, exactly as
        // `scenery auth login` leaves it via `set_auth`.
        client.set_auth("eyJhbGciOiJIUzI1NiJ9.portal-jwt.sig");

        let governance = client.fetch_preinstall_governance("my-skill").unwrap();

        assert_eq!(governance.publisher.name, "Acme Corp");
        assert!(governance.publisher.verified);
        assert_eq!(governance.policy.status, "approved");
        mock.assert();
    }

    /// Private (adopted) skills are served only to their owner, so the
    /// metadata fetch identifies the runner when it's logged in.
    #[test]
    fn fetch_artifact_metadata_sends_the_runner_token() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/my-skill/versions/0.1.0")
            .match_header("authorization", "Bearer eyJhbGciOiJIUzI1NiJ9.portal-jwt.sig")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"skill_id":"my-skill","version":"0.1.0","download_url":"x","sha256":"y","size_bytes":1}"#)
            .create();

        let client = RegistryClient::new(server.url());
        client.set_auth("eyJhbGciOiJIUzI1NiJ9.portal-jwt.sig");
        client.fetch_artifact_metadata("my-skill", "0.1.0").unwrap();
        mock.assert();
    }

    /// The token goes to the registry's own artifact route; any other origin
    /// is refused outright (L3), and a redirect is never followed.
    #[test]
    fn download_artifact_is_registry_origin_only_and_capped() {
        use mockito::Server;
        use sha2::{Digest, Sha256};
        let body = b"cskill-bytes";
        let sha = hex::encode(Sha256::digest(body));
        let tmp = tempfile::tempdir().unwrap();
        let dest = camino::Utf8PathBuf::from_path_buf(tmp.path().join("a.cskill")).unwrap();

        let mut registry = Server::new();
        let own = registry
            .mock("GET", "/artifacts/skills/my-skill/0.1.0.cskill")
            .match_header("authorization", "Bearer tok")
            .with_status(200)
            .with_body(body)
            .create();
        let store = Server::new();
        let redirect = registry
            .mock("GET", "/redir")
            .with_status(302)
            .with_header("location", &format!("{}/bucket/obj", store.url()))
            .create();

        let client = RegistryClient::new(registry.url());
        client.set_auth("tok");
        let url = format!("{}/artifacts/skills/my-skill/0.1.0.cskill", registry.url());
        client.download_artifact(&url, &sha, 1024, &dest).unwrap();
        own.assert();
        // Foreign origin: refused before any request.
        assert!(client
            .download_artifact(&format!("{}/bucket/obj", store.url()), &sha, 1024, &dest)
            .is_err());
        // Look-alike prefix host (L3): refused.
        assert!(client
            .download_artifact("http://127.0.0.1.evil.example/x", &sha, 1024, &dest)
            .is_err());
        // Over the byte cap: aborted and the file removed.
        let _ = std::fs::remove_file(&dest);
        let err = client.download_artifact(&url, &sha, 4, &dest).unwrap_err();
        assert!(format!("{err:#}").contains("limit"), "{err:#}");
        assert!(!dest.exists());
        // Redirects are not followed: a 302 is a failure.
        assert!(client
            .download_artifact(&format!("{}/redir", registry.url()), &sha, 1024, &dest)
            .is_err());
        redirect.assert();
    }

    /// M1: slug and version are percent-encoded into the URL path, so a hostile
    /// value can neither add path segments nor a query string.
    #[test]
    fn fetch_artifact_metadata_encodes_path_segments() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/a%2F..%2Fb%3Fx/versions/1.0%2F2")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"skill_id":"s","version":"v","download_url":"x","sha256":"y"}"#)
            .create();
        let client = RegistryClient::new(server.url());
        client.fetch_artifact_metadata("a/../b?x", "1.0/2").unwrap();
        mock.assert();
    }

    const SKILL_DETAIL_BODY: &str =
        r#"{"skill_id":"my-skill","name":"My Skill","latest_version":"1.0.0"}"#;

    #[test]
    fn fetch_skill_detail_sends_bearer_when_logged_in() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/portal/skills/my-skill")
            .match_header("authorization", "Bearer tok-123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(SKILL_DETAIL_BODY)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok-123");
        let detail = client.fetch_skill_detail("my-skill").unwrap();
        assert_eq!(detail.latest_version.as_deref(), Some("1.0.0"));
        mock.assert();
    }

    #[test]
    fn fetch_skill_detail_stays_anonymous_when_logged_out() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/portal/skills/my-skill")
            .match_header("authorization", Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(SKILL_DETAIL_BODY)
            .create();
        let client = RegistryClient::new(server.url());
        client.fetch_skill_detail("my-skill").unwrap();
        mock.assert();
    }

    #[test]
    fn fetch_approved_servers_sends_bearer_when_logged_in() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/api/runner/approved-servers")
            .match_header("authorization", "Bearer tok-123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"servers":[]}"#)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok-123");
        client.fetch_approved_servers().unwrap();
        mock.assert();
    }

    #[test]
    fn with_stored_auth_installs_saved_token_and_skips_when_logged_out() {
        use mockito::Server;
        let root = camino::Utf8PathBuf::from_path_buf(
            std::env::temp_dir().join(format!("reg-stored-auth-{}", std::process::id())),
        )
        .unwrap();
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        let mut server = Server::new();

        let anon = server
            .mock("GET", "/portal/skills/my-skill")
            .match_header("authorization", mockito::Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(SKILL_DETAIL_BODY)
            .create();
        RegistryClient::new(server.url())
            .with_stored_auth(&state)
            .fetch_skill_detail("my-skill")
            .unwrap();
        anon.assert();
        anon.remove();

        crate::auth::save_tokens(&state, &server.url(), "stored-acc", "stored-ref").unwrap();
        let authed = server
            .mock("GET", "/portal/skills/my-skill")
            .match_header("authorization", "Bearer stored-acc")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(SKILL_DETAIL_BODY)
            .create();
        RegistryClient::new(server.url())
            .with_stored_auth(&state)
            .fetch_skill_detail("my-skill")
            .unwrap();
        authed.assert();
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Same call, logged out — must keep working with no auth_token set.
    #[test]
    fn fetch_preinstall_governance_works_when_logged_out() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/my-skill/preinstall")
            .match_header("authorization", Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(PREINSTALL_BODY)
            .create();

        let client = RegistryClient::new(server.url());

        let governance = client.fetch_preinstall_governance("my-skill").unwrap();

        assert_eq!(governance.policy.status, "approved");
        mock.assert();
    }

    #[test]
    fn fetch_policy_remote_errors_on_non_200() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/ghost-skill/policy")
            .with_status(404)
            .with_body("not found")
            .create();

        let client = RegistryClient::new(server.url());
        let result = client.fetch_policy_remote("ghost-skill");
        assert!(result.is_err());
        mock.assert();
    }

    #[test]
    fn health_check_returns_true_on_200() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server.mock("GET", "/health").with_status(200).create();

        let client = RegistryClient::new(server.url());
        assert!(client.health_check().unwrap());
        mock.assert();
    }

    #[test]
    fn import_preview_requires_auth_token() {
        let client = RegistryClient::new("http://localhost:8000");
        // No auth token set — should return a descriptive error.
        let result = client.import_preview("@modelcontextprotocol/server-slack");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("auth") || msg.contains("login"),
            "expected auth error, got: {msg}"
        );
    }

    #[test]
    fn import_submit_requires_auth_token() {
        let client = RegistryClient::new("http://localhost:8000");
        let result = client.import_submit("@modelcontextprotocol/server-slack");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("auth") || msg.contains("login"),
            "expected auth error, got: {msg}"
        );
    }

    #[test]
    fn import_preview_returns_json_on_200() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/import/preview")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "mcp_server",
                    "package_name": "@modelcontextprotocol/server-slack",
                    "already_in_catalog": false,
                    "approval_mode": "strict"
                }"#,
            )
            .create();

        let client = RegistryClient::new(server.url()).with_auth("test-token");
        let result = client
            .import_preview("@modelcontextprotocol/server-slack")
            .unwrap();

        assert_eq!(result["type"].as_str(), Some("mcp_server"));
        assert_eq!(
            result["package_name"].as_str(),
            Some("@modelcontextprotocol/server-slack")
        );
        mock.assert();
    }

    #[test]
    fn import_submit_returns_json_on_201() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/import/submit")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                    "type": "mcp_server",
                    "request_id": "req-001",
                    "server_name": "Slack MCP",
                    "package_source": "@modelcontextprotocol/server-slack",
                    "status": "approved"
                }"#,
            )
            .create();

        let client = RegistryClient::new(server.url()).with_auth("test-token");
        let result = client
            .import_submit("@modelcontextprotocol/server-slack")
            .unwrap();

        assert_eq!(result["status"].as_str(), Some("approved"));
        assert_eq!(result["server_name"].as_str(), Some("Slack MCP"));
        mock.assert();
    }

    #[test]
    fn import_preview_errors_on_401() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/import/preview")
            .with_status(401)
            .with_body("Unauthorized")
            .create();

        let client = RegistryClient::new(server.url()).with_auth("expired-token");
        let result = client.import_preview("some-package");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("401") || msg.contains("Unauthorized"),
            "got: {msg}"
        );
        mock.assert();
    }

    #[test]
    fn import_submit_errors_on_non_success() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/portal/import/submit")
            .with_status(400)
            .with_body(r#"{"detail": "invalid input"}"#)
            .create();

        let client = RegistryClient::new(server.url()).with_auth("test-token");
        let result = client.import_submit("bad-input");
        assert!(result.is_err());
        mock.assert();
    }

    #[test]
    fn mock_registry_import_preview_returns_mcp_server() {
        let client = MockRegistryClient::new("http://localhost:8000");
        let result = client.import_preview("some-package").unwrap();
        assert_eq!(result["type"].as_str(), Some("mcp_server"));
    }

    #[test]
    fn mock_registry_import_submit_returns_approved() {
        let client = MockRegistryClient::new("http://localhost:8000");
        let result = client.import_submit("some-package").unwrap();
        assert_eq!(result["status"].as_str(), Some("approved"));
    }

    #[test]
    fn search_skills_parses_items() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", mockito::Matcher::Regex(r"/portal/skills".to_string()))
            .match_header("authorization", "Bearer tok")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"items":[{"skill_id":"contract-compare","name":"Contract Compare","latest_version":"0.2.0","publisher_name":null,"description":null}]}"#)
            .create();

        let client = RegistryClient::new(server.url()).with_auth("tok");
        let results = client.search_skills("contract").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].skill_id, "contract-compare");
        mock.assert();
    }

    /// No auth token set — should fail fast without making an HTTP call,
    /// rather than sending an unauthenticated request that the backend's
    /// `GET /portal/skills` (which requires a portal user) would 401.
    #[test]
    fn search_skills_requires_auth_token() {
        let client = RegistryClient::new("http://127.0.0.1:1");
        let result = client.search_skills("contract");
        assert!(result.is_err(), "should require an auth token");
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains("auth token"),
            "error should mention the missing auth token; got: {msg}"
        );
    }

    // ── HttpPolicyClient: 7-day offline grace ─────────────────────────────────

    #[test]
    fn http_policy_client_caches_fetched_policy() {
        use mockito::Server;
        let mut server = Server::new();
        let mock = server
            .mock("GET", "/skills/cached-skill/policy")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"skill_id":"cached-skill","status":"active","policy_ttl_seconds":3600}"#)
            .create();

        let root = temp_root("http-policy-cache");
        let state = AppState::bootstrap_in(root.clone()).unwrap();
        let registry = RegistryClient::new(server.url());
        let policy_client = HttpPolicyClient::new(registry, &state);

        let policy = policy_client.fetch_policy("cached-skill").unwrap();
        assert_eq!(policy.status, PolicyStatus::Active);

        // Verify the cache file was written and contains our skill.
        let cache_file = read_policy_cache(&policy_cache_path(&state.root_dir));
        assert!(
            cache_file.entries.contains_key("cached-skill"),
            "policy should be cached in policy-cache.json"
        );

        mock.assert();
        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    /// Seed the JSON policy cache directly for tests that exercise the
    /// offline-fallback branch without making a network call.
    fn seed_policy_cache_file(root: &camino::Utf8Path, skill_id: &str, fetched_at: u64) {
        let wire = PolicyApiResponse {
            skill_id: skill_id.to_string(),
            status: "active".to_string(),
            channel: None,
            target_version: None,
            minimum_allowed_version: None,
            blocked_message: None,
            policy_ttl_seconds: Some(3600),
        };
        let json = serde_json::to_string(&wire).unwrap();
        let mut file = PolicyCacheFile::default();
        file.entries.insert(
            skill_id.to_string(),
            CachedPolicyEntry {
                policy_json: json,
                expires_at: fetched_at + 3600,
                fetched_at,
            },
        );
        write_policy_cache(&policy_cache_path(root), &file).unwrap();
    }

    #[test]
    fn http_policy_client_uses_cache_when_registry_unreachable() {
        let root = temp_root("http-policy-grace");
        let state = AppState::bootstrap_in(root.clone()).unwrap();

        seed_policy_cache_file(&state.root_dir, "stale-skill", unix_now());

        // Point at a non-listening port so the registry fetch fails.
        let registry = RegistryClient::new("http://127.0.0.1:1");
        let policy_client = HttpPolicyClient::new(registry, &state);

        let policy = policy_client.fetch_policy("stale-skill").unwrap();
        assert_eq!(
            policy.status,
            PolicyStatus::Active,
            "should use cached policy when registry unreachable"
        );

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    #[test]
    fn http_policy_client_rejects_cache_older_than_7_days() {
        let root = temp_root("http-policy-expired");
        let state = AppState::bootstrap_in(root.clone()).unwrap();

        let now = unix_now();
        seed_policy_cache_file(&state.root_dir, "old-skill", now - (8 * 86400));

        // Registry unreachable.
        let registry = RegistryClient::new("http://127.0.0.1:1");
        let policy_client = HttpPolicyClient::new(registry, &state);

        let result = policy_client.fetch_policy("old-skill");
        assert!(
            result.is_err(),
            "should fail when cache is older than 7-day grace window"
        );

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
    }

    // ── compile_and_publish: discovery_id form field ───────────────────────────

    /// Verify that `compile_and_publish` attaches `publish_from_discovery_id`
    /// as a multipart form field when `Some` is passed.
    ///
    /// mockito's `Matcher::Regex` inspects the raw multipart body; multipart
    /// encoding includes part names in ASCII Content-Disposition headers, so a
    /// plain substring regex match is reliable across boundary values.
    #[test]
    fn compile_and_publish_sends_discovery_id_when_some() {
        use mockito::Server;

        let mut server = Server::new();
        let compile_response = serde_json::json!({
            "content_hash": "deadbeef",
            "size_bytes": 128,
            "frontmatter": {
                "name": "test-skill",
                "description": "unit test"
            },
            "warnings": [],
            "compiled_artifact_key": "key/compiled",
            "source_artifact_key": "key/source",
            "download_url": "https://example.com/dl"
        });

        let mock = server
            .mock("POST", "/portal/skills/compile")
            .match_body(mockito::Matcher::Regex(
                "publish_from_discovery_id".to_string(),
            ))
            .match_body(mockito::Matcher::Regex("disc-unit-001".to_string()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(compile_response.to_string())
            .create();

        let client = RegistryClient::new(server.url()).with_auth("tok");
        // Minimal valid tar.gz: just an empty gzip stream.
        let gz_bytes = {
            use flate2::{write::GzEncoder, Compression};
            use std::io::Write;
            let mut buf = Vec::new();
            let mut enc = GzEncoder::new(&mut buf, Compression::default());
            enc.write_all(b"").unwrap();
            enc.finish().unwrap();
            buf
        };
        let result = client.compile_and_publish(gz_bytes, Some("disc-unit-001"), None);
        assert!(
            result.is_ok(),
            "compile_and_publish should succeed; got: {:#?}",
            result.unwrap_err()
        );
        mock.assert();
    }

    /// Verify that when `publish_from_discovery_id` is `None`, the field is
    /// absent from the request — the mock has no `match_body` for it, so
    /// if the field were present the Regex mock would still pass (this checks
    /// the `None` path completes without error and the basic form is correct).
    #[test]
    fn compile_and_publish_omits_discovery_id_when_none() {
        use mockito::Server;

        let mut server = Server::new();
        let compile_response = serde_json::json!({
            "content_hash": "deadbeef",
            "size_bytes": 128,
            "frontmatter": {
                "name": "test-skill",
                "description": "unit test"
            },
            "warnings": [],
            "compiled_artifact_key": "key/compiled",
            "source_artifact_key": "key/source",
            "download_url": "https://example.com/dl"
        });

        // This mock does NOT require the discovery_id field — verifies None path
        // still sends a valid request.
        let mock = server
            .mock("POST", "/portal/skills/compile")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(compile_response.to_string())
            .create();

        let client = RegistryClient::new(server.url()).with_auth("tok");
        let gz_bytes = {
            use flate2::{write::GzEncoder, Compression};
            use std::io::Write;
            let mut buf = Vec::new();
            let mut enc = GzEncoder::new(&mut buf, Compression::default());
            enc.write_all(b"").unwrap();
            enc.finish().unwrap();
            buf
        };
        let result = client.compile_and_publish(gz_bytes, None, None);
        assert!(result.is_ok(), "compile_and_publish(None) should succeed");
        mock.assert();
    }

    // ── auto_manage ─────────────────────────────────────────────────────────────

    fn auto_manage_req(gz: Vec<u8>) -> AutoManageRequest<'static> {
        AutoManageRequest {
            tar_gz: gz,
            slug: "pdf",
            tree_hash: "abc123",
            device_id: "dev-1",
            source_path: "/home/u/.agents/skills/pdf",
            mode: "manage",
            discovery_id: Some("disc-9"),
        }
    }

    #[test]
    fn auto_manage_sends_every_field_with_user_bearer_and_parses_the_response() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let mock = server
            .mock("POST", "/runner/skills/auto-manage")
            .match_header("authorization", "Bearer tok")
            .match_header("x-scenery-runner-version", Matcher::Any)
            .match_body(Matcher::AllOf(vec![
                Matcher::Regex("name=\"slug\"\r\n\r\npdf".to_string()),
                Matcher::Regex("name=\"tree_hash\"\r\n\r\nabc123".to_string()),
                Matcher::Regex("name=\"device_id\"\r\n\r\ndev-1".to_string()),
                Matcher::Regex("name=\"mode\"\r\n\r\nmanage".to_string()),
                Matcher::Regex("name=\"discovery_id\"\r\n\r\ndisc-9".to_string()),
                Matcher::Regex("name=\"source_path\"".to_string()),
                Matcher::Regex("name=\"file\"".to_string()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "outcome": "managed", "mode": "manage", "reason": null,
                    "skill_id": "adam~pdf", "skill_uuid": "u-1",
                    "owner_namespace": "adam", "version": "0.1.0",
                    "installation_id": "8b3f6b8a-6e1e-4f39-9b8a-000000000001",
                    "installation_state": "desired", "idempotent": false,
                    "scan": {"verdict": "ALLOW", "decision": "accept", "findings": []},
                    "errors": [], "files": []
                })
                .to_string(),
            )
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        let reply = client
            .auto_manage(auto_manage_req(minimal_gz_bytes()))
            .unwrap();
        mock.assert();
        match reply {
            AutoManageReply::Done(r) => {
                assert_eq!(r.outcome, AutoManageOutcomeKind::Managed);
                assert_eq!(r.skill_id.as_deref(), Some("adam~pdf"));
                assert_eq!(r.owner_namespace.as_deref(), Some("adam"));
                assert_eq!(r.version.as_deref(), Some("0.1.0"));
                assert_eq!(r.installation_state.as_deref(), Some("desired"));
                assert!(!r.idempotent);
                assert_eq!(r.scan.verdict.as_deref(), Some("ALLOW"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn notify_own_skill_uninstalled_posts_the_archive_call() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let m = server
            .mock("POST", "/runner/skills/user-uninstall")
            .match_header("authorization", "Bearer tok")
            .match_body(Matcher::PartialJson(
                serde_json::json!({"skill_id": "adam~pdf", "local_edits": true, "device_id": "dev-1"}),
            ))
            .with_status(200)
            .with_body(r#"{"archived":true,"skill_id":"adam~pdf","reason":null}"#)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        client.set_device_id("dev-1");
        assert!(client
            .notify_own_skill_uninstalled("adam~pdf", true)
            .unwrap());
        m.assert();
        // A backend that predates the call (404) or a runner it refuses (426) is not an error.
        for code in [404, 426] {
            let _m = server
                .mock("POST", "/runner/skills/user-uninstall")
                .with_status(code)
                .create();
            assert!(!client.notify_own_skill_uninstalled("x", false).unwrap());
        }
    }

    #[test]
    fn auto_manage_maps_protocol_refusals_and_fails_on_server_errors() {
        use mockito::Server;
        for (status, body, code) in [
            (401, serde_json::json!({"detail": "bad token"}), "bad token"),
            (
                403,
                serde_json::json!({"detail": {"code": "auto_manage_disabled", "message": "off"}}),
                "auto_manage_disabled",
            ),
            (
                404,
                serde_json::json!({"detail": {"code": "device_not_found"}}),
                "device_not_found",
            ),
            (
                409,
                serde_json::json!({"detail": {"code": "mode_mismatch", "message": "m"}}),
                "mode_mismatch",
            ),
        ] {
            let mut server = Server::new();
            let _m = server
                .mock("POST", "/runner/skills/auto-manage")
                .with_status(status)
                .with_body(body.to_string())
                .create();
            let client = RegistryClient::new(server.url()).with_auth("tok");
            match client
                .auto_manage(auto_manage_req(minimal_gz_bytes()))
                .unwrap()
            {
                AutoManageReply::Refused(r) => {
                    assert_eq!(r.status as usize, status);
                    assert_eq!(r.code, code);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        let mut server = Server::new();
        let _m = server
            .mock("POST", "/runner/skills/auto-manage")
            .with_status(502)
            .with_body("bad gateway")
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        assert!(client
            .auto_manage(auto_manage_req(minimal_gz_bytes()))
            .is_err());
    }

    #[test]
    fn auto_manage_uses_a_raised_timeout_and_requires_auth() {
        assert!(AUTO_MANAGE_TIMEOUT > std::time::Duration::from_secs(30));
        let client = RegistryClient::new("http://127.0.0.1:1");
        assert!(client.auto_manage(auto_manage_req(vec![])).is_err());
    }

    fn minimal_gz_bytes() -> Vec<u8> {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;
        let mut buf = Vec::new();
        let mut enc = GzEncoder::new(&mut buf, Compression::default());
        enc.write_all(b"").unwrap();
        enc.finish().unwrap();
        buf
    }

    // ── Authoring with Scenery (register / preview-scan / share) ──────────────

    #[test]
    fn register_sends_the_fields_with_the_user_bearer_and_parses_the_answer() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let m = server
            .mock("POST", "/runner/skills/register")
            .match_header("authorization", "Bearer tok")
            .match_body(Matcher::AllOf(vec![
                Matcher::Regex("name=\"slug\"\r\n\r\nnotes".into()),
                Matcher::Regex("name=\"tree_hash\"\r\n\r\nh1".into()),
                Matcher::Regex("name=\"device_id\"\r\n\r\ndev-1".into()),
                Matcher::Regex("name=\"mode\"\r\n\r\ntrack".into()),
            ]))
            .with_status(200)
            .with_body(r#"{"outcome":"managed","mode":"track","skill_id":"adam~notes","skill_uuid":"u","version":"0.1.0","owner_namespace":"adam"}"#)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        match client
            .register_skill(RegisterSkillRequest {
                tar_gz: minimal_gz_bytes(),
                slug: "notes",
                tree_hash: "h1",
                device_id: "dev-1",
                mode: "track",
            })
            .unwrap()
        {
            AuthoringReply::Done(r) => {
                assert_eq!(r.outcome, AutoManageOutcomeKind::Managed);
                assert_eq!(r.skill_id.as_deref(), Some("adam~notes"));
            }
            other => panic!("unexpected {other:?}"),
        }
        m.assert();
    }

    #[test]
    fn authoring_refusals_carry_code_message_suggestions_and_files() {
        use mockito::Server;
        for (status, body, code, msg) in [
            (
                426,
                r#"{"code":"runner_upgrade_required","min":"2.4.0"}"#,
                "runner_upgrade_required",
                "",
            ),
            (
                422,
                r#"{"detail":{"code":"reserved_slug","detail":"That name is reserved by Scenery"}}"#,
                "reserved_slug",
                "reserved",
            ),
            (
                409,
                r#"{"detail":{"code":"name_clash","detail":"taken","suggestions":["a-2","b-a"]}}"#,
                "name_clash",
                "taken",
            ),
            (
                422,
                r#"{"detail":{"code":"secrets_detected","files":[".env"]}}"#,
                "secrets_detected",
                "",
            ),
        ] {
            let mut server = Server::new();
            let _m = server
                .mock("POST", "/runner/skills/preview-scan")
                .with_status(status)
                .with_body(body)
                .create();
            let client = RegistryClient::new(server.url()).with_auth("tok");
            match client
                .preview_scan(minimal_gz_bytes(), "x", Some("y"))
                .unwrap()
            {
                AuthoringReply::Refused(r) => {
                    assert_eq!(r.status, status as u16);
                    assert_eq!(r.code, code);
                    assert!(r.message.contains(msg), "{r:?}");
                    if code == "name_clash" {
                        assert_eq!(r.suggestions, vec!["a-2", "b-a"]);
                    }
                    if code == "secrets_detected" {
                        assert_eq!(r.files, vec![".env"]);
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        // a server error is an Err so the caller reports it as unreachable
        let mut server = Server::new();
        let _m = server
            .mock("POST", "/runner/skills/preview-scan")
            .with_status(500)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        assert!(client.preview_scan(minimal_gz_bytes(), "x", None).is_err());
    }

    #[test]
    fn preview_scan_parses_the_verdict_and_never_needs_a_catalog_name() {
        use mockito::Server;
        let mut server = Server::new();
        let _m = server
            .mock("POST", "/runner/skills/preview-scan")
            .with_status(200)
            .with_body(r#"{"verdict":"clean","decision":"queue-for-review","requires_review":true,"findings":[{"rule_id":"r"}],"secrets":[],"name_clash":false,"suggestions":[]}"#)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        match client.preview_scan(minimal_gz_bytes(), "x", None).unwrap() {
            AuthoringReply::Done(p) => {
                assert_eq!(p.verdict, "clean");
                assert!(p.requires_review);
                assert_eq!(p.decision.as_deref(), Some("queue-for-review"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn share_posts_the_catalog_name_version_and_groups() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let m = server
            .mock("POST", "/portal/custom-tools/skill/u-1/publish")
            .match_header("authorization", "Bearer tok")
            .match_body(Matcher::Json(serde_json::json!({
                "catalog_name": "notes", "version": "0.1.0", "group_ids": ["g1"], "force_review": true
            })))
            .with_status(200)
            .with_body(r#"{"kind":"skill","id":"u-1","adoption_status":"approved_published","visibility":"org_published","shared_skill_id":"notes"}"#)
            .create();
        let client = RegistryClient::new(server.url()).with_auth("tok");
        match client
            .share_private_skill("u-1", "notes", "0.1.0", &["g1".to_string()], true)
            .unwrap()
        {
            AuthoringReply::Done(s) => {
                assert_eq!(s.visibility, "org_published");
                assert_eq!(s.shared_skill_id.as_deref(), Some("notes"));
            }
            other => panic!("unexpected {other:?}"),
        }
        m.assert();
    }
    #[test]
    fn phase_9b_endpoints_use_the_documented_paths_and_shapes() {
        use mockito::{Matcher, Server};
        let mut server = Server::new();
        let _m = server
            .mock("GET", Matcher::Regex(r"^/runner/skills/adam~pdf/merge-preview\?device_id=d1$".into()))
            .with_status(200)
            .with_body(r#"{"skill_id":"adam~pdf","head_version":"1.1.0","clean":false,"files":[{"path":"a.md","content":"x","encoding":"utf8","conflict":"text"},{"path":"b.bin.theirs","encoding":"base64","content":"AA==","conflict":"binary","sidecar":true}]}"#)
            .create();
        let _h = server
            .mock("GET", "/runner/skills/pdf/history")
            .with_status(200)
            .with_body(r#"{"skill_id":"pdf","head_version":"1.0.0","versions":[{"version":"1.0.0","lineage":"catalog","is_head":true}]}"#)
            .create();
        let _r = server
            .mock("POST", "/runner/skills/pdf/rollback")
            .match_body(Matcher::Json(
                serde_json::json!({"version":"0.9.0","device_id":"d1"}),
            ))
            .with_status(200)
            .with_body(r#"{"version":"0.9.0","devices":["d1"]}"#)
            .create();
        let _s = server
            .mock("GET", "/runner/skills/pdf/local-versions/v1/source")
            .with_status(200)
            .with_body("bytes")
            .create();
        let _c = server
            .mock("POST", "/runner/skills/pdf/change-requests")
            .with_status(409)
            .with_body(r#"{"detail":{"code":"needs_rebase"}}"#)
            .create();
        let c = RegistryClient::new(server.url()).with_auth("tok");
        let AuthoringReply::Done(p) = c.merge_preview("adam~pdf", "d1").unwrap() else {
            panic!("preview")
        };
        assert!(!p.clean && p.files.len() == 2 && p.files[1].sidecar);
        let AuthoringReply::Done(h) = c.skill_history("pdf").unwrap() else {
            panic!("history")
        };
        assert!(h.versions[0].is_head);
        let AuthoringReply::Done(r) = c.skill_rollback("pdf", "0.9.0", Some("d1")).unwrap() else {
            panic!("rollback")
        };
        assert_eq!(r.devices, vec!["d1"]);
        let AuthoringReply::Done(b) = c.download_local_version_source("pdf", "v1").unwrap() else {
            panic!("source")
        };
        assert_eq!(b, b"bytes");
        match c.submit_change_request("pdf", "d1", None).unwrap() {
            AuthoringReply::Refused(r) => {
                assert_eq!((r.status, r.code.as_str()), (409, "needs_rebase"))
            }
            _ => panic!("expected refusal"),
        }
    }

    /// Every upload a Windows device makes leaves masked and guarded: the
    /// account name, the home, a SID and the computer name never arrive, a
    /// home path arrives as `~/...`, and a tool named after the user
    /// (`alice-notes`) arrives as it was written (owner ruling).
    #[cfg(windows)]
    #[test]
    fn windows_upload_bodies_never_carry_the_user() {
        use std::sync::{Arc, Mutex};
        let _env = crate::home::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let tmp_home = tmp.path().join("Users").join("Alice Smith");
        std::fs::create_dir_all(&tmp_home).unwrap();
        let _home = crate::home::HomeOverride::set(&tmp_home);
        let home = r"C:\Users\Alice Smith";
        let _ctx =
            crate::mask_context::MaskContext::set_for_test(crate::mask_context::MaskContext {
                homes: vec![home.to_string(), crate::path_key::stored(&tmp_home)],
                user_names: vec!["alice".to_string(), "Alice Smith".to_string()],
                host_names: vec!["DESKTOP-7Q2".to_string()],
            });

        let bodies: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let mut server = mockito::Server::new();
        let mut mocks = Vec::new();
        for method in ["POST", "PATCH"] {
            let seen = Arc::clone(&bodies);
            mocks.push(
                server
                    .mock(method, mockito::Matcher::Any)
                    .with_status(200)
                    .with_header("content-type", "application/json")
                    .with_body_from_request(move |req| {
                        let raw = req.body().map(|b| b.clone()).unwrap_or_default();
                        let body = String::from_utf8_lossy(&raw).into_owned();
                        seen.lock().unwrap().push((req.path().to_string(), body));
                        b"{}".to_vec()
                    })
                    .create(),
            );
        }
        let client = RegistryClient::new(server.url());
        client.set_auth("tok");
        client.set_device_id("dev-1");

        let pipe = r"\\.\pipe\scenery-agent-S-1-5-21-1-2-3-1001";
        let event = AuditEventPayload {
            event_type: "tool_called".to_string(),
            payload: serde_json::json!({
                "path": format!(r"{home}\.claude.json"),
                "pipe": pipe,
                "skill": "alice-notes",
                "error": "DESKTOP-7Q2 refused the call for alice",
            }),
            created_at: 1_700_000_000,
        };
        let _ = client.upload_audit_batch(&[event]);
        let record = crate::crash::CrashRecord {
            report_id: "r1".to_string(),
            kind: crate::crash::CrashKind::Panic,
            runner_version: "2.9.1".to_string(),
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            occurred_at: "2026-12-21T00:00:00Z".to_string(),
            message: Some(format!(r"failed at {home}\x.rs on DESKTOP-7Q2 via {pipe}")),
            location: Some(format!(r"{home}\x.rs:1:2")),
            backtrace: None,
        };
        let _ = client.upload_crash_reports(&[record]);
        let _ = client.compile_and_publish(vec![1, 2, 3], Some("disc-1"), None);
        let source_path = format!(r"{home}\.agents\skills\alice-notes");
        let _ = client.auto_manage(AutoManageRequest {
            tar_gz: vec![1, 2, 3],
            slug: "alice-notes",
            tree_hash: "abc123",
            device_id: "dev-1",
            source_path: &source_path,
            mode: "manage",
            discovery_id: Some("disc-9"),
        });
        let _ = client.register_skill(RegisterSkillRequest {
            tar_gz: vec![1, 2, 3],
            slug: "alice-notes",
            tree_hash: "abc123",
            device_id: "dev-1",
            mode: "manage",
        });
        let _ = client.upload_local_version(LocalVersionRequest {
            tar_gz: vec![1, 2, 3],
            skill_id: "alice-notes",
            tree_hash: "abc123",
            device_id: "dev-1",
            base_version: None,
        });
        let _ = client.preview_scan(vec![1, 2, 3], "alice-notes", Some("alice-notes"));
        let _ = client.report_branch_state(
            "inst-1",
            &BranchReport {
                branch_state: "branch",
                base_version: Some("1.0.0"),
                local_version_id: Some("lv-1"),
            },
        );
        let _ = client.share_private_skill("uuid-1", "alice-notes", "1.0.0", &[], true);
        let _ = client.runner_import_preview(r"node C:\Users\Alice Smith\mcp\s.js");
        let _ = client.upload_skill_ratings(&[crate::ratings::LocalRating {
            id: 1,
            skill_id: "alice-notes".to_string(),
            version: "1.0.0".to_string(),
            rating: "up".to_string(),
            rated_at: 1_700_000_000,
        }]);

        let bodies = bodies.lock().unwrap().clone();
        let path_of = |p: &str| -> String {
            bodies
                .iter()
                .find(|(path, _)| path.as_str() == p)
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| {
                    panic!(
                        "no request to {p}; got {:?}",
                        bodies.iter().map(|(p, _)| p).collect::<Vec<_>>()
                    )
                })
        };
        for p in [
            "/api/runner/audit",
            "/api/sync/crash-reports",
            "/portal/skills/compile",
            "/runner/skills/auto-manage",
            "/runner/skills/register",
            "/runner/skills/alice-notes/versions/local",
            "/runner/skills/preview-scan",
            "/api/installations/inst-1",
            "/portal/custom-tools/skill/uuid-1/publish",
            "/runner/import/preview",
            "/api/runner/skill-ratings",
        ] {
            let body = path_of(p);
            let lower = body.to_lowercase().replace("alice-notes", "");
            assert!(!lower.contains("alice"), "{p}: {body}");
            assert!(!lower.contains("smith"), "{p}: {body}");
            assert!(!lower.contains("s-1-5-21"), "{p}: {body}");
            assert!(!lower.contains("desktop-7q2"), "{p}: {body}");
        }
        for p in [
            "/api/runner/audit",
            "/api/sync/crash-reports",
            "/runner/skills/auto-manage",
            "/runner/import/preview",
        ] {
            assert!(path_of(p).contains("~/"), "{p}: {}", path_of(p));
        }
        for p in [
            "/api/runner/audit",
            "/runner/skills/auto-manage",
            "/runner/skills/register",
            "/runner/skills/preview-scan",
            "/portal/custom-tools/skill/uuid-1/publish",
            "/api/runner/skill-ratings",
        ] {
            assert!(path_of(p).contains("alice-notes"), "{p}: {}", path_of(p));
        }
        assert!(path_of("/runner/skills/auto-manage").contains("~/.agents/skills/alice-notes"));

        // A pack refusal names absolute paths; where its text is sent (a drift
        // report's `not_uploaded`), the guard leaves no trace of the user.
        let refused = crate::pack::PackRefused {
            dir: std::path::PathBuf::from(format!(r"{home}\.agents\skills\x")),
            path: std::path::PathBuf::from(format!(r"{home}\.agents\skills\x\link")),
            reason: "symbolic link".to_string(),
        };
        let mut drift = serde_json::json!({"events": [{"detail": {
            "not_uploaded": format!("could not pack the tree: {refused}"),
        }}]});
        crate::upload_guard::guard_json(
            "drift report",
            &mut drift,
            &crate::mask_context::MaskContext::current(),
        );
        let sent = drift.to_string().to_lowercase();
        assert!(!sent.contains("alice") && !sent.contains("smith"), "{sent}");
    }
}
