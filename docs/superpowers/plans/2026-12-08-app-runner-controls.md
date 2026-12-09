# Runner Controls in the Mac App Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In paid mode, Settings gets a Runner section: whether the background runner is running, who is signed in, which server, last sync and version, plus Run a check, Restart runner and Sign out. In free mode the section is one locked row. On macOS the runner has one launchd service name, `dev.scenery.agent`.

**Architecture:** The runner gains JSON output for `doctor`, `sync status`, `daemon restart` and `auth logout`, all with `"schema": 1`. Each text output is rendered from the same Rust struct as its JSON. `auth logout` also tells a running daemon to drop its session. The app calls these through four new `RunnerClient` methods, only when the user opens Settings or presses a button. Pure presenters in SceneryKit turn the results into rows. `SettingsView` draws them. Settings can now be opened from the paid Status screen.

**Tech Stack:** Rust (`scenery-cli`, `scenery-daemon`, `scenery-core`; existing `serde_json`, `rusqlite`, `tempfile`, `mockito`) and Swift 5 SwiftPM `apps/macos` (SceneryKit + SceneryApp, swift-testing).

**Spec:** `docs/superpowers/specs/2026-12-08-app-runner-controls-design.md` (binding).

## Decisions this plan makes (owner may overrule)

1. **(a) Settings in paid mode.** Today Settings opens only from Results (`AppModel.canOpenSettings` = `resultsShowing && !presentationActive`, and Results needs a saved scan). A paid Mac launches on Status (`LaunchRouter.route`), and a pkg, brew or MDM Mac that never scanned cannot reach Settings at all. The plan adds `Route.settings`, a standalone Settings page with a Back button to Status. It is used when there is no saved scan. With a saved scan, "Open Settings" goes to Results and selects Settings. Cmd-, also works on Status. Status already shows the account, the outdated notice, "Background agent running/not running", managed counts, last sync, backups, the registry (when not production) and Restore. To avoid showing things twice, the agent state, last sync and registry lines move to the Runner section. Status keeps the account, the notice, the counts, backups and Restore, and gains an "Open Settings" button.
2. **(b) Private skills at sign out.** Today `auth logout` revokes the session family on the server (best effort), clears the tokens and the device session, and deletes no file. The daemon is not told: it keeps syncing with the access token in memory, and its start retry can restart sync from that token (`SyncController.token_hint`). Nothing in either path deletes a skill. `handle_user_revoked` says "Nothing is uninstalled", and hand-over or auto-managed skills stay in `~/.agents/skills`. The plan keeps the files untouched and closes the in-memory gap. `auth logout` sends `auth/reload` to the daemon, and `ensure_started` clears `token_hint` when the credentials are gone, so sync stops and stays stopped. Nothing under any skills, plugins or backups folder is written.
3. **(c) Check ids and wording** are the table in Task 2. Each id has a stable meaning, the app owns its plain label, and a text label stays in Rust for the terminal.
4. **The "app installed it" record must outlive a successful Enable.** Today `EnableModel` clears `enable-in-progress.json` on success, and `finishLeftoverEnable` clears it when the runner is signed in. After that, nothing remembers who installed the agent. From now on the record is **kept** after a successful sign-in when `appInstalledAgent` is true. The launch rule leaves it alone while signed in, and launch writes nothing new. Sign out removes the agent only when this record says the app installed it (the same `removeIfAppInstalled` rule, moved out of `EnableModel` so both paths share it). A CLI sign-out followed by a relaunch removes the app's agent, the same as an unfinished Enable.
5. **Restart is offered for `install_kind` `user_agent` and `pkg`.** Unifying the label makes `kickstart -k gui/<uid>/dev.scenery.agent` reach the pkg agent too. Restart is hidden for `brew`, `unknown` and nil, and brew shows `brew services restart scenery`. A `user_agent` from a hand-run `scenery daemon install` is treated like the app's own: the same plist and label, so the same restart.
6. **`syncStatus()` feeds only the support text and one row**, "Organization tools with errors: N", shown when N > 0. `status --json` already has the account, server, last sync and running state, so it is not extended.
7. **Keychain service `com.scenery.agent` (`scenery-core/src/auth.rs` `KEYRING_SERVICE`, `uninstall.rs`, `scripts/uninstall.sh:403`) is NOT renamed.** It is a keychain item, not the launchd service. Renaming it without a migration would sign out every paired Mac.
8. **Same label, two plists (pkg vs per-user):** launchd can hold only one job named `dev.scenery.agent` per GUI domain. The pkg stand-down therefore stops booting out and disabling our label, because that would now hit the pkg's own job. Instead it deletes a per-user `~/Library/LaunchAgents/dev.scenery.agent.plist`, which is ours. `daemon uninstall` boots out the label only when the per-user plist exists. `scripts/uninstall.sh` skips the label when the pkg plist exists.

## Global Constraints

- All user-visible strings through `Copy.swift`, with the exact strings given in this plan.
- Plain words, no jargon.
- Values (paths, emails, server, versions, commands, check details) in mono and selectable (`Theme.Font.mono` + `.textSelection(.enabled)`).
- No new dependencies (Cargo or SwiftPM).
- No host tools beyond stock macOS in scripts (POSIX sh).
- Launching the app writes no files.
- Free mode never installs or starts a background runner, and never runs `doctor`, `sync status`, `daemon restart` or `auth logout`. Free mode reads only the launch status it already reads.
- MCP stays paid-only.
- No timers or background polling in the app. Status is read when Settings opens, after each action, and on Refresh.
- Sign out never deletes or moves any skill, plugin or backup.
- No backwards-compat shims and no migration from `com.scenery.agent`.
- JSON the app reads carries `"schema": 1`. App fixtures are recorded only by `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`.
- Tests that must pass at the end of every task: `cargo test -p scenery-cli`, `cargo test -p scenery-daemon --lib`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, and `apps/macos/scripts/test.sh` (582 passing now; the count only grows).
- **Safety:** never launch the app on this Mac. `apps/macos/scripts/snapshots.sh <scratch dir>` is allowed: it renders off-screen from fixtures and runs no helper.
- **Safety:** never run mutating `scenery` commands (daemon install/uninstall/restart, auth login/logout, `local …`) against the real home `/Users/shadowduck`. Reproduce only in a throwaway HOME: `env -i HOME=<literal tmp path> PATH=/usr/bin:/bin target/debug/scenery …`.
- **Safety:** never use the `scenery` on PATH. It is the user's real paired runner, and this Mac also has a brew-managed daemon `sh.brew.scenery` that must not be touched (no `launchctl` against it, no `brew services`).
- **Safety:** never commit on weekdays from 09:00 to 17:00 America/New_York. No `Co-Authored-By` or `Claude-Session` trailers. Commit directly on `main`, or on the worktree branch given at dispatch.

## Review Focus

1. **Daemon stopped** (`daemon_running: false`, plist present): the section says "Stopped", the check shows `daemon_running` as a problem, and Restart *starts* it (bootstrap when not loaded). Pinned by Task 3 `restart_plan_bootstraps_when_not_loaded` and Task 5 `stopped_runner_shows_stopped`.
2. **Signed out, but a brew or pkg service is still installed:** the app stays on the Runner view ("Not signed in", Run a check, Restart for pkg). Sign out is hidden, and the app never removes a runner it did not install. Pinned by Task 6 `brew_signed_out_keeps_runner_section_without_sign_out` and `sign_out_keeps_an_agent_the_app_did_not_install`.
3. **Sign out offline, or a registry mismatch:** local tokens are cleared, `session_revoked: false` gets its own message, and the app passes the runner's own registry (`status.registry`), not the app's. Pinned by Task 4 `logout_json_offline_still_signs_out` and Task 6 `sign_out_passes_the_status_registry`.
4. **The bundled runner differs from the running one, or the check returns an id the app does not know:** a version difference is a warning row, never a problem. An unknown id shows its `detail` as the label. Pinned by Task 2 `version_check_warns_on_difference` and Task 5 `unknown_check_id_uses_detail`.
5. **Restart while a sync is running:** the runner's work is already crash-safe. The app disables every runner button while one runs, shows "Restarting the runner…", and reads status again after. Pinned by Task 6 `restart_reads_status_after_and_blocks_other_actions`.

---

### Task 1: One launchd service name, `dev.scenery.agent`

**Files (every place the old launchd label appears):**
- Modify `crates/scenery-cli/src/install/macos.rs`: `LABEL`/`PLIST_FILENAME` (lines 35-36) become `scenery_core::pkg_mode::SYSTEM_AGENT_LABEL` and `"dev.scenery.agent.plist"`. Update the doc comments at 3, 20, 24, 47, 68, 294, 346, 660 and 761. `stand_down_argv` (~489) now lists only the two brew labels (4 argv). `stand_down_user_agents` (~507) also deletes `~/Library/LaunchAgents/dev.scenery.agent.plist` when it exists, with no `launchctl` call for our label. `uninstall_with` boots out only when `plist_exists`. In-file tests `stand_down_targets_both_user_labels` (now brew-only, `len() == 4`) and `stand_down_never_touches_system_label`.
- Modify `crates/scenery-cli/src/install/macos_uninstall_tests.rs:188,275`, `install/mod.rs:122,768`, `install/presence.rs:24,117` (docs), `main.rs:6327` (log text), `crates/scenery-shim/src/lib.rs:505` (kickstart hint).
- Modify tests: `crates/scenery-cli/tests/app_contract.rs:317,357,791,1700`, `tests/status_footprint.rs:123`, `tests/m2_install_macos.rs:52`, `src/daemon_uninstall_tests.rs:121`, `src/status_tests.rs:70`, `src/local_tests.rs:502`.
- Modify scripts: `scripts/uninstall.sh:38,303`. The loop uses `dev.scenery.agent` and skips it when `/Library/LaunchAgents/dev.scenery.agent.plist` exists. `packaging/macos/uninstall.sh:62` drops `com.scenery.agent` from the re-enable loop. `scripts/test_build_pkg.sh:53` check text. `scripts/smoke-app-vm.sh:124,180`.
- Modify app: `apps/macos/Sources/SceneryKit/Handover/PlistStatusFallback.swift:25`, `RunnerStatus.swift:78` (doc). Tests: `EnableRecoveryTests.swift:20`, `Support/FakeRunnerHome.swift:16`, `HandoverTests.swift:219,233-235,320,362,410`.
- Left as history, not edited: `docs/superpowers/plans/*` and `docs/superpowers/specs/2026-11-20-macos-pkg-design.md` (dated records). Keychain `com.scenery.agent` stays (Decision 7).

**Interfaces:**
- Produces: `install::macos::PLIST_FILENAME == "dev.scenery.agent.plist"`. Every later task and fixture uses `~/Library/LaunchAgents/dev.scenery.agent.plist`.

- [ ] **Step 1: Write the failing tests** in `install/macos_uninstall_tests.rs`:
  - `label_matches_the_pkg`: `assert_eq!(super::LABEL, scenery_core::pkg_mode::SYSTEM_AGENT_LABEL)` and `PLIST_FILENAME == "dev.scenery.agent.plist"`.
  - `uninstall_never_boots_out_the_pkg_agent`: `uninstall_with(<missing plist>, loaded=true, 501, <recording fake>, sink)` returns `NothingToRemove`, and the fake recorded no `bootout`.
  - `stand_down_removes_only_our_user_plist`: a fixture `~/Library/LaunchAgents/` holding `dev.scenery.agent.plist` and `sh.brew.scenery.plist`. Use a pure helper `stand_down_files(home: &Path) -> Vec<PathBuf>`: it returns only the first path, and only when that path exists.
- [ ] **Step 2: Run** `cargo test -p scenery-cli install::macos` and expect FAIL on the label and the new helper.
- [ ] **Step 3: Implement** the edits listed under Files. Add `pub(crate) fn stand_down_files(home: &Path) -> Vec<std::path::PathBuf>` in `macos.rs` and call it from `stand_down_user_agents`. Then update every test and fixture path listed.
- [ ] **Step 4: Regenerate fixtures and check scripts.** Run `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`; only the `status-*` / `remove-agent-*` path strings may change. Then `sh scripts/test_build_pkg.sh`, plus `grep -rn "com.scenery.agent" crates scripts packaging apps`. Expected: only keychain lines (`auth.rs:593`, `uninstall.rs:1451,1465`, `scripts/uninstall.sh:403`).
- [ ] **Step 5: Run the full Global Constraints test list.** All pass.
- [ ] **Step 6: Commit** `runner: one launchd label dev.scenery.agent on macOS (no migration)`.

### Task 2: `scenery doctor --json`, with text rendered from the same report

**Files:**
- Create: `crates/scenery-cli/src/doctor.rs` (report, checks, text renderer) and `crates/scenery-cli/src/doctor_tests.rs`.
- Modify: `crates/scenery-cli/src/main.rs`. `Command::Doctor` gains `#[arg(long)] json: bool`. `cmd_doctor` (1173-1285) becomes collect, then print JSON or `doctor::render_text`. Its probe helpers move into `doctor.rs` unchanged: `probe_daemon_socket`, `probe_oauth_listener_port`, `probe_registry`, `probe_scan_endpoint`, the `query_*` functions, `auto_manage_status_lines` data, `claude_code_callback_port_status`, `config_file_is_group_or_world_readable` and `sse_degraded_notice`. Make `status::mask_home` `pub(crate)`.
- Modify: `crates/scenery-cli/tests/app_contract.rs` (new fixture `doctor-signed-in.json`). Add `doctor-` to the skip list.

**Interfaces:**
- Produces (Rust): `#[derive(Serialize)] pub(crate) struct DoctorReport { schema: u32 /*1*/, command: &'static str /*"doctor"*/, runner_version: String, registry: String, checks: Vec<Check> }`. `#[derive(Serialize)] pub(crate) struct Check { id: &'static str, status: CheckStatus, detail: String }`. `#[serde(rename_all = "lowercase")] enum CheckStatus { Ok, Warn, Fail }`. `pub(crate) async fn collect(registry: &str) -> DoctorReport`. `pub(crate) fn render_text(r: &DoctorReport) -> String`. `pub(crate) fn text_label(id: &str) -> &'static str`. `pub(crate) fn version_check(bundled: &str, running: Option<&str>) -> Check`.
- Produces (JSON, for Task 5): `{"schema":1,"command":"doctor","runner_version","registry","checks":[{"id","status":"ok|warn|fail","detail"}]}`. Paths in `detail` are `~`-masked. Network failures use fixed words: `could not connect`, `timed out` or `HTTP <code>`. Exit 0 always, or 2 as root (`{"schema":1,"command":"doctor","error":"run_as_root"}`).

**Check ids**, in this order. Each row gives the id, its text label (Rust), its app label (`Copy`, Task 5) and its status rule:

| id | text label | app label | ok / warn / fail |
|---|---|---|---|
| `daemon_running` | `Daemon status:` | Runner running | socket answers / – / not |
| `service_installed` | `Daemon install:` | Starts when you log in | any agent plist (`presence::install_kind`), detail names kind + path / – / none |
| `signed_in` | `Auth:` | Signed in | `auth_tokens` row / – / none, or `user_revoked_at` set |
| `device_active` | `Device:` | This Mac is allowed | no `device_revoked_at` / – / set (detail: "run scenery auth pair") |
| `server_reachable` | `Registry:` | Scenery server reachable | `/health` 2xx / – / otherwise |
| `scan_service` | `Scan endpoint:` | Security scan service reachable | reachable / unreachable / – |
| `live_updates` | `SSE sync:` | Live updates from your organization | device registered, not degraded / `sse_degraded_since` set / not registered |
| `last_sync` | `Last sync:` | Synced recently | within 24 h / older or never / – |
| `tools_in_sync` | `Reconcile:` | Organization tools installed | 0 errors / errors > 0 / – |
| `skills_held` | `Held skills:` | No skills held back | none / list of slugs + reasons / – |
| `auto_manage` | `Auto-manage:` | Skills managed automatically | on, or off by org / waiting for the server / – |
| `upload_queue` | `Audit queue:` | Activity uploads | ≤ 1000 pending / more / – |
| `sign_in_helper` | `OAuth listener:` | Sign-in helper | `running on port N` / not running / – |
| `version_match` | `Version:` | Runner matches this app | equal / differs (detail `running X`) or unknown / – (never fail) |
| `claude_code_port` | `Claude Code callback port:` | Claude Code sign-in port free | free or held by Claude / held by another app / – (only when the entry exists) |
| `claude_code_config` | `Claude Code config:` | Claude Code settings private | owner-only / readable by others / – (only when the entry exists) |
| `state_db` | `state.db:` | Local database | present / – / missing, or the data folder cannot be opened |
| `restore_backups` | `Restore backups:` | Backups of your originals | always ok, detail `N.N MB in ~/…` or `none` |

If bootstrap fails, every check after `state_db` is `fail` with detail `could not open Scenery's data folder`, and JSON is still printed. Text output keeps the header lines (`Scenery runner version:`, `State directory:`, `Registry URL:`). It then prints one line per check: `format!("{:<17}{detail}{suffix}", text_label(id))`, where `suffix` is `""`, `"  (warning)"` or `"  (problem)"`. The m2/m3 acceptance scripts keep matching `Daemon install:` and `OAuth listener:`.

- [ ] **Step 1: Write failing unit tests** in `doctor_tests.rs`:
  - `version_check_warns_on_difference`: `version_check("2.8.3", Some("2.9.0"))` has status `Warn` and detail `"running 2.9.0"`. `Some("2.8.3")` gives `Ok`. `None` gives `Warn`, detail `"running version not known"`. No case gives `Fail`.
  - `every_id_has_a_text_label`: for each of the 18 ids above, `text_label(id)` is not empty, and the ids are unique.
  - `text_is_rendered_from_the_report`: a hand-built report with one `ok`, one `warn` and one `fail` check renders lines ending `""`, `"  (warning)"` and `"  (problem)"`, each starting with its text label.
  - `json_shape`: `serde_json::to_value(report)` has `schema == 1`, `command == "doctor"`, and statuses `"ok"`, `"warn"` and `"fail"`.
- [ ] **Step 2: Run** `cargo test -p scenery-cli doctor` and expect FAIL (no module).
- [ ] **Step 3: Implement `doctor.rs`** to the table above. `cmd_doctor(registry, json)` prints `serde_json::to_string_pretty` or `render_text`.
- [ ] **Step 4: Add the contract fixture.** In `app_contract.rs`, new home `controls`: user plist `~/Library/LaunchAgents/dev.scenery.agent.plist`, `sign_in(.., "https://dev.scenery.dev", true)`, and `meta.daemon_version = '0.0.1'`. Capture `doctor-signed-in.json` from `["doctor","--registry-url","http://127.0.0.1:9","--json"]` with exit 0. Assert `daemon_running` is `fail`, `server_reachable` is `fail` with detail containing `could not connect`, `version_match` is `warn`, and the detail of `service_installed` contains `~/Library/LaunchAgents/dev.scenery.agent.plist`. `normalize` already pins `runner_version`. Run with `SCENERY_UPDATE_APP_FIXTURES=1`, then without it.
- [ ] **Step 5: Run the full test list.** Also run `env -i HOME=<tmp> PATH=/usr/bin:/bin target/debug/scenery doctor` once. Expected: prints `Daemon install:` and `OAuth listener:` lines, exit 0.
- [ ] **Step 6: Commit** `runner: scenery doctor --json; text rendered from the same checks`.

### Task 3: `scenery sync status --json` and `scenery daemon restart --json`

**Files:**
- Create: `crates/scenery-cli/src/sync_status.rs` and `sync_status_tests.rs`. `cmd_sync_status` (main.rs 6393-6497) moves here.
- Create: `crates/scenery-cli/src/daemon_restart.rs` and `daemon_restart_tests.rs`.
- Modify: `main.rs`. `SyncCommand::Status { #[arg(long)] json: bool }`. `DaemonCommand::Restart { #[arg(long)] json: bool }`. The text paths render from the same structs.
- Modify: `install/macos.rs` (`restart_with(plan, launchctl)`) and `install/linux.rs` (reuse `restart()`).
- Modify: `tests/app_contract.rs` (fixtures `sync-status-signed-in.json`, `restart-brew.json`, `restart-not-installed.json`). Add `sync-status-` and `restart-` to the skip list.

**Interfaces:**
- Produces: `struct SyncStatusReport { schema: 1, command: "sync_status", sync_state: BTreeMap<String,String>, installations: Vec<InstallationRow> }`. `InstallationRow { skill_id, version, source, status /*"deactivated" or current_status*/, installation_id: Option<String>, installed_at: String }`. `fn collect(conn: &Connection) -> Result<SyncStatusReport>`. `fn render_text(&SyncStatusReport) -> String` produces today's table and headings. A `state.db` that cannot be read gives exit 1, with the error on stderr.
- Produces: `struct RestartReport { schema: 1, command: "restart", restarted: bool, running: bool, reason: &'static str /*"restarted"|"brew"|"not_installed"|"failed"*/, install_kind: Option<&'static str>, message: String }`. Exit 0 restarted, 1 failed, 2 refused (brew, not installed or root). `message` for brew is exactly `Homebrew runs Scenery on this Mac. Restart it with: brew services restart scenery`.
- Produces (macOS, pure): `enum RestartPlan { Refuse(&'static str), Kickstart, BootstrapThenKickstart(PathBuf) }` and `fn restart_plan(kind: Option<InstallKind>, loaded: bool, plist: Option<PathBuf>) -> RestartPlan`. `brew` gives `Refuse("brew")`. None gives `Refuse("not_installed")`. Loaded gives `Kickstart` (`kickstart -k gui/<uid>/dev.scenery.agent`). Not loaded gives `BootstrapThenKickstart(<per-user or pkg plist>)`. After acting, `running = wait_for_socket(.., 10 s)`.

- [ ] **Step 1: Write failing tests:**
  - `sync_status_tests::json_and_text_share_rows`: an in-memory DB with one `installed_skills` row (`deactivated = 1`). `collect` gives `status == "deactivated"`, and `render_text` contains `deactivated` and `=== Installation Records ===`.
  - `sync_status_tests::empty_db_says_no_installations`: the text contains `(no installations)` and the JSON `installations` is empty.
  - `daemon_restart_tests::restart_plan_refuses_brew` and `restart_plan_refuses_nothing_installed`.
  - `restart_plan_kickstarts_when_loaded`: argv is `["kickstart","-k","gui/501/dev.scenery.agent"]`.
  - `restart_plan_bootstraps_when_not_loaded`: for `user_agent` and for `pkg`, the plan bootstraps the matching plist path and then kickstarts.
- [ ] **Step 2: Run** `cargo test -p scenery-cli sync_status daemon_restart` and expect FAIL.
- [ ] **Step 3: Implement** both modules and the `--json` flags. Text `daemon restart` still prints `Scenery daemon restarted.` on success.
- [ ] **Step 4: Add contract fixtures.** On the `controls` home, insert one `installed_skills` row with `current_status = 'error'`, then capture `sync-status-signed-in.json` (`["sync","status","--json"]`, exit 0). On the existing `brew` home, capture `restart-brew.json` (`["daemon","restart","--json"]`, exit 2, `reason == "brew"`). On the scenario `home` (nothing installed), capture `restart-not-installed.json` (exit 2). The existing assertion that every `launchctl` call is `print` still holds. Regenerate the fixtures and check them.
- [ ] **Step 5: Run the full test list.**
- [ ] **Step 6: Commit** `runner: sync status --json and daemon restart --json`.

### Task 4: `scenery auth logout --json`, and the daemon drops the session

**Files:**
- Modify: `crates/scenery-cli/src/main.rs`. `AuthCommand::Logout` gains `#[arg(long)] json: bool`. `cmd_auth_logout` (5073) builds a `SignOutReport`: `revoke_session` returns `bool`, then the code calls `daemon_auth_reload(socket)` after clearing. Text prints `Logged out from <url>.` as today.
- Modify: `crates/scenery-daemon/src/lib.rs` `ensure_started`. When `current_credential_fingerprint` is `None`, it calls `self.note_token(None)` before falling through.
- Test: `crates/scenery-daemon/src/sync_retry_tests.rs`, new `crates/scenery-cli/tests/runner_controls_cli.rs`, and `tests/app_contract.rs` (fixtures `sign-out.json`, `sign-out-not-signed-in.json`; add `sign-out-` to the skip list).

**Interfaces:**
- Produces: `{"schema":1,"command":"sign_out","signed_out":bool,"session_revoked":bool,"daemon_notified":bool,"registry":"<url>","message":"..."}`. `signed_out` is false when no token was stored for `registry` (message `Not signed in to <url>.`). `session_revoked` is false when the revoke was skipped (PAT, empty refresh token) or failed (offline). `daemon_notified` is true when `daemon_auth_reload` did not return `DaemonDown`. Exit 0 (also when `signed_out` is false), 1 if clearing the tokens failed, 2 as root. No file outside the Scenery data folder and keychain is touched.

- [ ] **Step 1: Write failing tests:**
  - `sync_retry_tests::reload_after_sign_out_stops_sync_and_forgets_the_token`. Use the mockito register + SSE mocks of `retry_uses_in_memory_token_and_kick`. Start sync with a stored token and call `note_token(Some("mem-tok"))`. Then `scenery_core::auth::clear_tokens`. `ensure_started().await` is `false`, `is_started()` is `false`, and `retry_start_once().await` is not `RetryOutcome::Started`.
  - `runner_controls_cli::logout_json_offline_still_signs_out`: temp HOME, `env_clear`, `SCENERY_DISABLE_KEYCHAIN=1`, an `auth_tokens` row with a non-empty refresh token for `http://127.0.0.1:9`. `auth logout --registry-url http://127.0.0.1:9 --json` exits 0 with `signed_out` true, `session_revoked` false and `daemon_notified` false, and the `auth_tokens` row is gone.
  - `runner_controls_cli::logout_leaves_every_skill_in_place`: the same home plus `~/.agents/skills/notes/SKILL.md`, `~/.claude/skills/notes` (a symlink) and `restore-backups/x/f`. A recursive listing with hashes is identical before and after.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib sync_retry` and `cargo test -p scenery-cli --test runner_controls_cli`, and expect FAIL.
- [ ] **Step 3: Implement** the flag, the report and the daemon `note_token(None)`.
- [ ] **Step 4: Add contract fixtures.** On the `controls` home, after Tasks 2-3, capture `sign-out.json` (`["auth","logout","--registry-url","https://dev.scenery.dev","--json"]`, exit 0, `signed_out` true), then `sign-out-not-signed-in.json` (the same argv, exit 0, `signed_out` false). Regenerate the fixtures and check them.
- [ ] **Step 5: Run the full test list.**
- [ ] **Step 6: Commit** `runner: auth logout --json; a running daemon stops syncing at sign-out`.

### Task 5: App models, `RunnerClient` methods and pure presenters

**Files:**
- Create: `apps/macos/Sources/SceneryKit/Models/RunnerControls.swift` (decoded types) and `apps/macos/Sources/SceneryKit/Handover/RunnerSection.swift` (presenters and support text).
- Modify: `Runner/RunnerClient.swift`, `Runner/ProcessRunnerClient.swift`, `Copy.swift`, `Handover/StatusPresentation.swift` (drop `sync`, `lastSync`, `registry`).
- Test: create `Tests/SceneryKitTests/RunnerSectionTests.swift`. Modify `LaunchRouterTests.swift:246-266` (move the sync, last-sync and registry asserts to the new tests), `Support/FakeRunnerClient.swift` (records the new calls), `CopyTests.swift`.

**Interfaces:**
- Produces: `public struct DoctorReport: Codable, Equatable { schema: Int; runnerVersion: String; registry: String; checks: [DoctorCheck] }`. `public struct DoctorCheck: Codable, Equatable { id: String; status: CheckStatus; detail: String }`. `public enum CheckStatus: String, Codable { case ok, warn, fail, unknown }` (via `decodeOrUnknown`). `public struct SyncStatusReport: Codable, Equatable { schema; syncState: [String: String]; installations: [SyncInstallation] }`. `public struct RestartResult: Codable, Equatable { schema; restarted; running; reason: RestartReason; installKind: InstallKind?; message; var exitCode: Int32 }` with `RestartReason { restarted, brew, notInstalled = "not_installed", failed, unknown }`. `public struct SignOutResult: Codable, Equatable { schema; signedOut; sessionRevoked; daemonNotified; registry; message; var exitCode: Int32 }`.
- Produces (`RunnerClient`, each with a default that throws `RunnerError.helperMissing`): `func doctor(registry: String?) async throws -> DoctorReport`, `func syncStatus() async throws -> SyncStatusReport`, `func restartRunner() async throws -> RestartResult`, `func signOut(registry: String?) async throws -> SignOutResult`.
- Produces: `public struct RunnerRow: Equatable { label: String; value: String }`. `public struct RunnerSectionPresentation: Equatable { rows: [RunnerRow]; detailsUnknown: String?; restartVisible: Bool; brewRestartCommand: String?; signOutVisible: Bool }`, with `static func make(_ s: RunnerStatus, appInstalledAgent: Bool, toolErrors: Int?, now: Date) -> Self`. `public struct CheckRow: Equatable { label: String; status: CheckStatus; detail: String? }`, with `enum DoctorPresentation { static func rows(_ r: DoctorReport) -> [CheckRow]; static func label(for id: String) -> String? }`. `enum RunnerSupportText { static func make(appVersion: String, status: RunnerStatus?, check: DoctorReport?, sync: SyncStatusReport?) -> String }`.

**Copy (new `CopyKey` cases, exact strings):**
- Section and rows: `settingsRunnerTitle` "Runner", `settingsRunnerLocked` "Runner status and controls", `settingsScannerVersion` "Scanner version", `runnerRowState` "Status", `runnerStateRunning` "Running", `runnerStateStopped` "Stopped", `runnerRowAccount` "Account", `runnerRowServer` "Server", `runnerRowLastSync` "Last sync", `runnerLastSyncNever` "Not yet", `runnerRowVersion` "Version", `runnerVersionUnknown` "Not known", `runnerRowInstalledBy` "Installed by", `runnerInstalledApp` "This app", `runnerInstalledPkg` "Your IT department", `runnerInstalledBrew` "Homebrew", `runnerInstalledCommand` "The scenery command", `runnerRowToolErrors` "Organization tools with errors", `runnerDetailsUnknown` "Scenery could not read the runner's details. Try Refresh.", `runnerBrewRestartHint` "Homebrew runs the runner on this Mac. To restart it, run:", `runnerBrewRestartCommand` "brew services restart scenery".
- Buttons: `runnerRunCheck` "Run a check", `runnerRestart` "Restart runner", `runnerSignOut` "Sign out", `runnerRefresh` "Refresh", `runnerCopyForSupport` "Copy for support", `runnerCopied` "Copied".
- Progress and check results: `runnerChecking` "Running the check…", `runnerRestarting` "Restarting the runner…", `runnerSigningOut` "Signing out…", `runnerCheckOk` "Pass", `runnerCheckWarn` "Warning", `runnerCheckFail` "Problem".
- Check labels: `checkDaemonRunning` "Runner running", `checkServiceInstalled` "Starts when you log in", `checkSignedIn` "Signed in", `checkDeviceActive` "This Mac is allowed", `checkServerReachable` "Scenery server reachable", `checkScanService` "Security scan service reachable", `checkLiveUpdates` "Live updates from your organization", `checkLastSync` "Synced recently", `checkToolsInSync` "Organization tools installed", `checkSkillsHeld` "No skills held back", `checkAutoManage` "Skills managed automatically", `checkUploadQueue` "Activity uploads", `checkSignInHelper` "Sign-in helper", `checkVersionMatch` "Runner matches this app", `checkClaudeCodePort` "Claude Code sign-in port free", `checkClaudeCodeConfig` "Claude Code settings private", `checkStateDb` "Local database", `checkRestoreBackups` "Backups of your originals".
- Restart confirm and results: `restartConfirmTitle` "Restart the runner?", `restartConfirmBody` "Sync pauses for a few seconds while the runner starts again.", `restartConfirmButton` "Restart", `runnerRestarted` "The runner was restarted.", `runnerRestartNotAnswering` "The runner was restarted but is not answering yet. Try Refresh in a minute.", `runnerRestartFailed` "The runner could not be restarted: %@".
- Sign out confirm and results: `signOutConfirmTitle` "Sign out of Scenery on this Mac?", `signOutConfirmBody` "Sync stops on this Mac and the app goes back to the free version. Your skills, plugins and backups stay exactly where they are.", `signOutConfirmBodyRemoves` "The background runner this app installed is removed too.", `signOutConfirmButton` "Sign out", `runnerSignedOut` "Signed out. Your skills stay where they are.", `runnerSignedOutOffline` "Signed out on this Mac. Scenery could not reach the server, so the session there ends when it expires.", `runnerSignOutFailed` "Sign out did not finish: %@", `runnerSignedOutAgentKept` "Signed out. The runner this app installed could not be removed; Scenery tries again the next time it opens.", `runnerSignedOutNotSignedIn` "This Mac was not signed in.".

- [ ] **Step 1: Write failing tests** in `RunnerSectionTests.swift`:
  - `decodes_every_new_fixture`: `doctor-signed-in.json`, `sync-status-signed-in.json`, `restart-brew.json`, `restart-not-installed.json`, `sign-out.json` and `sign-out-not-signed-in.json` decode with `schema == 1`.
  - `every_check_id_has_a_label`: all 18 ids from Task 2 give a non-nil `DoctorPresentation.label`, and `label(for: "daemon_running") == "Runner running"`.
  - `unknown_check_id_uses_detail`: `DoctorCheck(id: "new_thing", status: .warn, detail: "x is odd")` gives `CheckRow(label: "x is odd", status: .warn, detail: nil)`. An unknown status decodes as `.unknown`.
  - `stopped_runner_shows_stopped`: `status-user-agent-signed-in.json` (`daemon_running` false) gives the row `Status`/`Stopped`, row `Server` = `https://dev.scenery.dev`, row `Account` = `Signed in as ada@example.com · Example Co`, and row `Version` = `2.9.0`.
  - `brew_hides_restart_and_names_the_command`: `status-brew-old-daemon.json` gives `restartVisible == false`, `brewRestartCommand == "brew services restart scenery"`, and the row `Version` = `Not known`.
  - `pkg_and_user_agent_offer_restart`, `sign_out_visible_only_when_signed_in`, `tool_errors_row_only_when_nonzero`.
  - `fallback_status_says_details_unknown` (`detailsKnown == false`): rows are only `Installed by`, and `detailsUnknown == "Scenery could not read the runner's details. Try Refresh."`.
  - `support_text_lists_every_check`: contains the app version and each check as `id: status: detail`, and contains no `~` expansion of HOME.
  - `process_client_argv` (with `ScriptedExecutor`):
    - `doctor(registry: "https://dev.scenery.dev")` runs `["doctor","--registry-url","https://dev.scenery.dev","--json"]`.
    - `syncStatus()` runs `["sync","status","--json"]`.
    - `restartRunner()` runs `["daemon","restart","--json"]`, and exits 0, 1 and 2 all decode with `exitCode` set.
    - `signOut(registry: nil)` runs `["auth","logout","--json"]`.
    - Schema 2 throws `.incompatibleSchema(2)`.
  - `fake_clients_still_compile`: a minimal `RunnerClient` that implements only the old methods. `try await doctor(registry: nil)` throws `.helperMissing`.
  - In `CopyTests`, the new keys hold the exact strings above.
- [ ] **Step 2: Run** `apps/macos/scripts/test.sh --filter RunnerSectionTests` and expect FAIL.
- [ ] **Step 3: Implement** the types, the defaults, the `ProcessRunnerClient` methods (timeouts: doctor 60 s, sync status 30 s, restart 60 s, sign out 60 s), the presenters and Copy. Remove `sync`, `lastSync` and `registry` from `StatusPresentation`, and move those asserts.
- [ ] **Step 4: Run** `apps/macos/scripts/test.sh` and expect all to pass (count above 582).
- [ ] **Step 5: Commit** `app: runner controls models, client calls and presenters`.

### Task 6: AppModel: check, restart, sign out, the record rule, and Settings from Status

**Files:**
- Create: `apps/macos/Sources/SceneryKit/App/AppModel+Runner.swift`.
- Modify: `App/AppModel.swift`. Add `Route.settings`. Make `status` `internal(set)`, and make `refreshStatus`, `handover`, `enableRecords`, `leftoverAgent` and `registry` internal. Change `canOpenSettings`. In `finishLeftoverEnable`, the signed-in branch no longer clears the record.
- Modify: `Handover/EnableModel.swift`. On success, keep the record when `record.appInstalledAgent`, else clear it. `removeIfAppInstalled` moves to `Handover/EnableRecordStore.swift` as `public enum AppAgent { static func removeIfAppInstalled(records: EnableRecordStore, client: HandoverClient) async -> AppAgentRemoval }`, with `AppAgentRemoval { removed, nothingToRemove, failed, refused, notTheApps }`. `EnableModel` calls it.
- Modify: `App/PresentationCoordinator.swift`: `case restartRunnerConfirm, signOutConfirm`.
- Test: create `Tests/SceneryKitTests/RunnerControlsModelTests.swift`. Modify `EnableRecoveryTests.swift`: rename `record_is_written_before_install_and_cleared_on_success` to `…_and_kept_on_success_when_the_app_installed_it`, rename `leftover_record_signed_in_clears_and_shows_status` to `leftover_record_signed_in_is_kept_and_shows_status`, and change `cancel_after_login_succeeded_is_success` (line 142) to expect the record kept. Modify `Support/FakeRunnerClient.swift` to give canned answers for the new calls.

**Interfaces:**
- Consumes: Task 5 types and `RunnerClient` methods. `HandoverClient.removeAgentAfterFailedSignIn()`.
- Produces on `AppModel`:
  - `public var runnerControlsVisible: Bool`: `!leftoverAgent && (status?.hasRunner == true || handedOver)`.
  - `@Published public internal(set) var runnerCheck: DoctorReport?`, `runnerSync: SyncStatusReport?`, `runnerWork: RunnerWork?` (`enum RunnerWork { case checking, restarting, signingOut }`) and `runnerMessage: String?`.
  - `public var runnerSection: RunnerSectionPresentation?`, which is nil in free mode.
  - `public func refreshRunner() async`, `public func runCheck() async`.
  - `public func requestRestart()`, `cancelRestart()`, `func restartRunner() async`.
  - `public func requestSignOut()`, `cancelSignOut()`, `func signOut() async`.
  - `public var signOutConfirmation: Confirmation`.
  - `public func openSettingsFromStatus()`, `public func closeStandaloneSettings()`.
  - `public var supportText: String`.
  - `canOpenSettings` is true on Results (as today), or when `route == .status` and no sheet is showing.

- [ ] **Step 1: Write failing tests** in `RunnerControlsModelTests.swift`, using `FakeRunnerClient`, `FakeHandoverClient` and fixture statuses:
  - `free_mode_runs_no_runner_command`: with `status-none.json`, `refreshRunner()`, `runCheck()`, `restartRunner()` and `signOut()` record no new runner or handover call, and `runnerSection == nil`.
  - `check_runs_doctor_with_the_status_registry_then_sync_status`: the calls are `[.doctor("https://dev.scenery.dev"), .syncStatus]`, and `runnerCheck` is set.
  - `restart_reads_status_after_and_blocks_other_actions`: while the fake's restart is suspended, `runnerWork == .restarting`, `isBusy` is true, and `runCheck()` records nothing. After it finishes, one more `status()` call is recorded and `runnerMessage == "The runner was restarted."`.
  - `restart_hidden_for_brew_does_nothing`: with `status-brew-old-daemon.json`, `restartRunner()` records no call.
  - `sign_out_passes_the_status_registry`: the call is `.signOut("https://dev.scenery.dev")`.
  - `sign_out_removes_only_the_agent_the_app_installed`: a record `agentExisted: false`, then sign out. The handover records `removeAgent`, the record is cleared, `handedOver == false`, and the route follows `LaunchRouter.route` with the refreshed status.
  - `sign_out_keeps_an_agent_the_app_did_not_install`: no record, so `removeAgent` is never called.
  - `brew_signed_out_keeps_runner_section_without_sign_out`: after sign out with a brew status that is not signed in, `runnerControlsVisible` is true and `runnerSection?.signOutVisible == false`.
  - `sign_out_offline_says_so`: `sessionRevoked == false` gives `runnerMessage == "Signed out on this Mac. Scenery could not reach the server, so the session there ends when it expires."`.
  - `sign_out_agent_removal_failure_keeps_record`: the removal `exitCode` is 1, so the record is kept and the message is `runnerSignedOutAgentKept`.
  - `settings_opens_from_status`: with no saved scan, `openSettingsFromStatus()` gives `route == .settings`, and `closeStandaloneSettings()` gives `.status`. With a saved scan, it gives `route == .results` and `settingsShowing == true`. `canOpenSettings` is true on `.status`.
  - `launch_with_kept_record_and_signed_in_writes_nothing`: start with a kept record and a signed-in status. The app folder listing is unchanged, and the record still loads.
- [ ] **Step 2: Run** `apps/macos/scripts/test.sh --filter RunnerControlsModelTests` and expect FAIL.
- [ ] **Step 3: Implement** the code under Files. Sign-out order:
  1. Show the confirm sheet (`signOutConfirmation`; the body adds `signOutConfirmBodyRemoves` when the record says the app installed the agent).
  2. Call `runner.signOut(registry: status?.registry)`.
  3. Call `AppAgent.removeIfAppInstalled`.
  4. Set `handedOver = false`.
  5. Call `refreshStatus()`.
  6. Set the route with `LaunchRouter.route`.
  7. Set the message.
- [ ] **Step 4: Run** `apps/macos/scripts/test.sh` and expect all to pass.
- [ ] **Step 5: Commit** `app: runner check, restart and sign out in the model; Settings from Status`.

### Task 7: Views: Runner section, About label, Status screen, snapshots

**Files:**
- Modify: `apps/macos/Sources/SceneryApp/Views/SettingsView.swift`. Add a `section(.settingsRunnerTitle)` right above About. The About runner row uses the label `.settingsRunnerVersion` when `model.runnerControlsVisible`, else `.settingsScannerVersion`. `.task` calls `loadRunnerVersion()` and then `refreshRunner()`.
- Create: `Sources/SceneryApp/Views/RunnerSectionView.swift` and `Sources/SceneryApp/Bridges/Pasteboard.swift` (`enum Pasteboard { static func copy(_ text: String) }`, using `NSPasteboard.general`).
- Modify: `Views/RootView.swift` (`case .settings`: `ScnCardScreen { Back button (.back) + SettingsView }`), `Views/StatusView.swift` (drop the sync, last-sync and registry lines; add `Button(Copy.text(.openSettings)) { model.openSettingsFromStatus() }`), `SceneryApp.swift` (`openSettings` on Status calls `openSettingsFromStatus()`), `Views/PresentationHost.swift` (the two new confirmations, reusing `ConfirmationSheet`), and `Snapshot/SnapshotRenderer.swift` (`FixtureRunner` answers the new calls from the Task 2-4 fixtures; new scenarios).

**Interfaces:**
- Consumes: Task 6 `AppModel` members, Task 5 presenters and Copy.

**Layout.** Paid mode shows:
- The rows, label in `Theme.Font.small`/`textMuted` and value in `Theme.Font.mono` with `.textSelection(.enabled)`.
- `detailsUnknown` as a `.scnNotice(tone: .blue)`.
- For brew, the hint plus a mono, selectable command line.
- `runnerMessage`.
- Buttons: Run a check (primary sm), Restart runner (secondary sm, when `restartVisible`), Sign out (danger sm, when `signOutVisible`), and Refresh (secondary sm). All are disabled while `isBusy`, with a small `ProgressView` and the `runnerWork` text.
- After a check: one row per `CheckRow`. The icon is `checkmark.circle.fill` (`Theme.green`), `exclamationmark.triangle.fill` (`Theme.orange`) or `xmark.octagon.fill` (`Theme.red`), with `.accessibilityLabel` set to the status word. Then the label, the detail in mono and selectable, and "Copy for support", which shows "Copied" until the next action.

Free mode shows one row: `Image(systemName: "lock.fill")` and `settingsRunnerLocked`, with `.help(Copy.text(.teamsLockHelp))` and the same accessibility label, as in `TableChrome.swift:88-97`. It is not clickable.

- [ ] **Step 1: Add snapshot scenarios** in `SnapshotRenderer.swift`:
  - `settings-runner-paid` (`status-user-agent-signed-in.json`, after `runCheck()`).
  - `settings-runner-brew` (`status-brew-old-daemon.json`).
  - `settings-standalone` (paid, no saved scan, `openSettingsFromStatus()`).
  - `status-signed-in` updated (no agent, last-sync or registry lines; Open Settings shown).
  - The existing `results-settings` shows the locked row and "Scanner version".
- [ ] **Step 2: Build and render.** Run `cd apps/macos && swift build`, then `scripts/snapshots.sh <scratch dir>`. Expected: each new PNG exists in light and dark at both sizes. Look at each one:
  - no clipped text at the minimum size;
  - the Runner section sits above About;
  - the locked row shows only in free mode.
- [ ] **Step 3: Run** `apps/macos/scripts/test.sh` and the Rust list once more. All pass.
- [ ] **Step 4: Commit** `app: Runner section in Settings, Scanner/Runner version, Settings from Status`.
