#![allow(clippy::unwrap_used)]

use super::*;

/// Make a FIFO at `path` (unix).
#[cfg(unix)]
pub(crate) fn mkfifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
}

/// Run `f` on a thread and fail if it takes longer than 5 s.
#[cfg(unix)]
fn within_5s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("the read hung")
}

#[test]
fn reads_a_regular_file_and_follows_a_link_to_one() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("a");
    fs::write(&f, b"hello").unwrap();
    assert_eq!(read_regular(&f, 5).unwrap(), b"hello");
    #[cfg(unix)]
    {
        let l = tmp.path().join("l");
        std::os::unix::fs::symlink(&f, &l).unwrap();
        assert_eq!(read_regular(&l, 5).unwrap(), b"hello");
        assert!(matches!(
            read_regular_no_follow(&l, 5),
            Err(ReadFailure::NotRegular)
        ));
    }
}

#[test]
fn an_oversize_file_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("a");
    fs::write(&f, b"hello!").unwrap();
    assert!(matches!(read_regular(&f, 5), Err(ReadFailure::TooLarge)));
}

#[test]
fn a_missing_file_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(matches!(
        read_regular(&tmp.path().join("nope"), 5),
        Err(ReadFailure::Missing)
    ));
}

#[cfg(unix)]
#[test]
fn a_fifo_and_a_link_to_dev_zero_return_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let fifo = tmp.path().join("fifo");
    mkfifo(&fifo);
    let zero = tmp.path().join("zero");
    std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
    let r = within_5s(move || {
        (
            matches!(read_regular(&fifo, 1024), Err(ReadFailure::NotRegular)),
            matches!(read_regular(&zero, 1024), Err(ReadFailure::NotRegular)),
        )
    });
    assert_eq!(r, (true, true));
}
