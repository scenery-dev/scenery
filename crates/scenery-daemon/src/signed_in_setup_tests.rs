//! Every sign-in path runs the deferred start-up file work
//! (`managed_paths::signed_in_setup`) exactly once: `auth/reload`, the
//! `scenery_login` hook and the background start retry here; Claude Code
//! `/mcp` Authenticate in `mcp_http_tests.rs`. All in a temporary HOME
//! against a local mock registry.
// The guard holds `ENV_MUTEX` (HOME) across awaits on purpose: each test owns
// the process HOME for its whole run, on a current-thread runtime.
#![allow(clippy::unwrap_used, clippy::await_holding_lock)]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use scenery_core::state::AppState;
use scenery_mcp::aggregator::{BackendRegistry, TokensSavedHook};
use tokio::sync::{broadcast, Notify};

use crate::managed_paths::{self, ENV_MUTEX, SIGNED_IN_SETUP_RUNS};
use crate::sync_retry::RetryOutcome;
use crate::{SyncController, SyncControllerHook};

/// Temporary HOME (held under `ENV_MUTEX`), a fresh state, a mock registry
/// that accepts registration and the SSE stream, and a controller with the
/// signed-in hook set the way `run_daemon` sets it.
pub(crate) struct Signin {
    pub(crate) home: std::path::PathBuf,
    pub(crate) state: Arc<AppState>,
    pub(crate) server: mockito::ServerGuard,
    pub(crate) controller: Arc<SyncController>,
    pub(crate) wire_kick: Arc<Notify>,
    prev_home: Option<std::ffi::OsString>,
    _tmp: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Signin {
    pub(crate) async fn new() -> Self {
        let lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let prev_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        std::env::remove_var("SCENERY_DISABLE_FILESYSTEM_RECONCILER");
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
        let state = Arc::new(AppState::bootstrap_in(root).unwrap());
        managed_paths::reset_signed_in_setup();

        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/api/devices/register")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"device_id":"dev-1"}"#)
            .expect_at_least(1)
            .create_async()
            .await;
        server
            .mock("GET", "/api/sync/events")
            .with_status(200)
            .with_header("content-type", "text/event-stream")
            .with_body("")
            .expect_at_least(0)
            .create_async()
            .await;

        let controller = Self::controller_for(&server.url(), &state);
        let wire_kick = Arc::new(Notify::new());
        controller.set_signed_in_hook(
            Arc::new(std::sync::Mutex::new(None)),
            Arc::clone(&wire_kick),
        );
        Self {
            home,
            state,
            server,
            controller,
            wire_kick,
            prev_home,
            _tmp: tmp,
            _lock: lock,
        }
    }

    pub(crate) fn controller_for(url: &str, state: &Arc<AppState>) -> Arc<SyncController> {
        let (tx, _rx) = broadcast::channel(16);
        Arc::new(SyncController::new(
            url.to_string(),
            Arc::clone(state),
            tx,
            Arc::new(BackendRegistry::new()),
            None,
        ))
    }

    pub(crate) fn save_tokens(&self) {
        scenery_core::auth::save_tokens(&self.state, &self.server.url(), "tok-1", "ref-1").unwrap();
    }

    pub(crate) fn builtin_written(&self) -> bool {
        self.home
            .join(".agents/skills/authoring-with-scenery/SKILL.md")
            .is_file()
    }

    /// Wait for the spawned setup to finish, then give a second spawn time
    /// to show up, and assert it ran exactly once.
    pub(crate) async fn assert_setup_ran_once(&self) {
        for _ in 0..200 {
            if SIGNED_IN_SETUP_RUNS.load(Ordering::SeqCst) >= 1 && self.builtin_written() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(self.builtin_written(), "the built-in skill was not written");
        assert_eq!(SIGNED_IN_SETUP_RUNS.load(Ordering::SeqCst), 1);
    }

    /// The wire loop was woken.
    pub(crate) async fn assert_wire_kicked(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(1), self.wire_kick.notified())
            .await
            .expect("the wire loop was not woken at sign-in");
    }
}

impl Drop for Signin {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn auth_reload_runs_setup_once() {
    let env = Signin::new().await;
    env.save_tokens();
    for _ in 0..2 {
        let resp = crate::auth_dispatch::handle_reload(
            Some(serde_json::json!(1)),
            Arc::clone(&env.controller),
        )
        .await;
        assert!(resp.error.is_none(), "{:?}", resp.error);
    }
    env.assert_setup_ran_once().await;
    env.assert_wire_kicked().await;
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn scenery_login_hook_runs_setup_once() {
    let env = Signin::new().await;
    env.save_tokens();
    let mut env = env;
    env.server
        .mock("GET", "/portal/auth/me")
        .match_header("authorization", "Bearer tok-1")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"id":"u1","email":"login@example.com","display_name":"L","org_name":"Acme"}"#,
        )
        .create_async()
        .await;
    let hook = SyncControllerHook(Arc::clone(&env.controller));
    hook.on_tokens_saved().await;
    hook.on_tokens_saved().await;
    env.assert_setup_ran_once().await;
    env.assert_wire_kicked().await;
    // `scenery_login` caches who signed in too.
    let mut cached = None;
    for _ in 0..100 {
        cached = env
            .state
            .get_sync_state(scenery_core::auth::ACCOUNT_IDENTITY_KEY)
            .unwrap();
        if cached.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(cached
        .expect("identity cached")
        .contains("login@example.com"));
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn start_retry_runs_setup_once() {
    let env = Signin::new().await;
    env.save_tokens();
    assert_ne!(
        env.controller.retry_start_once().await,
        RetryOutcome::Revoked
    );
    assert_eq!(
        env.controller.retry_start_once().await,
        RetryOutcome::AlreadyRunning
    );
    env.assert_setup_ran_once().await;
    env.assert_wire_kicked().await;
}

/// Resets the setup hold even when a test fails.
struct HoldGuard;
impl Drop for HoldGuard {
    fn drop(&mut self) {
        managed_paths::SETUP_HOLD_MS.store(0, Ordering::SeqCst);
    }
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
/// First sign-in setup (built-in skill, plugin migration copies) runs off the
/// daemon's runtime thread: while it is held in progress, the daemon still
/// answers a client request at once.
#[tokio::test]
async fn daemon_answers_while_setup_runs() {
    let env = Signin::new().await;
    env.save_tokens();
    let _hold = HoldGuard;
    managed_paths::SETUP_HOLD_MS.store(1500, Ordering::SeqCst);
    // A ticker on the daemon's runtime records the longest stall.
    let max_gap = Arc::new(std::sync::Mutex::new(std::time::Duration::ZERO));
    let gap = Arc::clone(&max_gap);
    let ticker = tokio::spawn(async move {
        let mut last = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let now = std::time::Instant::now();
            let mut g = gap.lock().unwrap();
            *g = (*g).max(now - last);
            last = now;
        }
    });
    let resp = crate::auth_dispatch::handle_reload(
        Some(serde_json::json!(1)),
        Arc::clone(&env.controller),
    )
    .await;
    assert!(resp.error.is_none(), "{:?}", resp.error);

    // Let the spawned setup start, then ask the daemon something.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let started = std::time::Instant::now();
    let resp = crate::auth_dispatch::handle_get_oauth_listener_port(
        Some(serde_json::json!(2)),
        Some(39127),
    )
    .await;
    assert!(resp.error.is_none());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let elapsed = started.elapsed();
    ticker.abort();
    let stall = *max_gap.lock().unwrap();
    assert!(
        stall < std::time::Duration::from_millis(500),
        "the daemon's runtime stalled for {stall:?} during first sign-in setup"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(1000),
        "{elapsed:?}"
    );
    assert_eq!(
        SIGNED_IN_SETUP_RUNS.load(Ordering::SeqCst),
        1,
        "setup started"
    );
    assert!(!env.builtin_written(), "setup should still be in progress");
    assert!(
        managed_paths::setup_in_progress(),
        "discoveries and drift must wait while setup runs"
    );

    managed_paths::SETUP_HOLD_MS.store(0, Ordering::SeqCst);
    env.assert_setup_ran_once().await;
}

#[tokio::test]
async fn no_setup_without_a_sign_in() {
    let env = Signin::new().await;
    let resp = crate::auth_dispatch::handle_reload(
        Some(serde_json::json!(1)),
        Arc::clone(&env.controller),
    )
    .await;
    assert_eq!(resp.result.unwrap()["sync_active"], false);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(SIGNED_IN_SETUP_RUNS.load(Ordering::SeqCst), 0);
    assert!(!env.builtin_written());
}

/// Every daemon start records its version in `state.db` for `scenery status`.
#[test]
fn daemon_start_records_its_version() {
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    state
        .meta_set(scenery_core::state::META_DAEMON_VERSION, "0.0.1")
        .unwrap();
    crate::record_daemon_version(&state);
    assert_eq!(
        state
            .meta_get(scenery_core::state::META_DAEMON_VERSION)
            .unwrap()
            .as_deref(),
        Some(scenery_core::http::RUNNER_VERSION)
    );
}

/// A keychain item this build may not read (a differently signed build made
/// it): reads are refused until the item is deleted.
struct StaleKeychain {
    item: std::sync::Mutex<Option<String>>,
    reads: std::sync::atomic::AtomicUsize,
}

impl scenery_core::auth::KeychainBackend for StaleKeychain {
    fn read(&self, _: &str) -> scenery_core::auth::KeychainRead {
        use scenery_core::auth::KeychainRead;
        self.reads.fetch_add(1, Ordering::SeqCst);
        match self.item.lock().unwrap().clone() {
            None => KeychainRead::NotFound,
            Some(s) if s == "stale" => KeychainRead::Refused,
            Some(s) => KeychainRead::Found(s),
        }
    }
    fn write(&self, _: &str, blob: &str) -> scenery_core::auth::KeychainWrite {
        use scenery_core::auth::KeychainWrite;
        let mut item = self.item.lock().unwrap();
        if item.as_deref() == Some("stale") {
            return KeychainWrite::Refused;
        }
        *item = Some(blob.to_string());
        KeychainWrite::Stored
    }
    fn delete(&self, _: &str) {
        *self.item.lock().unwrap() = None;
    }
}

/// The daemon never loops on a refused keychain read: sync does not start,
/// the keychain is read once, and a new sign-in (`auth/reload`) tries once
/// more and picks the fresh token up.
#[tokio::test]
async fn refused_keychain_read_does_not_start_sync_or_loop() {
    let env = Signin::new().await;
    let url = env.server.url();
    let kc = Arc::new(StaleKeychain {
        item: std::sync::Mutex::new(Some("stale".into())),
        reads: Default::default(),
    });
    scenery_core::auth::set_test_keychain(&url, Some(kc.clone()));
    rusqlite::Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
            [&url],
        )
        .unwrap();

    for _ in 0..3 {
        assert!(
            !env.controller.ensure_started().await,
            "sync must not start"
        );
    }
    assert_eq!(
        kc.reads.load(Ordering::SeqCst),
        1,
        "one keychain read, not one per attempt"
    );
    assert_eq!(env.state.get_sync_state("device_id").unwrap(), None);

    // The user signs in again: the new item replaces the stale one, and the
    // reload signal clears the remembered refusal.
    env.save_tokens();
    let resp = crate::auth_dispatch::handle_reload(
        Some(serde_json::json!(1)),
        Arc::clone(&env.controller),
    )
    .await;
    assert_eq!(resp.result.unwrap()["sync_active"], true);
    scenery_core::auth::set_test_keychain(&url, None);
}

/// `auth/reload` alone (no save in this process) is the "try again" signal.
#[tokio::test]
async fn auth_reload_retries_a_refused_keychain_read_once() {
    let env = Signin::new().await;
    let url = env.server.url();
    let kc = Arc::new(StaleKeychain {
        item: std::sync::Mutex::new(Some("stale".into())),
        reads: Default::default(),
    });
    scenery_core::auth::set_test_keychain(&url, Some(kc.clone()));
    rusqlite::Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
            [&url],
        )
        .unwrap();
    assert!(!env.controller.ensure_started().await);
    assert_eq!(kc.reads.load(Ordering::SeqCst), 1);

    // The item becomes readable behind the daemon's back (re-signed elsewhere).
    *kc.item.lock().unwrap() =
        Some(r#"{"access_token":"tok-9","refresh_token":"ref-9"}"#.to_string());
    let resp = crate::auth_dispatch::handle_reload(
        Some(serde_json::json!(1)),
        Arc::clone(&env.controller),
    )
    .await;
    assert_eq!(resp.result.unwrap()["sync_active"], true);
    assert_eq!(kc.reads.load(Ordering::SeqCst), 2);
    scenery_core::auth::set_test_keychain(&url, None);
}

/// A locked login keychain is temporary: sync does not start, nothing is
/// remembered, and the next start attempt after unlocking succeeds.
#[tokio::test]
async fn locked_keychain_does_not_start_sync_but_retries_when_unlocked() {
    use scenery_core::auth::KeychainRead;
    struct Locked {
        unlocked: std::sync::atomic::AtomicBool,
        reads: std::sync::atomic::AtomicUsize,
    }
    impl scenery_core::auth::KeychainBackend for Locked {
        fn read(&self, _: &str) -> KeychainRead {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.unlocked.load(Ordering::SeqCst) {
                KeychainRead::Found(r#"{"access_token":"tok-1","refresh_token":"ref-1"}"#.into())
            } else {
                KeychainRead::Locked
            }
        }
        fn write(&self, _: &str, _: &str) -> scenery_core::auth::KeychainWrite {
            scenery_core::auth::KeychainWrite::Locked
        }
        fn delete(&self, _: &str) {}
    }
    let env = Signin::new().await;
    let url = env.server.url();
    let kc = Arc::new(Locked {
        unlocked: Default::default(),
        reads: Default::default(),
    });
    scenery_core::auth::set_test_keychain(&url, Some(kc.clone()));
    rusqlite::Connection::open(&env.state.db_path)
        .unwrap()
        .execute(
            "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES (?1, '', '')",
            [&url],
        )
        .unwrap();

    assert!(!env.controller.ensure_started().await);
    assert!(!env.controller.ensure_started().await);
    assert_eq!(
        kc.reads.load(Ordering::SeqCst),
        2,
        "locked is asked again, not cached"
    );
    assert_eq!(env.state.get_sync_state("device_id").unwrap(), None);

    kc.unlocked.store(true, Ordering::SeqCst);
    assert!(
        env.controller.ensure_started().await,
        "starts once readable"
    );
    scenery_core::auth::set_test_keychain(&url, None);
}
