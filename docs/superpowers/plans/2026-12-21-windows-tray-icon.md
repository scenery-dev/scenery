# Windows Tray Icon Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A tray icon on Windows that lets a non-technical person sign in to Scenery, sign in or pair again, restart the runner, run a check and sign out, with no terminal.

**Architecture:** A new crate `scenery-agent` builds `scenery-agent.exe` (Windows GUI subsystem). It holds no runner logic: it runs the installed `scenery.exe` with `--json` for every fact and action. A pure model (state, menu, words) and a pure controller (events in, effects out) are tested on every platform; a thin Win32 layer draws the icon, menu, dialogs and notifications. The Package plan of the Windows runner port later adds daemon supervision to this same exe.

**Tech Stack:** Rust, `windows-sys` 0.61 (the only Windows API crate), `serde`/`serde_json`. No UI framework, no build-time resource compiler.

**Spec:** `docs/superpowers/specs/2026-12-21-windows-tray-icon-design.md`, which amends `docs/superpowers/specs/2026-12-06-windows-runner-design.md`.

**Order against the Windows runner plans:** Tasks 3, 4 and 5 need nothing else and can start now. Task 1's `daemon_running` step and Task 2 need the named-pipe backend and its SID helper (Plan 1, Task 6). Task 6 needs Tasks 2 to 5. Task 7's hand walkthrough against a real runner needs the daemon running on Windows (the Daemon plan) and the MSI (the Package plan); until then it runs against the fake runner from Task 5.

## Global Constraints

- Target `x86_64-pc-windows-msvc`, Windows 10 22H2 and Windows 11, static C runtime. Windows API calls go through `windows-sys` 0.61 only. No new crate without checking `deny.toml`.
- Nothing changes for macOS and Linux users. The full existing test suite stays green on Unix after every task. `scenery-agent` compiles on every platform; its Win32 module is `#[cfg(windows)]` and its `main` on other platforms prints "scenery-agent runs on Windows only" and exits 2.
- The tray gets every fact and performs every action through `scenery.exe`. It never opens `state.db`, the credential store or the pipe itself (the change event is the one exception).
- No timer that fires while idle, and no process started on a timer. State is re-read only on the events the spec lists.
- The pair code travels only in the child's `SCN_PAIR_CODE` environment variable. Never on a command line, never logged.
- No polling-caused credential prompt: the tray only calls `status`, which already probes without UI.
- Words are "Sign in" (not "Log in") and "PC" (not "Mac"), and match `apps/macos/Sources/SceneryKit/Copy.swift` where the state is the same.
- Runner calls never run on the UI thread.
- Before each commit: `cargo fmt --all` and `cargo clippy --workspace --locked -- -D warnings`. On Windows: `scripts/win-check.sh clippy` and `scripts/win-check.sh test`.
- Git: commit and push directly to `main`. Never commit on weekdays 9am to 5pm ET. No Claude co-author trailers. No TODO lists in code or docs; file a board card.
- Resource budget is a release gate: `scenery-agent.exe` idle under 8 MB private working set and 0% CPU over a 60 s sample.

## Review Focus

1. **`status` hangs or fails (daemon holds the database, exe missing).** The icon shows "Scenery could not read its status", the menu still opens, and nothing freezes. Task 4, `status_failure_gives_unknown_and_keeps_menu`; Task 5, `run_times_out_and_kills_child`.
2. **The user clicks Sign in twice, or clicks Restart during sign-in.** One sign-in process only; the second click does nothing. Task 4, `second_click_while_busy_is_ignored`.
3. **Explorer restarts or crashes.** The icon comes back by itself. Task 6, hand check 3.
4. **A pair code pasted with spaces, a newline or quotes; or an empty one.** It is trimmed, an empty code never starts a process, and the code is in no argument list. Task 4, `pair_code_is_trimmed_and_empty_is_refused`; Task 5, `pair_code_goes_in_env_not_argv`.
5. **The session ends while the menu is closed.** One notification, not one per change signal, and none again until it has been Working. Task 4, `signed_out_notifies_once_until_working_again`.

---

### Task 1: Runner prerequisites (server lookup, browser, daemon_running)

**Files:**
- Create: `crates/scenery-core/src/win_policy.rs`
- Modify: `crates/scenery-core/src/lib.rs` (export), `crates/scenery-core/Cargo.toml` (`windows-sys` for `cfg(windows)`, feature `Win32_System_Registry`)
- Modify: `crates/scenery-cli/src/main.rs` (the registry-URL resolution near the `resolve_pkg_registry_url` call, and `try_open_browser`), `crates/scenery-cli/src/status.rs` (`collect`, `daemon_running`)
- Test: unit tests in `win_policy.rs`; `crates/scenery-cli/src/status_tests.rs`

**Interfaces:**
- Produces: `scenery_core::win_policy::resolve(policy: Option<String>, install: Option<String>) -> Option<String>` (policy wins; each value must parse as an `http`/`https` URL, else it is skipped) and `scenery_core::win_policy::registry_url() -> Option<String>` (Windows: reads `HKLM\Software\Policies\Scenery` value `RegistryURL`, then `HKCU\Software\Scenery` value `RegistryURL`; other platforms: `None`).
- Produces: `status --json` field `registry` is the resolved server on Windows when the database has none.

- [ ] **Step 1: Failing tests for `resolve`** in `win_policy.rs`:

```rust
#[test] fn policy_wins_over_install() {
    assert_eq!(resolve(Some("https://a.example".into()), Some("https://b.example".into())).as_deref(), Some("https://a.example"));
}
#[test] fn invalid_policy_falls_back_to_install() {
    assert_eq!(resolve(Some("not a url".into()), Some("https://b.example".into())).as_deref(), Some("https://b.example"));
}
#[test] fn neither_is_none() { assert_eq!(resolve(None, None), None); }
#[test] fn trailing_whitespace_and_slash_are_trimmed() {
    assert_eq!(resolve(None, Some(" https://b.example/ \r\n".into())).as_deref(), Some("https://b.example"));
}
```

- [ ] **Step 2: Run** `cargo test -p scenery-core win_policy`. Expected: FAIL, `resolve` not found.
- [ ] **Step 3: Implement `resolve` and `registry_url`.** The Windows read is `read_string(root: HKEY, subkey: &str, value: &str) -> Option<String>` with `RegGetValueW` (`RRF_RT_REG_SZ`); a missing key or a non-string value is `None`.
- [ ] **Step 4: Windows-only test** `reads_a_value_written_under_hkcu`: create `HKCU\Software\SceneryTest-<pid>` with `RegistryURL = https://t.example`, assert `read_string` returns it, delete the key in a drop guard.
- [ ] **Step 5: Use it.** Where `main.rs` applies `resolve_pkg_registry_url`, on Windows apply `win_policy::registry_url()` the same way: it replaces the default registry URL when the user passed none (flag or `SCENERY_REGISTRY_URL`). In `status::collect`, when `registry` is `None`, fall back to `win_policy::registry_url()`. Add `status_tests::registry_falls_back_to_policy` using a `StatusEnv` field `policy_registry: Option<String>` so the test needs no registry access.
- [ ] **Step 6: `try_open_browser` on Windows** calls `ShellExecuteW(null, "open", url, null, null, SW_SHOWNORMAL)` and returns `result > 32`. Remove the `cmd /c start` branch. No unit test (it opens a browser); checked by hand in Task 7.
- [ ] **Step 7: `daemon_running` on Windows** connects with `scenery_ipc::blocking::Stream::connect` to `AppState`'s endpoint, 500 ms at most, sends nothing. The Unix path is unchanged.
- [ ] **Step 8: Verify.** `cargo test -p scenery-core -p scenery-cli --lib` green on macOS; `scripts/win-check.sh test` green. Commit `windows: runner resolves the IT-set server, opens the browser through the shell`.

### Task 2: The change event

**Files:**
- Create: `crates/scenery-ipc/src/change_event.rs`
- Modify: `crates/scenery-ipc/src/lib.rs`, `crates/scenery-daemon/src/notify.rs` (`install_system_poster`)
- Test: unit tests in `change_event.rs` (Windows)

**Interfaces:**
- Consumes: the current-user SID string helper from the named-pipe backend (Plan 1, Task 6).
- Produces (Windows only): `scenery_ipc::change_event::name() -> String` (`Local\scenery-agent-changed-<SID>`); `ChangeEvent::create() -> io::Result<ChangeEvent>` (auto-reset, initially unset, DACL for the current user's SID only, opens the existing one if present); `ChangeEvent::set(&self) -> io::Result<()>`; `ChangeEvent::raw_handle(&self) -> isize`.
- Produces: on Windows `notify::install_system_poster` installs a `Poster` that calls `ChangeEvent::create()` once and `set()` on each post. A failure to create is logged once and posting becomes a no-op.

- [ ] **Step 1: Failing Windows tests:** `set_wakes_one_waiter_then_resets` (create, `set`, `WaitForSingleObject(h, 0)` is `WAIT_OBJECT_0`, a second wait is `WAIT_TIMEOUT`); `second_create_opens_the_same_event` (set through one, wait on the other); `name_contains_the_sid`.
- [ ] **Step 2: Run** `scripts/win-check.sh run -- cargo test -p scenery-ipc change_event`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** No thread, no timer.
- [ ] **Step 4: Wire the poster** behind `#[cfg(windows)]`; the existing fingerprint gate in `ChangeNotifier` is untouched.
- [ ] **Step 5: Verify** on Windows and macOS (`cargo test -p scenery-daemon notify`). Commit `windows: per-user change event, set by the daemon`.

### Task 3: Tray model (state, menu, words, support text)

**Files:**
- Create: `crates/scenery-agent/Cargo.toml`, `crates/scenery-agent/src/lib.rs`, `src/model.rs`, `src/copy.rs`, `src/support.rs`
- Modify: workspace `Cargo.toml` (member)
- Test: unit tests in each file, reading `apps/macos/Fixtures/runner/status-*.json` and `doctor-signed-in.json`

**Interfaces:**
- Produces:

```rust
pub struct Status { pub presence: String, pub signed_in: bool, pub sign_in: String,
                    pub user: Option<String>, pub registry: Option<String>, pub daemon_running: bool }
pub enum DaemonSeen { Running, Restarting, GaveUp, NotSupervised }
pub enum TrayState { Working { user: Option<String> }, NotSignedIn, SignedOut, Revoked, NotRunning, Unknown }
pub fn state_of(status: Option<&Status>, daemon: DaemonSeen) -> TrayState;
pub enum Action { SignIn, PairAgain, Restart, RunCheck, OpenPortal, SignOut }
pub enum Busy { No, SigningIn, Pairing, Restarting, Checking, SigningOut }
pub struct MenuItem { pub text: String, pub action: Option<Action>, pub default: bool, pub enabled: bool, pub separator_before: bool }
pub fn menu_for(state: &TrayState, busy: Busy) -> Vec<MenuItem>;
pub fn needs_attention(state: &TrayState) -> bool;      // every state but Working
pub fn tooltip(state: &TrayState) -> String;            // the status line, 127 chars at most
pub struct Check { pub id: String, pub status: String, pub detail: String }
pub struct Doctor { pub runner_version: String, pub registry: Option<String>, pub checks: Vec<Check> }
pub fn check_dialog_text(d: &Doctor) -> String;
pub fn support_text(d: &Doctor) -> String;
```

- `Status` and `Doctor` derive `Deserialize` and ignore unknown fields.
- Rules for `state_of`, in this order: `None` → `Unknown`; daemon `Restarting`/`GaveUp`, or `NotSupervised` with `daemon_running == false` → `NotRunning`; `sign_in == "revoked"` → `Revoked`; `"ended" | "unreadable" | "missing"` → `SignedOut`; `"none"` → `NotSignedIn`; `"ok" | "locked"` → `Working`; any other value → `Unknown`.
- Words (`copy.rs`), exact:

| Key | Text |
|---|---|
| status Working, with user | `Scenery is on. Signed in as {user}.` |
| status Working, no user | `Scenery is on.` |
| status NotSignedIn | `Sign in to finish setting up Scenery` |
| status SignedOut | `Scenery was signed out on this PC` |
| status Revoked | `IT signed this PC out of Scenery` |
| status NotRunning | `Scenery is not running` |
| status Unknown | `Scenery could not read its status` |
| items | `Sign in…`, `Sign in again…`, `Pair this PC again…`, `Open the portal`, `Run a check…`, `Restart Scenery`, `Sign out…` |
| busy items | `Waiting for the browser…`, `Pairing…`, `Restarting…`, `Running the check…`, `Signing out…` |
| notifications | `Scenery is installed. Sign in to finish.`, `Scenery is signed in.`, `Scenery restarted.` |
| check all ok | `Everything looks fine.` |
| check buttons | `Copy for support`, `Close`, `Try again` |
| sign-out confirm | `Scenery will stop syncing tools on this PC until you sign in again.` |
| pair dialog | title `Pair this PC again`, label `Pairing code`, buttons `Pair`, `Cancel` |

- Menu order: the status line (disabled); separator; the state's fix action if any (default); `Open the portal`; `Run a check…`; `Restart Scenery` (default only in `NotRunning`, where it is also first); separator; `Sign out…` only in `Working`. While `busy` is not `No`, the item for the running action shows its busy text and every action item is disabled. `Open the portal` is disabled when `registry` is unknown (`Unknown` state).
- `check_dialog_text`: one line per check whose status is `warn` or `fail`, as `{detail}`, failures first; `Everything looks fine.` when there are none.
- `support_text`: `Scenery {runner_version}`, `Server: {registry or "not set"}`, then every check as `[{status}] {id}: {detail}`.

- [ ] **Step 1: Failing tests.** One per row of the `state_of` rules (table-driven, `state_of_follows_the_rules`), plus: `not_running_outranks_sign_in`, `locked_counts_as_working`, `unknown_sign_in_value_is_unknown`, `fixtures_parse` (every `status-*.json` and `doctor-signed-in.json` deserializes), `menu_working_has_sign_out_and_no_default`, `menu_not_signed_in_defaults_to_sign_in`, `menu_revoked_offers_pair_not_sign_in`, `menu_busy_disables_actions_and_shows_busy_text`, `menu_never_has_quit_or_uninstall`, `tooltip_is_at_most_127_chars` (user of 200 chars), `check_text_lists_failures_first`, `support_text_has_version_server_and_every_check`, `support_text_is_only_version_server_and_checks` (the output has exactly `2 + checks.len()` lines; nothing from `Status`, no user name, is added. The runner owns what a check's `detail` may contain).
- [ ] **Step 2: Run** `cargo test -p scenery-agent`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the three modules.
- [ ] **Step 4: Run** the tests, expect PASS; clippy clean. Commit `agent: tray model, menu and words`.

### Task 4: Controller (events in, effects out)

**Files:**
- Create: `crates/scenery-agent/src/controller.rs`
- Test: unit tests in the file

**Interfaces:**
- Consumes: Task 3 types.
- Produces:

```rust
pub enum Event {
    Started, MenuOpening, ChangeSignal, DaemonSeen(DaemonSeen),
    Clicked(Action), DefaultClicked, NotificationClicked,
    StatusRead(Option<Status>),                 // None = failed or timed out
    ActionDone { action: Action, ok: bool, message: Option<String>, timed_out: bool },
    DoctorRead(Option<Doctor>), PairCodeEntered(Option<String>), SignOutConfirmed(bool),
}
pub enum Effect {
    ReadStatus, Redraw, ShowMenu,
    Run(Action), RunPair { code: String }, RunDoctor,
    AskPairCode, ConfirmSignOut, OpenUrl(String),
    Notify { text: String }, ShowError { text: String, retry: Option<Action> },
    ShowCheck { text: String, support: String }, RememberFirstRunShown,
}
pub struct Controller { /* state, busy, daemon, notified flags */ }
impl Controller {
    pub fn new(first_run_shown: bool) -> Self;
    pub fn on(&mut self, e: Event) -> Vec<Effect>;
    pub fn state(&self) -> &TrayState;
    pub fn busy(&self) -> Busy;
}
```

- Rules: `Started`, `ChangeSignal`, `DaemonSeen`, `ActionDone` → `ReadStatus` (plus the action's result effect). `MenuOpening` while an action runs → `ReadStatus` and `ShowMenu` at once (busy text). Otherwise → `ReadStatus` and `StartMenuWait`; `ShowMenu` follows the next `StatusRead` (failed or not) or `MenuWaitOver` (the shell's 1 s wait), whichever comes first, and a waiting menu is dropped when a dialog, an action or the browser is started first (changed in the final fix waves: before, it was always shown at once, and a daemon that died unwatched showed only on the second opening). `Clicked(PairAgain)` → `OpenUrl("{registry}/portal/devices?pair=1")` and `AskPairCode`. `Clicked(OpenPortal)` → `OpenUrl("{registry}/portal")`. `Clicked(SignOut)` → `ConfirmSignOut`. `Clicked(Restart)` needs no confirmation. Any `Clicked` while busy → no effects. `ActionDone{ok:false}` → `ShowError` with the runner's message, `retry` set for SignIn and PairAgain. First-run: the first `StatusRead` that gives `NotSignedIn` while `first_run_shown == false` → `Notify("Scenery is installed. Sign in to finish.")` and `RememberFirstRunShown`. A change from `Working` to `SignedOut` or `Revoked` → one `Notify` with that state's line. `NotificationClicked` and `DefaultClicked` → the same as clicking the state's default action.

- [ ] **Step 1: Failing tests:** `started_reads_status`; `status_failure_gives_unknown_and_keeps_menu` (after `StatusRead(None)`, `MenuOpening` still yields `ShowMenu`); `second_click_while_busy_is_ignored` (SignIn then SignIn, and SignIn then Restart: the second yields no effects); `pair_code_is_trimmed_and_empty_is_refused` (`" AB12 \r\n"` → `RunPair{code:"AB12"}`; `""`, `"   "` and `None` → no `RunPair`, busy back to `No`); `pair_opens_the_pairing_page` (exact URL from a registry with and without a trailing slash); `signed_out_notifies_once_until_working_again` (Working → SignedOut notifies; SignedOut → SignedOut does not; Working → SignedOut again does); `first_run_notifies_once` (and never when `first_run_shown` is true); `not_running_does_not_notify_unless_gave_up`; `sign_out_needs_confirmation` (`SignOutConfirmed(false)` runs nothing); `failed_sign_in_offers_try_again`; `action_done_rereads_status`.
- [ ] **Step 2: Run** `cargo test -p scenery-agent controller`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run**, expect PASS. Commit `agent: tray controller`.

### Task 5: Runner client

**Files:**
- Create: `crates/scenery-agent/src/runner.rs`, `crates/scenery-agent/tests/fake_runner.rs`, `crates/scenery-agent/examples/fake-scenery.rs`

**Interfaces:**
- Produces:

```rust
pub struct RunOutput { pub code: Option<i32>, pub stdout: String, pub stderr: String, pub timed_out: bool }
pub fn run(exe: &Path, args: &[&str], env: &[(&str, &str)], timeout: Duration) -> io::Result<RunOutput>;
pub struct Runner { exe: PathBuf }
impl Runner {
    pub fn beside_current_exe() -> io::Result<Runner>;      // scenery.exe next to scenery-agent.exe
    pub fn at(exe: PathBuf) -> Runner;
    pub fn status(&self) -> Option<Status>;                 // `status --json`, 5 s
    pub fn doctor(&self) -> Option<Doctor>;                 // `doctor --json`, 60 s
    pub fn sign_in(&self, registry: Option<&str>) -> ActionResult;   // `auth login [--registry-url R]`, 310 s
    pub fn pair(&self, registry: Option<&str>, code: &str) -> ActionResult; // `auth pair [--registry-url R]`, SCN_PAIR_CODE, 310 s
    pub fn sign_out(&self, registry: Option<&str>) -> ActionResult;  // `auth logout --json [--registry-url R]`, 30 s
    pub fn restart(&self) -> ActionResult;                  // `daemon restart --json`, 30 s
}
pub struct ActionResult { pub ok: bool, pub message: Option<String>, pub timed_out: bool }
```

- `run` starts the child with no console window on Windows (`CREATE_NO_WINDOW`), stdin closed, and kills it at the timeout. `ok` is exit code 0 with no timeout. `message` on failure: for a `--json` action (`sign_out`, `restart`) the non-empty `message` of the JSON report on stdout first, then the last stderr line that starts with `scenery: error:`, with that prefix removed; for `sign_in` and `pair` only that stderr line; else `None`.
- `examples/fake-scenery.rs` is the test double: it reads `FAKE_SCENERY_DIR`, writes its arguments and the value of `SCN_PAIR_CODE` to `calls.log` there, prints the file `<dir>/<first-arg>-<second-arg>.json` if present, sleeps `FAKE_SCENERY_SLEEP_MS` if set, and exits with `FAKE_SCENERY_EXIT` (default 0). It is also what Task 6's hand checks run against.

- [ ] **Step 1: Failing tests** in `tests/fake_runner.rs`, each finding the fake next to the test binary (`cargo test` builds examples; from `std::env::current_exe()` it is `../examples/fake-scenery[.exe]`), with a temp dir as `FAKE_SCENERY_DIR`: `status_parses_the_fixture`; `status_bad_json_is_none`; `run_times_out_and_kills_child` (sleep 5000, timeout 300 ms: `timed_out`, returns within 2 s, the child is gone); `pair_code_goes_in_env_not_argv` (`calls.log` args lack the code, env line has it); `failure_message_is_the_runner_error_line`; `registry_is_passed_only_when_known`.
- [ ] **Step 2: Run** `cargo test -p scenery-agent --test fake_runner`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** on macOS and with `scripts/win-check.sh run -- cargo test -p scenery-agent`. Expected: PASS on both. Commit `agent: runner client`.

### Task 6: The Windows tray (icon, menu, dialogs, notifications)

**Files:**
- Create: `crates/scenery-agent/src/main.rs`, `src/win/mod.rs`, `src/win/tray.rs`, `src/win/dialogs.rs`, `src/win/worker.rs`, `crates/scenery-agent/assets/tray.ico`, `assets/tray-attention.ico` (16, 20, 24, 32 px, from the existing Scenery mark; the attention icon has a dot at bottom right)
- Modify: `crates/scenery-agent/Cargo.toml` (`windows-sys` features for shell, windowing, threading, registry, data exchange)

**Interfaces:**
- Consumes: `Controller`, `Effect`, `Event`, `Runner`, `menu_for`, `tooltip`, `needs_attention`, `ChangeEvent::raw_handle`, `win_policy` is not used here (the server comes from `status`).
- Produces: `scenery-agent.exe`. Debug builds honour `SCENERY_AGENT_RUNNER=<path>` to use another runner exe (the fake); release builds compile the read out.
- Produces for the Package plan: `pub fn win::run(daemon: Box<dyn DaemonControl>) -> i32` and `pub trait DaemonControl { fn seen(&self) -> DaemonSeen; fn restart(&self) -> ActionResult; fn set_waker(&self, wake: Waker); }` (`Waker = Box<dyn Fn() + Send + Sync>`; the supervisor calls it on every daemon start or exit, and the tray then re-reads `seen()` and the status). This plan ships `RunnerRestart`, which reports `NotSupervised`, never calls the waker and restarts with `Runner::restart`. The Package plan replaces it with the supervisor.

Design decisions the code must follow:
- One hidden top-level window owns the icon (`Shell_NotifyIconW`, `NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP`, a fixed GUID so Windows remembers the icon's position). Left click and right click open the menu (`TrackPopupMenuEx` after `SetForegroundWindow`); double click sends `DefaultClicked`.
- The message loop is `MsgWaitForMultipleObjects` on the change event handle. No `SetTimer`.
- One worker thread runs runner calls from a channel and posts results back with `PostMessageW`; the UI thread only draws and feeds the controller.
- On the `TaskbarCreated` registered message, add the icon again.
- Icons are loaded from `include_bytes!` with `CreateIconFromResourceEx` at the current DPI size. No resource compiler.
- Notifications use the balloon API (`NIF_INFO`); a click arrives as `NIN_BALLOONUSERCLICK` → `NotificationClicked`.
- Dialogs: `TaskDialogIndirect` for the check result (buttons `Copy for support`, `Close`), errors (`Try again`, `Close`) and the sign-out confirmation. The pair code uses a small in-memory dialog template with one edit field. `Copy for support` puts `support_text` on the clipboard as `CF_UNICODETEXT`.
- `OpenUrl` uses `ShellExecuteW`.
- First-run flag: `HKCU\Software\Scenery`, DWORD `TrayFirstRunShown`.
- A second `scenery-agent.exe` for the same user exits at once (named mutex `Local\scenery-agent-<SID>`).

- [ ] **Step 1:** Add `main.rs` with `#![cfg_attr(windows, windows_subsystem = "windows")]`; non-Windows prints the message and exits 2. Test `non_windows_main_exits_2` (`#[cfg(unix)]`, runs the built binary).
- [ ] **Step 2:** Implement `win/` to the decisions above.
- [ ] **Step 3:** `scripts/win-check.sh clippy` and `test` green; `dumpbin /dependents scenery-agent.exe` lists only system DLLs.
- [ ] **Step 4: Hand checks on the Windows 11 VM** (`ssh scenerywin` to copy files; the checks themselves are done on the VM's screen by the owner or through a screen session, as a standard user). Copy `scenery-agent.exe` and the fake runner; set `FAKE_SCENERY_DIR` with one status fixture at a time. Record each result in the task report:
  1. Icon appears; tooltip is the status line; attention icon in every state but Working.
  2. Each state's menu matches Task 3's order and words; the default item is bold.
  3. End `explorer.exe` and start it again: the icon returns.
  4. Sign in with the fake set to sleep 10 s: item reads `Waiting for the browser…`, other items disabled, a second click does nothing.
  5. Pair: the portal page opens, the code dialog appears, Cancel does nothing, a pasted code with spaces works (check `calls.log`).
  6. Run a check: failures listed, `Copy for support` fills the clipboard.
  7. Sign out asks first.
  8. First-run notification shows once, and not again after a restart of the agent.
  9. Set the change event from a scratch program: the state updates with the menu closed.
  10. Idle for 60 s: 0% CPU; private working set recorded (budget 8 MB).
- [ ] **Step 5:** Commit `agent: Windows tray icon`.

### Task 7: Documents, packaging notes and the real-runner walkthrough

**Files:**
- Modify: `docs/superpowers/specs/2026-12-06-windows-runner-design.md` (the four amendments listed in the tray spec's "What changes in the Windows runner design"), `CLAUDE.md` in the runner repo (crate layout gains `scenery-agent`; a short "Windows tray icon" section: states, the `--json` commands it runs, the change event name, the first-run flag)
- Modify: the Package plan when it is written (or its board card `WINDOWS P5` until then): the MSI installs `scenery-agent.exe`, starts it after install, creates Start menu folder `Scenery` with shortcut `Uninstall Scenery` (runs `msiexec /x {ProductCode}`), and the supervisor implements `DaemonControl`.

- [ ] **Step 1:** Make the document edits. Commit `docs: Windows tray icon in the runner design and CLAUDE.md`.
- [ ] **Step 2:** Add the MSI and supervisor requirements above to the Package plan or its card. Move card `WINDOWS P6` to In Progress when Task 3 starts and to Done after Step 3.
- [ ] **Step 3: Walkthrough against a real runner on the Windows 11 VM**, as a standard user, once the Daemon and Package plans have landed: install the MSI; first-run notification; sign in from the tray (the browser opens the IT-set server, not prod: check the address bar); revoke the device in the portal and pair again from the tray; end the session server-side and sign in again; end the daemon process and see the icon change and recover; Restart; Run a check; Sign out and see `Sign in…`; log off and on; `Uninstall Scenery` from the Start menu removes the icon and restores the client configs. Record results and the idle CPU and memory of `scenery-agent.exe` and the daemon. The same walkthrough on Windows 10 is the board card "WINDOWS: test runner and tray icon on Windows 10 22H2".
