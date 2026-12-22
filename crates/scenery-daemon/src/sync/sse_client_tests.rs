//! Unit tests for the SSE event parser.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use super::{dispatch_event, is_device_revoked_body, is_user_revoked_body, parse_sync_event};

#[test]
fn parses_snapshot_event() {
    let data = r#"{"installations":[{"installation_id":"550e8400-e29b-41d4-a716-446655440000","skill_id":"my-skill","version":"1.0.0","state":"desired"}]}"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot {
            installations,
            mcp_installations,
            plugin_installations,
            revocations,
            org_policy,
            org_id: _,
        } => {
            assert_eq!(installations.len(), 1);
            assert_eq!(installations[0].skill_id, "my-skill");
            assert_eq!(installations[0].version, "1.0.0");
            assert_eq!(installations[0].state, "desired");
            assert!(
                mcp_installations.is_none(),
                "old-format snapshot has no mcp_installations key → None, not Some(empty)"
            );
            assert!(
                plugin_installations.is_empty(),
                "old-format snapshot has no plugin_installations key → default empty vec"
            );
            assert!(
                revocations.is_none(),
                "old-format snapshot has no revocations key → None, so the local \
                 revocation cache must be left untouched, not wiped"
            );
            assert!(
                org_policy.is_none(),
                "old-format snapshot has no org_policy key → None, so sync_state \
                 and the live block_third_party atomic must be left untouched"
            );
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn parses_snapshot_event_with_empty_mcp_installations_as_some_empty() {
    // A present-but-empty "mcp_installations": [] (what the current backend
    // sends for a device with zero MCP installs — see
    // scenery-backend/backend/app/routers/portal_sync.py _get_mcp_snapshot,
    // which always includes the key) must parse to `Some(vec![])`, not
    // `None`. The two have different meanings to the reconciler: `None`
    // means "old backend, no data, leave existing installs alone"; `Some(
    // vec![])` means "this device desires zero MCP servers, reconcile
    // everything away."
    let data = r#"{"installations":[],"mcp_installations":[]}"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot {
            mcp_installations, ..
        } => {
            let records = mcp_installations
                .expect("a present empty mcp_installations array must parse to Some, not None");
            assert!(
                records.is_empty(),
                "the inner vec must be empty — Some(vec![]) means zero desired MCP servers"
            );
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn parses_snapshot_event_with_deleted_server_tombstone() {
    // Wire shape the backend sends for an MCP server whose catalog row was
    // hard-deleted (admin delete): mcp_server_name/package_source are
    // empty strings, auth_type is "none", gateway fields are null, and
    // state is "deactivated" — see _get_mcp_snapshot's tombstone branch in
    // scenery-backend/backend/app/routers/portal_sync.py. The runner must
    // parse this without erroring; the reconciler resolves the real
    // aggregator key from its OWN local row (not from this tombstone's
    // empty name) before tearing the server down.
    let data = r#"{
        "installations": [],
        "mcp_installations": [
            {
                "installation_id": "550e8400-e29b-41d4-a716-446655440030",
                "mcp_server_id": "550e8400-e29b-41d4-a716-446655440031",
                "mcp_server_name": "",
                "package_source": "",
                "version_pin": null,
                "server_config": null,
                "auth_type": "none",
                "gateway_server_id": null,
                "gateway_url": null,
                "state": "deactivated"
            }
        ]
    }"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot {
            mcp_installations, ..
        } => {
            let records = mcp_installations.expect("tombstone snapshot must parse to Some");
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].mcp_server_name, "");
            assert_eq!(records[0].package_source, "");
            assert_eq!(records[0].auth_type, "none");
            assert_eq!(records[0].state, "deactivated");
            assert!(records[0].gateway_url.is_none());
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn parses_snapshot_event_with_plugin_installations() {
    // Wire shape matches `build_install_plugin_payload` in the backend
    // (backend/app/services/plugin_install_payload.py) plus the extra
    // "state" field `_get_plugin_snapshot` adds — see RB1 brief.
    let data = r#"{
        "installations": [],
        "plugin_installations": [
            {
                "installation_id": "550e8400-e29b-41d4-a716-446655440020",
                "plugin_slug": "superpowers",
                "plugin_name": "Superpowers",
                "description": "Core skills library",
                "version": "5.0.7",
                "author": "Scenery",
                "skills": [{"skill_id": "tdd", "version": "1.0.0"}],
                "state": "desired"
            }
        ]
    }"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot {
            plugin_installations,
            ..
        } => {
            assert_eq!(plugin_installations.len(), 1);
            let p = &plugin_installations[0];
            assert_eq!(p.plugin_slug, "superpowers");
            assert_eq!(p.plugin_name, "Superpowers");
            assert_eq!(p.version, "5.0.7");
            assert_eq!(p.author, "Scenery");
            assert_eq!(p.state, "desired");
            assert_eq!(p.skills.len(), 1);
            assert_eq!(p.skills[0].skill_id, "tdd");
            assert_eq!(p.skills[0].version, "1.0.0");
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn parses_install_event() {
    let data = r#"{"installation_id":"550e8400-e29b-41d4-a716-446655440001","skill_id":"new-skill","version":"2.3.0"}"#;
    let event = parse_sync_event("install", data).unwrap();
    match event {
        super::SyncEvent::Install {
            skill_id,
            version,
            source,
            ..
        } => {
            assert_eq!(skill_id, "new-skill");
            assert_eq!(version, "2.3.0");
            assert!(
                source.is_none(),
                "source must be None when backend omits it"
            );
        }
        other => panic!("expected Install, got {other:?}"),
    }
}

#[test]
fn parses_install_event_with_migrated_local_source() {
    // Newer backends include source="migrated:local" in the install event payload.
    // The runner must parse and propagate it for the phantom-artifact backstop.
    let data = r#"{"installation_id":"550e8400-e29b-41d4-a716-446655440001","skill_id":"handoff","version":"0.0.0","source":"migrated:local"}"#;
    let event = parse_sync_event("install", data).unwrap();
    match event {
        super::SyncEvent::Install {
            skill_id,
            version,
            source,
            ..
        } => {
            assert_eq!(skill_id, "handoff");
            assert_eq!(version, "0.0.0");
            assert_eq!(
                source.as_deref(),
                Some("migrated:local"),
                "source must be parsed from the install event payload"
            );
        }
        other => panic!("expected Install, got {other:?}"),
    }
}

#[test]
fn parses_deactivate_event() {
    let data =
        r#"{"installation_id":"550e8400-e29b-41d4-a716-446655440002","skill_id":"old-skill"}"#;
    let event = parse_sync_event("deactivate", data).unwrap();
    match event {
        super::SyncEvent::Deactivate {
            skill_id,
            user_uninstall,
            ..
        } => {
            assert_eq!(skill_id, "old-skill");
            assert!(!user_uninstall, "no reason = revoke-style deactivate");
        }
        other => panic!("expected Deactivate, got {other:?}"),
    }
    let data = r#"{"installation_id":"550e8400-e29b-41d4-a716-446655440002","skill_id":"adam~pdf","reason":"user_uninstall"}"#;
    match parse_sync_event("deactivate", data).unwrap() {
        super::SyncEvent::Deactivate { user_uninstall, .. } => assert!(user_uninstall),
        other => panic!("expected Deactivate, got {other:?}"),
    }
}

#[test]
fn parses_purge_event() {
    let data =
        r#"{"installation_id":"550e8400-e29b-41d4-a716-446655440003","skill_id":"gone-skill"}"#;
    let event = parse_sync_event("purge", data).unwrap();
    match event {
        super::SyncEvent::Purge { skill_id, .. } => {
            assert_eq!(skill_id, "gone-skill");
        }
        other => panic!("expected Purge, got {other:?}"),
    }
}

#[test]
fn parses_revoke_event_whole_artifact() {
    let data = r#"{"artifact_type":"skill","artifact_key":"code-review"}"#;
    let event = parse_sync_event("revoke", data).unwrap();
    match event {
        super::SyncEvent::Revoke {
            artifact_type,
            artifact_key,
            version,
        } => {
            assert_eq!(artifact_type, "skill");
            assert_eq!(artifact_key, "code-review");
            assert!(
                version.is_none(),
                "an omitted version means the whole artifact, every version"
            );
        }
        other => panic!("expected Revoke, got {other:?}"),
    }
}

#[test]
fn parses_unrevoke_event() {
    // Bug 2 fix: live "unblock" push, mirroring the `revoke` event shape.
    let data = r#"{"artifact_type":"skill","artifact_key":"code-review","version":null}"#;
    let event = parse_sync_event("unrevoke", data).unwrap();
    match event {
        super::SyncEvent::Unrevoke {
            artifact_type,
            artifact_key,
            version,
            signed: _,
        } => {
            assert_eq!(artifact_type, "skill");
            assert_eq!(artifact_key, "code-review");
            assert!(version.is_none());
        }
        other => panic!("expected Unrevoke, got {other:?}"),
    }
}

#[test]
fn unknown_event_type_is_logged_and_skipped_not_fatal() {
    // Precondition for both `revoke` and `unrevoke` being safely additive:
    // a runner that predates them must treat the unrecognized event name as
    // a no-op, not a crash or a reason to drop the connection. Confirmed
    // identical in the shipped v1.0.99 tag (same `other => bail!` arm).
    assert!(parse_sync_event("some_future_event_type", "{}").is_err());
}

#[test]
fn parses_revoke_event_scoped_to_one_version() {
    let data = r#"{"artifact_type":"skill","artifact_key":"code-review","version":"1.2.3","revoked_at":"2026-10-06T12:00:00Z"}"#;
    let event = parse_sync_event("revoke", data).unwrap();
    match event {
        super::SyncEvent::Revoke {
            artifact_type,
            artifact_key,
            version,
        } => {
            assert_eq!(artifact_type, "skill");
            assert_eq!(artifact_key, "code-review");
            assert_eq!(version, Some("1.2.3".to_string()));
        }
        other => panic!("expected Revoke, got {other:?}"),
    }
}

#[test]
fn parses_revoke_event_for_mcp_server_and_plugin_artifact_types() {
    for (artifact_type, key) in [
        ("mcp_server", "550e8400-e29b-41d4-a716-446655440099"),
        ("plugin", "release-notes-bundle"),
    ] {
        let data = format!(r#"{{"artifact_type":"{artifact_type}","artifact_key":"{key}"}}"#);
        let event = parse_sync_event("revoke", &data).unwrap();
        match event {
            super::SyncEvent::Revoke {
                artifact_type: at,
                artifact_key: ak,
                ..
            } => {
                assert_eq!(at, artifact_type);
                assert_eq!(ak, key);
            }
            other => panic!("expected Revoke, got {other:?}"),
        }
    }
}

#[test]
fn parses_snapshot_event_with_revocations_list() {
    let data = r#"{"installations":[],"revocations":[{"artifact_type":"skill","artifact_key":"blocked-skill"},{"artifact_type":"mcp_server","artifact_key":"srv-1","version":"0.2.0"}]}"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot { revocations, .. } => {
            let revs = revocations.expect("present key must parse to Some(..)");
            assert_eq!(revs.len(), 2);
            assert_eq!(revs[0].artifact_type, "skill");
            assert_eq!(revs[0].artifact_key, "blocked-skill");
            assert!(revs[0].version.is_none());
            assert_eq!(revs[1].version, Some("0.2.0".to_string()));
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn rejects_unknown_event_type() {
    let result = parse_sync_event("unknown_type", r#"{"foo":"bar"}"#);
    assert!(result.is_err(), "unknown event type should return an error");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("unknown_type"),
        "error should name the event type"
    );
}

#[test]
fn rejects_malformed_json() {
    let result = parse_sync_event("install", "not-json");
    assert!(result.is_err(), "bad JSON should return an error");
}

#[test]
fn snapshot_with_multiple_records() {
    let data = r#"{
        "installations": [
            {"installation_id":"550e8400-e29b-41d4-a716-446655440010","skill_id":"skill-a","version":"1.0.0","state":"desired"},
            {"installation_id":"550e8400-e29b-41d4-a716-446655440011","skill_id":"skill-b","version":"2.0.0","state":"deactivated"}
        ]
    }"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot {
            installations,
            mcp_installations: _,
            plugin_installations: _,
            revocations: _,
            org_policy: _,
            org_id: None,
        } => {
            assert_eq!(installations.len(), 2);
            assert_eq!(installations[0].skill_id, "skill-a");
            assert_eq!(installations[1].state, "deactivated");
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

// ── inference_policy_update dispatch ────────────────────────────────────────

/// Boot a real `AppState` (SQLite + dirs) under a fresh temp dir, matching the
/// pattern used elsewhere for `dispatch_event`-style tests (see
/// `auth_dispatch_tests.rs::reload_returns_inactive_without_token_and_is_idempotent`).
fn bootstrap_state() -> (scenery_core::state::AppState, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(root).unwrap();
    (state, tmp)
}

/// An unsigned (or forged) org-policy push changes nothing.
#[tokio::test]
async fn unsigned_inference_policy_update_is_ignored() {
    use std::sync::atomic::Ordering;
    let (state, _tmp) = bootstrap_state();
    crate::test_support::pair_device(&state, "http://127.0.0.1:9");
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let mut last_event_id = None;
    dispatch_event(
        "inference_policy_update",
        r#"{"org_id":"default","enabled":true}"#,
        &None,
        &mut last_event_id,
        &state,
        &tx,
    )
    .await
    .unwrap();
    assert!(!state.block_third_party_inference.load(Ordering::Relaxed));
    assert_eq!(
        state.get_sync_state("block_third_party_inference").unwrap(),
        None
    );
}

#[tokio::test]
async fn inference_policy_update_flips_flag_and_persists() {
    use std::sync::atomic::Ordering;

    let (state, _tmp) = bootstrap_state();
    let origin = "http://127.0.0.1:9";
    crate::test_support::pair_device(&state, origin);
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let mut last_event_id = None;

    // Precondition: fresh AppState starts with the kill switch off, proving
    // the assertions below actually observe a flip rather than a no-op.
    assert!(
        !state.block_third_party_inference.load(Ordering::Relaxed),
        "fresh AppState must start with block_third_party_inference = false"
    );
    assert_eq!(
        state.get_sync_state("block_third_party_inference").unwrap(),
        None,
        "fresh AppState must have no persisted block_third_party_inference value"
    );

    dispatch_event(
        "inference_policy_update",
        &format!(
            r#"{{"org_id":"default","enabled":true,"signed":{}}}"#,
            crate::test_support::sign_org_policy(origin, "audit", true)
        ),
        &None,
        &mut last_event_id,
        &state,
        &tx,
    )
    .await
    .unwrap();

    assert!(
        state.block_third_party_inference.load(Ordering::Relaxed),
        "live atomic must flip to true"
    );
    assert_eq!(
        state
            .get_sync_state("block_third_party_inference")
            .unwrap()
            .as_deref(),
        Some("true"),
        "sync_state must persist the new value"
    );

    // Flip back to false — proves the handler isn't a one-shot / write-once
    // and correctly tracks the live value both ways.
    dispatch_event(
        "inference_policy_update",
        &format!(
            r#"{{"org_id":"default","enabled":false,"signed":{}}}"#,
            crate::test_support::sign_org_policy(origin, "audit", false)
        ),
        &None,
        &mut last_event_id,
        &state,
        &tx,
    )
    .await
    .unwrap();

    assert!(
        !state.block_third_party_inference.load(Ordering::Relaxed),
        "live atomic must flip back to false"
    );
    assert_eq!(
        state
            .get_sync_state("block_third_party_inference")
            .unwrap()
            .as_deref(),
        Some("false"),
        "sync_state must persist the flip back to false"
    );
}

// ── org-policy snapshot reconcile (Card 3) ──────────────────────────────────

#[test]
fn snapshot_parses_org_policy_block() {
    let data = r#"{
        "installations": [],
        "org_policy": {
            "managed_paths_mode": "quarantine",
            "block_third_party_inference": true
        }
    }"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot { org_policy, .. } => {
            let policy = org_policy.expect("org_policy key present must parse to Some");
            assert_eq!(policy.managed_paths_mode.as_deref(), Some("quarantine"));
            assert_eq!(policy.block_third_party_inference, Some(true));
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn snapshot_without_org_policy_key_parses_to_none() {
    // Backward compat: an older backend's snapshot (or one with nothing to
    // report) omits `org_policy` entirely — must parse cleanly to `None`,
    // not fail deserialization and not default to some concrete policy.
    let data = r#"{"installations": []}"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot { org_policy, .. } => {
            assert!(org_policy.is_none());
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

#[test]
fn snapshot_org_policy_partial_fields_parse_independently() {
    // A backend might report only one flag's current value in a given
    // snapshot. The other field must parse to `None` ("no change"), not
    // fail deserialization or default to `false`.
    let data = r#"{
        "installations": [],
        "org_policy": { "block_third_party_inference": true }
    }"#;
    let event = parse_sync_event("snapshot", data).unwrap();
    match event {
        super::SyncEvent::Snapshot { org_policy, .. } => {
            let policy = org_policy.unwrap();
            assert_eq!(policy.managed_paths_mode, None);
            assert_eq!(policy.block_third_party_inference, Some(true));
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

// ── device revocation (kill switch) ─────────────────────────────────────────

#[test]
fn device_revoked_body_detected_in_fastapi_http_exception_shape() {
    // FastAPI's HTTPException(detail={"code": "device_revoked", ...}) wire
    // shape: the dict passed to `detail` lands nested one level under the
    // top-level "detail" key.
    assert!(is_device_revoked_body(
        r#"{"detail":{"code":"device_revoked","detail":"Device has been revoked"}}"#
    ));
}

#[test]
fn device_revoked_body_also_detected_in_flat_shape() {
    // Tolerate a hypothetical future flatter error shape too — this is a
    // best-effort optional fast path, not a hard contract with one route.
    assert!(is_device_revoked_body(r#"{"code":"device_revoked"}"#));
}

#[test]
fn ordinary_403_body_is_not_mistaken_for_revocation() {
    assert!(!is_device_revoked_body(
        r#"{"detail":"Admin access required"}"#
    ));
    assert!(!is_device_revoked_body(""));
    assert!(!is_device_revoked_body("not json at all"));
}

/// End-to-end: a 403 carrying the device-revoked signal must stop the SSE
/// client's `run()` loop outright — no retry, no backoff sleep — rather
/// than treating it like any other transient error. Modeled on
/// `sync_controller_hook_tests::sse_client_reconnects_with_fresh_device_id_
/// after_sync_state_change`, which drives `sse_client::run` directly against
/// a mockito server for the same reason: this must hold independent of
/// `SyncController`.
#[tokio::test]
async fn revoked_device_stops_the_sse_loop_instead_of_retrying() {
    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let revoked_attempt = server
        .mock("GET", "/api/sync/events")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"device_revoked","detail":"Device has been revoked"}}"#)
        .expect(1)
        .create_async()
        .await;

    // If the fix regresses to "retry like any other error", this second
    // mock would start getting hit after the 1s backoff — `expect(0)`
    // below would then fail the test.
    let would_retry = server
        .mock("GET", "/api/sync/events")
        .with_status(200)
        .with_header("content-type", "text/event-stream")
        .with_body("")
        .expect(0)
        .create_async()
        .await;

    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, _connected_rx) = tokio::sync::watch::channel(false);
    let live_token = Arc::new(tokio::sync::RwLock::new("tok".to_string()));
    let config = crate::sync::SyncConfig {
        registry_url: registry_url.clone(),
        token: "tok".to_string(),
        device_id: "dev-revoked".to_string(),
        last_event_id: None,
        pusher: None,
        live_token,
    };

    // `run()` must return on its own — no abort needed — because a
    // revocation is terminal for this task, not a thing to sleep through.
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        crate::sync::sse_client::run(config, state, event_tx, connected_tx),
    )
    .await
    .expect("run() must return promptly on a revoked-device 403, not loop forever");

    revoked_attempt.assert_async().await;
    would_retry.assert_async().await;
}

/// Beyond just stopping the loop (above), a revoked-device 403 must clear
/// the local device identity and stamp `device_revoked_at` — see
/// `AppState::mark_device_revoked`'s doc comment for why this matters:
/// without it, the daemon's own unattended register-on-startup path would
/// have a stale (now-dead) `device_uuid`/`device_id` sitting in
/// `sync_state` forever, and `auth status`/`doctor` would have nothing to
/// tell the user.
#[tokio::test]
async fn revoked_device_clears_local_identity_and_stamps_marker() {
    let (state, _tmp) = bootstrap_state();
    state.set_sync_state("device_uuid", "uuid-revoked").unwrap();
    state.set_sync_state("device_id", "dev-revoked").unwrap();
    let state = Arc::new(state);

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    server
        .mock("GET", "/api/sync/events")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"device_revoked","detail":"Device has been revoked"}}"#)
        .create_async()
        .await;

    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, _connected_rx) = tokio::sync::watch::channel(false);
    let live_token = Arc::new(tokio::sync::RwLock::new("tok".to_string()));
    let config = crate::sync::SyncConfig {
        registry_url: registry_url.clone(),
        token: "tok".to_string(),
        device_id: "dev-revoked".to_string(),
        last_event_id: None,
        pusher: None,
        live_token,
    };

    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        crate::sync::sse_client::run(config, Arc::clone(&state), event_tx, connected_tx),
    )
    .await
    .expect("run() must return promptly on a revoked-device 403");

    assert_eq!(state.get_sync_state("device_uuid").unwrap(), None);
    assert_eq!(state.get_sync_state("device_id").unwrap(), None);
    assert!(
        state.get_sync_state("device_revoked_at").unwrap().is_some(),
        "device_revoked_at must be stamped"
    );
}

/// An admin revoking the USER is terminal too. The backend checks the user
/// before the device on `/sync/events`, so a revoked user's daemon gets
/// 403 `{"code":"user_revoked"}` rather than `device_revoked`. That must
/// stop the loop the same way (user revoke cascades to every device), not
/// fall into the generic 403 backoff and retry every 60s forever.
#[tokio::test]
async fn revoked_user_stops_the_sse_loop_and_clears_local_identity() {
    let (state, _tmp) = bootstrap_state();
    state
        .set_sync_state("device_uuid", "uuid-user-revoked")
        .unwrap();
    state
        .set_sync_state("device_id", "dev-user-revoked")
        .unwrap();
    let state = Arc::new(state);

    let mut server = mockito::Server::new_async().await;
    let registry_url = server.url();

    let revoked_attempt = server
        .mock("GET", "/api/sync/events")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"user_revoked","detail":"User has been revoked"}}"#)
        .expect(1)
        .create_async()
        .await;

    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, _connected_rx) = tokio::sync::watch::channel(false);
    let live_token = Arc::new(tokio::sync::RwLock::new("tok".to_string()));
    let config = crate::sync::SyncConfig {
        registry_url: registry_url.clone(),
        token: "tok".to_string(),
        device_id: "dev-user-revoked".to_string(),
        last_event_id: None,
        pusher: None,
        live_token,
    };

    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        crate::sync::sse_client::run(config, Arc::clone(&state), event_tx, connected_tx),
    )
    .await
    .expect("run() must return promptly on a revoked-user 403, not back off forever");

    revoked_attempt.assert_async().await;
    assert_eq!(state.get_sync_state("device_uuid").unwrap(), None);
    assert_eq!(state.get_sync_state("device_id").unwrap(), None);
}

#[test]
fn user_revoked_body_detected() {
    assert!(is_user_revoked_body(
        r#"{"detail":{"code":"user_revoked","detail":"User has been revoked"}}"#
    ));
    assert!(!is_user_revoked_body(
        r#"{"detail":{"code":"device_revoked"}}"#
    ));
    assert!(!is_user_revoked_body("not json"));
}

// ── bug-revoke-loop: bounded retry on a 401/refresh/401 cycle ─────────────────

/// Scripted fake backend over a raw TCP listener so the tests can record the
/// time of every request (mockito cannot). Each `/api/sync/events` GET pops
/// the next scripted status (the last one repeats); refresh always succeeds.
struct FakeBackend {
    url: String,
    event_times: Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
    refreshes: Arc<std::sync::atomic::AtomicUsize>,
    /// `Authorization` header of every `/api/sync/events` GET, in order.
    auths: Arc<std::sync::Mutex<Vec<String>>>,
}

/// Script body for a stream that connects, sends one keep-alive, then dies
/// mid-body: the client sees a read error, not a clean EOF (what a backend
/// restart looks like).
const CUT_STREAM: &str = ": ping\n\n";

async fn fake_backend(script: Vec<(u16, &'static str)>) -> FakeBackend {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let event_times = Arc::new(std::sync::Mutex::new(Vec::new()));
    let refreshes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (times, refr) = (Arc::clone(&event_times), Arc::clone(&refreshes));
    let auths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_auths = Arc::clone(&auths);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let (status, body) = if req.starts_with("POST /portal/auth/refresh") {
                refr.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    r#"{"access_token":"new-tok","refresh_token":"new-refresh"}"#,
                )
            } else {
                let auth = req
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("authorization")
                            .then(|| value.trim().to_string())
                    })
                    .unwrap_or_default();
                seen_auths.lock().unwrap().push(auth);
                let mut t = times.lock().unwrap();
                let idx = t.len().min(script.len() - 1);
                t.push(std::time::Instant::now());
                script[idx]
            };
            let ctype = if body.is_empty() || body == CUT_STREAM {
                "text/event-stream"
            } else {
                "application/json"
            };
            // A cut stream promises more bytes than it sends.
            let promised = body.len() + if body == CUT_STREAM { 100 } else { 0 };
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                promised
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    FakeBackend {
        url,
        event_times,
        refreshes,
        auths,
    }
}

fn test_policy() -> crate::sync::sse_client::BackoffPolicy {
    use std::time::Duration;
    crate::sync::sse_client::BackoffPolicy {
        init: Duration::from_millis(20),
        max: Duration::from_millis(80),
        degraded_init: Duration::from_millis(150),
        degraded_max: Duration::from_millis(300),
        stable_after: Duration::from_secs(10),
    }
}

fn sync_config(url: &str) -> crate::sync::SyncConfig {
    crate::sync::SyncConfig {
        registry_url: url.to_string(),
        token: "stale".to_string(),
        device_id: "dev-1".to_string(),
        last_event_id: None,
        pusher: None,
        live_token: Arc::new(tokio::sync::RwLock::new("stale".to_string())),
    }
}

/// Kill-switch reliability: a burst of post-refresh 401s (backend redeploy)
/// must NOT stop the client. It enters degraded mode with capped backoff
/// (never retrying without a sleep) and reconnects on its own once the
/// backend returns 200; the degraded marker is stamped, then cleared.
#[tokio::test]
async fn post_refresh_401_burst_degrades_then_recovers_without_restart() {
    use scenery_core::auth::save_tokens;
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    // 8 x 401 (streak trips at the 4th), then a clean (empty) stream.
    let mut script = vec![(401u16, r#"{"detail":"nope"}"#); 8];
    script.push((200, ""));
    let fake = fake_backend(script).await;
    save_tokens(&state, &fake.url, "stale", "refresh-tok").unwrap();

    let (event_tx, _rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, mut connected_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::sync::sse_client::run_with_policy(
        sync_config(&fake.url),
        Arc::clone(&state),
        event_tx,
        connected_tx,
        test_policy(),
    ));

    tokio::time::timeout(Duration::from_secs(10), connected_rx.wait_for(|c| *c))
        .await
        .expect("client must reconnect on its own after the 401 burst")
        .unwrap();
    assert!(!task.is_finished(), "401s must never stop the SSE task");

    let times = fake.event_times.lock().unwrap().clone();
    assert!(times.len() >= 9, "expected 9 attempts, got {}", times.len());
    let p = test_policy();
    // No retry without a backoff sleep: every gap honours the schedule
    // (small slack for timer granularity).
    for (i, w) in times.windows(2).take(9).enumerate() {
        let gap = w[1].duration_since(w[0]);
        let min = if i < 3 { p.init } else { p.degraded_init };
        assert!(
            gap + Duration::from_millis(10) >= min,
            "gap {i} too short: {gap:?}"
        );
    }
    // Bounded: refresh happened once per 401, never in a storm.
    assert!(fake.refreshes.load(std::sync::atomic::Ordering::SeqCst) <= 8);
    task.abort();
}

/// While degraded the marker is visible to `auth status`/`doctor`, and is
/// cleared after recovery.
#[tokio::test]
async fn degraded_marker_set_then_cleared_on_recovery() {
    use scenery_core::auth::save_tokens;
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let mut script = vec![(401u16, "{}"); 6];
    script.push((200, ""));
    let fake = fake_backend(script).await;
    save_tokens(&state, &fake.url, "stale", "refresh-tok").unwrap();

    let (event_tx, _rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, mut connected_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::sync::sse_client::run_with_policy(
        sync_config(&fake.url),
        Arc::clone(&state),
        event_tx,
        connected_tx,
        test_policy(),
    ));
    // Attempt 5+ is degraded; poll for the marker before recovery.
    let mut seen = false;
    for _ in 0..200 {
        if state
            .get_sync_state(crate::sync::sse_client::SSE_DEGRADED_KEY)
            .unwrap()
            .is_some()
        {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(seen, "degraded marker must be stamped");
    tokio::time::timeout(Duration::from_secs(10), connected_rx.wait_for(|c| *c))
        .await
        .unwrap()
        .unwrap();
    let mut cleared = false;
    for _ in 0..200 {
        if state
            .get_sync_state(crate::sync::sse_client::SSE_DEGRADED_KEY)
            .unwrap()
            .is_none()
        {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(cleared, "degraded marker must clear after a clean connect");
    task.abort();
}

/// A marker left by a previous daemon process (in-memory `degraded` is false
/// after restart) must still be cleared by the next successful connect.
#[tokio::test]
async fn stale_degraded_marker_cleared_on_successful_connect() {
    use scenery_core::auth::save_tokens;
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let key = crate::sync::sse_client::SSE_DEGRADED_KEY;
    state.set_sync_state(key, "2026-11-16T06:00:00Z").unwrap();
    let fake = fake_backend(vec![(200, "")]).await;
    save_tokens(&state, &fake.url, "stale", "refresh-tok").unwrap();

    let (event_tx, _rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, mut connected_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::sync::sse_client::run_with_policy(
        sync_config(&fake.url),
        Arc::clone(&state),
        event_tx,
        connected_tx,
        test_policy(),
    ));
    tokio::time::timeout(Duration::from_secs(10), connected_rx.wait_for(|c| *c))
        .await
        .unwrap()
        .unwrap();
    let mut cleared = false;
    for _ in 0..200 {
        if state.get_sync_state(key).unwrap().is_none() {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(cleared, "stale degraded marker must clear on connect");
    task.abort();
}

/// Start the client against `fake` with a saved sign-in. The returned
/// receivers must be kept alive for as long as the client should run.
fn spawn_client(
    fake: &FakeBackend,
    state: &Arc<scenery_core::state::AppState>,
    policy: crate::sync::sse_client::BackoffPolicy,
) -> (
    tokio::task::JoinHandle<()>,
    tokio::sync::mpsc::Receiver<crate::sync::sse_client::SyncEvent>,
    tokio::sync::watch::Receiver<bool>,
) {
    scenery_core::auth::save_tokens(state, &fake.url, "stale", "refresh-tok").unwrap();
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, connected_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::sync::sse_client::run_with_policy(
        sync_config(&fake.url),
        Arc::clone(state),
        event_tx,
        connected_tx,
        policy,
    ));
    (task, event_rx, connected_rx)
}

/// Wait until the fake has seen `n` connect attempts; false after `within`.
async fn saw_attempts(fake: &FakeBackend, n: usize, within: std::time::Duration) -> bool {
    tokio::time::timeout(within, async {
        while fake.event_times.lock().unwrap().len() < n {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .is_ok()
}

/// A degraded delay far longer than the test waits: entering degraded mode
/// shows up as "the next attempt never came".
fn long_degraded_policy() -> crate::sync::sse_client::BackoffPolicy {
    crate::sync::sse_client::BackoffPolicy {
        degraded_init: std::time::Duration::from_secs(60),
        degraded_max: std::time::Duration::from_secs(60),
        ..test_policy()
    }
}

fn degraded_marker(state: &scenery_core::state::AppState) -> Option<String> {
    state
        .get_sync_state(crate::sync::sse_client::SSE_DEGRADED_KEY)
        .unwrap()
}

/// A connect proves the credentials, however its stream ends. 401s that each
/// recovered (refresh, connect, stream cut by a backend restart) are
/// unrelated and must never add up to degraded mode.
#[tokio::test]
async fn recovered_401s_with_cut_streams_never_degrade() {
    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let script = [(401u16, "{}"), (200, CUT_STREAM)].repeat(5);
    let fake = fake_backend(script).await;
    let (task, _rx, _crx) = spawn_client(&fake, &state, long_degraded_policy());

    assert!(
        saw_attempts(&fake, 10, std::time::Duration::from_secs(10)).await,
        "client went degraded after {} attempts",
        fake.event_times.lock().unwrap().len()
    );
    assert_eq!(degraded_marker(&state), None);
    task.abort();
}

/// A 401 that follows some other failure is not "straight after a refresh",
/// so it starts a fresh streak.
#[tokio::test]
async fn a_401_after_another_error_starts_a_fresh_streak() {
    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let fake = fake_backend([(401u16, "{}"), (500, "{}")].repeat(5)).await;
    let (task, _rx, _crx) = spawn_client(&fake, &state, long_degraded_policy());

    assert!(
        saw_attempts(&fake, 10, std::time::Duration::from_secs(10)).await,
        "client went degraded after {} attempts",
        fake.event_times.lock().unwrap().len()
    );
    assert_eq!(degraded_marker(&state), None);
    task.abort();
}

/// The refresh loop rotates the stored token while a stream is up. The next
/// reconnect must use it, not get a 401 with the old one first.
#[tokio::test]
async fn reconnect_uses_the_token_rotated_in_the_store() {
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let fake = fake_backend(vec![(200, CUT_STREAM)]).await;
    scenery_core::auth::save_tokens(&state, &fake.url, "stale", "refresh-tok").unwrap();
    let config = sync_config(&fake.url);
    let live_token = Arc::clone(&config.live_token);
    let (event_tx, _rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, _crx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::sync::sse_client::run_with_policy(
        config,
        Arc::clone(&state),
        event_tx,
        connected_tx,
        crate::sync::sse_client::BackoffPolicy {
            init: Duration::from_secs(1),
            max: Duration::from_secs(1),
            ..test_policy()
        },
    ));

    assert!(saw_attempts(&fake, 1, Duration::from_secs(10)).await);
    scenery_core::auth::save_tokens(&state, &fake.url, "rotated", "refresh-2").unwrap();
    assert!(saw_attempts(&fake, 2, Duration::from_secs(10)).await);

    assert_eq!(
        *fake.auths.lock().unwrap(),
        vec!["Bearer stale".to_string(), "Bearer rotated".to_string()]
    );
    assert_eq!(fake.refreshes.load(std::sync::atomic::Ordering::SeqCst), 0);
    // `ensure_started` compares this with the store: they must agree, or the
    // next `auth/reload` restarts a healthy connection.
    assert_eq!(*live_token.read().await, "rotated");
    task.abort();
}

/// One connect ends degraded mode even when its stream is cut: the marker is
/// gone and the next attempt comes on the normal schedule, not minutes later.
#[tokio::test]
async fn a_connect_that_is_cut_still_ends_degraded_mode() {
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let mut script = vec![(401u16, "{}"); 4];
    script.push((200, CUT_STREAM));
    let fake = fake_backend(script).await;
    let policy = crate::sync::sse_client::BackoffPolicy {
        degraded_init: Duration::from_secs(1),
        degraded_max: Duration::from_secs(60),
        ..test_policy()
    };
    let (task, _rx, _crx) = spawn_client(&fake, &state, policy);

    assert!(saw_attempts(&fake, 4, Duration::from_secs(10)).await);
    // The 4th 401 in a row degrades; the marker stays up for the 1 s wait.
    let mut marked = false;
    for _ in 0..100 {
        marked = degraded_marker(&state).is_some();
        if marked {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(marked, "a genuine 401 burst must still degrade");

    // Attempt 5 connects and is cut; attempts 6-8 follow quickly.
    assert!(saw_attempts(&fake, 5, Duration::from_secs(10)).await);
    assert!(
        saw_attempts(&fake, 8, Duration::from_secs(1)).await,
        "still on the degraded schedule after a successful connect"
    );
    assert_eq!(degraded_marker(&state), None);
    task.abort();
}

/// A backend that accepts and drops every stream at once must not be hammered:
/// a connect alone does not reset the reconnect delay.
#[tokio::test]
async fn flapping_streams_keep_backing_off() {
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let fake = fake_backend(vec![(200, "")]).await;
    let (task, _rx, _crx) = spawn_client(&fake, &state, test_policy());

    assert!(saw_attempts(&fake, 6, Duration::from_secs(10)).await);
    let times = fake.event_times.lock().unwrap().clone();
    let last_gap = times[5].duration_since(times[4]);
    assert!(
        last_gap + Duration::from_millis(10) >= test_policy().max,
        "delay did not grow: {last_gap:?}"
    );
    task.abort();
}

/// A stream that stayed up long enough resets the delay, also when it ends
/// with a read error.
#[tokio::test]
async fn a_stable_stream_resets_the_backoff_even_when_cut() {
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let fake = fake_backend(vec![(200, CUT_STREAM)]).await;
    let policy = crate::sync::sse_client::BackoffPolicy {
        max: Duration::from_secs(60),
        stable_after: Duration::ZERO,
        ..test_policy()
    };
    let (task, _rx, _crx) = spawn_client(&fake, &state, policy);

    // Without a reset the 11 waits would add up to 40 s.
    assert!(saw_attempts(&fake, 12, Duration::from_secs(10)).await);
    task.abort();
}

/// Even after the streak trips, an explicit 403 `device_revoked` still
/// stops the task permanently (the only terminal signals are explicit 403s).
#[tokio::test]
async fn device_revoked_403_still_stops_after_degraded_401s() {
    use scenery_core::auth::save_tokens;
    use std::time::Duration;

    let (state, _tmp) = bootstrap_state();
    let state = Arc::new(state);
    let mut script = vec![(401u16, "{}"); 5];
    script.push((403, r#"{"detail":{"code":"device_revoked"}}"#));
    let fake = fake_backend(script).await;
    save_tokens(&state, &fake.url, "stale", "refresh-tok").unwrap();

    let (event_tx, _rx) = tokio::sync::mpsc::channel(8);
    let (connected_tx, _crx) = tokio::sync::watch::channel(false);
    tokio::time::timeout(
        Duration::from_secs(10),
        crate::sync::sse_client::run_with_policy(
            sync_config(&fake.url),
            Arc::clone(&state),
            event_tx,
            connected_tx,
            test_policy(),
        ),
    )
    .await
    .expect("device_revoked must stop the loop");
    assert_eq!(fake.event_times.lock().unwrap().len(), 6);
}

/// The legacy adopt/publish pushes were removed in AUTO-MANAGE Phase 8: an old
/// backend (or stale queue) emitting them must not copy anything onto disk.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread")]
async fn legacy_discovery_events_do_nothing() {
    let _guard = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", home.path());

    let (state, _tmp) = bootstrap_state();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let mut last_event_id = None;
    let src = home.path().join("src").join("legacy");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("SKILL.md"), "---\nname: legacy\n---\n").unwrap();
    for ev in ["discovery_adopted", "discovery_publish_requested"] {
        let data = serde_json::json!({
            "slug": "legacy", "kind": "skill", "source_path": src.to_string_lossy(),
            "discovery_id": "d1",
        })
        .to_string();
        // Unknown event types are an error from the parser, never an action.
        let _ = dispatch_event(ev, &data, &None, &mut last_event_id, &state, &tx).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let copied = home.path().join(".agents/skills/legacy").exists();

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    assert!(!copied, "a legacy adopt event must not copy anything");
}

// ── M5: byte-level line splitting ────────────────────────────────────────────

use super::{snapshot_event_from_json, LineSplitter, SseLine, MAX_SSE_LINE};

fn lines(chunks: &[&[u8]]) -> Vec<SseLine> {
    let mut s = LineSplitter::default();
    let mut out = Vec::new();
    for c in chunks {
        out.extend(s.push(c).unwrap());
    }
    out
}

#[test]
fn a_three_byte_character_split_across_chunks_is_not_an_error() {
    // "€" is E2 82 AC; cut it after each byte.
    let full = "data: price €5\n".as_bytes().to_vec();
    let at = full.iter().position(|b| *b == 0xE2).unwrap();
    for cut in [at + 1, at + 2] {
        let got = lines(&[&full[..cut], &full[cut..]]);
        assert_eq!(
            got,
            vec![SseLine::Text("data: price €5".to_string())],
            "cut at {cut}"
        );
    }
    // One byte at a time.
    let bytes: Vec<&[u8]> = full.chunks(1).collect();
    assert_eq!(
        lines(&bytes),
        vec![SseLine::Text("data: price €5".to_string())]
    );
}

#[test]
fn crlf_split_across_chunks_yields_one_clean_line() {
    let got = lines(&[b"data: a\r", b"\ndata: b\r\n", b"\r\n"]);
    assert_eq!(
        got,
        vec![
            SseLine::Text("data: a".into()),
            SseLine::Text("data: b".into()),
            SseLine::Text(String::new()),
        ]
    );
}

#[test]
fn invalid_utf8_line_is_flagged_and_the_stream_continues() {
    let got = lines(&[b"data: \xff\xfe\n", b"data: ok\n"]);
    assert_eq!(
        got,
        vec![SseLine::Invalid, SseLine::Text("data: ok".into())]
    );
}

#[test]
fn an_unterminated_line_over_the_cap_is_an_error() {
    let mut s = LineSplitter::default();
    let chunk = vec![b'x'; 1024 * 1024];
    let mut result = Ok(Vec::new());
    for _ in 0..=(MAX_SSE_LINE / chunk.len()) {
        result = s.push(&chunk);
        if result.is_err() {
            break;
        }
    }
    assert!(result.is_err(), "line cap must trip");
    // A long line that IS terminated, under the cap, is fine.
    let mut s = LineSplitter::default();
    let mut ok = vec![b'y'; 1024 * 1024];
    ok.push(b'\n');
    assert_eq!(s.push(&ok).unwrap().len(), 1);
}

// ── M1: unsafe names from the wire are dropped ───────────────────────────────

#[test]
fn events_with_unsafe_names_are_rejected() {
    for (ev, data) in [
        (
            "install",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"../../Documents/x","version":"1.0.0"}"#,
        ),
        (
            "install",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"ok","version":"../1"}"#,
        ),
        (
            "purge",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"/Users/u/work"}"#,
        ),
        (
            "deactivate",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":".."}"#,
        ),
        (
            "deactivate_plugin",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","plugin_slug":"a/b"}"#,
        ),
        (
            "install_plugin",
            r#"{"installation_id":"00000000-0000-0000-0000-000000000001","plugin_slug":"p","version":"1.0.0","skills":[{"skill_id":"../x","version":"1"}]}"#,
        ),
        (
            "revoke",
            r#"{"artifact_type":"skill","artifact_key":"../../x"}"#,
        ),
        (
            "unrevoke",
            r#"{"artifact_type":"plugin","artifact_key":"ok","version":"../1"}"#,
        ),
    ] {
        assert!(parse_sync_event(ev, data).is_err(), "{ev}: {data}");
    }
    // Private versions carry semver build metadata (`0.1.0+<hash>`).
    assert!(parse_sync_event(
        "install",
        r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"adam~pdf","version":"0.1.0+e80735de6655"}"#
    )
    .is_ok());
    // Sane names still parse.
    assert!(parse_sync_event(
        "purge",
        r#"{"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"code-review"}"#
    )
    .is_ok());
}

#[test]
fn snapshot_drops_only_the_bad_records_and_keeps_none_vs_empty() {
    let data = r#"{
        "installations":[
            {"installation_id":"00000000-0000-0000-0000-000000000001","skill_id":"good","version":"1.0.0","state":"installed"},
            {"installation_id":"00000000-0000-0000-0000-000000000002","skill_id":"../evil","version":"1.0.0","state":"installed"},
            {"installation_id":"00000000-0000-0000-0000-000000000003","skill_id":"fine","version":"1.0.0","state":"installed","local_slug":"/abs"}
        ],
        "plugin_installations":[
            {"installation_id":"00000000-0000-0000-0000-000000000004","plugin_slug":"p/../q","version":"1.0.0","state":"installed"}
        ],
        "revocations":[
            {"artifact_type":"skill","artifact_key":"../x"},
            {"artifact_type":"skill","artifact_key":"ok-skill"}
        ]
    }"#;
    match snapshot_event_from_json(data).unwrap() {
        super::SyncEvent::Snapshot {
            installations,
            mcp_installations,
            plugin_installations,
            revocations,
            ..
        } => {
            assert_eq!(installations.len(), 1);
            assert_eq!(installations[0].skill_id, "good");
            assert!(plugin_installations.is_empty());
            // The key was absent: still None, not Some(empty).
            assert!(mcp_installations.is_none());
            // Present list: filtered, still Some.
            assert_eq!(revocations.unwrap().len(), 1);
        }
        other => panic!("expected snapshot, got {other:?}"),
    }
    // A present-but-all-bad revocation list stays Some(empty), not None.
    let all_bad =
        r#"{"installations":[],"revocations":[{"artifact_type":"skill","artifact_key":".."}]}"#;
    match snapshot_event_from_json(all_bad).unwrap() {
        super::SyncEvent::Snapshot { revocations, .. } => {
            assert_eq!(revocations.map(|r| r.len()), Some(0));
        }
        other => panic!("expected snapshot, got {other:?}"),
    }
}

/// Every event name the backend sends to a device must be known to the parser:
/// an unknown one is logged as a failure ("unknown SSE event type") on every
/// resolution, which hid real problems (F5).
#[test]
fn every_event_the_backend_sends_to_a_device_is_a_known_event_type() {
    for name in [
        "snapshot",
        "install",
        "deactivate",
        "purge",
        "install_mcp",
        "deactivate_mcp",
        "install_plugin",
        "deactivate_plugin",
        "skill_merge",
        "revoke",
        "unrevoke",
        "state",
        "managed_paths_policy_update",
        "inference_policy_update",
        "managed_paths_drift_resolution",
    ] {
        if let Err(e) = parse_sync_event(name, "{}") {
            assert!(
                !format!("{e:#}").contains("unknown SSE event type"),
                "{name}: {e:#}"
            );
        }
    }
}

/// The backend's real `managed_paths_drift_resolution` payload, one per resolution.
#[tokio::test]
async fn every_drift_resolution_is_dispatched_without_an_unknown_event_error() {
    let (state, _tmp) = bootstrap_state();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    for resolution in ["put_back", "accept_local", "restore_canonical", "reject"] {
        let data = format!(
            r#"{{"drift_id":"d1","slug":"cat","kind":"skill","resolution":"{resolution}","expected_hash":"a","current_hash":"b","failure_ack":true}}"#
        );
        let parsed = parse_sync_event("managed_paths_drift_resolution", &data);
        assert!(parsed.is_ok(), "{resolution}: {parsed:?}");
        let mut last = None;
        let changed = dispatch_event(
            "managed_paths_drift_resolution",
            &data,
            &Some("7".to_string()),
            &mut last,
            &state,
            &tx,
        )
        .await
        .unwrap();
        assert!(!changed, "{resolution}: no tool change");
        assert_eq!(last.as_deref(), Some("7"), "{resolution}: event id kept");
    }
}
