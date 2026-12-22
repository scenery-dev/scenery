//! Personal Access Token input for `scenery auth token`.
//!
//! A `scn_pat_...` token is a long-lived registry credential, so it must
//! never travel on the command line: argv is readable by every local user
//! (`ps`, `/proc/<pid>/cmdline`) for as long as the process runs, and it
//! lands in shell history. `auth token` therefore takes no token argument
//! and reads the token from:
//!
//! - **stdin, when stdin is not a terminal** — the headless / CI path, e.g.
//!   `scenery auth token < pat.txt`.
//! - **a hidden prompt, when stdin is a terminal** — terminal echo is turned
//!   off while the token is typed or pasted (termios on Unix, the console
//!   mode on Windows).
//!
//! [`resolve_token`] is the pure decision function (injectable readers, so
//! it is testable without a terminal); [`read_token_live`] wires it to the
//! real stdin and is what `cmd_auth_token` calls.

use std::io::{self, BufRead, IsTerminal, Write};

fn no_token_error() -> String {
    "no Personal Access Token was provided — run `scenery auth token` and \
     paste it at the prompt, or pipe it in on stdin \
     (`scenery auth token < pat.txt`)"
        .to_string()
}

/// Pick the token source and return the trimmed token.
///
/// `read_piped` is used when stdin is not a terminal, `read_hidden` when it
/// is. Each reader returns `Ok(Some(line))` for a raw line, `Ok(None)` on
/// EOF, or `Err(_)` if the read failed. An empty / whitespace-only line or
/// EOF is an error, so a failed scripted run exits non-zero.
pub fn resolve_token<P, H>(
    stdin_is_terminal: bool,
    read_piped: P,
    read_hidden: H,
) -> Result<String, String>
where
    P: FnOnce() -> io::Result<Option<String>>,
    H: FnOnce() -> io::Result<Option<String>>,
{
    let line = if stdin_is_terminal {
        read_hidden()
    } else {
        read_piped()
    }
    .map_err(|e| format!("failed to read the Personal Access Token: {e}"))?;

    match line {
        Some(raw) => {
            let token = raw.trim();
            if token.is_empty() {
                Err(no_token_error())
            } else {
                Ok(token.to_string())
            }
        }
        None => Err(no_token_error()),
    }
}

fn read_one_line<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        Ok(None)
    } else {
        Ok(Some(line))
    }
}

/// Read one line from the terminal on stdin with echo turned off, restoring
/// the original terminal settings afterwards.
#[cfg(unix)]
fn read_line_hidden(stdin: &io::Stdin) -> io::Result<Option<String>> {
    use std::os::unix::io::AsRawFd;

    let fd = stdin.as_raw_fd();
    // SAFETY: `termios` is a plain C struct; `tcgetattr` fully initialises
    // it on success, and we bail out before using it on failure.
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut hidden = original;
    hidden.c_lflag &= !libc::ECHO;
    // SAFETY: `fd` is stdin and `hidden` is a valid termios copied from it.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err(io::Error::last_os_error());
    }

    let result = read_one_line(&mut stdin.lock());

    // SAFETY: restores the settings read above on the same fd.
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &original) };
    result
}

/// The error for a terminal that is not a Windows console (Git Bash's
/// mintty, for one): typing could not be hidden, so the token is not read
/// from it.
#[cfg_attr(not(windows), allow(dead_code))]
fn not_a_console_error() -> io::Error {
    io::Error::other(
        "this terminal cannot hide what you type, so the token was not read; \
         pipe it in instead (`scenery auth token < pat.txt`)",
    )
}

/// Read one line from the console on stdin with echo turned off
/// (`ENABLE_ECHO_INPUT` cleared), restoring the original console mode on
/// every path: a return, a panic, and Ctrl+C or Ctrl+Break (a console
/// control handler puts the mode back, then lets the default handling end
/// the process), so the shell is never left with echo off.
#[cfg(windows)]
fn read_line_hidden(stdin: &io::Stdin) -> io::Result<Option<String>> {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleCtrlHandler, SetConsoleMode, CONSOLE_MODE,
        ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };

    // What the control handler restores; it runs on its own thread.
    static ARMED: AtomicBool = AtomicBool::new(false);
    static SAVED_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static SAVED_MODE: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn restore_on_ctrl(_ctrl_type: u32) -> BOOL {
        if ARMED.swap(false, Ordering::SeqCst) {
            let handle = SAVED_HANDLE.load(Ordering::SeqCst) as HANDLE;
            // SAFETY: the handle and mode were saved from GetStdHandle and
            // GetConsoleMode before ARMED was set.
            unsafe { SetConsoleMode(handle, SAVED_MODE.load(Ordering::SeqCst)) };
        }
        // FALSE: the next handler (the default one ends the process) runs.
        0
    }

    /// Puts the console mode back and removes the control handler.
    struct RestoreMode {
        handle: HANDLE,
        original: CONSOLE_MODE,
    }
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            ARMED.store(false, Ordering::SeqCst);
            // SAFETY: `handle` is the process's console input handle, read
            // below; `original` is the mode GetConsoleMode returned for it.
            // Removing a handler added below takes no pointers of ours.
            unsafe {
                SetConsoleMode(self.handle, self.original);
                SetConsoleCtrlHandler(Some(restore_on_ctrl), 0);
            }
        }
    }

    // SAFETY: GetStdHandle takes no pointers. The handle it returns belongs
    // to the process's standard input and must not be closed, so no guard
    // closes it.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(not_a_console_error());
    }
    let mut original: CONSOLE_MODE = 0;
    // SAFETY: `handle` is stdin's handle and `original` a valid out pointer
    // for the duration of the call. It fails when stdin is not a console.
    if unsafe { GetConsoleMode(handle, &mut original) } == 0 {
        return Err(not_a_console_error());
    }
    SAVED_HANDLE.store(handle as usize, Ordering::SeqCst);
    SAVED_MODE.store(original, Ordering::SeqCst);
    ARMED.store(true, Ordering::SeqCst);
    // SAFETY: `restore_on_ctrl` is a `'static` function with the
    // HandlerRoutine signature.
    unsafe { SetConsoleCtrlHandler(Some(restore_on_ctrl), 1) };
    let restore = RestoreMode { handle, original };
    // SAFETY: as above; only the echo bit changes (line input stays on).
    if unsafe { SetConsoleMode(handle, original & !ENABLE_ECHO_INPUT) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let result = read_one_line(&mut stdin.lock());
    drop(restore);
    result
}

/// Real entry point used by `cmd_auth_token`: reads the token from stdin
/// (piped) or from a hidden prompt (terminal).
pub fn read_token_live() -> Result<String, String> {
    let stdin = io::stdin();
    let is_terminal = stdin.is_terminal();
    resolve_token(
        is_terminal,
        || read_one_line(&mut stdin.lock()),
        || {
            eprint!("Personal Access Token: ");
            io::stderr().flush().ok();
            let line = read_line_hidden(&stdin);
            // Echo was off, so the user's Enter didn't move the cursor.
            eprintln!();
            line
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &'static str) -> impl FnOnce() -> io::Result<Option<String>> {
        move || Ok(Some(s.to_string()))
    }

    fn unused() -> impl FnOnce() -> io::Result<Option<String>> {
        || panic!("this reader must not be used")
    }

    #[test]
    fn piped_stdin_is_read_when_not_a_terminal() {
        let result = resolve_token(false, line("scn_pat_piped\n"), unused());
        assert_eq!(result, Ok("scn_pat_piped".to_string()));
    }

    #[test]
    fn hidden_prompt_is_used_when_stdin_is_a_terminal() {
        let result = resolve_token(true, unused(), line("scn_pat_typed\n"));
        assert_eq!(result, Ok("scn_pat_typed".to_string()));
    }

    #[test]
    fn surrounding_whitespace_and_cr_are_trimmed() {
        let result = resolve_token(false, line("  scn_pat_padded \r\n"), unused());
        assert_eq!(result, Ok("scn_pat_padded".to_string()));
    }

    #[test]
    fn empty_input_is_an_error() {
        let err = resolve_token(true, unused(), line("   \n")).expect_err("empty must fail");
        assert!(err.contains("scenery auth token < pat.txt"), "{err}");
    }

    #[test]
    fn eof_is_an_error() {
        let err = resolve_token(false, || Ok(None), unused()).expect_err("EOF must fail");
        assert!(err.contains("no Personal Access Token"), "{err}");
    }

    #[test]
    fn a_terminal_that_cannot_hide_typing_says_to_pipe_the_token_in() {
        let err =
            resolve_token(true, unused(), || Err(not_a_console_error())).expect_err("must fail");
        assert!(err.contains("cannot hide what you type"), "{err}");
        assert!(err.contains("`scenery auth token < pat.txt`"), "{err}");
    }

    #[test]
    fn read_failure_is_an_error() {
        let err = resolve_token(false, || Err(io::Error::other("boom")), unused())
            .expect_err("read error must fail");
        assert!(err.contains("boom"), "{err}");
    }
}
