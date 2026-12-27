//! Unit tests for the daemon token refresh loop.
//!
//! Tests drive `refresh_one_tick` directly — no async runtime needed — so
//! we can exercise the logic without waiting for the 60-second interval.

#![allow(clippy::unwrap_used)]

use camino::Utf8PathBuf;
use mockito::Server;
use scenery_core::{
    auth::{load_tokens, save_tokens, AuthClient},
    state::AppState,
};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{gateway_token_handle, publish_gateway_token, refresh_one_tick};

fn temp_root(label: &str) -> Utf8PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    Utf8PathBuf::from_path_buf(
        std::env::temp_dir().join(format!("vh-daemon-refresh-{label}-{nanos}")),
    )
    .expect("temp path should be utf-8")
}

/// Runs once, automatically, before any `#[test]` in this crate's binary —
/// see `scenery_core::auth::tests::disable_real_keychain_for_tests` for
/// the full rationale (in short: `load_tokens` touches the real OS keychain
/// on *every* call, not just when something was saved, so per-test opt-in
/// guards alone are not a reliable backstop; a prior incident — a real
/// macOS Keychain-access popup firing during `cargo test` — is why this is
/// now a `#[ctor]` rather than something each test has to remember).
#[ctor::ctor]
fn disable_real_keychain_for_tests() {
    std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
}

/// Regression guard for the safety net itself — see the identical test in
/// `scenery_core::auth::tests`.
#[test]
fn real_keychain_is_disabled_for_this_test_binary() {
    assert_eq!(
        std::env::var("SCENERY_DISABLE_KEYCHAIN").as_deref(),
        Ok("1"),
        "disable_real_keychain_for_tests' #[ctor] must run before any test in this binary"
    );
}

/// Force the SQLite fallback so refresh-loop tests don't pollute the real
/// macOS keychain. Holds a global mutex so concurrent tests can't race
/// each other's env-var set/clear (cargo test runs in parallel by default).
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
        // Re-assert rather than remove: `disable_real_keychain_for_tests`
        // sets this once for the whole process and nothing in this binary
        // should ever turn it back off, even transiently, while other
        // threads may be mid-test.
        std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    }
}

/// Build a minimal JWT with a given `exp` Unix timestamp.
/// No signature — only used to test expiry logic.
fn make_jwt_with_exp(exp: u64) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
    let payload = URL_SAFE_NO_PAD.encode(format!("{{\"sub\":\"u1\",\"exp\":{exp}}}").as_bytes());
    format!("{header}.{payload}.fakesig")
}

/// A near-expiry access token (expires in 2 minutes) causes refresh_one_tick
/// to call the refresh endpoint and overwrite the stored token.
#[test]
fn refresh_one_tick_rotates_near_expiry_token() {
    let _guard = KeychainOff::enable();
    let root = temp_root("rotate");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    // Access token that expires in 2 minutes (< 5 min threshold).
    let near_expiry_access = make_jwt_with_exp(now + 120);

    let mut server = Server::new();
    let registry_url = server.url();

    let _refresh_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"access_token":"rotated_acc","refresh_token":"rotated_ref","token_type":"bearer"}"#,
        )
        .create();

    // Save the near-expiry token.
    save_tokens(&state, &registry_url, &near_expiry_access, "old_refresh").expect("save_tokens");

    // Run one tick of the refresh loop.
    refresh_one_tick(&state, &registry_url).expect("refresh_one_tick should not error");

    // Verify the token was rotated in SQLite.
    let loaded = load_tokens(&state, &registry_url)
        .expect("load_tokens")
        .expect("token row should exist");

    assert_eq!(
        loaded.access_token, "rotated_acc",
        "access token should be updated after refresh"
    );
    assert_eq!(
        loaded.refresh_token, "rotated_ref",
        "refresh token should be updated after refresh"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A token that is NOT near expiry should not trigger a refresh call.
#[test]
fn refresh_one_tick_skips_healthy_token() {
    let _guard = KeychainOff::enable();
    let root = temp_root("skip");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    // Access token that expires in 10 minutes (> 5 min threshold).
    let healthy_access = make_jwt_with_exp(now + 600);

    let mut server = Server::new();
    let registry_url = server.url();

    // The refresh endpoint should NOT be called.
    let refresh_mock = server
        .mock("POST", "/portal/auth/refresh")
        .expect(0)
        .create();

    save_tokens(&state, &registry_url, &healthy_access, "ref_token").expect("save_tokens");

    refresh_one_tick(&state, &registry_url).expect("refresh_one_tick should not error");

    // Token should be unchanged.
    let loaded = load_tokens(&state, &registry_url)
        .expect("load_tokens")
        .expect("token should exist");

    assert_eq!(
        loaded.access_token, healthy_access,
        "healthy token must not be modified"
    );

    refresh_mock.assert();

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A failed refresh call should log WARN and continue — refresh_one_tick
/// should return Ok(()) even when the HTTP call fails.
#[test]
fn refresh_one_tick_continues_after_refresh_failure() {
    let _guard = KeychainOff::enable();
    let root = temp_root("fail");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    let near_expiry_access = make_jwt_with_exp(now + 120);

    let mut server = Server::new();
    let registry_url = server.url();

    let _fail_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(401)
        .with_body(r#"{"error":"invalid_refresh_token"}"#)
        .create();

    save_tokens(&state, &registry_url, &near_expiry_access, "bad_refresh").expect("save_tokens");

    // Should not return Err even though the HTTP call failed.
    let result = refresh_one_tick(&state, &registry_url);
    assert!(
        result.is_ok(),
        "refresh_one_tick must return Ok on HTTP failure: {result:?}"
    );

    // Original token should still be present (not cleared).
    let loaded = load_tokens(&state, &registry_url).expect("load_tokens");
    assert!(
        loaded.is_some(),
        "token row should still exist after failed refresh"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A persistent 401 from /portal/auth/refresh must drive backoff: the next
/// tick must NOT hit the endpoint again until next_refresh_attempt_at passes.
/// This protects against the 1-hot-loop-per-60s bug seen in production logs.
#[test]
fn refresh_one_tick_backs_off_after_401() {
    let _guard = KeychainOff::enable();
    let root = temp_root("backoff");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    let near_expiry_access = make_jwt_with_exp(now + 120);

    let mut server = Server::new();
    let registry_url = server.url();

    // The 401 mock must be hit exactly ONCE across both ticks. If backoff is
    // broken the second tick will hit it too and the expectation fails.
    let fail_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(401)
        .with_body(r#"{"error":"invalid_refresh_token"}"#)
        .expect(1)
        .create();

    save_tokens(&state, &registry_url, &near_expiry_access, "dead_refresh").expect("save_tokens");

    // First tick: hits the endpoint, gets 401, records failure + 60s backoff.
    refresh_one_tick(&state, &registry_url).expect("first tick");

    let after_first = load_tokens(&state, &registry_url)
        .expect("load")
        .expect("row");
    assert_eq!(after_first.refresh_failures, 1, "should record one failure");
    assert_eq!(
        after_first.last_refresh_status.as_deref(),
        Some("auth_failed")
    );
    assert!(
        after_first
            .next_refresh_attempt_at
            .map(|t| t > now as i64)
            .unwrap_or(false),
        "next_refresh_attempt_at must be in the future after a 401"
    );

    // Second tick (immediately): backoff window is still active, must skip
    // the HTTP call entirely. The mockito `expect(1)` assertion below
    // verifies the endpoint was hit only once total.
    refresh_one_tick(&state, &registry_url).expect("second tick");

    fail_mock.assert();

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// Offline, then back online, with no user action: each offline tick keeps
/// the session, sets no backoff window and is not an ended session (so
/// `scenery status` keeps saying `ok`), and the next tick once the server
/// answers again rotates the token. One offline failure followed by a 401
/// is still a single rejection, not an ended session.
#[test]
fn refresh_one_tick_recovers_by_itself_after_being_offline() {
    let _guard = KeychainOff::enable();
    let root = temp_root("offline");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let ended = || {
        scenery_core::auth::session_ended(&rusqlite::Connection::open(&state.db_path).unwrap())
            .unwrap()
    };

    // A port nothing listens on: the network is down for this server.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let registry_url = format!("http://{addr}");
    save_tokens(&state, &registry_url, &make_jwt_with_exp(now + 120), "r1").expect("save");

    for _ in 0..3 {
        refresh_one_tick(&state, &registry_url).expect("offline tick");
        let row = load_tokens(&state, &registry_url)
            .unwrap()
            .expect("row kept");
        assert_eq!(row.refresh_token, "r1", "tokens kept offline");
        assert_eq!(row.rejection_streak(), 0);
        assert_eq!(row.next_refresh_attempt_at, None, "no backoff offline");
        assert!(!ended(), "offline is not an ended session");
    }

    // The network is back: the same address answers.
    let listener = std::net::TcpListener::bind(addr).expect("rebind the same port");
    let body = format!(
        r#"{{"access_token":"{}","refresh_token":"r2","token_type":"bearer"}}"#,
        make_jwt_with_exp(now + 7200)
    );
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = s.read(&mut buf);
        let _ = write!(
            s,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{}",
            body.len(),
            body
        );
    });
    refresh_one_tick(&state, &registry_url).expect("online tick");
    server.join().unwrap();
    let row = load_tokens(&state, &registry_url).unwrap().expect("row");
    assert_eq!(row.refresh_token, "r2", "recovered with no user action");
    assert_eq!(row.last_refresh_status.as_deref(), Some("ok"));
    assert!(!ended());

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// One offline failure plus one 401 reads as one rejection, not ended.
#[test]
fn an_offline_failure_and_one_401_is_not_an_ended_session() {
    let _guard = KeychainOff::enable();
    let root = temp_root("offline-401");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let mut server = Server::new();
    let registry_url = server.url();
    save_tokens(&state, &registry_url, &make_jwt_with_exp(now + 120), "r1").expect("save");
    scenery_core::auth::record_refresh_failure(&state, &registry_url, "transport_error", None)
        .unwrap();
    let _m = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(401)
        .create();
    refresh_one_tick(&state, &registry_url).expect("tick");
    let row = load_tokens(&state, &registry_url).unwrap().expect("row");
    assert_eq!(row.rejection_streak(), 1);
    assert!(!scenery_core::auth::session_ended(
        &rusqlite::Connection::open(&state.db_path).unwrap()
    )
    .unwrap());
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A successful refresh after a prior failure must reset the backoff
/// counters so future refreshes resume the normal cadence.
#[test]
fn refresh_one_tick_resets_backoff_on_success() {
    let _guard = KeychainOff::enable();
    let root = temp_root("reset");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    let near_expiry_access = make_jwt_with_exp(now + 120);

    let mut server = Server::new();
    let registry_url = server.url();

    let _ok_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(200)
        .with_body(
            serde_json::json!({
                "access_token": make_jwt_with_exp(now + 7200),
                "refresh_token": "fresh_refresh",
            })
            .to_string(),
        )
        .create();

    save_tokens(&state, &registry_url, &near_expiry_access, "old_refresh").expect("save_tokens");

    // Simulate a prior failure state on the row.
    scenery_core::auth::record_refresh_failure(
        &state,
        &registry_url,
        "auth_failed",
        Some((now - 1) as i64), // already expired backoff window
    )
    .expect("record");

    refresh_one_tick(&state, &registry_url).expect("tick");

    let after = load_tokens(&state, &registry_url)
        .expect("load")
        .expect("row");
    assert_eq!(after.refresh_failures, 0, "success must reset counter");
    assert_eq!(after.last_refresh_status.as_deref(), Some("ok"));
    assert!(after.next_refresh_attempt_at.is_none());
    assert_eq!(after.refresh_token, "fresh_refresh");

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// With no tokens stored, refresh_one_tick is a no-op.
#[test]
fn refresh_one_tick_with_no_tokens_is_noop() {
    let _guard = KeychainOff::enable();
    let root = temp_root("empty");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let result = refresh_one_tick(&state, "https://registry.scenery.dev");
    assert!(
        result.is_ok(),
        "refresh_one_tick with empty table should succeed"
    );

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// refresh_one_tick handles multiple token rows: rotates near-expiry ones,
/// leaves healthy ones unchanged.
#[test]
fn refresh_one_tick_handles_multiple_rows() {
    let _guard = KeychainOff::enable();
    let root = temp_root("multi");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    let near_expiry = make_jwt_with_exp(now + 120);
    let healthy = make_jwt_with_exp(now + 600);

    let mut server = Server::new();
    let near_expiry_url = server.url();

    let _refresh_mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"access_token":"rotated","refresh_token":"rotated_ref","token_type":"bearer"}"#,
        )
        .create();

    // Save near-expiry token for the mock server's registry.
    save_tokens(&state, &near_expiry_url, &near_expiry, "ref1").expect("save near_expiry");

    // Save healthy token for a different (unreachable) registry.
    // It must NOT be refreshed, so its refresh URL should never be hit.
    let healthy_url = "http://127.0.0.1:1"; // unreachable — will error if called
    save_tokens(&state, healthy_url, &healthy, "ref2").expect("save healthy");

    refresh_one_tick(&state, &near_expiry_url).expect("refresh_one_tick should succeed");

    // Near-expiry token should be rotated.
    let rotated = load_tokens(&state, &near_expiry_url)
        .expect("load")
        .expect("row exists");
    assert_eq!(rotated.access_token, "rotated");

    // Healthy token should be untouched.
    let untouched = load_tokens(&state, healthy_url)
        .expect("load")
        .expect("row exists");
    assert_eq!(untouched.access_token, healthy);

    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// `AuthClient::needs_refresh` boundary: exactly at the 300s threshold.
#[test]
fn needs_refresh_boundary_at_exactly_300s() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    // Exactly 300 seconds = not quite past threshold (exp - now = 300, not < 300).
    let token_300 = make_jwt_with_exp(now + 300);
    assert!(
        !AuthClient::needs_refresh(&token_300),
        "token expiring in exactly 300s should NOT need refresh (< 300 is the threshold)"
    );

    // 299 seconds = should refresh.
    let token_299 = make_jwt_with_exp(now + 299);
    assert!(
        AuthClient::needs_refresh(&token_299),
        "token expiring in 299s should need refresh"
    );
}

/// A refresh answered with 403 `{"detail":{"code":"user_revoked"}}` clears
/// the stored tokens and device session once, stamps the revoked marker and
/// does not enter the backoff schedule.
#[test]
fn refresh_one_tick_clears_session_on_user_revoked() {
    let _guard = KeychainOff::enable();
    let root = temp_root("user-revoked");
    let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();

    let mut server = Server::new();
    let registry_url = server.url();
    let mock = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(403)
        .with_header("content-type", "application/json")
        .with_body(r#"{"detail":{"code":"user_revoked","detail":"User has been revoked"}}"#)
        .expect(1)
        .create();

    save_tokens(
        &state,
        &registry_url,
        &make_jwt_with_exp(now + 120),
        "refresh",
    )
    .unwrap();
    state.set_sync_state("device_id", "dev-1").unwrap();

    refresh_one_tick(&state, &registry_url).unwrap();
    // Second tick: nothing left to refresh, no further HTTP call.
    refresh_one_tick(&state, &registry_url).unwrap();

    mock.assert();
    assert!(load_tokens(&state, &registry_url).unwrap().is_none());
    assert_eq!(state.get_sync_state("device_id").unwrap(), None);
    assert!(state
        .get_sync_state(scenery_core::auth::USER_REVOKED_KEY)
        .unwrap()
        .is_some());

    // A fresh login clears the marker.
    save_tokens(&state, &registry_url, "a", "r").unwrap();
    assert!(state
        .get_sync_state(scenery_core::auth::USER_REVOKED_KEY)
        .unwrap()
        .is_none());
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// A keychain that, once `broken`, will not take a write: either the item
/// belongs to a differently signed build (reads still work, writes and
/// deletes are refused) or the login keychain is locked (nothing works).
#[cfg(target_os = "macos")]
struct FlakyKeychain {
    item: std::sync::Mutex<Option<String>>,
    broken: std::sync::atomic::AtomicBool,
    locked: bool,
}

#[cfg(target_os = "macos")]
impl FlakyKeychain {
    fn broken(&self) -> bool {
        self.broken.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn holds(&self, needle: &str) -> bool {
        self.item
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| s.contains(needle))
    }
}

#[cfg(target_os = "macos")]
impl scenery_core::auth::KeychainBackend for FlakyKeychain {
    fn read(&self, _: &str) -> scenery_core::auth::KeychainRead {
        use scenery_core::auth::KeychainRead;
        if self.locked && self.broken() {
            return KeychainRead::Locked;
        }
        match self.item.lock().unwrap().clone() {
            Some(s) => KeychainRead::Found(s),
            None => KeychainRead::NotFound,
        }
    }
    fn write(&self, _: &str, blob: &str) -> scenery_core::auth::KeychainWrite {
        use scenery_core::auth::KeychainWrite;
        if self.broken() {
            return if self.locked {
                KeychainWrite::Locked
            } else {
                KeychainWrite::Refused
            };
        }
        *self.item.lock().unwrap() = Some(blob.to_string());
        KeychainWrite::Stored
    }
    fn delete(&self, _: &str) {
        if !self.broken() {
            *self.item.lock().unwrap() = None;
        }
    }
}

/// When the keychain won't take the rotated tokens (refused, or locked) the
/// refresh loop keeps working with them from its own memory (no second
/// refresh, nothing written to a file, the row unchanged) and saves them on
/// a later tick once the keychain allows it.
#[cfg(target_os = "macos")]
#[test]
fn refresh_keeps_rotated_tokens_when_the_save_fails_and_saves_them_later() {
    use std::sync::atomic::Ordering;
    for locked in [false, true] {
        let root = temp_root(if locked {
            "save-locked"
        } else {
            "save-refused"
        });
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        let rotated_access = make_jwt_with_exp(now + 3600);

        let mut server = Server::new();
        let registry_url = server.url();
        let refresh = server
            .mock("POST", "/portal/auth/refresh")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"access_token":"{rotated_access}","refresh_token":"rotated_ref","token_type":"bearer"}}"#
            ))
            .expect(1)
            .create();
        let kc = std::sync::Arc::new(FlakyKeychain {
            item: Default::default(),
            broken: Default::default(),
            locked,
        });
        scenery_core::auth::set_test_keychain(&registry_url, Some(kc.clone()));
        save_tokens(
            &state,
            &registry_url,
            &make_jwt_with_exp(now + 60),
            "old_refresh",
        )
        .unwrap();
        let saved_at = scenery_core::auth::sign_in_saved_at(&state, &registry_url).unwrap();
        // The daemon has read its sign-in before the keychain broke (the
        // in-process memo keeps answering while it is locked).
        load_tokens(&state, &registry_url).unwrap().unwrap();
        kc.broken.store(true, Ordering::SeqCst);

        for _ in 0..2 {
            let current = crate::refresh_tick(&state, &registry_url).unwrap();
            assert_eq!(
                current.as_deref(),
                Some(rotated_access.as_str()),
                "{locked}"
            );
            assert!(!kc.holds("rotated_ref"), "not saved yet");
            let secrets = scenery_core::secret_file::secrets_dir(root.as_std_path());
            assert!(
                std::fs::read_dir(&secrets).map_or(true, |d| !d
                    .flatten()
                    .any(|e| e.file_name().to_string_lossy().starts_with("token-"))),
                "no secrets file"
            );
            assert_eq!(
                scenery_core::auth::sign_in_saved_at(&state, &registry_url).unwrap(),
                saved_at,
                "a failed save changes no row"
            );
        }

        kc.broken.store(false, Ordering::SeqCst);
        let current = crate::refresh_tick(&state, &registry_url).unwrap();
        assert_eq!(current.as_deref(), Some(rotated_access.as_str()));
        assert!(kc.holds("rotated_ref"), "saved on a later tick");
        assert_eq!(
            load_tokens(&state, &registry_url)
                .unwrap()
                .unwrap()
                .refresh_token,
            "rotated_ref"
        );
        refresh.assert();
        scenery_core::auth::set_test_keychain(&registry_url, None);
        let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
    }
}

/// The gateway token handle follows the refresh tick (there is no separate
/// poll of the same row any more), and a tick with no token leaves it alone.
#[test]
fn the_refresh_tick_publishes_the_token_to_gateway_calls() {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    publish_gateway_token(Some("tok-1"));
    assert_eq!(gateway_token_read(), Some("tok-1".to_string()));
    publish_gateway_token(None);
    publish_gateway_token(Some(""));
    assert_eq!(gateway_token_read(), Some("tok-1".to_string()));
    publish_gateway_token(Some("tok-2"));
    assert_eq!(gateway_token_read(), Some("tok-2".to_string()));
}

fn gateway_token_read() -> Option<String> {
    gateway_token_handle().read().unwrap().clone()
}

/// The SSE client reads a rotation the keychain would not take, but only
/// while it still belongs to the stored sign-in.
#[test]
fn unsaved_access_token_is_dropped_once_the_sign_in_changed() {
    let _guard = KeychainOff::enable();
    let state = AppState::bootstrap_in(temp_root("held")).unwrap();
    let url = "https://held.example";
    save_tokens(&state, url, "stored", "ref").unwrap();
    assert_eq!(crate::unsaved_access_token(&state, url), None);

    let hold = |row_saved_at| {
        crate::unsaved_rotations().insert(
            crate::unsaved_key(&state, url),
            crate::UnsavedRotation {
                access_token: "held".into(),
                refresh_token: "held-ref".into(),
                row_saved_at,
            },
        );
    };
    hold(scenery_core::auth::sign_in_saved_at(&state, url).unwrap());
    assert_eq!(
        crate::unsaved_access_token(&state, url).as_deref(),
        Some("held")
    );
    hold(Some("2000-01-01 00:00:00".into()));
    assert_eq!(crate::unsaved_access_token(&state, url), None);
}
