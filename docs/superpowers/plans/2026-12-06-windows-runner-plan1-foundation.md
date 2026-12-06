# Windows Runner, Plan 1 of 5: Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The runner workspace compiles, lints and passes its library tests on Windows x64 in CI, with the shim-to-daemon transport behind one crate that has a secure named-pipe backend, and every risky assumption in the design tested on a real machine.

**Architecture:** A new crate, `scenery-ipc`, owns the local transport (Unix socket on Unix, named pipe on Windows) and the single endpoint derivation. Daemon, shim, MCP crate and CLI are moved onto it with no behavior change on Unix. Everything else that is Unix-only is gated so Windows builds; any Windows code path that is not finished yet fails with one explicit error instead of doing less silently.

**Tech Stack:** Rust 1.99.0 (pinned), tokio 1 (`net::windows::named_pipe`), `windows-sys` 0.61 (already in `Cargo.lock`), `libc` on Unix, GitHub Actions `windows-latest`, CloudFormation for the build box.

**Spec:** `docs/superpowers/specs/2026-12-06-windows-runner-design.md`. Read it before any task. This plan covers its "Order of work" steps 1 and 2 and its design sections 1, 11 and 13.

## The five plans

The spec is too large for one plan, and steps 3 to 7 depend on what step 1 finds. Each later plan is written when the one before it lands.

| Plan | Spec steps | Ends with |
|---|---|---|
| **1. Foundation (this file)** | 1, 2 | Windows CI green; `scenery-ipc` on both platforms; findings from every **(verify)** item written into the spec |
| 2. Daemon runs | 3 (spec sections 2, 3 state folder, 4) | On Windows: `daemon run`, shim relay, `status`, `doctor`, sign-in, sync |
| 3. Files | 4 (sections 5, 6, 7; backend masking) | Skills delivered through junctions; hashes and masked paths identical across platforms |
| 4. Clients | 5 (section 8) | Every pilot client wired and restored on Windows; local stdio MCP servers start |
| 5. Package and ship | 6, 7 (sections 9, 10, 11 release, 12, 13) | Signed MSI in the release pipeline, portal and docs updated, acceptance passed, released |

Plans 2, 3 and 4 can run in parallel once Plan 1 lands.

## Global Constraints

- Target is `x86_64-pc-windows-msvc`, Windows 10 22H2 and Windows 11. No Windows on ARM target.
- Nothing changes for macOS and Linux users. The full existing test suite stays green on Unix after every task.
- No silent degradation: a Windows path that is not implemented yet returns the error from Task 5 (`WINDOWS_NOT_READY`). Never add a `cfg(not(unix))` branch that quietly does less.
- No dependency on anything stock Windows does not ship. Binaries link the static C runtime (`+crt-static`).
- Windows API calls go through `windows-sys` 0.61 only. No new Windows helper crates without checking `deny.toml`'s licence allowlist.
- Named pipe name: `\\.\pipe\scenery-agent-<SID>` where `<SID>` is the current user's SID in string form.
- Owner-only on Windows means: the current user's SID only on the pipe DACL.
- Unix-only tests are gated with `#[cfg(unix)]`, never deleted.
- Resource budgets stay binding: daemon idle under 50 MB and under 0.1% CPU, under 100 MB under load. `scenery-ipc` must not add a background thread or timer.
- Git: commit and push directly to `main`. No branches, no PRs. Never commit on weekdays 9am to 5pm ET. No Claude co-author trailers.
- Before each commit: `cargo fmt --all` and `cargo clippy --workspace --locked -- -D warnings`.
- Infrastructure is created with CloudFormation, not ad-hoc CLI calls. No em dashes in AWS resource names or descriptions.
- Task tracking is the GitHub Project board (`gh project item-list 1 --owner scenery-dev`), component `runner`. Do not add TODO lists to code or docs.

## Review Focus

Conditions the spec implies that are most likely to bite, each pinned by a test in the task named:

1. **Another local user creates the pipe name before the daemon does.** A client must refuse to talk to a pipe it does not own. Task 6, `connect_refuses_pipe_owned_by_other_sid`.
2. **A second daemon starts while one is running (Windows).** It must fail with "already running" and never take the name. Task 6, `second_bind_fails_while_first_alive`.
3. **Several shims connect at the same moment (Windows).** A busy pipe must be waited on, not reported as "daemon not running". Task 6, `eight_concurrent_connects_all_succeed`.
4. **A stale socket file left by a crashed daemon (Unix).** After the refactor it is still reclaimed, and a live one is still never stolen. Task 4, the existing `acquire_socket` tests must pass unchanged.
5. **Someone runs an unfinished command on a Windows build from this plan.** It must exit non-zero with the `WINDOWS_NOT_READY` text, not half-work. Task 5, `unfinished_windows_paths_fail_loudly`.

---

### Task 1: Windows build box and board cards

A fast compile-and-test loop on real Windows x64, and the tracking cards.

**Files:**
- Create: `../scenery-backend/infra/windows-testbox.yaml` (CloudFormation)
- Create: `scripts/win-check.sh`
- Modify: `../scenery-backend/devbox.sh` (start, stop, status for the new box; `DEVBOX_SKIP_WIN=1` to leave it out)
- Modify: `../CLAUDE.md` (one row in the Environments table)

**Interfaces:**
- Produces: `scripts/win-check.sh [check|clippy|test|run -- <cmd>]`. It syncs the working tree to the box and runs, in order of argument: `cargo check --workspace --locked`, `cargo clippy --workspace --locked -- -D warnings`, `cargo test --workspace --lib --locked -- --test-threads=1`, or an arbitrary command in the synced tree. Exit code is the remote exit code. Host comes from `SCENERY_WIN_HOST`, default looked up by tag `Name=scenery-wintest`.

- [ ] **Step 1: File the cards.** One card per plan in the table above, titled `WINDOWS P1: Foundation` to `WINDOWS P5: Package and ship`, component `runner`, each body linking the spec. Move P1 to In Progress. Link the three existing Windows cards ("prune link_dir/unlink_dir backups", "Windows paths for all client adapters", "Windows MSI + Intune deployment") from P3, P4 and P5.

- [ ] **Step 2: Write `windows-testbox.yaml`.** One EC2 instance: Windows Server 2025 base AMI (resolve through the public SSM parameter, not a hardcoded AMI id), `t3.large`, 60 GB gp3 encrypted root, same VPC and subnet as dev, tag `Name=scenery-wintest`. A new security group `scenery_wintest`: inbound 22 and 3389 from a `OwnerCidr` parameter only, no `0.0.0.0/0`. User data installs and enables OpenSSH Server with the `vh_home` public key for `Administrator`, sets PowerShell as the default SSH shell, installs Visual Studio Build Tools (C++ workload), Git, CMake, NASM and `rustup` with the toolchain from `rust-toolchain.toml`. Follow the layout of `infra/instance-roles.yaml`.

- [ ] **Step 3: Deploy the stack and confirm.**

Run: `ssh Administrator@<box> "rustc --version; cl 2>&1 | Select-Object -First 1"`
Expected: `rustc 1.99.0` and a Microsoft C/C++ compiler banner.

- [ ] **Step 4: Write `scripts/win-check.sh`.** Model it on `scripts/dev-push.sh`'s remote-build section: copy the tree without `target/` and `.git` to `C:\scenery-build`, keep the remote `target\` between runs, run the requested cargo command over SSH. macOS has no rsync target on Windows by default, so use `tar` piped over `ssh`.

- [ ] **Step 5: Verify the loop.**

Run: `scripts/win-check.sh run -- cargo --version`
Expected: `cargo 1.99.0`, exit 0.

- [ ] **Step 6: Add the box to `devbox.sh` and the root `CLAUDE.md` table.** Kept stopped when idle, like dev and mocks.

- [ ] **Step 7: Commit** (both repos): `infra: Windows test box (scenery-wintest) + win-check loop`.

---

### Task 2: Test the design's assumptions

No product code. Each check produces a written finding. A finding that contradicts the spec stops the plan until the spec is corrected.

**Files:**
- Modify: `docs/superpowers/specs/2026-12-06-windows-runner-design.md` (append a "Findings" section; edit any section a finding contradicts)
- Create (throwaway, not committed): `C:\scenery-spike\` on the box and on the Windows 11 VM

**Interfaces:**
- Produces: the "Findings" section, one entry per check below, each with: what was run, what happened, and "spec holds" or the correction made. Plans 2 to 5 are written from it.

- [ ] **Step 1: Junctions in Rust.** On the box, a scratch `cargo` test that creates a junction with `cmd /c mklink /J`, then asserts on it. Record the actual values of: `fs::symlink_metadata(p).file_type().is_symlink()`, `fs::read_link(p)`, `fs::remove_dir(p)` (must remove the link and leave the target's files), `fs::remove_file(p)` (expected to fail), and `fs::canonicalize(p)`. Also create one whose target is on another local volume and one whose target is a UNC path, and record which succeed.

- [ ] **Step 2: Clients through a junction.** On the Windows 11 VM, as a standard user with Developer Mode off: put a skill in `%USERPROFILE%\.agents\skills\spike-skill\`, junction it from `%USERPROFILE%\.claude\skills\spike-skill`, start Claude Code, and confirm the skill is listed and loads. Repeat for Antigravity at `%USERPROFILE%\.gemini\config\skills\`.

- [ ] **Step 3: Client config locations.** On the same VM install each pilot client (Claude Code, Claude Desktop from both the website installer and the Microsoft Store if offered, Codex, Cursor, Gemini CLI, Antigravity) and record the real path of each MCP config file after adding one server through the client's own UI or CLI. Record how `claude` is on `PATH` (`.exe` or `.cmd`, which folder).

- [ ] **Step 4: Build dependencies.** `scripts/win-check.sh run -- cargo build -p scenery-daemon --locked` will fail on Unix-only code; the question is only whether `aws-lc-sys`, `ring` and `libsqlite3-sys` compile first. Record whether NASM and CMake were needed, and whether `aws-lc-sys`'s prebuilt-assembly feature removes the NASM need.

- [ ] **Step 5: The instance lock.** Read `crates/scenery-daemon/src/instance_lock.rs` and every reader of `daemon.lock`. Record whether anything reads the file's contents while another process holds the lock. On Windows that read fails.

- [ ] **Step 6: Backend tree hash.** In `../scenery-backend/backend`, find where a skill tree hash is computed or compared with the runner's (`hash_version`, `tree_hash`, `versions/local`, `skills/register`). Record the file and function, and whether the backend hashes the executable bit and the relative path string.

- [ ] **Step 7: Per-user MSI.** Build a three-line WiX package that installs one file to `%LOCALAPPDATA%\Programs\SpikeApp` and writes one `HKCU\...\Run` value. On the VM as a standard user: install by double-click (no elevation prompt expected), confirm the Run entry starts at next logon, upgrade to a second version while the installed exe is running after renaming it aside, uninstall. Record WiX's current licence terms for commercial use. Record what Intune's documentation says about per-user MSI install context; a live Intune test needs a tenant and is deferred to Plan 5.

- [ ] **Step 8: Logoff notice.** A scratch GUI-subsystem exe with a hidden top-level window that logs `WM_QUERYENDSESSION` and `WM_ENDSESSION` to a file with timestamps, and spawns a console child in a kill-on-close job. Log off. Record whether both messages arrived, how long the handler was allowed to block, and whether the child was still alive when the handler ran.

- [ ] **Step 9: Write the Findings section and commit.** `docs: Windows design findings from assumption tests`.

---

### Task 3: `scenery-ipc` crate, Unix backend

**Files:**
- Create: `crates/scenery-ipc/Cargo.toml`, `crates/scenery-ipc/src/lib.rs`, `src/endpoint.rs`, `src/unix.rs`, `src/blocking.rs`
- Modify: `Cargo.toml` (workspace member)
- Test: `crates/scenery-ipc/src/tests.rs`

**Interfaces:**
- Produces (the whole public surface; Windows implements the same in Task 6):

```rust
/// Where the daemon listens. Unix: a socket path. Windows: a pipe name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint { /* private */ }

impl Endpoint {
    /// The current user's daemon endpoint.
    /// Linux: $XDG_RUNTIME_DIR/scenery/agent.sock, else <data_dir>/Scenery/agent.sock.
    /// macOS: <data_dir>/Scenery/agent.sock.
    pub fn for_current_user() -> std::io::Result<Endpoint>;
    /// Same rule, for a given data dir (what `socket_path_in(root)` does today).
    pub fn in_data_dir(root: &std::path::Path) -> std::io::Result<Endpoint>;
    /// An explicit endpoint: a socket path on Unix, a full pipe name on Windows.
    pub fn from_override(value: &str) -> std::io::Result<Endpoint>;
    #[cfg(unix)]
    pub fn as_path(&self) -> &std::path::Path;
}
impl std::fmt::Display for Endpoint { /* path or pipe name */ }

pub struct IpcListener { /* private */ }
impl IpcListener {
    /// Bind and restrict to the current user (Unix: mode 0600 on the socket).
    /// Does not remove an existing socket file; the caller decides that.
    pub fn bind(endpoint: &Endpoint) -> std::io::Result<IpcListener>;
    pub async fn accept(&mut self) -> std::io::Result<IpcStream>;
}

/// Implements tokio::io::AsyncRead + AsyncWrite + Unpin + Send.
pub struct IpcStream { /* private */ }
impl IpcStream {
    pub async fn connect(endpoint: &Endpoint) -> std::io::Result<IpcStream>;
    pub fn into_split(self) -> (IpcReadHalf, IpcWriteHalf);
}

pub mod blocking {
    /// Implements std::io::Read + Write.
    pub struct Stream { /* private */ }
    impl Stream {
        pub fn connect(endpoint: &super::Endpoint, timeout: std::time::Duration) -> std::io::Result<Stream>;
        pub fn set_timeouts(&self, read: Option<std::time::Duration>, write: Option<std::time::Duration>) -> std::io::Result<()>;
        /// Kernel-reported pid of the process serving this endpoint.
        pub fn server_pid(&self) -> Option<u32>;
        /// Kernel-reported uid of the peer. Always None on Windows.
        pub fn server_uid(&self) -> Option<u32>;
    }
}
```

- Dependencies allowed: `tokio` (features `net`, `io-util`, `time`), `dirs`, and `libc` under `cfg(unix)`. No `scenery-core`, no `camino`: the shim links this crate and must stay small.

- [ ] **Step 1: Write the failing tests** in `src/tests.rs` (all `#[cfg(unix)]` for now):

```rust
#[test] fn in_data_dir_uses_agent_sock() {
    // With XDG_RUNTIME_DIR unset: <root>/agent.sock
    let ep = Endpoint::in_data_dir(Path::new("/tmp/x/Scenery")).unwrap();
    assert_eq!(ep.as_path(), Path::new("/tmp/x/Scenery/agent.sock"));
}
#[cfg(target_os = "linux")]
#[test] fn linux_prefers_xdg_runtime_dir() {
    // With XDG_RUNTIME_DIR=/run/user/1000: /run/user/1000/scenery/agent.sock
}
#[tokio::test] async fn bind_sets_mode_0600() {
    // bind in a tempdir; metadata(path).permissions().mode() & 0o777 == 0o600
}
#[tokio::test] async fn accept_connect_round_trip() {
    // client writes b"ping", server reads it, server writes b"pong", client reads it
}
#[tokio::test] async fn into_split_halves_work_independently() { /* read on one task, write on another */ }
#[test] fn blocking_connect_reports_server_pid() {
    // server bound in this process; Stream::connect(..).server_pid() == Some(std::process::id())
}
#[test] fn blocking_connect_to_nothing_is_an_error_within_timeout() {
    // connect to a path with no listener returns Err in under 1 s
}
#[test] fn bind_does_not_remove_existing_file() {
    // create a plain file at the path; bind returns Err; the file still exists
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-ipc`. Expected: does not compile, the types are not defined.

- [ ] **Step 3: Implement the Unix backend.** `IpcStream` wraps `tokio::net::UnixStream`; `server_pid`/`server_uid` take over the `SO_PEERCRED` (Linux) and `LOCAL_PEERPID` + `getpeereid` (macOS) code from `crates/scenery-daemon/src/peer_handshake.rs:49-103`, moved, not copied. Environment-variable tests must serialize on a mutex, as existing tests in `scenery-core` do.

- [ ] **Step 4: Run to verify they pass.** `cargo test -p scenery-ipc`. Expected: all pass on macOS; run on spaceghost or CI for the Linux-only test.

- [ ] **Step 5: Commit.** `ipc: scenery-ipc crate with Unix socket backend`.

---

### Task 4: Move every caller onto `scenery-ipc`

No behavior change on Unix. After this task no file outside `crates/scenery-ipc` names `UnixStream` or `UnixListener` in non-test code.

**Files:**
- Modify: `crates/scenery-daemon/src/lib.rs` (`:106-110`, `:826-840`, `:909`, `:1249-1300`, `:1417-1500`), `socket_dispatch.rs:55,132-160`, `peer_handshake.rs`, `socket_watch.rs`
- Modify: `crates/scenery-mcp/src/backend.rs:44-51,373-412` (`SocketBackend` loses its `#[cfg(unix)]`)
- Modify: `crates/scenery-shim/src/lib.rs:66-87,98,145-150,235-245,363` (delete `daemon_socket_path`; delete the not-unix "relay not supported" stub)
- Modify: `crates/scenery-core/src/state.rs:236-258` (`socket_path_in` delegates to `Endpoint::in_data_dir`; add `AppState::ipc_endpoint()`)
- Modify: `crates/scenery-cli/src/main.rs:1291-1323,1502-1507,4771-4779`, `status.rs:342-348`, `install/mod.rs:392-425,900-921` (delete the third path copy)
- Modify: each crate's `Cargo.toml` to depend on `scenery-ipc`
- Test: existing suites, plus `crates/scenery-daemon/src/peer_handshake_tests.rs`

**Interfaces:**
- Consumes: everything Task 3 produces.
- Produces:
  - `scenery_core::state::AppState::ipc_endpoint(&self) -> scenery_ipc::Endpoint`
  - `scenery_mcp::backend::SocketBackend::new(endpoint: scenery_ipc::Endpoint) -> Self` (was a path)
  - `scenery_daemon::socket_dispatch::serve_connection(stream: scenery_ipc::IpcStream, ctx: DaemonContext)`
  - `scenery_daemon::peer_handshake::connect_and_probe(endpoint: &scenery_ipc::Endpoint, timeout: Duration) -> (PeerCreds, Option<semver::Version>)`; `PeerCreds` keeps its two fields and is filled from `blocking::Stream::server_pid` / `server_uid`.
  - `DaemonOptions.socket_path_override` keeps its type; it is turned into an endpoint with `Endpoint::from_override`.

- [ ] **Step 1: Write the guard test.** Add `crates/scenery-ipc/tests/no_direct_unix_sockets.rs`: walk `crates/*/src/**/*.rs`, skip `crates/scenery-ipc/`, skip files ending `_tests.rs` or named `tests.rs`, and assert no line contains `UnixStream` or `UnixListener`.

- [ ] **Step 2: Run it.** `cargo test -p scenery-ipc --test no_direct_unix_sockets`. Expected: FAIL, listing about 11 files.

- [ ] **Step 3: Migrate the daemon.** The stale-socket logic in `acquire_socket` (`lib.rs:1249-1300`) stays in the daemon under `#[cfg(unix)]` and keeps its exact refusal rules; only its connect and bind calls change to `scenery-ipc`. The explicit `chmod 0600` after bind (`lib.rs:835`, `:1496`) is deleted because `IpcListener::bind` does it. `peer_addr()` logging in `serve_connection` becomes a fixed `"local"` label.

- [ ] **Step 4: Migrate `scenery-mcp`, the shim and the CLI.** The shim calls `Endpoint::for_current_user()`.

- [ ] **Step 5: Run the guard test and the whole suite.**

Run: `cargo test -p scenery-ipc --test no_direct_unix_sockets && cargo test --workspace --lib --locked -- --test-threads=1`
Expected: both pass. The `acquire_socket` tests pass without edits to their assertions (Review Focus 4).

- [ ] **Step 6: Run the socket integration tests on macOS.**

Run: `cargo test -p scenery-daemon --test m0_acceptance --test m1_multi_shim --test m0_daemon_kill -- --test-threads=1`
Expected: pass.

- [ ] **Step 7: Check the budget did not move.**

Run: `cargo build --release && scripts/measure_daemon_rss.sh`
Expected: under 50 MB, within 1 MB of the last recorded baseline.

- [ ] **Step 8: Commit.** `ipc: daemon, shim, mcp and cli use scenery-ipc; one endpoint derivation`.

---

### Task 5: The workspace compiles on Windows

Gate what is Unix-only. Anything not finished fails loudly.

**Files:**
- Create: `crates/scenery-core/src/platform.rs`
- Modify: `crates/scenery-daemon/Cargo.toml`, `crates/scenery-cli/Cargo.toml` (`libc` moves under `[target.'cfg(unix)'.dependencies]`)
- Modify: `crates/scenery-daemon/src/lib.rs` (signals, `PermissionsExt` import), `process_probe.rs`, `binary_watch.rs`, `socket_watch.rs`, `idle_cost_bench.rs`, `mcp_http.rs:826`
- Modify: `crates/scenery-cli/src/main.rs` (`cmd_daemon_run`, `mcp setup`, `:5332` platform string), `install/mod.rs`, `uninstall.rs`
- Modify: about 11 test files with ungated `use std::os::unix...` (find with `scripts/win-check.sh check` output)
- Create: `.cargo/config.toml` (static CRT for the Windows target)
- Test: `crates/scenery-cli/tests/windows_not_ready.rs`

**Interfaces:**
- Consumes: `scripts/win-check.sh` from Task 1; `scenery-ipc` from Tasks 3 and 4 (its Windows backend does not exist yet, so `scenery-ipc` gets a temporary Windows module where every function returns `io::ErrorKind::Unsupported`; Task 6 replaces it).
- Produces:

```rust
// crates/scenery-core/src/platform.rs
/// The single message for a Windows code path that a later plan implements.
pub const WINDOWS_NOT_READY: &str =
    "this command is not available on Windows yet in this build of Scenery";
/// Err(anyhow!(WINDOWS_NOT_READY)) on Windows, Ok(()) elsewhere.
pub fn require_unix_for_now(what: &str) -> anyhow::Result<()>;
```

  - Daemon signals: `async fn shutdown_signal()` in `crates/scenery-daemon/src/lib.rs`, resolving on SIGTERM or SIGINT on Unix and on `tokio::signal::ctrl_c()` on Windows. The select loop at `lib.rs:1083-1090` awaits it.
  - `process_probe`: the `ProcessInspector` and `ProcessKiller` traits are unchanged. On Windows `SystemProcessOps` exists and every method returns the "unknown" answer the traits already define for a failed lookup; takeover therefore never kills anything. Plan 2 implements it.

- [ ] **Step 1: Write the failing test** `crates/scenery-cli/tests/windows_not_ready.rs`:

```rust
#![cfg(windows)]
// For each of: ["daemon","run","--foreground"], ["daemon","install"], ["mcp","setup"], ["uninstall","--yes"]
// run the built binary with a temp LOCALAPPDATA/USERPROFILE and assert:
//   exit code != 0
//   stderr contains scenery_core::platform::WINDOWS_NOT_READY
//   nothing was created under the temp profile
#[test] fn unfinished_windows_paths_fail_loudly() { /* ... */ }
// `scenery --version` exits 0 and prints the workspace version.
#[test] fn version_works_on_windows() { /* ... */ }
```

- [ ] **Step 2: Get to a clean check.** Loop on `scripts/win-check.sh check` until it exits 0. Rules for each error:
  - Unix-only module with no Windows meaning (`binary_watch`, `socket_watch`, `idle_cost_bench`): gate the module and its call sites with `#[cfg(unix)]`.
  - Unix-only call inside shared logic: split into a `#[cfg(unix)]` and a `#[cfg(windows)]` function. The Windows one calls `require_unix_for_now` unless it is trivially correct.
  - `main.rs:5332`: `platform` is `"windows"` under `#[cfg(windows)]` only; any other OS is a compile error.
  - Do not touch existing `cfg(not(unix))` fallbacks that already compile, even the ones the spec lists as wrong. Plans 2 to 4 replace them, and changing them here hides the diff.

- [ ] **Step 3: Static CRT.** `.cargo/config.toml`:

```toml
[target.x86_64-pc-windows-msvc]
rustflags = ["-C", "target-feature=+crt-static"]
```

- [ ] **Step 4: Clean clippy and tests on Windows.**

Run: `scripts/win-check.sh clippy && scripts/win-check.sh test`
Expected: both exit 0. A test that cannot pass on Windows yet is gated `#[cfg(unix)]`; a test that fails for a reason that looks like a real bug is recorded on the P2, P3 or P4 card, then gated.

- [ ] **Step 5: Run the new test on the box.**

Run: `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready`
Expected: 2 passed.

- [ ] **Step 6: Confirm no redistributable is needed.**

Run: `scripts/win-check.sh run -- dumpbin /dependents target\debug\scenery.exe`
Expected: no `VCRUNTIME` or `MSVCP` DLL in the list.

- [ ] **Step 7: Confirm Unix is untouched.** `cargo test --workspace --lib --locked -- --test-threads=1` on macOS. Expected: same pass count as before this task.

- [ ] **Step 8: Commit.** `windows: workspace compiles and unit tests pass on x86_64-pc-windows-msvc`.

---

### Task 6: `scenery-ipc` Windows backend

**Files:**
- Create: `crates/scenery-ipc/src/windows.rs` (replaces the temporary module from Task 5), `crates/scenery-ipc/src/windows_security.rs`
- Modify: `crates/scenery-ipc/Cargo.toml` (`windows-sys = "0.61"` under `cfg(windows)`, features `Win32_Foundation`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_System_Pipes`, `Win32_System_Threading`, `Win32_Storage_FileSystem`)
- Modify: `crates/scenery-ipc/src/endpoint.rs`
- Test: `crates/scenery-ipc/src/windows_tests.rs`

**Interfaces:**
- Consumes: the public surface from Task 3, unchanged.
- Produces on Windows:
  - `Endpoint::for_current_user()` and `Endpoint::in_data_dir(_)` both return `\\.\pipe\scenery-agent-<SID>`. The data dir does not affect the name.
  - `Endpoint::from_override(value)` accepts only a value starting with `\\.\pipe\`; anything else is `InvalidInput`.
  - `IpcListener::bind`: creates the first pipe instance with `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and a security descriptor whose DACL has exactly one entry: the current user's SID with full control (the daemon needs it to create further instances). If the name exists it returns `io::ErrorKind::AddrInUse`.
  - `IpcListener::accept`: after each connection, creates the next instance with the same security descriptor (without the first-instance flag).
  - `IpcStream::connect` and `blocking::Stream::connect`: open with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`; on `ERROR_PIPE_BUSY` wait (`WaitNamedPipeW`) and retry until the timeout (2 s for the async connect); then read the pipe object's owner SID (`GetSecurityInfo`, `SE_KERNEL_OBJECT`) and return `io::ErrorKind::PermissionDenied` unless it equals the current user's SID. Nothing is written before that check.
  - `blocking::Stream::server_pid`: `GetNamedPipeServerProcessId`. `server_uid`: `None`.
  - Internal: `windows_security::current_user_sid_string() -> io::Result<String>` and `windows_security::owner_only_security_attributes() -> io::Result<OwnedSecurityAttributes>`. Plan 2 reuses the second one for files, so it takes no pipe-specific argument.

- [ ] **Step 1: Write the failing tests** in `windows_tests.rs` (`#![cfg(windows)]`). Each test uses a unique name from `Endpoint::from_override(&format!(r"\\.\pipe\scenery-test-{}-{}", std::process::id(), n))`.

```rust
#[test] fn default_endpoint_is_sid_pipe() {
    let s = Endpoint::for_current_user().unwrap().to_string();
    assert!(s.starts_with(r"\\.\pipe\scenery-agent-S-1-5-"));
}
#[test] fn override_must_be_a_pipe_name() {
    assert_eq!(Endpoint::from_override(r"C:\x\agent.sock").unwrap_err().kind(), ErrorKind::InvalidInput);
}
#[tokio::test] async fn accept_connect_round_trip() { /* same as Unix */ }
#[tokio::test] async fn second_bind_fails_while_first_alive() {
    // bind A; bind same name -> Err kind AddrInUse; A still accepts a client
}
#[tokio::test] async fn eight_concurrent_connects_all_succeed() {
    // server accepts in a loop with a 50 ms delay per accept;
    // 8 tasks connect at once; all 8 round-trip a byte
}
#[tokio::test] async fn dacl_has_exactly_the_current_user() {
    // bind; read the pipe's DACL back; one ACE; its SID == current user SID
}
#[tokio::test] async fn connect_refuses_pipe_owned_by_other_sid() {
    // Create a pipe with the same naming scheme directly through windows-sys,
    // with its owner set to the well-known Administrators or Everyone SID.
    // IpcStream::connect -> Err kind PermissionDenied, and the fake server
    // observes zero bytes received.
    // If the unprivileged test process cannot set a foreign owner, the test
    // instead exercises windows_security::owner_matches(handle, &other_sid)
    // == false and asserts connect() calls it; say which in the test name.
}
#[test] fn blocking_connect_reports_server_pid() { /* == std::process::id() */ }
#[test] fn blocking_connect_to_nothing_is_an_error_within_timeout() { /* < 1 s */ }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-ipc`. Expected: fail with `Unsupported`.

- [ ] **Step 3: Implement.** Build on `tokio::net::windows::named_pipe::{ServerOptions, ClientOptions}`; both take raw security attributes and flags, so the DACL and `security_qos_flags` go through them. Every `unsafe` block carries a `// SAFETY:` comment, as in `peer_handshake.rs`.

- [ ] **Step 4: Run to verify they pass.** `scripts/win-check.sh run -- cargo test -p scenery-ipc`. Expected: all pass.

- [ ] **Step 5: Check from a second account.** On the box create a second local standard user, and from its session run a ten-line scratch program that opens the first user's pipe name while a test server holds it. Expected: `ERROR_ACCESS_DENIED`. Record the result in the spec's Findings section.

- [ ] **Step 6: Unix still green.** `cargo test -p scenery-ipc` on macOS.

- [ ] **Step 7: Commit.** `ipc: Windows named pipe backend, owner-only DACL, client-side owner check`.

---

### Task 7: Windows in CI

**Files:**
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: Tasks 5 and 6.
- Produces: a required-to-be-green `windows` job, reused by `release.yml` through the existing `workflow_call`.

- [ ] **Step 1: Add the job.** Name `windows: clippy + test`, `runs-on: windows-latest`, same pinned action SHAs and steps as `check`: checkout, `rustup toolchain install`, `Swatinem/rust-cache`, `cargo clippy --workspace --locked -- -D warnings`, `cargo test --workspace --lib --locked -- --test-threads=1`, then `cargo test -p scenery-cli --test windows_not_ready`. No `cargo fmt` (Linux covers it) and none of the `sh` script tests. If Task 2 Step 4 found that NASM is needed, install it in a step before the build, pinned by version. Add `crates/scenery-ipc/**` and `.cargo/config.toml` to the workflow's path filters.

- [ ] **Step 2: Push and watch.**

Run: `git push && gh run watch --exit-status`
Expected: `fmt + clippy + test`, `windows: clippy + test`, `audit` and `deny` all succeed.

- [ ] **Step 3: Confirm `cargo deny` still passes** with the Windows-only dependencies resolved (it checks all targets). If a licence is rejected, stop and report; do not widen the allowlist without asking.

- [ ] **Step 4: Update the docs.** In `CLAUDE.md` (runner): add `scenery-ipc` to the crate layout, replace "Unix socket / named pipe" in the diagram caption with a pointer to `scenery-ipc`, and replace the "Windows support (deferred to M2/M3)" line with "Windows: compiles and unit-tests in CI; not runnable yet, see the Windows plans".

- [ ] **Step 5: Commit and close out.** `ci: Windows clippy + unit tests on every push`. Move card `WINDOWS P1` to Done. Write Plan 2, 3 and 4 from the spec and its Findings section.

---

## What this plan does not do

So nobody expects it from Plan 1: the daemon does not run on Windows, no client is wired, no skill is delivered, and there is no installer. Those are Plans 2 to 5.
