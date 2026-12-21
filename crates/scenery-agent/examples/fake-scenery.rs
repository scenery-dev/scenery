//! A stand-in for the `scenery` executable, used by the runner client's
//! tests and for hand checks of the tray.
//!
//! It reads the directory named by `FAKE_SCENERY_DIR` and then:
//!
//! 1. appends three lines to `<dir>/calls.log`, tab-separated:
//!    `args\t<arg 1>\t<arg 2>...`, `env\tSCN_PAIR_CODE=<value>` (the
//!    value is empty when the variable is not set) and `pid\t<process id>`;
//! 2. prints `<dir>/<first-arg>.json` to stdout if that file exists (so
//!    `status --json` prints `status.json` and `doctor --json` prints
//!    `doctor.json`; every `auth ...` call shares `auth.json`);
//! 3. prints `<dir>/<first-arg>.stderr` to stderr if that file exists;
//! 4. if `FAKE_SCENERY_SPAWN` is set, starts a copy of itself that sleeps
//!    that many milliseconds while holding this process's stdout and
//!    stderr open, and does not wait for it (with `FAKE_SCENERY_DIR` set,
//!    it appends `spawned\t<its process id>` to `calls.log`);
//! 5. sleeps `FAKE_SCENERY_SLEEP_MS` milliseconds if set (only when the
//!    first argument is `FAKE_SCENERY_SLEEP_FOR`, if that is set too: so
//!    `auth` calls can be slow while `status` still answers at once);
//! 6. exits with `FAKE_SCENERY_EXIT` (default 0).
//!
//! Without `FAKE_SCENERY_DIR` it skips steps 1 to 3.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::Duration;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(dir) = std::env::var_os("FAKE_SCENERY_DIR") {
        let dir = PathBuf::from(dir);
        log_call(&dir, &args);
        let first = args.first().map(String::as_str).unwrap_or("none");
        copy_file_to(&dir.join(format!("{first}.json")), &mut std::io::stdout());
        copy_file_to(&dir.join(format!("{first}.stderr")), &mut std::io::stderr());
    }
    if let Some(ms) = env_number("FAKE_SCENERY_SPAWN") {
        if let (Some(pid), Some(dir)) = (spawn_holder(ms), std::env::var_os("FAKE_SCENERY_DIR")) {
            append(&PathBuf::from(dir), &format!("spawned\t{pid}\n"));
        }
    }
    let sleep_here = match std::env::var("FAKE_SCENERY_SLEEP_FOR") {
        Ok(only) => args.first().map(String::as_str) == Some(only.as_str()),
        Err(_) => true,
    };
    if let (true, Some(ms)) = (sleep_here, env_number("FAKE_SCENERY_SLEEP_MS")) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    let code = env_number("FAKE_SCENERY_EXIT").unwrap_or(0);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn env_number(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

fn log_call(dir: &std::path::Path, args: &[String]) {
    let code = std::env::var("SCN_PAIR_CODE").unwrap_or_default();
    let mut line = String::from("args");
    for arg in args {
        line.push('\t');
        line.push_str(arg);
    }
    line.push_str(&format!(
        "\nenv\tSCN_PAIR_CODE={code}\npid\t{}\n",
        std::process::id()
    ));
    append(dir, &line);
}

fn append(dir: &std::path::Path, text: &str) {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("calls.log"));
    if let Ok(mut file) = file {
        let _ = file.write_all(text.as_bytes());
    }
}

fn copy_file_to<W: Write>(path: &std::path::Path, out: &mut W) {
    if let Ok(bytes) = std::fs::read(path) {
        let _ = out.write_all(&bytes);
        let _ = out.flush();
    }
}

/// Starts a copy of this program that keeps the inherited stdout and
/// stderr open for `ms` milliseconds, like a daemon that did not detach.
fn spawn_holder(ms: u64) -> Option<u32> {
    let me = std::env::current_exe().ok()?;
    let child = Command::new(me)
        .env_remove("FAKE_SCENERY_DIR")
        .env_remove("FAKE_SCENERY_SPAWN")
        .env_remove("FAKE_SCENERY_EXIT")
        .env_remove("FAKE_SCENERY_SLEEP_FOR")
        .env("FAKE_SCENERY_SLEEP_MS", ms.to_string())
        .spawn()
        .ok()?;
    Some(child.id())
}
