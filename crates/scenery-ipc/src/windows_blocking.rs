//! Windows blocking client: the named pipe opened for overlapped I/O, so
//! reads and writes honour timeouts the way a socket's do.

use crate::endpoint::Endpoint;
use crate::windows::{busy_timeout, is_os_error, millis_left, wait_named_pipe, wide_nul};
use crate::windows_security;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// The blocking client: the pipe opened for overlapped I/O, and one event
/// each read or write waits on, so read and write timeouts work as on a
/// socket. Timeouts are milliseconds, `INFINITE` for none.
#[derive(Debug)]
pub(crate) struct BlockingStream {
    pipe: OwnedHandle,
    event: OwnedHandle,
    read_timeout_ms: AtomicU32,
    write_timeout_ms: AtomicU32,
}

fn open_blocking(wide: &[u16]) -> io::Result<OwnedHandle> {
    // SAFETY: `wide` is NUL-terminated and alive for the call; null
    // security attributes and template are allowed.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle we just opened and nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn timeout_to_ms(timeout: Option<Duration>) -> io::Result<u32> {
    match timeout {
        None => Ok(INFINITE),
        Some(d) if d.is_zero() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot set a zero duration timeout",
        )),
        // Round up so a sub-millisecond timeout does not become no wait.
        Some(d) => {
            let ms = d.as_nanos().div_ceil(1_000_000);
            Ok(ms.min(u128::from(INFINITE - 1)) as u32)
        }
    }
}

impl BlockingStream {
    /// Open the pipe, waiting up to `timeout` while it is busy, then check
    /// its owner before anything is written.
    pub(crate) fn connect(endpoint: &Endpoint, timeout: Duration) -> io::Result<BlockingStream> {
        let name = endpoint.pipe_name();
        let wide = wide_nul(name);
        let deadline = Instant::now() + timeout;
        let pipe = loop {
            match open_blocking(&wide) {
                Ok(pipe) => break pipe,
                Err(e) if is_os_error(&e, ERROR_PIPE_BUSY) => {
                    let Some(ms) = millis_left(deadline) else {
                        return Err(busy_timeout(name));
                    };
                    wait_named_pipe(&wide, ms)?;
                }
                Err(e) => return Err(e),
            }
        };
        windows_security::check_pipe_owner(pipe.as_raw_handle())?;
        // SAFETY: default security, manual reset, initially unset, unnamed.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `event` is a valid event handle we just created.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        Ok(BlockingStream {
            pipe,
            event,
            read_timeout_ms: AtomicU32::new(INFINITE),
            write_timeout_ms: AtomicU32::new(INFINITE),
        })
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.read_timeout_ms
            .store(timeout_to_ms(timeout)?, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.write_timeout_ms
            .store(timeout_to_ms(timeout)?, Ordering::Relaxed);
        Ok(())
    }

    /// Kernel-reported pid of the process that created the pipe instance.
    pub(crate) fn server_pid(&self) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: `self.pipe` is an open pipe client handle; `pid` is a
        // valid out-parameter.
        let ok = unsafe { GetNamedPipeServerProcessId(self.pipe.as_raw_handle(), &mut pid) };
        (ok != 0).then_some(pid)
    }

    /// Windows has no uid; the owner SID was checked at connect.
    pub(crate) fn server_uid(&self) -> Option<u32> {
        None
    }

    /// Bytes transferred by the finished operation on `ov`, waiting for it
    /// to finish when `wait` is true.
    fn overlapped_result(&self, ov: &OVERLAPPED, wait: bool) -> io::Result<usize> {
        let mut done = 0u32;
        // SAFETY: `ov` is the OVERLAPPED of an operation started on
        // `self.pipe`; with `wait` false it has already completed.
        let ok = unsafe {
            GetOverlappedResult(self.pipe.as_raw_handle(), ov, &mut done, i32::from(wait))
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(done as usize)
    }

    /// Run one overlapped read or write started by `start` and wait up to
    /// `timeout_ms` for it. On a timeout the operation is cancelled and
    /// waited for, so `ov` and the caller's buffer are never released while
    /// the kernel may still use them. A transfer that completes during the
    /// cancel is returned as a success.
    fn run_overlapped<F>(&self, timeout_ms: u32, start: F) -> io::Result<usize>
    where
        F: FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    {
        let mut ov = OVERLAPPED {
            hEvent: self.event.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        // ReadFile/WriteFile reset the event themselves when they start.
        if start(self.pipe.as_raw_handle(), &mut ov) != 0 {
            return self.overlapped_result(&ov, false);
        }
        // SAFETY: GetLastError has no preconditions.
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        // SAFETY: `self.event` is a valid event handle.
        let waited = unsafe { WaitForSingleObject(self.event.as_raw_handle(), timeout_ms) };
        if waited == WAIT_OBJECT_0 {
            return self.overlapped_result(&ov, false);
        }
        let wait_error = io::Error::last_os_error();
        // SAFETY: cancels only the operation on `ov`, started above.
        unsafe { CancelIoEx(self.pipe.as_raw_handle(), &ov) };
        match self.overlapped_result(&ov, true) {
            Ok(n) => Ok(n),
            Err(e) if is_os_error(&e, ERROR_OPERATION_ABORTED) && waited == WAIT_TIMEOUT => {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the Scenery daemon did not answer in time",
                ))
            }
            Err(_) if waited != WAIT_TIMEOUT => Err(wait_error),
            Err(e) => Err(e),
        }
    }
}

impl io::Read for BlockingStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let data = buf.as_mut_ptr();
        let timeout = self.read_timeout_ms.load(Ordering::Relaxed);
        let result = self.run_overlapped(timeout, |pipe, ov| {
            // SAFETY: `data` is `len` writable bytes borrowed from `buf` for
            // this whole call; run_overlapped does not return before the
            // operation has completed or been cancelled and waited for.
            unsafe { ReadFile(pipe, data, len, ptr::null_mut(), ov) }
        });
        match result {
            // The server closed its end: end of stream, as for a socket.
            Err(e) if is_os_error(&e, ERROR_BROKEN_PIPE) => Ok(0),
            other => other,
        }
    }
}

impl io::Write for BlockingStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let data = buf.as_ptr();
        let timeout = self.write_timeout_ms.load(Ordering::Relaxed);
        self.run_overlapped(timeout, |pipe, ov| {
            // SAFETY: `data` is `len` readable bytes borrowed from `buf` for
            // this whole call; see `read`.
            unsafe { WriteFile(pipe, data, len, ptr::null_mut(), ov) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
