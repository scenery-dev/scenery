//! Windows backend tests. Every test uses its own pipe name
//! (`\\.\pipe\scenery-test-<pid>-<n>`), so they can run in parallel and
//! never touch a real daemon's pipe. Both ends are always this process,
//! except the fake foreign-owned server, which is still this process but
//! creates its pipe with another owner SID.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::ffi::c_void;
use std::io::ErrorKind;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_INVALID_OWNER, GENERIC_READ, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION,
    DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ALL_ACCESS, OPEN_EXISTING};

/// Well-known SID of `BUILTIN\Administrators`, used as a foreign owner.
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Serializes every test that reads or writes `SCENERY_TEST_DATA_DIR`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Sets or removes one environment variable for one test and restores it
/// on drop. Holds [`ENV_LOCK`] for its whole life.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    name: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> EnvGuard {
        let guard = EnvGuard::remove(name);
        std::env::set_var(name, value);
        guard
    }

    fn remove(name: &'static str) -> EnvGuard {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os(name);
        std::env::remove_var(name);
        EnvGuard {
            _lock: lock,
            name,
            previous,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(v) => std::env::set_var(self.name, v),
            None => std::env::remove_var(self.name),
        }
    }
}

fn unique_endpoint() -> Endpoint {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    Endpoint::from_override(&format!(
        r"\\.\pipe\scenery-test-{}-{}",
        std::process::id(),
        n
    ))
    .unwrap()
}

fn io_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Open the pipe directly (one instance), with read access only, so a test
/// can read its security information.
fn open_raw(ep: &Endpoint) -> OwnedHandle {
    let name = wide(&ep.to_string());
    // SAFETY: `name` is a NUL-terminated wide string that outlives the
    // call; null security attributes and template are allowed.
    let h = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            0,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    assert_ne!(
        h,
        INVALID_HANDLE_VALUE,
        "{}",
        std::io::Error::last_os_error()
    );
    // SAFETY: `h` is a valid handle we just opened and own exclusively.
    unsafe { OwnedHandle::from_raw_handle(h) }
}

/// The pipe's DACL as `(ace_count, [(ace_type, mask, sid_string)])`.
fn read_dacl(handle: &OwnedHandle) -> (u32, Vec<(u8, u32, String)>) {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is open with READ_CONTROL (GENERIC_READ); the out
    // pointers are valid; `sd` is freed with LocalFree below.
    let rc = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    assert_eq!(rc, 0, "GetSecurityInfo failed: {rc}");
    assert!(
        !dacl.is_null(),
        "the pipe has a NULL DACL (everyone allowed)"
    );
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points into `sd`, still alive; `info` is sized for
    // AclSizeInformation.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    assert_ne!(ok, 0);
    let mut aces = Vec::new();
    for i in 0..info.AceCount {
        let mut ace: *mut c_void = ptr::null_mut();
        // SAFETY: `i` < AceCount; `ace` receives a pointer into `dacl`.
        assert_ne!(unsafe { GetAce(dacl, i, &mut ace) }, 0);
        let ace = ace as *const ACCESS_ALLOWED_ACE;
        // SAFETY: every ACE begins with ACE_HEADER; for an allowed ACE
        // (type 0) SidStart is the first DWORD of the SID.
        let (ty, mask, sid_ptr) = unsafe {
            (
                (*ace).Header.AceType,
                (*ace).Mask,
                ptr::addr_of!((*ace).SidStart) as *mut c_void,
            )
        };
        let mut s: *mut u16 = ptr::null_mut();
        // SAFETY: `sid_ptr` points at a valid SID inside the ACE.
        assert_ne!(unsafe { ConvertSidToStringSidW(sid_ptr, &mut s) }, 0);
        let mut len = 0;
        // SAFETY: `s` is a NUL-terminated string from the call above.
        while unsafe { *s.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` u16s at `s` were just scanned.
        let text = String::from_utf16(unsafe { std::slice::from_raw_parts(s, len) }).unwrap();
        // SAFETY: `s` was allocated by ConvertSidToStringSidW.
        unsafe { LocalFree(s as *mut c_void) };
        aces.push((ty, mask, text));
    }
    // SAFETY: `sd` was allocated by GetSecurityInfo; nothing uses it now.
    unsafe { LocalFree(sd) };
    (info.AceCount, aces)
}

// ── Endpoint ──────────────────────────────────────────────────────────────────

#[test]
fn default_endpoint_is_sid_pipe() {
    let _g = EnvGuard::remove("SCENERY_TEST_DATA_DIR");
    let s = Endpoint::for_current_user().unwrap().to_string();
    assert!(s.starts_with(r"\\.\pipe\scenery-agent-S-1-5-"), "{s}");
    let sid = windows_security::current_user_sid_string().unwrap();
    assert_eq!(s, format!(r"\\.\pipe\scenery-agent-{sid}"));
}

#[test]
fn default_root_keeps_the_sid_pipe_name() {
    let _g = EnvGuard::remove("SCENERY_TEST_DATA_DIR");
    let root = dirs::data_local_dir().unwrap().join("Scenery");
    let ep = Endpoint::in_data_dir(&root).unwrap().to_string();
    assert_eq!(ep, Endpoint::for_current_user().unwrap().to_string());
    let sid = windows_security::current_user_sid_string().unwrap();
    assert_eq!(ep, format!(r"\\.\pipe\scenery-agent-{sid}"));
    // The same folder spelled another way is still the default root.
    let spelled = format!(r"\\?\{}\", root.display().to_string().to_uppercase());
    assert_eq!(
        Endpoint::in_data_dir(Path::new(&spelled))
            .unwrap()
            .to_string(),
        ep
    );
}

#[test]
fn other_root_gets_its_own_stable_pipe_name() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ea = Endpoint::in_data_dir(a.path()).unwrap().to_string();
    assert_ne!(ea, Endpoint::in_data_dir(b.path()).unwrap().to_string());
    assert_eq!(ea, Endpoint::in_data_dir(a.path()).unwrap().to_string());
    let sid = windows_security::current_user_sid_string().unwrap();
    assert!(
        ea.starts_with(&format!(r"\\.\pipe\scenery-agent-{sid}-")),
        "{ea}"
    );
    let h = ea.rsplit('-').next().unwrap();
    assert_eq!(h.len(), 16, "{ea}");
    assert!(
        h.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "{ea}"
    );
    // Case and a trailing separator do not change the name.
    let upper = format!(r"{}\", a.path().display().to_string().to_uppercase());
    assert_eq!(
        Endpoint::in_data_dir(Path::new(&upper))
            .unwrap()
            .to_string(),
        ea
    );
}

#[test]
fn test_override_redirects_the_endpoint() {
    let t = tempfile::tempdir().unwrap();
    let _g = EnvGuard::set("SCENERY_TEST_DATA_DIR", t.path());
    assert_eq!(test_data_dir_override(), Some(t.path().to_path_buf()));
    assert_eq!(
        Endpoint::for_current_user().unwrap(),
        Endpoint::in_data_dir(t.path()).unwrap()
    );
}

#[test]
fn override_rejects_traversal_and_separators() {
    for bad in [
        r"\\.\pipe\a\b",
        r"\\.\pipe\a/b",
        r"\\.\pipe\..",
        "\\\\.\\pipe\\a\0b",
    ] {
        assert_eq!(
            Endpoint::from_override(bad).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
}

#[test]
fn override_must_be_a_pipe_name() {
    for bad in [r"C:\x\agent.sock", "", r"\\.\pipe\", r"\\?\pipe\x", "agent"] {
        assert_eq!(
            Endpoint::from_override(bad).unwrap_err().kind(),
            ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
    let ep = Endpoint::from_override(r"\\.\pipe\scenery-x").unwrap();
    assert_eq!(ep.to_string(), r"\\.\pipe\scenery-x");
}

// ── Async listener and stream ─────────────────────────────────────────────────

#[tokio::test]
async fn accept_connect_round_trip() {
    let ep = unique_endpoint();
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

#[tokio::test]
async fn into_split_halves_work_independently() {
    let ep = unique_endpoint();
    let mut listener = IpcListener::bind(&ep).unwrap();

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

#[tokio::test]
async fn second_bind_fails_while_first_alive() {
    let ep = unique_endpoint();
    let mut first = IpcListener::bind(&ep).unwrap();
    let err = IpcListener::bind(&ep).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::AddrInUse, "{err}");

    // The first listener is unharmed and still serves a client.
    let server = tokio::spawn(async move {
        let mut conn = first.accept().await.unwrap();
        conn.write_all(b"A").await.unwrap();
    });
    let mut client = IpcStream::connect(&ep).await.unwrap();
    let mut buf = [0u8; 1];
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"A");
    server.await.unwrap();
}

#[tokio::test]
async fn eight_concurrent_connects_all_succeed() {
    let ep = unique_endpoint();
    let mut listener = IpcListener::bind(&ep).unwrap();

    // A slow server: 50 ms between accepts, so most clients find every
    // instance busy and must wait for the next one.
    let server = tokio::spawn(async move {
        let mut handlers = Vec::new();
        for _ in 0..8 {
            let mut conn = listener.accept().await.unwrap();
            handlers.push(tokio::spawn(async move {
                let mut b = [0u8; 1];
                conn.read_exact(&mut b).await.unwrap();
                conn.write_all(&b).await.unwrap();
            }));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for h in handlers {
            h.await.unwrap();
        }
    });

    let mut clients = Vec::new();
    for i in 0..8u8 {
        let ep = ep.clone();
        clients.push(tokio::spawn(async move {
            let mut c = IpcStream::connect(&ep).await.unwrap();
            c.write_all(&[i]).await.unwrap();
            let mut b = [0u8; 1];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(b[0], i);
        }));
    }
    for c in clients {
        c.await.unwrap();
    }
    server.await.unwrap();
}

#[tokio::test]
async fn async_connect_to_nothing_is_not_found() {
    let ep = unique_endpoint();
    let started = Instant::now();
    let err = IpcStream::connect(&ep).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound, "{err}");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn bind_outside_a_runtime_is_an_error_not_a_panic() {
    let ep = unique_endpoint();
    let err = IpcListener::bind(&ep).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Other);
}

// ── Security ──────────────────────────────────────────────────────────────────

#[test]
fn current_user_sid_is_a_string_sid() {
    let sid = windows_security::current_user_sid_string().unwrap();
    assert!(sid.starts_with("S-1-5-"), "{sid}");
}

#[tokio::test]
async fn dacl_has_exactly_the_current_user() {
    let ep = unique_endpoint();
    let _listener = IpcListener::bind(&ep).unwrap();
    let handle = open_raw(&ep);
    let (count, aces) = read_dacl(&handle);
    let me = windows_security::current_user_sid_string().unwrap();
    assert_eq!(count, 1, "{aces:?}");
    let (ty, mask, sid) = &aces[0];
    assert_eq!(*ty, 0, "access-allowed ACE");
    assert_eq!(*mask, FILE_ALL_ACCESS, "full control");
    assert_eq!(sid, &me);
    // The owner is set explicitly to the user, never left to the token's
    // default owner (Administrators, for an elevated administrator).
    assert!(windows_security::owner_matches(handle.as_raw_handle(), &me).unwrap());
}

#[tokio::test]
async fn owner_matches_is_false_for_another_sid() {
    let ep = unique_endpoint();
    let _listener = IpcListener::bind(&ep).unwrap();
    let handle = open_raw(&ep);
    assert!(!windows_security::owner_matches(handle.as_raw_handle(), ADMINISTRATORS_SID).unwrap());
}

/// A pipe on our name scheme, owned by `BUILTIN\Administrators`, whose DACL
/// still lets this user connect. Setting a foreign owner needs a token that
/// holds Administrators as an owner-capable group (an elevated
/// administrator, as on the build box and CI runners); a standard user's
/// test run fails here with ERROR_INVALID_OWNER rather than skipping.
fn foreign_owned_server(ep: &Endpoint) -> tokio::net::windows::named_pipe::NamedPipeServer {
    let me = windows_security::current_user_sid_string().unwrap();
    let mut attrs =
        windows_security::security_attributes_from_sddl(&format!("O:BAD:P(A;;FA;;;{me})")).unwrap();
    let mut opts = tokio::net::windows::named_pipe::ServerOptions::new();
    opts.first_pipe_instance(true);
    // SAFETY: `attrs` holds a valid SECURITY_ATTRIBUTES for the call.
    let made =
        unsafe { opts.create_with_security_attributes_raw(ep.to_string(), attrs.as_mut_ptr()) };
    match made {
        Ok(server) => server,
        Err(e) if e.raw_os_error() == Some(ERROR_INVALID_OWNER as i32) => {
            panic!("this test needs an elevated administrator to set a foreign owner: {e}")
        }
        Err(e) => panic!("could not create the foreign-owned pipe: {e}"),
    }
}

#[tokio::test]
async fn connect_refuses_pipe_owned_by_other_sid() {
    let ep = unique_endpoint();
    let server = foreign_owned_server(&ep);
    let observer = tokio::spawn(async move {
        let mut server = server;
        server.connect().await.unwrap();
        let mut got = Vec::new();
        // EOF (or a broken pipe) once the client closes; either way no byte.
        let _ = tokio::time::timeout(Duration::from_secs(5), server.read_to_end(&mut got)).await;
        got.len()
    });

    let err = IpcStream::connect(&ep).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{err}");
    assert_eq!(observer.await.unwrap(), 0, "the fake server received bytes");
}

#[test]
fn blocking_connect_refuses_pipe_owned_by_other_sid() {
    let ep = unique_endpoint();
    let rt = io_runtime();
    let server = {
        let _enter = rt.enter();
        foreign_owned_server(&ep)
    };
    let observer = std::thread::spawn(move || {
        rt.block_on(async move {
            let mut server = server;
            server.connect().await.unwrap();
            let mut got = Vec::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), server.read_to_end(&mut got)).await;
            got.len()
        })
    });

    let err = blocking::Stream::connect(&ep, Duration::from_secs(1)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{err}");
    assert_eq!(
        observer.join().unwrap(),
        0,
        "the fake server received bytes"
    );
}

// ── Blocking client ───────────────────────────────────────────────────────────

#[test]
fn blocking_connect_reports_server_pid() {
    let ep = unique_endpoint();
    let rt = io_runtime();
    let _enter = rt.enter();
    let _listener = IpcListener::bind(&ep).unwrap();

    let stream = blocking::Stream::connect(&ep, Duration::from_secs(1)).unwrap();
    assert_eq!(stream.server_pid(), Some(std::process::id()));
    assert_eq!(stream.server_uid(), None);
}

#[test]
fn blocking_stream_reads_and_writes_with_timeouts() {
    use std::io::{Read, Write};
    let ep = unique_endpoint();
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
    // The server end is gone: a read is end-of-stream, not an error.
    assert_eq!(stream.read(&mut buf).unwrap(), 0);
}

#[test]
fn blocking_read_times_out_on_a_silent_server() {
    use std::io::Read;
    let ep = unique_endpoint();
    let rt = io_runtime();
    let _enter = rt.enter();
    let _listener = IpcListener::bind(&ep).unwrap();

    let mut stream = blocking::Stream::connect(&ep, Duration::from_millis(200)).unwrap();
    let started = Instant::now();
    let err = stream.read(&mut [0u8; 4]).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut, "{err}");
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(150), "{waited:?}");
    assert!(waited < Duration::from_secs(1), "{waited:?}");
}

#[test]
fn blocking_connect_to_nothing_is_an_error_within_timeout() {
    let ep = unique_endpoint();
    let started = Instant::now();
    let result = blocking::Stream::connect(&ep, Duration::from_millis(500));
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(1));
}
