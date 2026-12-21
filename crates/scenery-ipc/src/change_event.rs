//! Windows only: the per-user "something changed" event.
//!
//! The daemon sets it whenever what the tray icon shows may have changed;
//! the tray icon waits on it and re-reads the status, so neither side needs
//! a timer. It is an auto-reset event named
//! `Local\scenery-agent-changed-<SID>`: one set wakes one waiter, then the
//! event is unset again. Its owner is the current user and its DACL allows
//! only that user (the same owner-only descriptor as the daemon's pipe).
//! Whoever creates it first creates it; the other side opens the same one,
//! after checking that the current user owns it.

use crate::windows_security::{
    current_user_sid_string, owner_only_security_attributes, owner_sid_string,
};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

/// The event's name for the current user: `Local\scenery-agent-changed-<SID>`.
pub fn name() -> io::Result<String> {
    Ok(format!(
        r"Local\scenery-agent-changed-{}",
        current_user_sid_string()?
    ))
}

/// An open handle to the change event.
#[derive(Debug)]
pub struct ChangeEvent {
    handle: OwnedHandle,
}

impl ChangeEvent {
    /// Create the current user's change event (auto-reset, initially unset),
    /// or open it when it already exists.
    pub fn create() -> io::Result<ChangeEvent> {
        Self::create_named(&name()?)
    }

    /// [`create`](Self::create) under another name (tests).
    pub(crate) fn create_named(name: &str) -> io::Result<ChangeEvent> {
        let mut attrs = owner_only_security_attributes()?;
        let wide: Vec<u16> = std::ffi::OsStr::new(name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `attrs` and `wide` outlive the call; `wide` is
        // NUL-terminated. Auto-reset (FALSE), initially unset (FALSE).
        let raw = unsafe {
            CreateEventW(
                attrs.as_mut_ptr() as *const SECURITY_ATTRIBUTES,
                0,
                0,
                wide.as_ptr(),
            )
        };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Read before any other call can overwrite it.
        // SAFETY: no preconditions.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: `raw` is a handle CreateEventW just returned to us.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if existed {
            // Someone created it first: only use it when it is ours.
            let me = current_user_sid_string()?;
            let owner = owner_sid_string(handle.as_raw_handle())?;
            if owner != me {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "the Scenery change event is owned by another account ({owner}), \
                         not this user"
                    ),
                ));
            }
        }
        Ok(ChangeEvent { handle })
    }

    /// Set the event: wakes one waiter, then it resets by itself.
    pub fn set(&self) -> io::Result<()> {
        // SAFETY: the handle is open for as long as `self` lives.
        if unsafe { SetEvent(self.handle.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The raw handle, for `WaitForSingleObject` and the like. Valid while
    /// `self` is alive.
    pub fn raw_handle(&self) -> isize {
        self.handle.as_raw_handle() as isize
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// A name of its own per test, so tests never touch a real tray's event.
    fn unique_name() -> String {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        format!(r"Local\scenery-test-changed-{}-{}", std::process::id(), n)
    }

    fn wait_now(event: &ChangeEvent) -> u32 {
        // SAFETY: the handle is open while `event` lives; 0 ms never blocks.
        unsafe { WaitForSingleObject(event.raw_handle() as HANDLE, 0) }
    }

    #[test]
    fn set_wakes_one_waiter_then_resets() {
        let event = ChangeEvent::create_named(&unique_name()).unwrap();
        assert_eq!(wait_now(&event), WAIT_TIMEOUT, "starts unset");
        event.set().unwrap();
        assert_eq!(wait_now(&event), WAIT_OBJECT_0);
        assert_eq!(wait_now(&event), WAIT_TIMEOUT, "auto-reset");
    }

    #[test]
    fn second_create_opens_the_same_event() {
        let name = unique_name();
        let first = ChangeEvent::create_named(&name).unwrap();
        let second = ChangeEvent::create_named(&name).unwrap();
        first.set().unwrap();
        assert_eq!(wait_now(&second), WAIT_OBJECT_0);
        assert_eq!(wait_now(&first), WAIT_TIMEOUT);
    }

    #[test]
    fn name_contains_the_sid() {
        let sid = current_user_sid_string().unwrap();
        assert_eq!(
            name().unwrap(),
            format!(r"Local\scenery-agent-changed-{sid}")
        );
    }

    #[test]
    fn is_owned_by_the_current_user() {
        let event = ChangeEvent::create_named(&unique_name()).unwrap();
        let owner = owner_sid_string(event.raw_handle() as HANDLE).unwrap();
        assert_eq!(owner, current_user_sid_string().unwrap());
    }
}
