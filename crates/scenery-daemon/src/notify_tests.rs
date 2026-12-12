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
    let c = scenery_core::state::ephemeral_schema_connection().unwrap();
    c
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
