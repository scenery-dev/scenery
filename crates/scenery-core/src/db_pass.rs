//! One `state.db` connection for the helpers of one synchronous pass (a sync
//! tick, the reconciler's trust and revocation checks), instead of one per
//! helper call: each open re-reads the file and re-parses the schema, which
//! on Windows costs about a millisecond of CPU.
//!
//! [`in_pass`] runs a closure with a pass connection installed on THIS
//! thread; the helpers that take part ask [`open`] for their connection and
//! get the pass connection while it is installed for their database, a
//! fresh one otherwise. Because the scope is a closure on one thread:
//!
//! - it can never span an `.await` (the closure is not async), so no other
//!   task on a current-thread runtime ever sees it;
//! - it is never shared with or moved to another thread (thread-local, and
//!   [`Db`] is not `Send`).
//!
//! Only helpers that use a connection exactly as it opens take part: no busy
//! timeout of their own (every connection opens with rusqlite's 5 s), no
//! connection-level pragma, no explicit transaction. Each runs the same
//! statements as on its own connection, in autocommit, so every write is
//! its own commit as before and nothing is held between statements. A
//! helper that sets its own busy timeout or opens a transaction keeps its
//! own connection.
//!
//! The pass connection is opened at the first helper that asks for it; if
//! that open fails, the helper opens its own connection, which fails or
//! succeeds as it always did.
//!
//! [`crate::state::PassReader`] serves the same purpose explicitly, for the
//! snapshot diff's name lookups; a helper moved to [`open`] and called from
//! a `PassReader` pass outside an [`in_pass`] scope opens its own connection.

use rusqlite::Connection;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct Pass {
    db_path: PathBuf,
    conn: Option<Rc<Connection>>,
}

thread_local! {
    static PASS: RefCell<Option<Pass>> = const { RefCell::new(None) };
}

/// A connection to `state.db`: the pass connection, or a fresh one.
pub enum Db {
    Own(Connection),
    Pass(Rc<Connection>),
}

impl std::ops::Deref for Db {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            Db::Own(c) => c,
            Db::Pass(c) => c,
        }
    }
}

/// Run `f` with one pass connection to `db_path` installed on this thread.
/// Nested calls for the same database reuse the outer pass.
pub fn in_pass<T>(db_path: impl AsRef<Path>, f: impl FnOnce() -> T) -> T {
    let db_path = db_path.as_ref().to_path_buf();
    let nested = PASS.with(|p| {
        p.borrow()
            .as_ref()
            .is_some_and(|pass| pass.db_path == db_path)
    });
    if nested {
        return f();
    }
    struct Restore(Option<Pass>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            PASS.with(|p| *p.borrow_mut() = prev);
        }
    }
    let prev = PASS.with(|p| {
        p.borrow_mut().replace(Pass {
            db_path,
            conn: None,
        })
    });
    let _restore = Restore(prev);
    f()
}

/// The connection a taking-part helper uses for `db_path`.
pub fn open(db_path: impl AsRef<Path>) -> rusqlite::Result<Db> {
    let db_path = db_path.as_ref();
    let shared = PASS.with(|p| {
        let mut p = p.borrow_mut();
        let pass = p.as_mut().filter(|pass| pass.db_path == db_path)?;
        if pass.conn.is_none() {
            pass.conn = Connection::open(db_path).ok().map(Rc::new);
        }
        pass.conn.clone()
    });
    match shared {
        Some(c) => Ok(Db::Pass(c)),
        None => Connection::open(db_path).map(Db::Own),
    }
}

#[cfg(test)]
#[path = "db_pass_tests.rs"]
mod tests;
