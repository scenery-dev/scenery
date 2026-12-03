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

#[tokio::test]
async fn scenery_login_hook_runs_setup_once() {
    let env = Signin::new().await;
    env.save_tokens();
    let hook = SyncControllerHook(Arc::clone(&env.controller));
    hook.on_tokens_saved().await;
    hook.on_tokens_saved().await;
    env.assert_setup_ran_once().await;
    env.assert_wire_kicked().await;
}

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
