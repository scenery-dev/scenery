//! Tests use loopback sockets this process creates in a short temp folder
//! under `/tmp` (`sun_path` is 104 bytes on macOS, and `$TMPDIR` there is
//! already long). Both ends are always this test process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serializes every test that reads or writes `XDG_RUNTIME_DIR`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn short_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ipc")
        .tempdir_in("/tmp")
        .unwrap()
}

/// A current-thread runtime for the plain `#[test]`s that still need a
/// listener (tokio's listener registers with the runtime's reactor).
fn io_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap()
}

/// Run `f` with `XDG_RUNTIME_DIR` set to `value` (or removed), restoring
/// the previous value afterwards. Holds [`ENV_LOCK`] throughout.
fn with_xdg_runtime_dir<R>(value: Option<&str>, f: impl FnOnce() -> R) -> R {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("XDG_RUNTIME_DIR");
    match value {
        Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
        None => std::env::remove_var("XDG_RUNTIME_DIR"),
    }
    let out = f();
    match previous {
        Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
        None => std::env::remove_var("XDG_RUNTIME_DIR"),
    }
    out
}

#[cfg(unix)]
#[test]
fn in_data_dir_uses_agent_sock() {
    with_xdg_runtime_dir(None, || {
        let ep = Endpoint::in_data_dir(Path::new("/tmp/x/Scenery")).unwrap();
        assert_eq!(ep.as_path(), Path::new("/tmp/x/Scenery/agent.sock"));
        assert_eq!(ep.to_string(), "/tmp/x/Scenery/agent.sock");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn linux_prefers_xdg_runtime_dir() {
    with_xdg_runtime_dir(Some("/run/user/1000"), || {
        let ep = Endpoint::in_data_dir(Path::new("/tmp/x/Scenery")).unwrap();
        assert_eq!(ep.as_path(), Path::new("/run/user/1000/scenery/agent.sock"));
        let current = Endpoint::for_current_user().unwrap();
        assert_eq!(
            current.as_path(),
            Path::new("/run/user/1000/scenery/agent.sock")
        );
    });
}

/// A `XDG_RUNTIME_DIR` that is not UTF-8 is ignored: the socket stays in
/// the data dir, as the daemon has always placed it on Linux.
#[cfg(target_os = "linux")]
#[test]
fn linux_ignores_a_non_utf8_xdg_runtime_dir() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("XDG_RUNTIME_DIR");
    std::env::set_var("XDG_RUNTIME_DIR", OsStr::from_bytes(b"/run/user/\xff"));
    let ep = Endpoint::in_data_dir(Path::new("/tmp/x/Scenery"));
    match previous {
        Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
        None => std::env::remove_var("XDG_RUNTIME_DIR"),
    }
    assert_eq!(
        ep.unwrap().as_path(),
        Path::new("/tmp/x/Scenery/agent.sock")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_for_current_user_is_in_the_data_dir() {
    // XDG_RUNTIME_DIR must not matter on macOS.
    with_xdg_runtime_dir(Some("/run/user/1000"), || {
        let data = dirs::data_dir().unwrap();
        let ep = Endpoint::for_current_user().unwrap();
        assert_eq!(ep.as_path(), data.join("Scenery").join("agent.sock"));
    });
}

#[cfg(unix)]
#[test]
fn from_override_is_the_given_path() {
    let ep = Endpoint::from_override("/tmp/elsewhere.sock").unwrap();
    assert_eq!(ep.as_path(), Path::new("/tmp/elsewhere.sock"));
    let err = Endpoint::from_override("").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[cfg(unix)]
#[tokio::test]
async fn bind_sets_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let _listener = IpcListener::bind(&ep).unwrap();
    let mode = std::fs::metadata(ep.as_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn accept_connect_round_trip() {
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let mut listener = IpcListener::bind(&ep).unwrap();

    let server = tokio::spawn(async move {
        let mut conn = listener.accept().await.unwrap();
        let mut buf = [0u8; 4];
        conn.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        conn.write_all(b"pong").await.unwrap();
    });

    let mut client = IpcStream::connect(&ep).await.unwrap();
    client.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"pong");
    server.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn into_split_halves_work_independently() {
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let mut listener = IpcListener::bind(&ep).unwrap();

    // Server echoes four bytes back.
    let server = tokio::spawn(async move {
        let mut conn = listener.accept().await.unwrap();
        let mut buf = [0u8; 4];
        conn.read_exact(&mut buf).await.unwrap();
        conn.write_all(&buf).await.unwrap();
    });

    let client = IpcStream::connect(&ep).await.unwrap();
    let (mut read_half, mut write_half) = client.into_split();
    let reader = tokio::spawn(async move {
        let mut buf = [0u8; 4];
        read_half.read_exact(&mut buf).await.unwrap();
        buf
    });
    let writer = tokio::spawn(async move {
        write_half.write_all(b"echo").await.unwrap();
        write_half.flush().await.unwrap();
    });
    writer.await.unwrap();
    assert_eq!(&reader.await.unwrap(), b"echo");
    server.await.unwrap();
}

#[cfg(unix)]
#[test]
fn blocking_connect_reports_server_pid() {
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let rt = io_runtime();
    let _enter = rt.enter();
    let _listener = IpcListener::bind(&ep).unwrap();

    let stream = blocking::Stream::connect(&ep, Duration::from_secs(1)).unwrap();
    assert_eq!(stream.server_pid(), Some(std::process::id()));
    // SAFETY: getuid takes no arguments and cannot fail.
    let our_uid = unsafe { libc::getuid() };
    assert_eq!(stream.server_uid(), Some(our_uid));
}

#[cfg(unix)]
#[test]
fn blocking_stream_reads_and_writes_with_timeouts() {
    use std::io::{Read, Write};
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let rt = io_runtime();
    let mut listener = {
        let _enter = rt.enter();
        IpcListener::bind(&ep).unwrap()
    };
    let server = std::thread::spawn(move || {
        rt.block_on(async move {
            let mut conn = listener.accept().await.unwrap();
            let mut buf = [0u8; 2];
            conn.read_exact(&mut buf).await.unwrap();
            conn.write_all(&buf).await.unwrap();
        });
    });

    let mut stream = blocking::Stream::connect(&ep, Duration::from_secs(1)).unwrap();
    stream
        .set_timeouts(Some(Duration::from_secs(2)), Some(Duration::from_secs(2)))
        .unwrap();
    stream.write_all(b"hi").unwrap();
    let mut buf = [0u8; 2];
    stream.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hi");
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn blocking_connect_to_nothing_is_an_error_within_timeout() {
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("none.sock").to_str().unwrap()).unwrap();
    let started = Instant::now();
    let result = blocking::Stream::connect(&ep, Duration::from_millis(500));
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(unix)]
#[test]
fn bind_does_not_remove_existing_file() {
    let dir = short_tempdir();
    let path = dir.path().join("a.sock");
    std::fs::write(&path, b"not a socket").unwrap();
    let ep = Endpoint::from_override(path.to_str().unwrap()).unwrap();

    let rt = io_runtime();
    let _enter = rt.enter();
    let err = IpcListener::bind(&ep).err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert_eq!(std::fs::read(&path).unwrap(), b"not a socket");
}

#[cfg(unix)]
#[test]
fn bind_outside_a_runtime_is_an_error_not_a_panic() {
    let dir = short_tempdir();
    let ep = Endpoint::from_override(dir.path().join("a.sock").to_str().unwrap()).unwrap();
    let err = IpcListener::bind(&ep).err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::Other);
    assert!(!ep.as_path().exists(), "no socket file left behind");
}

/// Sets environment variables for one test and restores them on drop.
/// Holds [`ENV_LOCK`] for its whole life.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> EnvGuard {
        let mut guard = EnvGuard {
            _lock: ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
            previous: Vec::new(),
        };
        guard.previous.push((name, std::env::var_os(name)));
        std::env::set_var(name, value);
        guard
    }

    fn remove(&mut self, name: &'static str) {
        self.previous.push((name, std::env::var_os(name)));
        std::env::remove_var(name);
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, value) in self.previous.drain(..).rev() {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }
}

#[test]
fn test_override_redirects_the_endpoint() {
    let t = short_tempdir();
    let mut g = EnvGuard::set("SCENERY_TEST_DATA_DIR", t.path());
    // Linux: `in_data_dir` prefers XDG_RUNTIME_DIR; the seam is about the data dir.
    g.remove("XDG_RUNTIME_DIR");
    assert_eq!(test_data_dir_override(), Some(t.path().to_path_buf()));
    assert_eq!(
        Endpoint::for_current_user().unwrap(),
        Endpoint::in_data_dir(t.path()).unwrap()
    );
    assert_eq!(
        Endpoint::for_current_user().unwrap().as_path(),
        t.path().join("agent.sock")
    );
}

#[test]
fn test_override_ignores_empty_and_relative_values() {
    let mut g = EnvGuard::set("SCENERY_TEST_DATA_DIR", "");
    assert_eq!(test_data_dir_override(), None);
    g.remove("SCENERY_TEST_DATA_DIR");
    assert_eq!(test_data_dir_override(), None);
    std::env::set_var("SCENERY_TEST_DATA_DIR", "relative/Scenery");
    assert_eq!(test_data_dir_override(), None);
}
