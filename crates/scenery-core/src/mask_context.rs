//! What upload masking hides: the home folder, the account name and the
//! computer name of this machine.
//!
//! `MaskContext::current()` is built on first use and cached; `reset()`
//! drops the cache (`HomeOverride` calls it on set and on drop, so a test
//! that moves the home sees the new value). Pure masking takes a context
//! explicitly (`path_mask::mask_paths_with`), so a test on any host can mask
//! a Windows-shaped string with a Windows-shaped context.

use std::path::Path;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaskContext {
    /// The home in stored form; on Windows also its 8.3 short form (GetShortPathNameW), when different.
    pub homes: Vec<String>,
    /// Windows: GetUserNameW and the profile folder's last component. Unix: crash.rs's user name, as today.
    pub user_names: Vec<String>,
    /// Windows: GetComputerNameExW, NetBIOS and DNS host names. Unix: empty.
    pub host_names: Vec<String>,
}

static CACHE: RwLock<Option<Arc<MaskContext>>> = RwLock::new(None);
#[cfg(debug_assertions)]
static TEST_CONTEXT: RwLock<Option<Arc<MaskContext>>> = RwLock::new(None);

// A panic while a lock is held leaves only a whole Option behind, so a
// poisoned lock is still safe to use.
fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

/// True for a path written the Windows way: a drive (`C:`), a leading `\\`
/// (UNC or verbatim), or any `\`.
pub(crate) fn is_windows_path(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || s.contains('\\')
}

impl MaskContext {
    /// Built on first use and cached behind a RwLock; rebuilt after reset().
    pub fn current() -> Arc<MaskContext> {
        #[cfg(debug_assertions)]
        if let Some(ctx) = read(&TEST_CONTEXT).as_ref() {
            return ctx.clone();
        }
        if let Some(ctx) = read(&CACHE).as_ref() {
            return ctx.clone();
        }
        // Built while holding the write lock, so a reset() that runs
        // meanwhile waits and then drops this context, never the reverse
        // (a context built before a reset is never cached after it).
        let mut cache = write(&CACHE);
        cache.get_or_insert_with(|| Arc::new(build())).clone()
    }

    /// Drops the cache (HomeOverride calls it on set and on drop).
    pub fn reset() {
        *write(&CACHE) = None;
    }

    /// A one-home context (what mask_user_paths_in builds).
    pub fn for_home(home: &Path) -> MaskContext {
        MaskContext {
            homes: vec![crate::path_key::stored(home)],
            ..Default::default()
        }
    }

    /// Debug builds: current() returns `ctx` until the guard drops.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn set_for_test(ctx: MaskContext) -> MaskTestGuard {
        let previous = write(&TEST_CONTEXT).replace(Arc::new(ctx));
        MaskTestGuard { previous }
    }

    /// Windows rules (names as words, the Windows crash text rules) apply on
    /// a Windows host, and for a context whose homes are Windows paths (a
    /// pure test of Windows input on any host). A Unix context keeps today's
    /// Unix output byte for byte.
    pub(crate) fn uses_windows_rules(&self) -> bool {
        cfg!(windows) || self.homes.iter().any(|h| is_windows_path(h))
    }
}

/// Puts the previous test context back on drop (also while unwinding).
#[doc(hidden)]
#[cfg(debug_assertions)]
#[must_use = "the context goes back as soon as the guard is dropped"]
pub struct MaskTestGuard {
    previous: Option<Arc<MaskContext>>,
}

#[cfg(debug_assertions)]
impl Drop for MaskTestGuard {
    fn drop(&mut self) {
        *write(&TEST_CONTEXT) = self.previous.take();
    }
}

#[cfg(not(windows))]
fn build() -> MaskContext {
    let homes = crate::home::home_dir()
        .map(|h| crate::path_key::stored(&h))
        .into_iter()
        .collect();
    let user_names = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .into_iter()
        .collect();
    MaskContext {
        homes,
        user_names,
        host_names: Vec::new(),
    }
}

#[cfg(windows)]
fn build() -> MaskContext {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsFullyQualified, ComputerNameDnsHostname, ComputerNameNetBIOS,
    };

    fn push_new(list: &mut Vec<String>, value: String) {
        if !value.is_empty()
            && !list
                .iter()
                .any(|v| v.to_lowercase() == value.to_lowercase())
        {
            list.push(value);
        }
    }

    let mut ctx = MaskContext::default();
    let home = crate::home::home_dir();
    if let Some(home) = &home {
        push_new(&mut ctx.homes, crate::path_key::stored(home));
        if let Some(short) = short_path(home) {
            push_new(&mut ctx.homes, short);
        }
    }
    if let Some(account) = account_name() {
        push_new(&mut ctx.user_names, account);
    }
    if let Some(profile) = home.as_deref().and_then(Path::file_name) {
        push_new(&mut ctx.user_names, profile.to_string_lossy().into_owned());
    }
    for format in [
        ComputerNameDnsFullyQualified,
        ComputerNameDnsHostname,
        ComputerNameNetBIOS,
    ] {
        if let Some(name) = computer_name(format) {
            push_new(&mut ctx.host_names, name);
        }
    }
    ctx
}

/// Calls `fill(buf, &mut len)` with a buffer of `len` UTF-16 units, growing
/// it to the length the call asks for, at most a few times. `fill` returns
/// `Some(written)` on success or `None` with `len` set to the size it needs.
#[cfg(windows)]
fn two_call(mut fill: impl FnMut(&mut [u16], &mut u32) -> Option<usize>) -> Option<String> {
    let mut len: u32 = 0;
    let _ = fill(&mut [], &mut len);
    for _ in 0..3 {
        if len == 0 || len > 32_768 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        let mut asked = len;
        if let Some(written) = fill(&mut buf, &mut asked) {
            let written = written.min(buf.len());
            let text = &buf[..written];
            let text = text.split(|&u| u == 0).next().unwrap_or(&[]);
            return Some(String::from_utf16_lossy(text));
        }
        if asked <= len {
            return None;
        }
        len = asked;
    }
    None
}

/// The account name (GetUserNameW).
#[cfg(windows)]
pub(crate) fn account_name() -> Option<String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;
    two_call(|buf, len| {
        let ptr = if buf.is_empty() {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr()
        };
        *len = buf.len() as u32;
        // SAFETY: `ptr` is null with a size of 0 (the size query) or points
        // to `buf`, which holds `*len` writable UTF-16 units; `len` is a
        // valid u32 the call updates.
        let ok = unsafe { GetUserNameW(ptr, len) };
        if ok != 0 {
            // `len` now counts the units written, with the NUL.
            Some(*len as usize)
        } else {
            // SAFETY: no preconditions.
            if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
                *len = 0;
            }
            None
        }
    })
}

/// One of the computer's names (GetComputerNameExW).
#[cfg(windows)]
fn computer_name(
    format: windows_sys::Win32::System::SystemInformation::COMPUTER_NAME_FORMAT,
) -> Option<String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
    use windows_sys::Win32::System::SystemInformation::GetComputerNameExW;
    two_call(|buf, len| {
        let ptr = if buf.is_empty() {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr()
        };
        *len = buf.len() as u32;
        // SAFETY: `ptr` is null with a size of 0 (the size query) or points
        // to `buf`, which holds `*len` writable UTF-16 units; `len` is a
        // valid u32 the call updates.
        let ok = unsafe { GetComputerNameExW(format, ptr, len) };
        if ok != 0 {
            // `len` now counts the units written, without the NUL.
            Some(*len as usize)
        } else {
            // SAFETY: no preconditions.
            if unsafe { GetLastError() } != ERROR_MORE_DATA {
                *len = 0;
            }
            None
        }
    })
}

/// The 8.3 short form of `path` (GetShortPathNameW), when it differs.
#[cfg(windows)]
fn short_path(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let short = two_call(|buf, len| {
        let ptr = if buf.is_empty() {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr()
        };
        // SAFETY: `wide` is NUL-terminated and outlives the call; `ptr` is
        // null with a size of 0 (the size query) or points to `buf`, which
        // holds `buf.len()` writable UTF-16 units.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), ptr, buf.len() as u32) };
        if n == 0 {
            *len = 0;
            None
        } else if (n as usize) < buf.len() {
            // Success: `n` units written, without the NUL.
            Some(n as usize)
        } else {
            // Too small: `n` is the size needed, with the NUL.
            *len = n;
            None
        }
    })?;
    let long = crate::path_key::stored(path);
    let short = crate::path_key::stored(Path::new(&short));
    (short.to_lowercase() != long.to_lowercase()).then_some(short)
}

#[cfg(test)]
#[path = "mask_context_tests.rs"]
mod tests;
