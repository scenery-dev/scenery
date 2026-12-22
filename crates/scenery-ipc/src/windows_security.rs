//! Windows security helpers: the current user's SID, an owner-only security
//! descriptor, and the owner check every client makes before it sends.
//!
//! "Owner-only" means: the owner is the current user's SID, and the DACL is
//! protected (nothing inherited) and has exactly one entry, that SID with
//! full control. The owner is set explicitly because an elevated
//! administrator's token defaults new objects to `BUILTIN\Administrators`.

use std::ffi::c_void;
use std::fmt;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use windows_sys::Win32::Foundation::{LocalFree, ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TokenUser, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Memory returned by a Win32 call that must be released with `LocalFree`.
struct LocalAlloc(*mut c_void);

impl Drop for LocalAlloc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Win32 call documented to
            // allocate with LocalAlloc, and is freed exactly once, here.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// A `SECURITY_ATTRIBUTES` and the self-relative security descriptor it
/// points at, freed together on drop.
pub struct OwnedSecurityAttributes {
    attrs: SECURITY_ATTRIBUTES,
    _descriptor: LocalAlloc,
}

// SAFETY: the descriptor is heap memory this value owns exclusively and
// never mutates after creation; Win32 only reads it. Moving it to another
// thread or reading it from several threads is therefore sound.
unsafe impl Send for OwnedSecurityAttributes {}
// SAFETY: see `Send`; shared access is read-only.
unsafe impl Sync for OwnedSecurityAttributes {}

impl fmt::Debug for OwnedSecurityAttributes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedSecurityAttributes")
            .finish_non_exhaustive()
    }
}

impl OwnedSecurityAttributes {
    /// Pointer to the `SECURITY_ATTRIBUTES`, valid while `self` is alive
    /// and not moved. Pass it to `CreateNamedPipeW`, `CreateFileW` and the
    /// like, which copy the descriptor into the new object.
    pub fn as_mut_ptr(&mut self) -> *mut c_void {
        &mut self.attrs as *mut SECURITY_ATTRIBUTES as *mut c_void
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// A string SID (`S-1-5-21-...`) of the SID at `sid`.
fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` points at a valid SID owned by the caller for the
    // duration of the call; `text` receives a LocalAlloc'd string.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = LocalAlloc(text as *mut c_void);
    let mut len = 0;
    // SAFETY: `text` is NUL-terminated; we stop at the terminator.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the `len` u16s at `text` were just scanned and are alive
    // until `_guard` drops at the end of this function.
    let units = unsafe { std::slice::from_raw_parts(text, len) };
    String::from_utf16(units).map_err(|_| io::Error::other("a SID string was not valid UTF-16"))
}

/// The `TOKEN_USER` of `process`'s token, in a buffer aligned for it.
/// `process` needs `PROCESS_QUERY_LIMITED_INFORMATION`.
fn token_user(process: HANDLE) -> io::Result<Vec<u64>> {
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: `process` is a process handle (or the current-process
    // pseudo-handle) valid for the call; `raw` receives a token handle we own.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a token handle just opened for us; OwnedHandle
    // closes it on every path below.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut needed = 0u32;
    // SAFETY: a null buffer of length 0 only asks for the size needed.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    let err = io::Error::last_os_error();
    if ok != 0 || err.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(err);
    }
    // u64 elements: TOKEN_USER holds a pointer, so it needs 8-byte alignment.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    let len = (buf.len() * 8) as u32;
    // SAFETY: `buf` is `len` writable bytes, aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            len,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

/// Whether this process's token is elevated (an administrator window).
pub fn current_token_elevated() -> io::Result<bool> {
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle valid for the call;
    // `raw` receives a token handle we own.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a token handle just opened for us; OwnedHandle
    // closes it on every path below.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut needed = 0u32;
    // SAFETY: `elevation` is a writable TOKEN_ELEVATION of the size passed.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(elevation.TokenIsElevated != 0)
}

/// The current user's SID in string form, e.g. `S-1-5-21-...-1001`.
pub fn current_user_sid_string() -> io::Result<String> {
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing.
    process_user_sid_string(unsafe { GetCurrentProcess() })
}

/// The SID, in string form, of the user `process` runs as. `process` is a
/// handle the caller keeps open for the call, opened with at least
/// `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn process_user_sid_string(process: HANDLE) -> io::Result<String> {
    let buf = token_user(process)?;
    // SAFETY: `buf` holds a TOKEN_USER written by GetTokenInformation; its
    // `User.Sid` points into `buf`, which outlives the conversion.
    let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    sid_to_string(sid)
}

/// Security attributes from an SDDL string.
pub(crate) fn security_attributes_from_sddl(sddl: &str) -> io::Result<OwnedSecurityAttributes> {
    let text = wide_nul(sddl);
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `text` is NUL-terminated and outlives the call; `descriptor`
    // receives a LocalAlloc'd self-relative descriptor; size out is unused.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let guard = LocalAlloc(descriptor);
    Ok(OwnedSecurityAttributes {
        attrs: SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        },
        _descriptor: guard,
    })
}

/// Owner = the current user; protected DACL with one entry: the current
/// user, full control (`FA`, which for a pipe includes creating further
/// instances). Not pipe-specific, so it also serves files.
pub fn owner_only_security_attributes() -> io::Result<OwnedSecurityAttributes> {
    let sid = current_user_sid_string()?;
    security_attributes_from_sddl(&format!("O:{sid}D:P(A;;FA;;;{sid})"))
}

/// The owner SID of the kernel object behind `handle` (which needs
/// `READ_CONTROL`, part of `GENERIC_READ`).
pub(crate) fn owner_sid_string(handle: HANDLE) -> io::Result<String> {
    let mut owner: PSID = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is an open handle the caller owns for the duration of
    // the call; the out pointers are valid; `descriptor` is LocalAlloc'd
    // and `owner` points into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let _guard = LocalAlloc(descriptor);
    if owner.is_null() {
        return Err(io::Error::other("the pipe has no owner"));
    }
    sid_to_string(owner)
}

/// Whether the object behind `handle` is owned by `expected_sid`.
/// String SIDs from `ConvertSidToStringSidW` are canonical, so string
/// equality is SID equality. (Tests use it; [`check_pipe_owner`] makes the
/// same comparison and also names the owner it found.)
#[cfg(test)]
pub(crate) fn owner_matches(handle: HANDLE, expected_sid: &str) -> io::Result<bool> {
    Ok(owner_sid_string(handle)? == expected_sid)
}

/// `PermissionDenied` unless the pipe behind `handle` is owned by the
/// current user. Every client calls this before it writes anything, so a
/// pipe another account created first under our name gets nothing.
pub(crate) fn check_pipe_owner(handle: HANDLE) -> io::Result<()> {
    let me = current_user_sid_string()?;
    let owner = owner_sid_string(handle)?;
    if owner == me {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "the Scenery daemon pipe is owned by another account ({owner}), not this user; \
             refusing to connect"
        ),
    ))
}
