//! The "something changed" Darwin notification for the Mac app.
//!
//! The menu bar item re-reads `scenery sync attention --json` when
//! `dev.scenery.agent.changed` arrives, so it needs no timer of its own. The
//! notification is posted from existing ticks and state changes only, never
//! from a timer of its own: after a discoveries or registry-sync tick, after
//! `auth/reload`, and when the sign-in changes.
//!
//! "Changed" means the fingerprint of what the app shows differs from the one
//! seen last: attempt rows (slug, path, status, reason), `discovery_status`
//! rows (everything but the fetch time), `local_items` (id, kind, slug, state,
//! `prev_value`), which registries have a sign-in row and whether the session
//! ended without a sign-out (`scenery_core::auth::session_ended`) or IT revoked
//! the device (`scenery_core::auth::device_revoked`). Retry counters,
//! timestamps and token refreshes are left out, so a quiet tick posts nothing.
//! The first look after the daemon starts counts as a change (the app may have
//! missed what happened while the daemon was down). A database that cannot be
//! read posts nothing and keeps the last fingerprint.
//!
//! Nothing posts for real unless the shipped binary's `main()` called
//! [`install_system_poster`]: the library's global poster is a no-op, so
//! in-process tests can never post. Debug builds also honour
//! `SCENERY_NO_NOTIFY` (test runs of the real binary set it); release builds
//! do not read it. On Windows the same posts set the per-user change event
//! (`scenery_ipc::change_event`) the tray icon waits on; no-op elsewhere.

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// The Darwin notification name the Mac app listens for.
pub const NOTIFICATION_NAME: &str = "dev.scenery.agent.changed";

/// Posts the notification. Injected so tests count posts instead of sending one.
pub trait Poster: Send + Sync {
    fn post(&self);
}

/// The real poster: `notify_post` from libSystem on macOS, nothing elsewhere.
pub struct DarwinPoster;

#[cfg(target_os = "macos")]
extern "C" {
    fn notify_post(name: *const std::os::raw::c_char) -> u32;
}

impl Poster for DarwinPoster {
    fn post(&self) {
        #[cfg(target_os = "macos")]
        {
            // Debug builds only: test runs of the real binary turn posting off.
            #[cfg(debug_assertions)]
            if std::env::var_os("SCENERY_NO_NOTIFY").is_some() {
                return;
            }
            if let Ok(name) = std::ffi::CString::new(NOTIFICATION_NAME) {
                // SAFETY: `name` is a valid NUL-terminated string for the call.
                unsafe {
                    notify_post(name.as_ptr());
                }
            }
        }
    }
}

/// Passes posts on only once its flag is set. The global notifier uses it so
/// that nothing posts for real until the binary's `main()` says so.
pub struct GatedPoster {
    enabled: &'static std::sync::atomic::AtomicBool,
    inner: Box<dyn Poster>,
}

impl GatedPoster {
    pub fn new(enabled: &'static std::sync::atomic::AtomicBool, inner: Box<dyn Poster>) -> Self {
        Self { enabled, inner }
    }
}

impl Poster for GatedPoster {
    fn post(&self) {
        if self.enabled.load(std::sync::atomic::Ordering::SeqCst) {
            self.inner.post();
        }
    }
}

static SYSTEM_POSTER_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Windows: the per-user change event, created on the first real post (so
/// after logging is up, and only in a process that posts). Empty when it
/// could not be created; the failure is logged once.
#[cfg(windows)]
static CHANGE_EVENT: OnceLock<Option<scenery_ipc::change_event::ChangeEvent>> = OnceLock::new();

/// The Windows poster: sets the per-user change event the tray icon waits
/// on, creating it on the first post. A no-op when it could not be created.
#[cfg(windows)]
pub struct WindowsEventPoster;

#[cfg(windows)]
impl Poster for WindowsEventPoster {
    fn post(&self) {
        let event =
            CHANGE_EVENT.get_or_init(|| match scenery_ipc::change_event::ChangeEvent::create() {
                Ok(event) => Some(event),
                Err(e) => {
                    tracing::warn!("could not create the change event for the tray icon: {e}");
                    None
                }
            });
        if let Some(event) = event {
            if let Err(e) = event.set() {
                tracing::debug!("could not set the change event: {e}");
            }
        }
    }
}

/// Let the global notifier post for real: the Darwin notification on macOS,
/// the per-user change event on Windows (created on the first post; a
/// failure is logged once and posting becomes a no-op). Called once from the
/// shipped binary's `main()`; never from library or test code.
pub fn install_system_poster() {
    SYSTEM_POSTER_ON.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// The platform's real poster.
fn system_poster() -> Box<dyn Poster> {
    #[cfg(windows)]
    {
        Box::new(WindowsEventPoster)
    }
    #[cfg(not(windows))]
    {
        Box::new(DarwinPoster)
    }
}

/// Remembers the last fingerprint and posts when a new one differs.
pub struct ChangeNotifier {
    poster: Box<dyn Poster>,
    last: Mutex<Option<String>>,
}

impl ChangeNotifier {
    pub fn new(poster: Box<dyn Poster>) -> Self {
        Self {
            poster,
            last: Mutex::new(None),
        }
    }

    /// Compare what `conn` shows now with the last look; post when it differs.
    /// Returns whether it posted. A read error posts nothing.
    pub fn observe(&self, conn: &Connection) -> bool {
        let outcomes = scenery_core::auth::observed_sign_in_outcomes();
        self.observe_with(conn, &outcomes)
    }

    /// [`observe`](Self::observe) with the sign-in outcomes given (tests).
    pub fn observe_with(&self, conn: &Connection, outcomes: &[(String, String)]) -> bool {
        let Ok(now) = fingerprint(conn, outcomes) else {
            return false;
        };
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_deref() == Some(now.as_str()) {
            return false;
        }
        *last = Some(now);
        drop(last);
        self.poster.post();
        true
    }

    /// [`observe`](Self::observe) on a short read-only connection to `db_path`.
    pub fn observe_db(&self, db_path: &Path) -> bool {
        let conn = Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .and_then(|c| {
            c.busy_timeout(std::time::Duration::from_millis(200))?;
            Ok(c)
        });
        match conn {
            Ok(c) => self.observe(&c),
            Err(_) => false,
        }
    }
}

/// One SHA-256 over every row the app's view depends on, in a stable order.
/// `outcomes` is the daemon's latest sign-in outcome per registry. A table an
/// older database lacks reads as empty; any other error is returned.
pub fn fingerprint(conn: &Connection, outcomes: &[(String, String)]) -> rusqlite::Result<String> {
    const QUERIES: &[(&str, &str)] = &[
        (
            "attempts",
            "SELECT slug, source_path, status, COALESCE(reason, '') \
             FROM auto_manage_attempts ORDER BY slug, source_path",
        ),
        (
            "discovery",
            "SELECT kind, slug, source_path, COALESCE(discovery_id, ''), COALESCE(status, ''), \
                    COALESCE(tracked_reason, ''), COALESCE(blocked_reason, ''), \
                    COALESCE(skill_id, ''), COALESCE(share_status, ''), COALESCE(request_id, ''), \
                    COALESCE(request_status, ''), COALESCE(request_decision, '') \
             FROM discovery_status ORDER BY kind, slug, source_path",
        ),
        (
            "local",
            "SELECT id, kind, slug, state, COALESCE(prev_value, '') \
             FROM local_items ORDER BY id",
        ),
        (
            "sign_in",
            "SELECT registry_url, '', '', '' FROM auth_tokens ORDER BY registry_url",
        ),
    ];
    let mut h = Sha256::new();
    // The session ended without a sign-out (the app's "Sign in again").
    h.update(b"session_ended\0");
    h.update([u8::from(scenery_core::auth::session_ended(conn)?)]);
    // IT revoked this device (the app's "Pair this Mac again").
    h.update(b"device_revoked\0");
    h.update([u8::from(scenery_core::auth::device_revoked(conn)?)]);
    h.update(b"outcomes\0");
    for (registry, what) in outcomes {
        h.update(registry.as_bytes());
        h.update([0u8]);
        h.update(what.as_bytes());
        h.update([0u8]);
    }
    for (label, sql) in QUERIES {
        h.update(label.as_bytes());
        h.update([0u8]);
        let mut st = match conn.prepare(sql) {
            Ok(s) => s,
            Err(e) if e.to_string().contains("no such table") => continue,
            Err(e) => return Err(e),
        };
        let cols = st.column_count();
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            for i in 0..cols {
                h.update(r.get::<_, String>(i)?.as_bytes());
                h.update([0u8]);
            }
            h.update([1u8]);
        }
    }
    Ok(hex::encode(h.finalize()))
}

fn global() -> &'static ChangeNotifier {
    static G: OnceLock<ChangeNotifier> = OnceLock::new();
    G.get_or_init(|| {
        ChangeNotifier::new(Box::new(GatedPoster::new(
            &SYSTEM_POSTER_ON,
            system_poster(),
        )))
    })
}

/// Call after a tick or a state change: posts the real notification when what
/// the app shows changed since the last call in this process.
pub fn tick_finished(db_path: &Path) -> bool {
    global().observe_db(db_path)
}

/// Install the sign-in hook, so every save, clear or revoke of a sign-in in
/// this process looks for a change.
pub fn install_sign_in_hook() {
    scenery_core::auth::set_sign_in_changed_hook(|state| {
        tick_finished(state.db_path.as_std_path());
    });
}

#[cfg(test)]
#[path = "notify_tests.rs"]
mod notify_tests;
