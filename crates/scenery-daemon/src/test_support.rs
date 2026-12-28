//! Test helpers: pair a temp device against a fake registry origin with a
//! test trust root, and mint correctly signed statements for it.

use scenery_core::signed::testing::{envelope, statement_json, trusted, TEST_KID};
#[cfg(unix)]
use scenery_core::signed::TYP_PLUGIN_VERSION;
use scenery_core::signed::{Envelope, STATUS_ACTIVE, TYP_MCP_SERVER};
use scenery_core::state::AppState;
use scenery_core::{trust, verifier};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const TEST_ORG: &str = "org-test";

static SEQ: AtomicU64 = AtomicU64::new(1);

/// Strictly increasing sequence numbers across the whole test binary.
pub(crate) fn next_seq() -> u64 {
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// Canonical origin of a registry URL as the daemon computes it.
pub(crate) fn origin_of(registry_url: &str) -> String {
    scenery_core::registry_url::validate_origin(registry_url)
        .unwrap_or_else(|_| registry_url.trim_end_matches('/').to_string())
}

/// Pin `registry_url`'s origin, a test org and the test signing key.
pub(crate) fn pair_device(state: &AppState, registry_url: &str) {
    let origin = origin_of(registry_url);
    state
        .set_sync_state(verifier::REGISTRY_ORIGIN_KEY, &origin)
        .unwrap_or_default();
    state
        .set_sync_state(verifier::ORG_ID_KEY, TEST_ORG)
        .unwrap_or_default();
    let key = trusted(1, TEST_KID);
    trust::pin_key(state, &origin, TEST_KID, &key.pubkey).unwrap_or_default();
}

/// A signed `mcp_server.v1` envelope for the given definition.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_mcp(
    registry_url: &str,
    mcp_server_id: &str,
    name: &str,
    package_source: &str,
    version_pin: Option<&str>,
    server_config: Option<&serde_json::Value>,
    auth_type: &str,
    gateway_server_id: Option<&str>,
    gateway_url: Option<&str>,
    seq: u64,
) -> Envelope {
    let payload = serde_json::to_vec(&serde_json::json!({
        "mcp_server_id": mcp_server_id,
        "name": name,
        "package_source": package_source,
        "version_pin": version_pin,
        "server_config": server_config,
        "auth_type": auth_type,
        "gateway_server_id": gateway_server_id,
        "gateway_url": gateway_url,
    }))
    .unwrap_or_default();
    let st = statement_json(
        TYP_MCP_SERVER,
        &origin_of(registry_url),
        TEST_ORG,
        &format!("mcp_server:{mcp_server_id}"),
        seq,
        STATUS_ACTIVE,
        Some(&payload),
    );
    envelope(1, TEST_KID, &st, Some(&payload))
}

/// A signed `plugin_version.v1` envelope listing `files` as
/// `(path, bytes, executable)`.
#[cfg(unix)]
pub(crate) fn sign_plugin(
    registry_url: &str,
    slug: &str,
    version: &str,
    files: &[(&str, &[u8], bool)],
) -> Envelope {
    use sha2::{Digest, Sha256};
    let listed: Vec<_> = files
        .iter()
        .map(|(p, b, x)| {
            serde_json::json!({
                "path": p, "sha256": hex::encode(Sha256::digest(b)),
                "size": b.len(), "executable": x,
            })
        })
        .collect();
    let payload = serde_json::to_vec(&serde_json::json!({
        "slug": slug, "version": version, "files": listed,
    }))
    .unwrap_or_default();
    let st = statement_json(
        TYP_PLUGIN_VERSION,
        &origin_of(registry_url),
        TEST_ORG,
        &format!("plugin:{slug}@{version}"),
        next_seq(),
        STATUS_ACTIVE,
        Some(&payload),
    );
    envelope(1, TEST_KID, &st, Some(&payload))
}

/// Pair the device against `registry_url`, then sign any `InstallMcp` event
/// so reconciler tests exercise install
/// behavior rather than signature plumbing. Other events pass through.
#[cfg(unix)]
pub(crate) fn prepare_event(
    event: crate::sync::SyncEvent,
    state: &AppState,
    registry_url: &str,
) -> crate::sync::SyncEvent {
    pair_device(state, registry_url);
    match event {
        crate::sync::SyncEvent::InstallMcp {
            installation_id,
            mcp_server_id,
            mcp_server_name,
            package_source,
            version_pin,
            server_config,
            auth_type,
            gateway_server_id,
            gateway_url,
            signed: None,
            source,
        } => {
            let signed = sign_mcp(
                registry_url,
                &mcp_server_id.to_string(),
                &mcp_server_name,
                &package_source,
                version_pin.as_deref(),
                server_config.as_ref(),
                &auth_type,
                gateway_server_id.as_deref(),
                gateway_url.as_deref(),
                next_seq(),
            );
            crate::sync::SyncEvent::InstallMcp {
                installation_id,
                mcp_server_id,
                mcp_server_name,
                package_source,
                version_pin,
                server_config,
                auth_type,
                gateway_server_id,
                gateway_url,
                signed: Some(signed),
                source,
            }
        }
        crate::sync::SyncEvent::Unrevoke {
            artifact_type,
            artifact_key,
            version,
            signed: None,
        } => {
            let signed = sign_revocation(
                registry_url,
                &artifact_type,
                &artifact_key,
                version.as_deref(),
                "cleared",
            );
            crate::sync::SyncEvent::Unrevoke {
                artifact_type,
                artifact_key,
                version,
                signed: Some(signed),
            }
        }
        other => other,
    }
}

/// Serve `files` (`(path, bytes)`) as the signed artifact of
/// `skill_id@version` on `server` (metadata and download), with the device
/// paired to it, so an install downloads, verifies and lays it out for real.
pub(crate) fn mock_skill_artifact(
    server: &mut mockito::ServerGuard,
    state: &AppState,
    skill_id: &str,
    version: &str,
    files: &[(&str, &[u8])],
) -> (mockito::Mock, mockito::Mock) {
    use sha2::{Digest, Sha256};
    let url = server.url();
    pair_device(state, &url);
    let src = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    for (rel, bytes) in files {
        let at = src.path().join(rel);
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent).unwrap_or_default();
        }
        std::fs::write(at, bytes).unwrap_or_default();
    }
    let tgz = scenery_core::pack::pack_dir_to_tar_gz(src.path()).unwrap_or_default();
    let sha = hex::encode(Sha256::digest(&tgz));
    let payload = serde_json::to_vec(&serde_json::json!({
        "skill_id": skill_id, "version": version, "sha256": sha,
        "size_bytes": tgz.len(), "org": TEST_ORG,
    }))
    .unwrap_or_default();
    let st = statement_json(
        scenery_core::signed::TYP_SKILL_ARTIFACT,
        &origin_of(&url),
        TEST_ORG,
        &format!("skill:{skill_id}@{version}"),
        next_seq(),
        STATUS_ACTIVE,
        Some(&payload),
    );
    let env = envelope(1, TEST_KID, &st, Some(&payload));
    let dl = format!("/dl/{skill_id}-{version}.cskill");
    let meta = server
        .mock(
            "GET",
            format!("/skills/{skill_id}/versions/{version}").as_str(),
        )
        .with_status(200)
        .with_body(
            serde_json::json!({
                "skill_id": skill_id, "version": version,
                "download_url": format!("{url}{dl}"), "sha256": sha,
                "size_bytes": tgz.len(), "signed": env,
            })
            .to_string(),
        )
        .create();
    let body = server
        .mock("GET", dl.as_str())
        .with_status(200)
        .with_body(tgz)
        .create();
    (meta, body)
}

/// A platform-wide `revocation.v1` statement with the given status.
#[cfg(unix)]
pub(crate) fn sign_revocation(
    registry_url: &str,
    artifact_type: &str,
    artifact_key: &str,
    version: Option<&str>,
    status: &str,
) -> Envelope {
    let st = statement_json(
        scenery_core::signed::TYP_REVOCATION,
        &origin_of(registry_url),
        "*",
        &format!(
            "revocation:{artifact_type}:{artifact_key}:{}",
            version.unwrap_or("")
        ),
        next_seq(),
        status,
        None,
    );
    envelope(1, TEST_KID, &st, None)
}

/// Serve a signed, empty-listing plugin content response for any
/// `slug`/`version` (the shape of a Scenery-published plugin that only
/// bundles registry skills).
#[cfg(unix)]
pub(crate) fn mock_plugin_content(server: &mut mockito::ServerGuard) -> mockito::Mock {
    let origin = origin_of(&server.url());
    server
        .mock(
            "GET",
            mockito::Matcher::Regex(r"^/api/runner/plugins/[^/]+/versions/[^/]+$".to_string()),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body_from_request(move |req| {
            let path = req.path().to_string();
            let parts: Vec<&str> = path.split('/').collect();
            let (slug, version) = (parts[4], parts[6]);
            let signed = sign_plugin(&origin, slug, version, &[]);
            serde_json::json!({"components": {}, "signed": signed})
                .to_string()
                .into_bytes()
        })
        .create()
}

/// A signed `org_policy.v1` envelope (JSON string) for the given flags.
#[cfg(unix)]
pub(crate) fn sign_org_policy(
    registry_url: &str,
    managed_paths_mode: &str,
    block_third_party_inference: bool,
) -> String {
    let payload = serde_json::to_vec(&serde_json::json!({
        "managed_paths_mode": managed_paths_mode,
        "block_third_party_inference": block_third_party_inference,
    }))
    .unwrap_or_default();
    let st = statement_json(
        scenery_core::signed::TYP_ORG_POLICY,
        &origin_of(registry_url),
        TEST_ORG,
        "org_policy",
        next_seq(),
        STATUS_ACTIVE,
        Some(&payload),
    );
    serde_json::to_string(&envelope(1, TEST_KID, &st, Some(&payload))).unwrap_or_default()
}

/// Make a FIFO at `path`.
#[cfg(unix)]
pub(crate) fn mkfifo(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        panic!("path holds a NUL byte");
    };
    // SAFETY: `c` is a valid NUL-terminated path for the call's duration.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
}

/// Run `f` on a thread and fail if it takes longer than 5 s.
#[cfg(unix)]
pub(crate) fn within_5s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(v) => v,
        Err(_) => panic!("the scan hung"),
    }
}

/// Plant an executable `scenery` at each place a look-alike could sit in a
/// fixture `home`: `~/.local/bin`, `~/Applications/Scenery.app` and a fake
/// Homebrew prefix (`<home>/brew/Cellar/scenery/9.9.9/bin/scenery`, linked
/// from `<home>/brew/bin/scenery`). Returns the command paths to write.
#[cfg(unix)]
pub(crate) fn plant_lookalike_runners(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let local = home.join(".local/bin/scenery");
    let app = home.join("Applications/Scenery.app/Contents/MacOS/scenery");
    let cellar = home.join("brew/Cellar/scenery/9.9.9/bin/scenery");
    for p in [&local, &app, &cellar] {
        let Some(dir) = p.parent() else {
            panic!("no parent");
        };
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let link = home.join("brew/bin/scenery");
    std::fs::create_dir_all(home.join("brew/bin")).unwrap();
    std::os::unix::fs::symlink(&cellar, &link).unwrap();
    vec![local, app, cellar, link]
}
