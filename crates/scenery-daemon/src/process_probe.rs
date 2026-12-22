//! Platform process inspection for daemon-takeover verification.
//!
//! Everything here answers questions about an *arbitrary* pid without
//! shelling out to `ps`/`lsof` and without signaling anything beyond the
//! liveness/permission probe `kill(pid, 0)` already requires. See
//! `daemon_takeover`'s module docs for how these answers feed the decision
//! of whether another `scenery daemon run` process is safe to take over.
//!
//! # Why not `/proc` uniformly
//!
//! Linux has `/proc/<pid>/cmdline` and `/proc/<pid>/exe`, which this reuses
//! directly. macOS has no `/proc`; the equivalents are:
//! - argv: `sysctl(CTL_KERN, KERN_PROCARGS2, pid)` — documented, stable,
//!   used by `ps`/`top`/every open-source reimplementation of them.
//! - running executable path: `proc_pidpath` (libproc, part of libSystem —
//!   always linked, no extra build config).
//! - enumerate all pids: `proc_listpids` (same family).
//!
//! Both platforms produce argv as a single NUL-separated buffer so the one
//! positional matcher (`daemon_takeover::cmdline_is_daemon_run`) works
//! identically regardless of which platform produced the bytes.

use std::io;

/// What we can learn about an arbitrary pid, and the one way we're allowed
/// to act on it (signal it) — injected so tests never touch a real process
/// they didn't spawn themselves. See this module's and `daemon_takeover`'s
/// docs for the safety rule this exists to uphold.
pub trait ProcessInspector {
    /// `argv` for `pid`, NUL-separated exactly like Linux's
    /// `/proc/<pid>/cmdline` (`argv[0]` NUL `argv[1]` NUL ...), regardless
    /// of which platform produced it. `None` when unreadable (process gone,
    /// permission denied, platform call failed).
    fn argv(&self, pid: u32) -> Option<Vec<u8>>;

    /// `Some(true)`: `pid` is alive and we have permission to signal it —
    /// i.e. it shares our effective uid (or we are root, which this
    /// process never runs as). `Some(false)`: `pid` is alive but signaling
    /// it was denied — a different uid. `None`: `pid` does not exist, or
    /// its state could not be determined; never treat this as a match.
    fn same_uid_alive(&self, pid: u32) -> Option<bool>;

    /// Has the on-disk executable backing `pid` been replaced or deleted
    /// since that process started running it? `None` when undeterminable
    /// (be conservative — never treat `None` as "yes, stale").
    fn exe_replaced_or_deleted(&self, pid: u32) -> Option<bool>;

    /// All pids currently visible to us, best effort. Used only to locate
    /// the holder of an advisory lock (`flock`) when no live socket
    /// connection exists to read peer credentials from instead — see
    /// `daemon_takeover::resolve_unique_daemon_run_pid`.
    fn all_pids(&self) -> Vec<u32>;

    /// Is `pid` a `scenery daemon run` process? Unix reads its argv; Windows
    /// reads no command line and checks the image is `scenery.exe` (the pid
    /// is only ever the verified pipe server there).
    fn is_daemon_run(&self, pid: u32) -> bool {
        self.argv(pid)
            .is_some_and(|a| crate::daemon_takeover::cmdline_is_daemon_run(&a))
    }

    /// What must not change between verification and a kill (pid-reuse guard).
    fn identity(&self, pid: u32) -> Option<Vec<u8>> {
        self.argv(pid)
    }
}

/// The only action a verified takeover is allowed to take: signal a pid.
/// Separate from [`ProcessInspector`] so a caller that only needs to look
/// (e.g. logging, dry runs) never holds something that can kill.
pub trait ProcessKiller {
    fn terminate(&self, pid: u32) -> io::Result<()>;
    fn kill(&self, pid: u32) -> io::Result<()>;
}

/// Real, OS-backed implementation. Stateless — safe to share behind a
/// single `&'static` or stack value.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemProcessOps;

#[cfg(unix)]
impl ProcessKiller for SystemProcessOps {
    fn terminate(&self, pid: u32) -> io::Result<()> {
        send_signal(pid, libc::SIGTERM)
    }

    fn kill(&self, pid: u32) -> io::Result<()> {
        send_signal(pid, libc::SIGKILL)
    }
}

#[cfg(unix)]
fn send_signal(pid: u32, sig: libc::c_int) -> io::Result<()> {
    // SAFETY: `kill` with a valid pid and signal number is always safe to
    // call; it either succeeds or sets `errno`, never undefined behaviour.
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl ProcessInspector for SystemProcessOps {
    fn argv(&self, pid: u32) -> Option<Vec<u8>> {
        platform::argv(pid)
    }

    fn same_uid_alive(&self, pid: u32) -> Option<bool> {
        same_uid_alive(pid)
    }

    fn exe_replaced_or_deleted(&self, pid: u32) -> Option<bool> {
        platform::exe_replaced_or_deleted(pid)
    }

    fn all_pids(&self) -> Vec<u32> {
        platform::all_pids()
    }

    #[cfg(windows)]
    fn is_daemon_run(&self, pid: u32) -> bool {
        win::is_daemon_run(pid)
    }

    #[cfg(windows)]
    fn identity(&self, pid: u32) -> Option<Vec<u8>> {
        win::identity(pid)
    }
}

/// Wait up to `timeout` for `pid` to exit; `true` once it has.
///
/// Windows: waits on the process object; a pid that cannot be opened has
/// exited. Unix: polls [`same_uid_alive`] every 100 ms until it reads `None`
/// (a child must be reaped by its parent first, or its zombie stays alive).
pub fn wait_for_exit(pid: u32, timeout: std::time::Duration) -> bool {
    #[cfg(windows)]
    {
        win::wait_for_exit(pid, timeout)
    }
    #[cfg(unix)]
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if same_uid_alive(pid).is_none() {
                return true;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(std::time::Duration::from_millis(100)),
            );
        }
    }
}

/// Windows [`ProcessKiller`]: acts only on the server of this user's pipe.
///
/// `terminate(pid)` connects to `endpoint` and sends nothing unless the
/// kernel-reported pipe server is `pid`. It then opens `pid`, which pins the
/// pid against reuse while the handle is held, and checks on that handle that
/// the process is running, runs as this user and runs `scenery.exe`. Only
/// then is the stop sent. Once the daemon acks it (proof the server was
/// alive after the handle was opened, so the handle is the server), the
/// handle is kept.
///
/// `kill(pid)` terminates only that kept handle, for that same pid, after
/// re-checking it. With no kept handle, or for another pid, it refuses
/// (`PermissionDenied`). No other path in this crate calls `TerminateProcess`.
#[cfg(windows)]
#[derive(Debug)]
pub struct PipeStopKiller {
    endpoint: scenery_ipc::Endpoint,
    pinned: std::sync::Mutex<Option<(u32, std::os::windows::io::OwnedHandle)>>,
}

#[cfg(windows)]
impl PipeStopKiller {
    pub fn new(endpoint: scenery_ipc::Endpoint) -> Self {
        Self {
            endpoint,
            pinned: std::sync::Mutex::new(None),
        }
    }

    fn pinned(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<(u32, std::os::windows::io::OwnedHandle)>> {
        self.pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(windows)]
impl ProcessKiller for PipeStopKiller {
    fn terminate(&self, pid: u32) -> io::Result<()> {
        // Sends nothing unless the pipe is served by `pid`.
        let request = crate::stop_request::StopRequest::connect_to_pid(
            &self.endpoint,
            pid,
            std::time::Duration::from_secs(2),
        )?;
        let handle = win::open_for_kill(pid)?;
        win::verify_our_daemon(pid, &handle)?;
        let ack = request.send()?;
        if ack.pid != pid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the daemon pipe acked as pid {}, not pid {pid}", ack.pid),
            ));
        }
        *self.pinned() = Some((pid, handle));
        Ok(())
    }

    fn kill(&self, pid: u32) -> io::Result<()> {
        let mut pinned = self.pinned();
        match pinned.as_ref() {
            Some((pinned_pid, handle)) if *pinned_pid == pid => {
                win::terminate_verified(pid, handle)?;
                *pinned = None;
                Ok(())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "pid {pid} was not verified as the server of this user's daemon pipe; \
                     nothing was terminated"
                ),
            )),
        }
    }
}

/// `kill(pid, 0)` is the portable way to ask "does this pid exist, and do
/// I have permission to signal it" without actually signaling anything —
/// it performs the permission/existence checks the kernel always does
/// before delivering a real signal, then stops. A deliberate gate on this
/// crate's own permission to act, never a directory of other users' uids.
///
/// This process never runs as root, so success here is a reliable proxy
/// for "same effective uid as us."
#[cfg(unix)]
fn same_uid_alive(pid: u32) -> Option<bool> {
    // SAFETY: signal 0 sends nothing; `kill` only performs its permission
    // and existence checks and returns.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return Some(true);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::EPERM) => Some(false),
        _ => None, // ESRCH (gone) or anything else: undetermined, be conservative
    }
}

/// Windows: `None` when the pid does not exist (`ERROR_INVALID_PARAMETER`)
/// or has exited, `Some(false)` when opening it is denied, else whether its
/// token user is the current user. Anything undetermined is `None`.
#[cfg(windows)]
fn same_uid_alive(pid: u32) -> Option<bool> {
    win::same_uid_alive(pid)
}

/// The Win32 half of this module. Every handle is an `OwnedHandle`, closed on
/// drop; every check that guards an action is made on the handle acted on.
#[cfg(windows)]
mod win {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, STILL_ACTIVE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
        TerminateProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    /// The daemon's image file name, compared ASCII case-insensitively.
    const DAEMON_IMAGE: &str = "scenery.exe";

    /// Longest image path `QueryFullProcessImageNameW` can return, in UTF-16 units.
    const MAX_IMAGE_PATH: usize = 32_768;

    fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
        // SAFETY: OpenProcess takes plain values and returns a new handle or
        // null; it never reads caller memory.
        let raw = unsafe { OpenProcess(access, 0, pid) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a process handle just opened for us and owned by
        // nothing else; OwnedHandle closes it exactly once.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    /// Has the process behind `handle` not exited yet?
    fn is_running(handle: &OwnedHandle) -> io::Result<bool> {
        let mut code = 0u32;
        // SAFETY: `handle` is an open process handle with query rights;
        // `code` is a valid out pointer.
        if unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code == STILL_ACTIVE as u32)
    }

    fn runs_as_current_user(handle: &OwnedHandle) -> io::Result<bool> {
        let theirs =
            scenery_ipc::windows_security::process_user_sid_string(handle.as_raw_handle())?;
        let ours = scenery_ipc::windows_security::current_user_sid_string()?;
        Ok(theirs == ours)
    }

    /// The full Win32 path of the image `handle` runs, as UTF-16 units.
    fn image_path(handle: &OwnedHandle) -> io::Result<Vec<u16>> {
        let mut buf = vec![0u16; MAX_IMAGE_PATH];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` holds `len` writable UTF-16 units; on success `len`
        // is set to the units written, without the terminator.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle.as_raw_handle(),
                PROCESS_NAME_WIN32,
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(len as usize);
        Ok(buf)
    }

    /// Is the file name of `path` (after the last `\` or `/`) `scenery.exe`?
    fn image_is_scenery(path: &[u16]) -> bool {
        let name = path
            .rsplit(|&u| u == u16::from(b'\\') || u == u16::from(b'/'))
            .next()
            .unwrap_or(path);
        String::from_utf16(name).is_ok_and(|n| n.eq_ignore_ascii_case(DAEMON_IMAGE))
    }

    fn creation_time(handle: &OwnedHandle) -> io::Result<[u8; 8]> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: `handle` has query rights; all four out pointers are valid.
        let ok = unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Ok(ticks.to_le_bytes())
    }

    pub(super) fn same_uid_alive(pid: u32) -> Option<bool> {
        let handle = match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(h) => h,
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => return Some(false),
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return None,
            Err(_) => return None,
        };
        if !is_running(&handle).ok()? {
            return None;
        }
        runs_as_current_user(&handle).ok()
    }

    pub(super) fn is_daemon_run(pid: u32) -> bool {
        let Ok(handle) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
            return false;
        };
        is_running(&handle).unwrap_or(false)
            && image_path(&handle).is_ok_and(|p| image_is_scenery(&p))
    }

    /// The image path's UTF-16 bytes, then the 8-byte creation time. A
    /// reused pid has a later creation time, so the two never compare equal.
    pub(super) fn identity(pid: u32) -> Option<Vec<u8>> {
        let handle = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
        if !is_running(&handle).ok()? {
            return None;
        }
        let path = image_path(&handle).ok()?;
        let created = creation_time(&handle).ok()?;
        let mut out: Vec<u8> = path.iter().flat_map(|u| u.to_le_bytes()).collect();
        out.extend_from_slice(&created);
        Some(out)
    }

    pub(super) fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
        let Ok(handle) = open(pid, PROCESS_SYNCHRONIZE) else {
            return true;
        };
        // Below INFINITE (u32::MAX), which would wait forever.
        let ms = u32::try_from(timeout.as_millis())
            .unwrap_or(u32::MAX - 1)
            .min(u32::MAX - 1);
        // SAFETY: `handle` is an open process handle with SYNCHRONIZE.
        unsafe { WaitForSingleObject(handle.as_raw_handle(), ms) == WAIT_OBJECT_0 }
    }

    /// Open `pid` with the rights a later kill needs.
    pub(super) fn open_for_kill(pid: u32) -> io::Result<OwnedHandle> {
        open(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
    }

    /// On `handle` (opened for `pid`): running, this user's, `scenery.exe`.
    pub(super) fn verify_our_daemon(pid: u32, handle: &OwnedHandle) -> io::Result<()> {
        let verified = is_running(handle)?
            && runs_as_current_user(handle)?
            && image_is_scenery(&image_path(handle)?);
        if verified {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("pid {pid} is not this user's running scenery.exe; nothing was sent or terminated"),
            ))
        }
    }

    /// Terminate `handle` after re-checking it with [`verify_our_daemon`].
    /// Only ever called with the handle pinned while `pid` served the pipe.
    pub(super) fn terminate_verified(pid: u32, handle: &OwnedHandle) -> io::Result<()> {
        verify_our_daemon(pid, handle)?;
        // SAFETY: `handle` is open with PROCESS_TERMINATE, was opened while
        // `pid` was the verified pipe server, and was re-checked just above
        // as this user's running scenery.exe.
        if unsafe { TerminateProcess(handle.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::image_is_scenery;

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().collect()
        }

        #[test]
        fn image_name_match_is_exact_and_ascii_case_insensitive() {
            assert!(image_is_scenery(&wide(
                r"C:\Program Files\Scenery\scenery.exe"
            )));
            assert!(image_is_scenery(&wide(r"C:\x\SCENERY.EXE")));
            assert!(!image_is_scenery(&wide(r"C:\Windows\System32\PING.EXE")));
            assert!(!image_is_scenery(&wide(r"C:\scenery.exe\not-scenery.exe")));
            assert!(!image_is_scenery(&wide(r"C:\x\scenery.exe.bak")));
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;

    pub(super) fn argv(pid: u32) -> Option<Vec<u8>> {
        fs::read(format!("/proc/{pid}/cmdline"))
            .ok()
            .filter(|b| !b.is_empty())
    }

    /// True only when the other process's own executable file was deleted
    /// from disk since it started (`/proc/<pid>/exe` ends in " (deleted)").
    /// A healthy daemon running an intact but different binary path (e.g.
    /// brew's vs. the pkg's) is NOT stale; the version check decides then.
    pub(super) fn exe_replaced_or_deleted(pid: u32) -> Option<bool> {
        let link = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let exe_target = link.to_str()?;
        Some(exe_target.ends_with(" (deleted)"))
    }

    pub(super) fn all_pids() -> Vec<u32> {
        let Ok(entries) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .collect()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;

    /// Generous but bounded: macOS's own `ARG_MAX` is on this order; a
    /// `KERN_PROCARGS2` buffer is never larger than that. Guards against an
    /// unbounded allocation on a corrupt/unexpected sysctl result.
    const MAX_PROCARGS_BUFFER: usize = 1 << 20; // 1 MiB

    pub(super) fn argv(pid: u32) -> Option<Vec<u8>> {
        let mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
        let mut needed: libc::size_t = 0;
        // SAFETY: `mib` is a valid 3-element sysctl name for KERN_PROCARGS2;
        // passing a null oldp with a valid oldlenp just asks for the
        // required buffer size, per sysctl(3)'s documented two-call usage.
        let rc = unsafe {
            libc::sysctl(
                mib.as_ptr() as *mut libc::c_int,
                mib.len() as u32,
                std::ptr::null_mut(),
                &mut needed,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || needed == 0 || needed > MAX_PROCARGS_BUFFER {
            return None;
        }

        let mut buf = vec![0u8; needed];
        let mut actual = needed;
        // SAFETY: `buf` is sized to `needed` bytes as reported by the
        // sizing call above; `actual` is updated in place by the kernel to
        // the number of bytes actually written, which is always <= `needed`.
        let rc = unsafe {
            libc::sysctl(
                mib.as_ptr() as *mut libc::c_int,
                mib.len() as u32,
                buf.as_mut_ptr() as *mut c_void,
                &mut actual,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || actual < 4 {
            return None;
        }
        buf.truncate(actual);
        parse_kern_procargs2(&buf)
    }

    /// Parse a `KERN_PROCARGS2` buffer into a NUL-separated `argv[0..argc]`
    /// buffer matching Linux's `/proc/<pid>/cmdline` shape.
    ///
    /// Layout (Apple's documented, widely-reimplemented shape):
    /// `argc: i32` native-endian, then the exec path (NUL-terminated), then
    /// zero or more NUL padding bytes, then `argc` NUL-terminated strings
    /// (argv), then the environment (ignored here).
    pub(super) fn parse_kern_procargs2(buf: &[u8]) -> Option<Vec<u8>> {
        if buf.len() < 4 {
            return None;
        }
        let argc = i32::from_ne_bytes(buf[0..4].try_into().ok()?);
        if argc < 0 {
            return None;
        }
        let argc = argc as usize;

        let mut pos = 4usize;
        // Skip the exec path (NUL-terminated).
        while pos < buf.len() && buf[pos] != 0 {
            pos += 1;
        }
        // Skip the NUL padding that follows it, up to the first argv byte.
        while pos < buf.len() && buf[pos] == 0 {
            pos += 1;
        }

        let mut out = Vec::new();
        for i in 0..argc {
            if pos >= buf.len() {
                // Truncated/unexpected buffer — return whatever we parsed
                // rather than fabricate missing args. An incomplete argv
                // still safely fails the positional matcher.
                break;
            }
            let start = pos;
            while pos < buf.len() && buf[pos] != 0 {
                pos += 1;
            }
            out.extend_from_slice(&buf[start..pos]);
            if i + 1 < argc {
                out.push(0);
            }
            pos += 1; // skip the NUL terminator
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// True only when the file backing the other process's own executable
    /// is gone (brew upgrade removes the old Cellar dir). Never compares
    /// against our own exe path: a different intact binary is not stale.
    pub(super) fn exe_replaced_or_deleted(pid: u32) -> Option<bool> {
        let running_path = proc_pidpath(pid)?;
        Some(std::fs::metadata(&running_path).is_err())
    }

    /// `proc_pidpath(3)` — libproc, part of libSystem (always linked on
    /// macOS; no extra build configuration needed).
    fn proc_pidpath(pid: u32) -> Option<std::path::PathBuf> {
        const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
        let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
        // SAFETY: `buf` is exactly `PROC_PIDPATHINFO_MAXSIZE` bytes, the
        // documented maximum this call ever writes.
        let len = unsafe {
            proc_pidpath_sys(
                pid as i32,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
            )
        };
        if len <= 0 {
            return None;
        }
        buf.truncate(len as usize);
        String::from_utf8(buf).ok().map(std::path::PathBuf::from)
    }

    pub(super) fn all_pids() -> Vec<u32> {
        // First call sizes the buffer (number of bytes needed for all
        // pids), per `proc_listpids`'s documented two-call usage.
        // SAFETY: a null buffer with buffersize 0 only asks for the
        // required size, per libproc's documented contract.
        let needed = unsafe { proc_listpids_sys(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return Vec::new();
        }
        // Pad generously: the process count can grow between the sizing
        // call and the real one.
        let capacity = (needed as usize) * 2;
        let mut buf = vec![0i32; capacity / 4 + 1];
        // SAFETY: `buf` has room for at least `capacity` bytes.
        let written = unsafe {
            proc_listpids_sys(
                PROC_ALL_PIDS,
                0,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * 4) as i32,
            )
        };
        if written <= 0 {
            return Vec::new();
        }
        let count = (written as usize) / 4;
        buf.truncate(count);
        buf.into_iter()
            .filter(|&p| p > 0)
            .map(|p| p as u32)
            .collect()
    }

    const PROC_ALL_PIDS: u32 = 1;

    extern "C" {
        #[link_name = "proc_pidpath"]
        fn proc_pidpath_sys(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
        #[link_name = "proc_listpids"]
        fn proc_listpids_sys(kind: u32, typeinfo: u32, buffer: *mut c_void, buffersize: i32)
            -> i32;
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    pub(super) fn argv(_pid: u32) -> Option<Vec<u8>> {
        None
    }
    pub(super) fn exe_replaced_or_deleted(_pid: u32) -> Option<bool> {
        None
    }
    pub(super) fn all_pids() -> Vec<u32> {
        Vec::new()
    }
}

#[cfg(test)]
#[path = "process_probe_tests.rs"]
mod tests;
