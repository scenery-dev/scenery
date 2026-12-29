#![allow(clippy::unwrap_used)]

use super::*;

fn db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    Connection::open(&p)
        .unwrap()
        .execute_batch("CREATE TABLE t (k TEXT PRIMARY KEY, v TEXT)")
        .unwrap();
    (dir, p)
}

fn is_pass(d: &Db) -> bool {
    matches!(d, Db::Pass(_))
}

#[test]
fn outside_a_pass_every_helper_opens_its_own() {
    let (_d, p) = db();
    assert!(!is_pass(&open(&p).unwrap()));
}

#[test]
fn inside_a_pass_helpers_share_one_connection_and_it_ends_with_the_pass() {
    let (_d, p) = db();
    in_pass(&p, || {
        let a = open(&p).unwrap();
        let b = open(&p).unwrap();
        assert!(is_pass(&a) && is_pass(&b));
        assert!(std::ptr::eq(
            &*a as *const Connection,
            &*b as *const Connection
        ));
        in_pass(&p, || assert!(is_pass(&open(&p).unwrap())));
    });
    assert!(!is_pass(&open(&p).unwrap()));
}

#[test]
fn a_pass_for_another_database_is_not_used() {
    let (_d, p) = db();
    let (_e, q) = db();
    in_pass(&p, || assert!(!is_pass(&open(&q).unwrap())));
}

#[test]
fn a_pass_is_not_seen_by_another_thread() {
    let (_d, p) = db();
    in_pass(&p, || {
        let p2 = p.clone();
        let seen = std::thread::spawn(move || is_pass(&open(&p2).unwrap()))
            .join()
            .unwrap();
        assert!(!seen);
    });
}

#[test]
fn each_write_on_the_pass_connection_is_its_own_commit() {
    let (_d, p) = db();
    in_pass(&p, || {
        let c = open(&p).unwrap();
        c.execute("INSERT INTO t VALUES ('a', '1')", []).unwrap();
        assert!(c.is_autocommit());
        // Another connection sees it at once: nothing is held open.
        let other = Connection::open(&p).unwrap();
        let v: String = other
            .query_row("SELECT v FROM t WHERE k = 'a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "1");
        other.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
    });
}

#[test]
fn a_pass_ended_by_a_panic_is_removed() {
    let (_d, p) = db();
    let p2 = p.clone();
    let _ = std::panic::catch_unwind(move || in_pass(&p2, || panic!("x")));
    assert!(!is_pass(&open(&p).unwrap()));
}
