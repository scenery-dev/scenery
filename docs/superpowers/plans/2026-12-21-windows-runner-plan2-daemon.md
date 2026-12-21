# Windows Runner, Plan 2 of 5: Daemon Runs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On Windows x64, `scenery daemon run` serves the shim and the CLI over the owner-only named pipe, stops cleanly on request, keeps its state under `%LOCALAPPDATA%\Scenery` behind an owner-only access list, and supports `status`, `doctor`, `daemon restart`, sign-in (Credential Manager) and registry sync.

**Architecture:** The daemon keeps one code path. Windows gets what Unix gets from signals, file modes and `/proc`: a `daemon/stop` request on the local transport, an owner-only access-list helper in `scenery-core`, and Windows process traits that only ever act on the verified pipe server. Uploads that carry local paths and client wiring stay held on Windows (they fail loudly with `WINDOWS_NOT_READY`) until the Files and Clients plans land. There is no supervisor in this plan: the daemon is started by hand, by `daemon restart` and by tests.

**Tech Stack:** Rust 1.99.0 (pinned), tokio 1 (`signal::windows`, named pipes through `scenery-ipc`), `windows-sys` 0.61, `keyring` 3 (`windows-native`), GitHub Actions `windows-latest`, the EC2 build box and the Windows 11 ARM64 VM.

**Spec:** `docs/superpowers/specs/2026-12-06-windows-runner-design.md`, including its Findings section. This plan covers "Order of work" step 3: design section 2 (the daemon side only), section 3 (the state folder location only) and section 4. Plan 1 (`docs/superpowers/plans/2026-12-06-windows-runner-plan1-foundation.md`) is done; its working tree is where this plan starts.

## Order against the other plans

The tray plan (`docs/superpowers/plans/2026-12-21-windows-tray-icon.md`) owns four things this plan uses and does not redo: `win_policy` (registry URL from HKLM/HKCU), `try_open_browser` through `ShellExecuteW`, `status`'s `daemon_running` over the pipe (its Task 1), and the per-user change event set by the daemon (its Task 2). Tray Task 1 must land before this plan's Task 10 (which deletes the Windows arm of `socket_path_in` that `status` still uses) and before Task 12's sign-in walkthrough (the browser must open). Tray Task 2 is independent; if it has landed, Task 12 sees the event set and nothing more. In the other direction, tray Task 7's real-runner walkthrough needs this plan's Tasks 7 and 9 (`daemon run` and `daemon restart --json` on Windows).

When this plan lands, Plans 3 to 5 may assume: `daemon run`, the shim relay, `status`, `doctor`, `daemon restart`, sign-in and registry sync work on Windows; `scenery_core::owner_only::restrict` is the one way to make a file or folder owner-only; `SCENERY_TEST_DATA_DIR` (debug builds) redirects the data dir and the pipe name for tests, but not the home folder (that seam stays the Files plan's); `scenery_core::platform::require_path_masking_ready` holds every upload that carries a local path (Plan 3 removes its calls once masking is golden-tested on Windows); the client wire loop is not started on Windows (Plan 4 starts it); `daemon/stop`, `stop_request::request_stop` and `process_probe::wait_for_exit` exist for the supervisor and the MSI (Plan 5), and Plan 5 replaces this plan's "restart starts a daemon itself" with the supervisor and adds an install kind for the MSI.

## Global Constraints

- Target `x86_64-pc-windows-msvc`, Windows 10 22H2 and Windows 11. Windows 10 is left untested for now (owner, 2026-12-21).
- Static C runtime (`+crt-static`, `.cargo/config.toml`); no VC++ redistributable, no PowerShell module, no .NET, no Developer Mode.
- Windows API calls go through `windows-sys` 0.61 only. No new crate without checking `deny.toml`'s licence allowlist.
- Nothing changes for macOS and Linux users. The full Unix test suite stays green after every task.
- No silent degradation: a Windows path that is not finished returns `scenery_core::platform::WINDOWS_NOT_READY`. Never a `cfg(not(unix))` branch that quietly does less.
- Unix-only tests are gated with `#[cfg(unix)]` and a `// Windows: <reason> (<plan>).` comment, never deleted.
- Pipe name `\\.\pipe\scenery-agent-<SID>`; the pipe DACL is the current user's SID only (Plan 1).
- Owner-only for files and folders on Windows: an explicit, non-inherited (protected) access list granting the current user, SYSTEM and Administrators, nothing else (design section 4). It never relies on the profile folder's defaults.
- State under `%LOCALAPPDATA%\Scenery\`, never Roaming.
- Never terminate a process that has not been verified as this user's Scenery daemon.
- Resource budgets are a release gate: daemon idle under 50 MB and under 0.1% CPU, under 100 MB under load; shim under 8 MB. Measure on a Defender-enabled machine.
- Git: commit and push directly to `main`. Never commit on weekdays 9am to 5pm ET. No Claude co-author trailers. Before each commit: `cargo fmt --all` and `cargo clippy --workspace --locked -- -D warnings`.
- Windows checks run with `scripts/win-check.sh [check|clippy|test|run -- <cmd>]` against `scenery-wintest`, started and stopped with `./devbox.sh start|stop win` in `../scenery-backend`. The box is stopped whenever it is idle.
- Task tracking is the board (`WINDOWS P2` card, component `runner`). No TODO lists in code or docs.

## Review Focus

1. **Claude Code's local MCP HTTP listener is sent `daemon/stop`.** It must not stop the daemon; only the owner-only pipe may. Task 4, `mcp_http_refuses_daemon_stop`.
2. **Another program of the same user already holds the pipe name.** The daemon refuses and says another program holds the name, never "Scenery is already running". Task 7, `squatter_pipe_is_not_called_a_daemon`.
3. **A takeover or restart meets a pid that is not the verified pipe server** (a `ping.exe`, a shim, a reused pid). Nothing is terminated. Task 5, `windows_kill_refuses_a_process_that_is_not_scenery`.
4. **A daemon stopped on request starts again.** It is not reported as an unclean shutdown; a killed one is. Task 7, `stop_request_is_not_an_unclean_shutdown` and `killed_daemon_is_reported_unclean`.
5. **A signed-in Windows daemon has a `C:\Users\<name>\...` path to upload** before Windows masking lands. Nothing leaves the machine. Task 6, `path_uploads_are_held_on_windows`.

---

### Task 1: State under Local, and a test seam for the data dir and pipe

**Files:**
- Modify: `crates/scenery-ipc/src/endpoint.rs`, `crates/scenery-ipc/src/lib.rs`
- Modify: `crates/scenery-core/src/state.rs` (`resolve_root_dir`, doc comment at `:83-93`)
- Test: `crates/scenery-ipc/src/tests.rs`, `crates/scenery-ipc/src/windows_tests.rs`, `crates/scenery-core/src/state.rs` tests

**Interfaces:**
- Produces: `scenery_ipc::test_data_dir_override() -> Option<std::path::PathBuf>`. Debug builds: the value of `SCENERY_TEST_DATA_DIR` when it is set, non-empty and absolute. Release builds compile the read out and return `None`.
- Produces: `Endpoint::for_current_user()` returns `Endpoint::in_data_dir(&override)` when the override is set, else what it returns today; on Windows the default root is `dirs::data_local_dir()/Scenery`.
- Produces (Windows): `Endpoint::in_data_dir(root)` returns `\\.\pipe\scenery-agent-<SID>` when `root` is the default root (compared ASCII case-insensitively, after stripping a `\\?\` prefix and trailing separators), else `\\.\pipe\scenery-agent-<SID>-<h>` with `<h>` the 16 lowercase hex digits of FNV-1a 64 over the lowercased root string. No new dependency.
- Produces: `Endpoint::from_override` also refuses (`InvalidInput`) a pipe name containing `\`, `/`, `..` or NUL after the `\\.\pipe\` prefix.
- Produces: `AppState::resolve_root_dir()` uses the override first; otherwise `dirs::data_local_dir()` on Windows and `dirs::data_dir()` elsewhere (unchanged). No migration from Roaming (no Windows users).

Plan's call: the seam is an environment variable read only by debug builds, like `SCENERY_MARKET_TEST_ORIGIN`. It redirects the data dir and, through it, the pipe name; it does not redirect the home folder. On Linux `in_data_dir` still prefers `XDG_RUNTIME_DIR`, so a Linux test using the seam also removes that variable.

- [ ] **Step 1: Write the failing tests.** Environment tests serialize on the crate's existing env mutex.

```rust
// scenery-ipc windows_tests.rs
#[test] fn default_root_keeps_the_sid_pipe_name() {
    let root = dirs::data_local_dir().unwrap().join("Scenery");
    let ep = Endpoint::in_data_dir(&root).unwrap().to_string();
    assert_eq!(ep, Endpoint::for_current_user().unwrap().to_string());
    assert_eq!(ep, format!(r"\\.\pipe\scenery-agent-{}", current_user_sid_string().unwrap()));
}
#[test] fn other_root_gets_its_own_stable_pipe_name() {
    let (a, b) = (tempdir(), tempdir());
    let ea = Endpoint::in_data_dir(a.path()).unwrap().to_string();
    assert_ne!(ea, Endpoint::in_data_dir(b.path()).unwrap().to_string());
    assert_eq!(ea, Endpoint::in_data_dir(a.path()).unwrap().to_string());
    assert!(ea.starts_with(&format!(r"\\.\pipe\scenery-agent-{}-", current_user_sid_string().unwrap())));
    assert_eq!(ea.rsplit('-').next().unwrap().len(), 16);
}
#[test] fn override_rejects_traversal_and_separators() {
    for bad in [r"\\.\pipe\a\b", r"\\.\pipe\a/b", r"\\.\pipe\..", "\\\\.\\pipe\\a\0b"] {
        assert_eq!(Endpoint::from_override(bad).unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}
// scenery-ipc tests.rs (all platforms, debug build)
#[test] fn test_override_redirects_the_endpoint() {
    let t = tempdir(); let _g = EnvGuard::set("SCENERY_TEST_DATA_DIR", t.path());
    assert_eq!(Endpoint::for_current_user().unwrap(), Endpoint::in_data_dir(t.path()).unwrap());
}
// scenery-core state.rs tests
#[cfg(windows)] #[test] fn default_root_is_local_not_roaming() {
    let root = AppState::resolve_root_dir().unwrap();
    assert_eq!(root.as_std_path(), dirs::data_local_dir().unwrap().join("Scenery"));
    assert_ne!(root.as_std_path(), dirs::data_dir().unwrap().join("Scenery"));
}
#[test] fn test_override_redirects_the_root() {
    let t = tempdir(); let _g = EnvGuard::set("SCENERY_TEST_DATA_DIR", t.path());
    assert_eq!(AppState::resolve_root_dir().unwrap().as_std_path(), t.path());
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-ipc -p scenery-core test_override` on macOS, and `scripts/win-check.sh run -- cargo test -p scenery-ipc -p scenery-core --lib -- --test-threads=1`. Expected: FAIL (`test_data_dir_override` not found; Roaming root; one pipe name for every root).
- [ ] **Step 3: Implement** the four items in Interfaces. Update the `resolve_root_dir` doc comment (Windows: `%LOCALAPPDATA%`).
- [ ] **Step 4: Run to verify they pass.** Same two commands. Expected: PASS; the existing `scenery-ipc` suite (18 + 1 on Windows) still passes.
- [ ] **Step 5: Commit.** `windows: state under LOCALAPPDATA; debug-only data dir seam names its own pipe`

---

### Task 2: Owner-only files and folders on Windows

**Files:**
- Create: `crates/scenery-core/src/owner_only.rs`, `crates/scenery-core/src/owner_only_tests.rs`
- Modify: `crates/scenery-core/Cargo.toml` (`windows-sys = "0.61"` under `cfg(windows)`, features `Win32_Foundation`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_Storage_FileSystem`, `Win32_System_Threading`, `Win32_System_RemoteDesktop`), `src/lib.rs`
- Modify: `crates/scenery-core/src/state.rs` (`restrict_to_owner`, both arms), `secret_file.rs` (`ensure_private_dir`, both arms), `atomic_file.rs` (Windows `mode_for` and `write_new`), `restore_journal.rs:524-529`
- Modify: `crates/scenery-cli/src/doctor.rs` (`config_file_is_group_or_world_readable`, both arms)
- Test: `owner_only_tests.rs`, `state.rs` tests, `secret_file.rs` tests, `crates/scenery-cli/src/doctor_tests.rs`

**Interfaces:**
- Produces:

```rust
pub enum Protect { Dir, File }
/// Unix: chmod 0700 (Dir) / 0600 (File), as today.
/// Windows: replace the DACL with a protected one granting full control to the
/// current user, SYSTEM (S-1-5-18) and Administrators (S-1-5-32-544); for Dir the
/// entries are object- and container-inherit, so existing and new children get them.
pub fn restrict(path: &std::path::Path, what: Protect) -> std::io::Result<()>;
/// Unix: mode & 0o077 != 0. Windows: an allow entry grants read or write data
/// (or generic read, write or all) to any SID other than those three.
pub fn readable_by_others(path: &std::path::Path) -> std::io::Result<bool>;
```

- Consumes: `scenery_ipc::windows_security::current_user_sid_string()`.

Plan's call: Plan 1 left `windows_security::owner_only_security_attributes()` for reuse, but it grants only the user's SID (right for the pipe, not for files per section 4), and std cannot pass security attributes at file creation. So files use this separate helper: `ConvertStringSecurityDescriptorToSecurityDescriptorW` from SDDL (`D:P(A;OICI;FA;;;<SID>)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)` for a folder, the same without `OICI` for a file), then `SetNamedSecurityInfoW(SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION)` on the `\\?\`-prefixed absolute path. The owner is left as it is. The doctor check for `~/.claude.json` gets the Windows meaning in `readable_by_others`.

Where it is applied: `restrict_to_owner` (state folder as Dir, `state.db` as File; failure logged, not fatal, as on Unix); `ensure_private_dir` (secrets folder as Dir; failure returned, as on Unix); `atomic_file::write_new` on Windows restricts the temp file as File before writing whenever the requested mode has no group or other bits (so a new secret, crash record or new client config never exists readable); Windows `mode_for` returns the requested mode only when the target does not exist, like Unix; the restore journal's temp file as File before the rename.

- [ ] **Step 1: Write the failing tests** (Windows only unless stated). A `#[cfg(test)] fn dacl_of(path) -> (bool /*protected*/, Vec<(String /*sid*/, u32 /*mask*/, u8 /*flags*/)>)` helper reads the DACL back with `GetNamedSecurityInfoW`.

```rust
#[test] fn dir_gets_exactly_user_system_admins_protected() {
    let t = tempdir(); restrict(t.path(), Protect::Dir).unwrap();
    let (protected, aces) = dacl_of(t.path());
    assert!(protected);
    let sids: BTreeSet<_> = aces.iter().map(|a| a.0.clone()).collect();
    assert_eq!(sids, BTreeSet::from([user_sid(), "S-1-5-18".into(), "S-1-5-32-544".into()]));
}
#[test] fn file_in_restricted_dir_inherits_the_three_entries() { /* create file after restrict; same SID set */ }
#[test] fn restrict_tightens_a_dir_that_granted_users() { /* pre-grant BU read via SDDL; after restrict no S-1-5-32-545 */ }
#[test] fn readable_by_others_sees_a_users_grant() { /* grant BU read on a file -> Ok(true) */ }
#[test] fn readable_by_others_false_after_restrict() { /* -> Ok(false) */ }
// state.rs (Windows)
#[test] fn bootstrap_in_restricts_root_and_state_db() { /* bootstrap_in(tmp); readable_by_others(root) and (state.db) both Ok(false) */ }
// secret_file.rs (Windows)
#[test] fn secret_file_is_owner_only_on_windows() { /* write; dir and file readable_by_others == Ok(false) */ }
// doctor_tests.rs (Windows)
#[test] fn claude_json_open_to_users_is_reported() { /* file granted BU read: config_file_is_group_or_world_readable == Some(true) */ }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core owner_only bootstrap_in_restricts secret_file_is_owner_only -- --test-threads=1`. Expected: FAIL to compile (`owner_only` not found).
- [ ] **Step 3: Implement** `owner_only.rs` and the five call sites. Every `unsafe` block has a `// SAFETY:` comment; every Win32 allocation is freed by a `LocalFree` guard. On Unix the call sites keep their current modes and error handling, now through `restrict`.
- [ ] **Step 4: Run to verify they pass.** Same command, then `scripts/win-check.sh test` and on macOS `cargo test -p scenery-core -p scenery-cli --lib -- --test-threads=1`. Expected: PASS; `secret_file::dir_is_0700_and_file_is_0600_even_when_the_dir_was_wider` unchanged on Unix.
- [ ] **Step 5: Commit.** `windows: owner-only access lists for state, secrets and journal`

---

### Task 3: Sign-in tokens in Credential Manager, hidden token entry

**Files:**
- Modify: `crates/scenery-core/src/auth.rs` (`SystemKeychain::read` and `write`, the `not(target_os = "macos")` arms at `:1081-1092` and `:1095-1106`)
- Modify: `crates/scenery-cli/src/token_input.rs` (`read_line_hidden`: the `cfg(not(unix))` arm becomes `cfg(windows)`), `crates/scenery-cli/Cargo.toml` (`windows-sys = "0.61"` under `cfg(windows)`, features `Win32_Foundation`, `Win32_System_Console`)
- Create: `crates/scenery-core/tests/windows_credential_manager.rs`

**Interfaces:**
- Produces: on Windows the token blob is stored with `keyring::Entry::set_secret(blob.as_bytes())` and read with `get_secret()` decoded as UTF-8 (a non-UTF-8 value reads as `KeychainRead::NotFound`, as a non-JSON one already does).
- Produces (Windows): `read_line_hidden` clears `ENABLE_ECHO_INPUT` on the console input handle (`GetStdHandle(STD_INPUT_HANDLE)`, `GetConsoleMode`/`SetConsoleMode`), reads one line, and restores the original mode on every path, as the termios arm does (design section 4: token entry hides typing).

Plan's call: `set_password` stores UTF-16, which caps the blob at 1280 characters (`CRED_MAX_CREDENTIAL_BLOB_SIZE` 2560 bytes, keyring 3.6.3 `windows.rs:224`); two JWTs plus JSON can pass that. `set_secret` stores the UTF-8 bytes, so the cap is 2560 characters. A blob still over it gets `TooLong`, which `write_failure_from_read` already maps to `Unavailable`, so the token goes to the owner-only secrets folder (Task 2); the write logs at `warn` "sign-in too large for Credential Manager; stored in the owner-only secrets folder". No existing Windows entries need reading the old way (no users).

- [ ] **Step 1: Write the failing test** `tests/windows_credential_manager.rs` (`#![cfg(windows)]`, `#[ignore]`: it uses the real Credential Manager, so it runs on the VM in an interactive session only):

```rust
#[test] #[ignore] fn credential_manager_round_trips_a_2000_byte_sign_in() {
    let root = tempdir(); let state = AppState::bootstrap_in(utf8(root.path())).unwrap();
    let url = "https://cm-test.scenery.invalid";
    let access = "a".repeat(1200); let refresh = "r".repeat(700);
    save_tokens(&state, url, &tokens(&access, &refresh)).unwrap();
    assert!(!secret_file_holds_tokens(root.path()), "must be in Credential Manager, not the file");
    assert_eq!(load_tokens(&state, url).unwrap().unwrap().access_token, access);
    clear_tokens(&state, url).unwrap();
    assert!(load_tokens(&state, url).unwrap().is_none());
}
```

Use the crate's real token-save API (`scenery_core::auth::save_tokens` / `load_tokens` / `clear_tokens`) and whatever helper the existing auth tests use to build `StoredTokens`; `secret_file_holds_tokens` lists `<root>/secrets/` for a token file.

- [ ] **Step 2: Build it on the box and run it on the VM.** `scripts/win-check.sh run -- cargo test -p scenery-core --test windows_credential_manager --no-run --locked` prints the test exe path; copy it box to Mac to `scenerywin`. **VM, person at the screen**, in a terminal of the interactive session: `<exe> --ignored`. Expected: FAIL (the blob is over 1280 characters, so today it lands in the secrets file).
- [ ] **Step 3: Implement** the two arms.
- [ ] **Step 4: Rebuild and rerun** as in Step 2. Expected: PASS. Then `cmdkey /list` shows no leftover Scenery entry.
- [ ] **Step 5: Hidden entry by hand (VM, person at the screen).** Run `scenery.exe auth token --registry-url https://dev.scenery.invalid` in a console and type `abc`: nothing is echoed; after Enter the console echoes again. Piped input (`echo abc | scenery.exe auth token ...`) still works (`token_input` tests `piped_stdin_is_read_when_not_a_terminal` pass on Windows under `scripts/win-check.sh test`).
- [ ] **Step 6: Commit.** `windows: tokens in Credential Manager as UTF-8 secrets; token entry hides typing`

---

### Task 4: Graceful stop over the local transport, and Windows console signals

**Files:**
- Create: `crates/scenery-daemon/src/stop_request.rs`
- Modify: `crates/scenery-daemon/src/socket_dispatch.rs` (`DaemonContext`, `run_loop`, `dispatch`), `crates/scenery-daemon/src/lib.rs` (`run_daemon` select loop, `shutdown_signal` Windows arm, every `DaemonContext {` literal), `crates/scenery-daemon/src/mcp_http_tests.rs` and `socket_dispatch_tests.rs` (`make_ctx`)
- Test: `socket_dispatch_tests.rs`, `mcp_http_tests.rs`, `crates/scenery-daemon/src/stop_request.rs` tests

**Interfaces:**
- Produces: `DaemonContext.stop: Arc<tokio::sync::Notify>`.
- Produces: method `daemon/stop` (params `{}`), handled in `run_loop` only, before `dispatch`: it answers `{"stopping": true, "pid": <daemon pid>}`, flushes, then `ctx.stop.notify_one()`. `dispatch` answers `daemon/stop` with `METHOD_NOT_FOUND`, so the MCP HTTP listener (`mcp_http.rs:776` calls `dispatch`) can never stop the daemon.
- Produces: `pub struct StopAck { pub pid: u32 }` and `pub fn stop_request::request_stop(endpoint: &scenery_ipc::Endpoint, timeout: Duration) -> std::io::Result<StopAck>` (blocking; 4-byte big-endian length plus JSON, as `sync_attention::daemon_call`; skips frames without an `id`; a read timeout, `TimedOut` or `WouldBlock`, is returned as `TimedOut`; returns `PermissionDenied` unless `blocking::Stream::server_pid() == Some(ack.pid)`).
- Produces: `run_daemon`'s loop has a `stop.notified()` arm that logs "stop requested over the local transport" and breaks into the existing graceful path (run marker marked graceful, drain, final audit flush).
- Produces (Windows): `shutdown_signal()` creates `tokio::signal::windows::ctrl_c()`, `ctrl_break()` and `ctrl_close()` before returning, each with `.context("failed to register the <name> handler")?`, and the future resolves on the first of them. A registration failure stops `run_daemon` before the accept loop instead of resolving at once (Plan 1 Task 5 minor).

Plan's call (design "Left to the builder"): the stop request is a transport message, not a named event. It needs no new object, inherits the pipe's owner-only DACL and client owner check, and the Unix daemon answers it too (harmless: only the socket's owner reaches it).

- [ ] **Step 1: Write the failing tests.**

```rust
// socket_dispatch_tests.rs, with make_ctx()
#[tokio::test] async fn daemon_stop_acks_with_pid_then_notifies() {
    // serve_connection over an in-memory IpcStream pair (as the file's other tests do);
    // send daemon/stop id 7; response result == {"stopping": true, "pid": std::process::id()};
    // ctx.stop.notified() completes within 1 s.
}
#[tokio::test] async fn dispatch_does_not_know_daemon_stop() {
    let r = dispatch(&make_ctx(), req("daemon/stop")).await;
    assert_eq!(r.error.unwrap().code, METHOD_NOT_FOUND);
}
// mcp_http_tests.rs
#[tokio::test] async fn mcp_http_refuses_daemon_stop() {
    // start_test_listener(ctx); POST {"jsonrpc":"2.0","id":1,"method":"daemon/stop"} with a valid key;
    // body has error code METHOD_NOT_FOUND; tokio::time::timeout(500 ms, ctx.stop.notified()) is Err.
}
// stop_request.rs
#[test] fn request_stop_rejects_an_ack_naming_another_pid() {
    // test IpcListener on a unique endpoint answering {"stopping":true,"pid":1};
    // request_stop(..).unwrap_err().kind() == PermissionDenied
}
#[test] fn request_stop_to_nothing_fails_within_the_timeout() { /* < 1 s with a 500 ms timeout */ }
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-daemon daemon_stop mcp_http_refuses_daemon_stop request_stop`. Expected: FAIL to compile (`stop` field, `stop_request` missing).
- [ ] **Step 3: Implement** the Interfaces items.
- [ ] **Step 4: Run to verify they pass** on macOS, then `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib daemon_stop request_stop -- --test-threads=1`. Expected: PASS on both.
- [ ] **Step 5: Commit.** `daemon: daemon/stop on the local transport only; Windows console signals registered up front`

---

### Task 5: Windows process traits

**Files:**
- Modify: `crates/scenery-daemon/src/process_probe.rs`, `daemon_takeover.rs` (`verify_pid`, `resolve_unique_daemon_run_pid`, `decide_and_signal_takeover`), `daemon_takeover_signal.rs` (`SystemTakeoverIo::still_same_process`), `lib.rs` (`attempt_daemon_takeover`)
- Modify: `crates/scenery-daemon/Cargo.toml` (`windows-sys = "0.61"` under `cfg(windows)`, features `Win32_Foundation`, `Win32_Security`, `Win32_System_Threading`, `Win32_Storage_FileSystem`)
- Test: `crates/scenery-daemon/src/process_probe_tests.rs`, `daemon_takeover_tests.rs` (unchanged, must pass)

**Interfaces:**
- Consumes: `stop_request::request_stop` (Task 4).
- Produces: two `ProcessInspector` methods with defaults, so the test fakes need no change:

```rust
fn is_daemon_run(&self, pid: u32) -> bool { self.argv(pid).is_some_and(|a| daemon_takeover::cmdline_is_daemon_run(&a)) }
/// What must not change between verification and a kill (pid-reuse guard).
fn identity(&self, pid: u32) -> Option<Vec<u8>> { self.argv(pid) }
```

  `verify_pid` and `resolve_unique_daemon_run_pid` use `is_daemon_run`; `decide_and_signal_takeover` and `SystemTakeoverIo` use `identity`.
- Produces (Windows `SystemProcessOps`): `same_uid_alive` (`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`: `ERROR_INVALID_PARAMETER` is `None`, `ERROR_ACCESS_DENIED` is `Some(false)`, an exit code other than `STILL_ACTIVE` is `None`, else the token user SID compared with the current user's); `argv` `None`; `exe_replaced_or_deleted` `None`; `all_pids` empty; `is_daemon_run` true when the image file name (`QueryFullProcessImageNameW`) is `scenery.exe`, ASCII case-insensitive; `identity` the image path's UTF-16 bytes followed by the 8-byte creation `FILETIME` (`GetProcessTimes`).
- Produces (Windows): `pub struct PipeStopKiller { pub endpoint: scenery_ipc::Endpoint }` implementing `ProcessKiller`: `terminate(pid)` sends `request_stop(&endpoint, 2 s)` and fails with `PermissionDenied` unless the ack names `pid`; `kill(pid)` opens the process with `PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION`, re-checks on that handle that the token user is the current user and the image is `scenery.exe`, and only then calls `TerminateProcess(handle, 1)`; otherwise `PermissionDenied`. The `SystemProcessOps` `ProcessKiller` impl on Windows is deleted (no more `not_ready`).
- Produces: `pub fn process_probe::wait_for_exit(pid: u32, timeout: Duration) -> bool` (Windows: `OpenProcess(SYNCHRONIZE)` and `WaitForSingleObject`; a pid that cannot be opened has exited. Unix: poll `same_uid_alive` every 100 ms until `None`).
- Produces (Windows): `attempt_daemon_takeover` only considers `socket_peer.pid` (the pipe server); the lock-only arm yields `None`; the killer is `PipeStopKiller { endpoint }`.

Plan's call (design: how the daemon is verified): on Windows a process is this user's daemon only when it is the server of this user's pipe (`GetNamedPipeServerProcessId`, a pipe the client already checked is owned by this user), runs as this user and runs `scenery.exe`. The command line is not read. `exe_replaced_or_deleted` stays `None`, because a renamed-aside image (Plan 5's upgrade) cannot be told from a normal one yet, so only the "older version" rule can justify a takeover.

- [ ] **Step 1: Write the failing tests.** A `#[cfg(windows)] fn spawn_dummy_child()` starts `ping.exe -n 60 127.0.0.1` with null stdio; the Windows twins of the gated tests end the child with `child.kill()`.

```rust
#[test] fn same_uid_alive_true_for_our_own_child() { /* Windows twin: Some(true) */ }
#[test] fn same_uid_alive_none_after_process_exits_and_is_reaped() { /* kill + wait, then None */ }
#[cfg(windows)] #[test] fn is_daemon_run_false_for_a_non_scenery_image() { assert!(!SystemProcessOps.is_daemon_run(ping_pid)); }
#[cfg(windows)] #[test] fn identity_is_stable_and_none_after_exit() { /* two reads equal; after kill+wait None */ }
#[cfg(windows)] #[test] fn windows_kill_refuses_a_process_that_is_not_scenery() {
    let mut c = spawn_dummy_child(); let k = PipeStopKiller { endpoint: unique_endpoint() };
    assert_eq!(k.kill(c.id()).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(SystemProcessOps.same_uid_alive(c.id()), Some(true));
    let _ = c.kill();
}
#[cfg(windows)] #[test] fn pipe_stop_killer_refuses_when_the_pipe_server_is_another_pid() {
    // this test process serves unique_endpoint() and acks with its own pid;
    // k.terminate(ping_pid) is Err(PermissionDenied) and ping is still alive
}
#[test] fn wait_for_exit_sees_a_child_exit() { /* true within 2 s after kill; false for a live child at 200 ms */ }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib process_probe -- --test-threads=1`. Expected: FAIL (`PipeStopKiller`, `is_daemon_run`, `wait_for_exit` missing).
- [ ] **Step 3: Implement.** Replace the six `(Daemon plan)` gates in `process_probe_tests.rs` with the Windows twins; the Unix bodies stay as they are.
- [ ] **Step 4: Run to verify they pass.** Same command, and on macOS `cargo test -p scenery-daemon --lib process_probe daemon_takeover`. Expected: PASS; `daemon_takeover_tests` and `daemon_takeover_signal_tests` unchanged.
- [ ] **Step 5: Commit.** `windows: process traits that act only on the verified pipe server`

---

### Task 6: Refusals and holds

**Files:**
- Modify: `crates/scenery-core/src/platform.rs`, `crates/scenery-core/src/registry.rs` (`upload_audit_batch`, `upload_crash_reports`, `auto_manage`, `register_skill`, `upload_local_version`), `crates/scenery-daemon/src/managed_paths/discoveries.rs` (`run_once_with`, before the POST near `:1194`), `crates/scenery-daemon/src/lib.rs` (wire loop near `:913`), `crates/scenery-cli/src/main.rs` (the early check at `:857-862`; `scan` entry), `crates/scenery-cli/src/inventory.rs` (`real_euid`)
- Test: `crates/scenery-core/src/platform.rs` tests, `crates/scenery-core/src/registry.rs` tests

**Interfaces:**
- Produces:

```rust
/// Pure rule, testable everywhere. SYSTEM is always refused; session 0 unless allowed.
pub fn refusal_for(is_system: bool, session_id: u32, allow_session_0: bool) -> Option<&'static str>;
/// Windows: refusal_for(token user is S-1-5-18, ProcessIdToSessionId(current), env SCENERY_ALLOW_SESSION_0 == "1"). Unix: None.
pub fn service_context_refusal() -> Option<&'static str>;
/// Windows: the token user is S-1-5-18. Unix: false.
pub fn is_system_account() -> bool;
/// Err(anyhow!(WINDOWS_NOT_READY)) on Windows until the Files plan's masking lands; Ok elsewhere.
pub fn require_path_masking_ready(what: &str) -> anyhow::Result<()>;
pub const RUNS_AS_SYSTEM: &str = "Scenery runs as the signed-in user, not as SYSTEM. Start it from that user's session.";
pub const IN_SESSION_0: &str = "Scenery needs a signed-in desktop session and does not run in session 0 (a service or an SSH login). Start it from the user's desktop.";
```

- Produces: `main` refuses `daemon run` with `service_context_refusal()` (exit 1, `scenery: error: <text>`, before the log folder exists), in front of the existing `require_unix_for_now` (removed in Task 7). On Windows `inventory::real_euid()` returns 0 for SYSTEM, so every existing "run as root" refusal also refuses SYSTEM.
- Produces: `require_path_masking_ready` is the first line of the five `RegistryClient` methods and of the discoveries POST; the data stays queued (audit rows keep `uploaded = 0`, crash records stay pending, discoveries are retried next tick). `scenery scan` on Windows refuses with `require_unix_for_now("scan")` (runnerless scan is a design non-goal).
- Produces: on Windows the wire loop is not spawned; `run_daemon` logs once at `warn` `"{WINDOWS_NOT_READY}: AI-client wiring (Clients plan)"`.

Plan's calls: (1) refusing SYSTEM has no escape; running elevated as the same user is allowed. (2) `SCENERY_ALLOW_SESSION_0=1` is honoured in every build and logged at `warn`, because the EC2 box only offers session 0 (no auto-logon yet) and the release build must run there for the budget measurement. (3) Uploads carrying local paths are held: `mcp_args::mask_path` handles only `/` paths and home matching is case-sensitive (design section 7), so a signed-in Windows daemon would otherwise send usernames (an anti-goal).

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn system_is_refused_even_with_opt_in() { assert_eq!(refusal_for(true, 1, true), Some(RUNS_AS_SYSTEM)); }
#[test] fn session_0_is_refused_without_opt_in() { assert_eq!(refusal_for(false, 0, false), Some(IN_SESSION_0)); }
#[test] fn session_0_is_allowed_with_opt_in() { assert_eq!(refusal_for(false, 0, true), None); }
#[test] fn desktop_session_is_allowed() { assert_eq!(refusal_for(false, 2, false), None); }
// registry.rs tests, Windows
#[cfg(windows)] #[test] fn path_uploads_are_held_on_windows() {
    let mut server = mockito::Server::new(); let m = server.mock("POST", mockito::Matcher::Any).expect(0).create();
    let client = client_for(&server.url());
    let err = client.upload_audit_batch(&[event_with_path(r"C:\Users\alice\x")]).unwrap_err();
    assert!(err.to_string().contains(WINDOWS_NOT_READY));
    assert!(client.upload_crash_reports(&[record()]).is_err());
    m.assert();
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core refusal_for`, `scripts/win-check.sh run -- cargo test -p scenery-core --lib path_uploads_are_held -- --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** (session id from `ProcessIdToSessionId(GetCurrentProcessId())`).
- [ ] **Step 4: Run to verify they pass.** Same commands, plus `cargo test -p scenery-core --lib` on macOS (uploads unchanged on Unix). Expected: PASS.
- [ ] **Step 5: Commit.** `windows: refuse SYSTEM and session 0; hold path-carrying uploads and client wiring`

---

### Task 7: `daemon run` on Windows

**Files:**
- Modify: `crates/scenery-daemon/src/lib.rs` (`run_daemon`; delete the Windows `endpoint_socket_path`, `acquire_socket`, `spawn_socket_watch`, `spawn_binary_watch` and `exit_binary_replaced` stubs; gate their call sites, `binary_replaced` and the socket-file cleanup with `#[cfg(unix)]`), `crates/scenery-daemon/src/instance_lock.rs` (message), `crates/scenery-cli/src/main.rs` (`cmd_daemon_run`, the early check)
- Modify: `crates/scenery-cli/tests/windows_not_ready.rs` (drop the `daemon run --foreground` case)
- Create: `crates/scenery-cli/tests/windows_daemon.rs`

**Interfaces:**
- Consumes: Tasks 1, 4, 5, 6.
- Produces (Windows): `async fn bind_pipe(endpoint: &Endpoint) -> Result<IpcListener>` in `lib.rs`. On `AddrInUse` it probes with `blocking::Stream::connect(endpoint, 500 ms)` and fails with one of three messages: server pid `N` whose `is_daemon_run` is true: "Scenery is already running for this user (pid N). To restart it, run `scenery daemon restart`."; any other server pid: "Another program (pid N) holds Scenery's pipe name {endpoint}, so Scenery did not start. Close that program and try again."; `PermissionDenied` (foreign owner): "A pipe named {endpoint} exists but belongs to another account, so Scenery did not start."
- Produces: `run_daemon` and `cmd_daemon_run` no longer call `require_unix_for_now`; Windows logs `info!(pipe = %endpoint, "listening on named pipe")`.
- Produces (Windows): the instance-lock error names `tasklist /fi "imagename eq scenery.exe"` instead of `pgrep`.
- Produces: `tests/windows_daemon.rs` (`#![cfg(windows)]`) with `struct Harness { root: TempDir, .. }` whose `fn command(&self, args: &[&str]) -> Command` runs `env!("CARGO_BIN_EXE_scenery")` with `SCENERY_TEST_DATA_DIR=<root>`, `SCENERY_ALLOW_SESSION_0=1`, `SCENERY_DISABLE_KEYCHAIN=1`, `SCENERY_NO_NOTIFY=1`, `SCENERY_DISABLE_FILESYSTEM_RECONCILER=1`, `SCENERY_REGISTRY_URL=http://127.0.0.1:9`; `fn start_daemon(&self) -> Child` (waits up to 10 s for `Endpoint::in_data_dir(root)` to answer); `fn endpoint(&self) -> Endpoint`; `fn stop(&self, child: &mut Child)` (`request_stop`, then waits up to 10 s for the exit, killing the child only if it is still there). Tasks 8 to 10 add tests to this file.

- [ ] **Step 1: Write the failing tests** in `windows_daemon.rs`:

```rust
#[test] fn daemon_answers_on_its_pipe() {
    let h = Harness::new(); let mut d = h.start_daemon();
    let s = blocking::Stream::connect(&h.endpoint(), Duration::from_secs(1)).unwrap();
    assert_eq!(s.server_pid(), Some(d.id())); h.stop(&mut d);
}
#[test] fn second_daemon_says_already_running() {
    // second `daemon run --foreground` exits != 0 within 10 s; stderr contains "already running";
    // the first still answers.
}
#[test] fn squatter_pipe_is_not_called_a_daemon() {
    // the test binds IpcListener on h.endpoint() itself (tokio runtime), then starts the daemon:
    // exit != 0; stderr contains "Another program" and not "already running".
}
#[test] fn stop_request_ends_the_daemon_cleanly() {
    // request_stop(&h.endpoint(), 2 s).pid == child pid; child exits with code 0 within 10 s;
    // <root>/<RUN_MARKER location used by scenery_core::crash> does not exist.
}
#[test] fn stop_request_is_not_an_unclean_shutdown() {
    // start, stop by request, start again, stop by request: crash::list_pending(root) is empty.
}
#[test] fn killed_daemon_is_reported_unclean() {
    // start, child.kill() (TerminateProcess), start again: list_pending(root) holds one unclean-shutdown record.
}
#[test] fn refuses_session_0_without_opt_in() {
    // when this test runs in session 0: without SCENERY_ALLOW_SESSION_0 the daemon exits 1 and stderr
    // contains IN_SESSION_0, and <root>/logs was not created; in any other session print why and return.
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon --locked -- --test-threads=1`. Expected: FAIL (the daemon exits with `WINDOWS_NOT_READY`).
- [ ] **Step 3: Implement** the Interfaces items. Assert the run-marker path through `scenery_core::crash` (`RUN_MARKER`, and the folder `mark_run_started` writes it in); do not hard-code another path.
- [ ] **Step 4: Run to verify they pass.** Same command, then `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready`. On macOS: `cargo test -p scenery-daemon --test m0_acceptance --test m1_multi_shim --test m0_daemon_kill -- --test-threads=1` (Unix acquire, socket watch and binary watch unchanged). Expected: PASS everywhere.
- [ ] **Step 5: Commit.** `windows: daemon run serves the named pipe; clear refusal when the name is taken`

---

### Task 8: Shim relay and the CLI's daemon calls on the pipe

**Files:**
- Modify: `crates/scenery-core/src/state.rs` (add `endpoint_in`, delete `AppState::socket_path`), `crates/scenery-cli/src/sync_attention.rs` (`daemon_call`, `now_report`, `:552`), `main.rs` (`daemon_auth_reload`, `finish_auth` `:1357`, logout `:4810`, skill uninstall `:6251`, plugin uninstall `:6313`, the skill-install hint near `:2091`), `local.rs:132`, `sync_choose.rs:588`, `crates/scenery-shim/src/lib.rs` (`daemon_required_error`)
- Test: `crates/scenery-cli/tests/windows_daemon.rs`, `crates/scenery-shim/src/lib_tests.rs`

**Interfaces:**
- Produces: `pub fn scenery_core::state::endpoint_in(root: &camino::Utf8Path) -> std::io::Result<scenery_ipc::Endpoint>` (= `Endpoint::in_data_dir`).
- Produces: `async fn daemon_call(endpoint: &Endpoint, method: &str) -> Option<serde_json::Value>`, `pub(crate) async fn now_report(endpoint: &Endpoint) -> NowReport`, `async fn daemon_auth_reload(endpoint: &Endpoint) -> DaemonReload`. Every caller passes `endpoint_in(root)` (or `state.ipc_endpoint()`); a root with no endpoint reads as "not running".
- Produces (Windows): `daemon_required_error` message "Scenery is not running on this computer. Start it with `scenery daemon restart`. Detail: {reason}"; the Unix text is unchanged. `main.rs:2091`'s "run 'scenery daemon install'" says "run 'scenery daemon restart'" on Windows.

- [ ] **Step 1: Write the failing tests.**

```rust
// windows_daemon.rs
#[test] fn shim_relays_initialize_and_tools_list() {
    // daemon up; spawn `mcp serve` (same env); write initialize id 1 and tools/list id 2 as lines;
    // read two lines within 10 s: ids 1 and 2, no "error"; drop stdin; the shim exits 0 within 5 s.
}
#[test] fn shim_without_daemon_says_how_to_start_it() {
    // no daemon: the initialize response has error.code -32001, message contains
    // "scenery daemon restart" and not "launchctl".
}
#[test] fn sync_now_reaches_the_daemon() { /* `sync now --json`: "started": true, exit 0 */ }
// lib_tests.rs
#[cfg(windows)] #[test] fn daemon_required_error_names_restart_on_windows() { /* -32001, contains "scenery daemon restart" */ }
```

Gate the existing `daemon_required_error_contains_install_hint` with `#[cfg(unix)]` and a `// Windows:` comment naming this twin.

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon shim sync_now -- --test-threads=1`. Expected: FAIL (`sync now` reports not running; Unix wording).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; `cargo test -p scenery-shim -p scenery-cli --lib` on macOS. Expected: PASS. The relay test passing is the check that no caller relies on half-close (Plan 1 Task 6 note).
- [ ] **Step 5: Commit.** `windows: shim and CLI reach the daemon on its pipe`

---

### Task 9: `daemon restart` on Windows

**Files:**
- Modify: `crates/scenery-cli/src/daemon_restart.rs` (`run`), `daemon_restart_tests.rs`
- Test: `daemon_restart_tests.rs`, `crates/scenery-cli/tests/windows_daemon.rs`

**Interfaces:**
- Consumes: `request_stop`, `wait_for_exit`, `SystemProcessOps`, `PipeStopKiller` (Tasks 4, 5).
- Produces (compiled on every platform, used by `run` on Windows):

```rust
pub(crate) enum StopOutcome { NotRunning, Stopped, StopFailed(String) }
pub(crate) struct WindowsRestartEnv<'a> {
    pub is_system: bool,
    pub stop_running: &'a dyn Fn() -> StopOutcome,
    pub start: &'a dyn Fn() -> Result<()>,
    pub wait_running: &'a dyn Fn() -> bool,
}
pub(crate) fn decide_windows(env: &WindowsRestartEnv) -> (i32, RestartReport, Option<String>);
```

  Rules: `is_system`: 2, `failed`, "Run this as the user whose Scenery you want to restart, not as SYSTEM."; `StopFailed`: 1, `failed`, "Scenery could not be stopped, so it was not restarted."; otherwise `start`: an error is 1, `failed`, "Scenery could not be started."; success is 0, `restarted`, `running` from `wait_running` (same two messages as `decide`). `install_kind` is always `null` on Windows in this plan.
- Produces (Windows, real env): `stop_running` = `request_stop(endpoint, 2 s)` (a connect failure is `NotRunning`), then `wait_for_exit(ack.pid, 10 s)`; if it is still alive and `same_uid_alive == Some(true)` and `is_daemon_run`, `PipeStopKiller::kill` and `wait_for_exit(pid, 2 s)`; else `StopFailed`. `start` = `current_exe()` with `daemon run --foreground`, null stdio, creation flags `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`, retried once without `CREATE_BREAKAWAY_FROM_JOB` on `ERROR_ACCESS_DENIED`, not waited for. `wait_running` = connect to the endpoint for up to 10 s.

Plan's call: with no supervisor, restart on Windows also starts a daemon that was not running (what the tray's "restart the runner" needs). Breakaway keeps the new daemon alive when the caller (the tray) runs `restart` inside a kill-on-close job.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn windows_restart_starts_when_nothing_was_running() { /* NotRunning, start Ok, wait true: (0, restarted, running true) */ }
#[test] fn windows_restart_does_not_start_when_stop_failed() { /* StopFailed: code 1, start never called */ }
#[test] fn windows_restart_refuses_system() { /* is_system: code 2, stop never called */ }
#[test] fn windows_restart_reports_not_answering() { /* wait false: code 0, running false, "has not answered yet" */ }
// windows_daemon.rs
#[test] fn restart_replaces_the_daemon() {
    // daemon A up; `daemon restart --json`: exit 0, restarted true, running true;
    // A exits within 10 s; the pipe's server_pid is a new pid; stop it.
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-cli --bin scenery windows_restart`; `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon restart -- --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS; the macOS `daemon_restart_tests` unchanged.
- [ ] **Step 5: Commit.** `windows: daemon restart stops by request and starts a hidden daemon`

---

### Task 10: `doctor` and `status` on Windows, the CLI unit tests, CI

Starts after tray Task 1 has landed (see Order).

**Files:**
- Modify: `crates/scenery-cli/src/doctor.rs` (`collect_hooked`, `probe_daemon_socket`, `probe_oauth_listener_port`, `service_installed_check`, the "this Mac" details), `crates/scenery-core/src/state.rs` (delete the Windows `socket_path_in`; `socket_path_in` becomes `#[cfg(unix)]`), `.github/workflows/ci.yml` (windows job), the `scenery-cli` unit test files the Windows run names
- Test: `crates/scenery-cli/src/doctor_tests.rs`, `crates/scenery-cli/tests/windows_daemon.rs`

**Interfaces:**
- Produces: `probe_daemon_socket(endpoint: &Endpoint) -> String` and `probe_oauth_listener_port(endpoint: &Endpoint) -> String`; the "no socket file means not running" pre-check stays Unix-only (on Windows a metadata call on `\\.\pipe\...` would open a pipe instance). `DoctorReport.socket` shows the pipe name on Windows.
- Produces (Windows): `service_installed` is `warn` with "Scenery is not set to start when you sign in to this computer" (the Package plan replaces it with the `Run` key check).
- Produces: `const THIS_MACHINE: &str` = "this computer" on Windows, "this Mac" elsewhere, used for every "this Mac" in doctor details (Linux and macOS text byte-identical).
- Produces: the Windows CI job also runs `cargo test -p scenery-cli --bin scenery --locked -- --test-threads=1` and `cargo test -p scenery-cli --test windows_daemon --locked -- --test-threads=1`.

The 43 failing `scenery-cli` unit tests (Plan 1 ledger: status, install, doctor, daemon_uninstall, path, market): this task fixes those in `status` and `doctor` whose cause is the endpoint, the data dir or wording. Those caused by agent paths or presence (`install`, `daemon_uninstall`, and any `status`/`doctor` test about install kind) are gated `// Windows: agent files and presence differ on Windows (Package plan).`; separators and links (`path`, `market`) are gated `(Files plan).`.

- [ ] **Step 1: Write the failing tests.**

```rust
// windows_daemon.rs
#[test] fn doctor_sees_the_running_daemon() {
    // `doctor --json`: check daemon_running status "ok", detail "running";
    // check sign_in_helper starts with "running"; no detail contains "Mac".
}
#[test] fn status_sees_the_running_daemon() { /* `status --json`: daemon_running true (tray Task 1's probe) */ }
// doctor_tests.rs
#[cfg(windows)] #[test] fn service_installed_says_not_set_to_start_on_windows() { /* warn, exact text */ }
```

- [ ] **Step 2: Run to verify they fail, and list the CLI unit failures.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon doctor status -- --test-threads=1` (expected FAIL: "not running"), then `scripts/win-check.sh run -- cargo test -p scenery-cli --bin scenery --locked -- --test-threads=1` and record the failing test names in the task report.
- [ ] **Step 3: Implement** the Interfaces items; fix or gate each listed failure by the rule above.
- [ ] **Step 4: Run to verify they pass.** Both commands. Expected: the integration tests pass and the bin tests report 0 failed. On macOS: `cargo test -p scenery-cli --bin scenery`, same pass count as before the task.
- [ ] **Step 5: Push and watch CI.** `git push && gh run watch --exit-status`. Expected: `windows: clippy + test` green with the two new steps.
- [ ] **Step 6: Commit.** `windows: doctor and status read the pipe; CLI unit tests green on Windows`

---

### Task 11: Revoke-sweep fingerprint on Windows, and the last Daemon-plan gates

**Files:**
- Modify: `crates/scenery-daemon/src/sync/revoke_sweep.rs` (`stat_text`, `device_of`, `FINGERPRINT_SEES_REWRITES`, `plan_at`), `revoke_sweep_tests.rs`
- Modify (comments only): `crates/scenery-mcp/src/stdio_process.rs`, `crates/scenery-mcp/src/aggregator_stdio_tests.rs`, `crates/scenery-daemon/src/signed_in_setup_tests.rs`, `crates/scenery-daemon/src/mcp_http_tests.rs:751`

**Interfaces:**
- Produces: `fn stat_text(p: &Path, m: &std::fs::Metadata) -> String`. Windows: open `p` with `CreateFileW` (access 0, share read, write and delete, `OPEN_EXISTING`, `FILE_FLAG_BACKUP_SEMANTICS`, plus `FILE_FLAG_OPEN_REPARSE_POINT` when `m` is a link's own metadata), read `FileBasicInfo` and `FileIdInfo` with `GetFileInformationByHandleEx`, and return `|{attributes:x}|{len}|{last_write}|{change_time}|{volume:x}:{file_id:032x}`; an open failure returns `|unreadable`. Unix unchanged.
- Produces (Windows): `device_of` returns the volume serial number from `FileIdInfo`. `FINGERPRINT_SEES_REWRITES` is removed (true everywhere), with the `"unfingerprintable"` branch of `plan_at`.

This closes the idle-CPU risk Plan 1 found: today every Windows snapshot tears down every revoked entry.

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn rewrite_with_restored_mtime_changes_the_digest() {
    // temp root with skills/x/SKILL.md; d1 = world_digests_with(root, MAX_ENTRIES, MAX_WALK);
    // rewrite the same number of bytes, File::set_modified back to the old mtime;
    // d2 != d1 (ChangeTime moved)
}
#[cfg(windows)] #[test] fn an_untouched_tree_keeps_its_digest() { /* two digests equal */ }
```

  Un-gate `an_unchanged_home_is_swept_once`, `a_failed_teardown_is_due_on_every_pass_until_it_succeeds` and `many_snapshots_over_an_unchanged_home_keep_nothing` for Windows if their bodies only plan and record (`pass`, `finish`, `clean_pass`) and write nothing under the home; any that writes there is re-labelled `(Files plan)` instead.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib revoke_sweep -- --test-threads=1`. Expected: FAIL (`an_unchanged_home_is_swept_once`: second pass `[true, true]`).
- [ ] **Step 3: Implement.** Then re-label the remaining `(Daemon plan)` gates: `stdio_process.rs` and `aggregator_stdio_tests.rs` to `(Clients plan)` (they need a Windows stdio MCP test server and the `.cmd` launcher resolver of design section 8); `signed_in_setup_tests.rs`, `mcp_http_tests.rs:751` and the other `revoke_sweep_tests.rs` gates to `(Files plan)` with the home-folder reason (their fixtures fake `HOME`).
- [ ] **Step 4: Run to verify they pass.** Same command, then `grep -rn "Daemon plan" crates/`. Expected: PASS, and the grep prints nothing. On macOS `cargo test -p scenery-daemon --lib revoke_sweep` unchanged.
- [ ] **Step 5: Commit.** `windows: revoke-sweep fingerprint sees change time and file id`

---

### Task 12: Acceptance, budgets and docs

**Files:**
- Modify: `CLAUDE.md` (runner; "What is NOT in M0 scope" Windows line, and a short "Windows daemon" paragraph: data dir, pipe name, `daemon/stop`, `SCENERY_TEST_DATA_DIR`, `SCENERY_ALLOW_SESSION_0`, the held uploads)

- [ ] **Step 1: Box, no person.** `cd ../scenery-backend && ./devbox.sh start win`, then `scripts/win-check.sh clippy && scripts/win-check.sh test && scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon --test windows_not_ready --locked -- --test-threads=1`. Expected: all exit 0.
- [ ] **Step 2: Box, budgets, no person.** `scripts/win-check.sh run -- cargo build --release --locked`. Over SSH, confirm `(Get-MpComputerStatus).RealTimeProtectionEnabled` is `True`, start `target\release\scenery.exe daemon run --foreground` hidden with `SCENERY_ALLOW_SESSION_0=1`, wait 5 minutes, read `Get-Process -Id <pid>` `WorkingSet64` and `CPU`, wait 10 more minutes, read again. Expected: working set under 50 MB, CPU delta under 0.6 s (0.1% of 600 s). Then 8 concurrent `mcp serve` shims sending `tools/list` for 60 s: daemon peak working set under 100 MB; one shim's working set recorded against the 8 MB budget (the shim is already 10.8 MB on macOS, owner flag from Plan 1). End the daemon with `Stop-Process -Id <pid>` (the clean-stop path is covered by Step 1's tests). Record the numbers in the task report and on the `WINDOWS P2` card. A number over budget stops the plan: it is a release gate.
- [ ] **Step 3: Stop the box.** `./devbox.sh stop win`, then `./devbox.sh status win`. Expected: `stopped`.
- [ ] **Step 4: VM, person at the screen.** Start dev (`./devbox.sh start` in `../scenery-backend`). Copy the release `scenery.exe` from the box (via the Mac) to `C:\Users\Scenery\scenery-test\` on `scenerywin`. In a terminal of the interactive session: `set SCENERY_REGISTRY_URL=https://dev.scenery.dev`, `scenery.exe daemon run --foreground`. In a second terminal: `scenery.exe status --json` (`daemon_running: true`, `sign_in: "none"`), `scenery.exe doctor`, `scenery.exe auth login` (the browser opens; sign in with a dev test user), `status --json` (`sign_in: "ok"`), `cmdkey /list | findstr /i scenery` (one entry), `dir %LOCALAPPDATA%\Scenery\secrets` (no token file), `icacls %LOCALAPPDATA%\Scenery` (only the user, `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators`, `(OI)(CI)(F)`, no `(I)` entries), `scenery.exe sync now --json` (`started: true`); after a minute `status --json` has `last_sync` and `doctor` reports `live_updates` ok; the portal lists the device with platform `windows`; the daemon log (`%LOCALAPPDATA%\Scenery\logs`) shows the held uploads with the `WINDOWS_NOT_READY` text and no upload of a path. Then `scenery.exe daemon restart --json` (`restarted: true, running: true`), Ctrl+C on a foreground daemon exits cleanly, and the next start reports no unclean shutdown. If Claude Code is installed there: `claude mcp add scenery -- C:\Users\Scenery\scenery-test\scenery.exe mcp serve`, and `/mcp` lists Scenery's tools. Stop dev afterwards (`./devbox.sh stop`).
- [ ] **Step 5: Docs and card.** Update `CLAUDE.md` as listed. Move `WINDOWS P2` to Done.
- [ ] **Step 6: Commit.** `docs: Windows daemon runs (plan 2)`

---

## What this plan does not do

- No supervisor, `scenery-agent.exe`, `Run` key, job object, logoff handling, MSI, managed mode, `install_kind` for Windows or Credential Manager cleanup on uninstall (Plan 5 and the tray plan). `daemon install` and `uninstall` still refuse with `WINDOWS_NOT_READY`.
- No client wiring, `mcp setup`, `claude` probe or stdio MCP server launching on Windows (Plan 4); the stdio MCP tests stay gated for it.
- No links or junctions, atomic replace with `ReplaceFileW`, retries on sharing violations, hash or path normalizing, Windows path masking, or a home-folder test seam (Plan 3). Skill delivery on Windows still fails loudly at the active link, and every upload carrying a local path stays held until Plan 3 removes the `require_path_masking_ready` calls.
- No removal of Scenery's Credential Manager entries by `scenery uninstall` (design section 4): uninstall stays refused on Windows until Plan 5, which owns removal.
- No registry URL policy, browser opening, `status`'s pipe probe or change event (the tray plan).
- No migration from `%APPDATA%\Scenery` (no Windows users), no Windows 10 run, and no runnerless scan on Windows.
