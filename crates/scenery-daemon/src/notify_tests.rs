#![allow(clippy::unwrap_used)]

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct Counting(Arc<AtomicUsize>);

impl Poster for Counting {
    fn post(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn db() -> Connection {
    scenery_core::state::ephemeral_schema_connection().unwrap()
}

fn notifier() -> (ChangeNotifier, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    (ChangeNotifier::new(Box::new(Counting(n.clone()))), n)
}

#[test]
fn notification_posted_once_per_changed_tick() {
    let c = db();
    let (nf, posts) = notifier();
    // First look: a baseline, posted once.
    nf.observe(&c);
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    // An attempt row changes: one post for that tick, however many rows moved.
    c.execute(
        "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
         VALUES ('a', '/p/a', 'held', 'secrets_detected', 't'), \
                ('b', '/p/b', 'failed', NULL, 't')",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
    assert_eq!(posts.load(Ordering::SeqCst), 2);

    // A discovery_status row, then a local_items state, then a sign-in row.
    c.execute(
        "INSERT INTO discovery_status (kind, slug, source_path, status, fetched_at) \
         VALUES ('skill', 'a', '/p/a', 'blocked', 1)",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
    c.execute(
        "INSERT INTO local_items (id, kind, slug, state, original_paths, changed_at) \
         VALUES ('skill:shared:a', 'skill', 'a', 'disabled', '[]', 't')",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r', '', '')",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
    assert_eq!(posts.load(Ordering::SeqCst), 5);
}

#[test]
fn no_notification_when_nothing_changed() {
    let c = db();
    c.execute(
        "INSERT INTO auto_manage_attempts (slug, source_path, status, reason, last_try) \
         VALUES ('a', '/p/a', 'failed', 'x', 't')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r', '', '')",
        [],
    )
    .unwrap();
    let (nf, posts) = notifier();
    nf.observe(&c);
    posts.store(0, Ordering::SeqCst);

    // Quiet ticks, a retry (counter and time move) and a token refresh.
    assert!(!nf.observe(&c));
    c.execute(
        "UPDATE auto_manage_attempts SET fail_count = fail_count + 1, last_try = 'later', next_try_at = 9",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE auth_tokens SET access_token = 'new', saved_at = 'later'",
        [],
    )
    .unwrap();
    c.execute("UPDATE discovery_status SET fetched_at = 5", [])
        .unwrap();
    assert!(!nf.observe(&c));
    assert_eq!(posts.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unreadable_database_posts_nothing_and_keeps_the_last_look() {
    let (nf, posts) = notifier();
    let bare = Connection::open_in_memory().unwrap();
    // No tables at all reads as empty (an older database), so a baseline posts.
    nf.observe(&bare);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    let t = tempfile::tempdir().unwrap();
    assert!(!nf.observe_db(&t.path().join("missing.db")));
    assert_eq!(posts.load(Ordering::SeqCst), 1);
}

fn outcome(registry: &str, what: &str) -> Vec<(String, String)> {
    vec![(registry.to_string(), what.to_string())]
}

/// The daemon's own latest sign-in outcome (ok, locked, unreadable, missing)
/// is part of what the app shows: the same database with a new outcome posts
/// once, the same outcome again posts nothing.
#[test]
fn a_changed_sign_in_outcome_posts_once() {
    let c = db();
    let (nf, posts) = notifier();
    nf.observe_with(&c, &outcome("https://r", "ok"));
    posts.store(0, Ordering::SeqCst);

    assert!(!nf.observe_with(&c, &outcome("https://r", "ok")));
    assert_eq!(posts.load(Ordering::SeqCst), 0);

    assert!(nf.observe_with(&c, &outcome("https://r", "locked")));
    assert!(!nf.observe_with(&c, &outcome("https://r", "locked")));
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    // And back.
    assert!(nf.observe_with(&c, &outcome("https://r", "ok")));
    assert_eq!(posts.load(Ordering::SeqCst), 2);
}

/// The session ending without a sign-out is part of what the app shows: the
/// server rejecting the refresh token a second time posts once (the first
/// rejection and the counter moving on do not), and so does the ended-session
/// marker once the row is gone.
#[test]
fn a_session_that_ended_posts_once() {
    let c = db();
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r', '', '')",
        [],
    )
    .unwrap();
    let (nf, posts) = notifier();
    nf.observe(&c);
    posts.store(0, Ordering::SeqCst);
    let reject = || {
        c.execute(
            "UPDATE auth_tokens SET refresh_failures = refresh_failures + 1, \
             last_refresh_status = 'auth_failed'",
            [],
        )
        .unwrap();
    };
    reject();
    assert!(!nf.observe(&c), "one rejection is not an ended session");
    reject();
    assert!(nf.observe(&c));
    reject();
    assert!(!nf.observe(&c));
    assert_eq!(posts.load(Ordering::SeqCst), 1);

    // The row cleared with the marker set (e.g. a user revoke) stays ended:
    // the row going posts (the sign-in rows changed), the marker alone not again.
    c.execute_batch(
        "INSERT INTO sync_state (key, value) VALUES ('session_ended_registry', 'https://r'); \
         DELETE FROM auth_tokens;",
    )
    .unwrap();
    assert!(nf.observe(&c));
    assert!(!nf.observe(&c));
    // A deliberate sign-out drops the marker: posts.
    c.execute(
        "DELETE FROM sync_state WHERE key = 'session_ended_registry'",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
}

/// IT revoking this device is part of what the app shows: the marker posts
/// once, and so does a new pairing clearing it.
#[test]
fn a_revoked_device_posts_once() {
    let c = db();
    c.execute(
        "INSERT INTO auth_tokens (registry_url, access_token, refresh_token) VALUES ('https://r', '', '')",
        [],
    )
    .unwrap();
    let (nf, posts) = notifier();
    nf.observe(&c);
    posts.store(0, Ordering::SeqCst);
    c.execute(
        "INSERT INTO sync_state (key, value) VALUES ('device_revoked_at', '2026-12-14T10:00:00Z')",
        [],
    )
    .unwrap();
    assert!(nf.observe(&c));
    assert!(!nf.observe(&c));
    c.execute("DELETE FROM sync_state WHERE key = 'device_revoked_at'", [])
        .unwrap();
    assert!(nf.observe(&c));
    assert_eq!(posts.load(Ordering::SeqCst), 2);
}

/// Nothing posts for real unless the shipped binary installed the system
/// poster: the library default is a no-op.
#[test]
fn the_gated_poster_is_silent_until_enabled() {
    static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let n = Arc::new(AtomicUsize::new(0));
    let gated = GatedPoster::new(&ON, Box::new(Counting(n.clone())));
    gated.post();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    ON.store(true, Ordering::SeqCst);
    gated.post();
    assert_eq!(n.load(Ordering::SeqCst), 1);
}
