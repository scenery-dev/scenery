# Windows Runner, Plan 4 of 5: Clients Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On Windows x64, a signed-in runner wires Claude Code (HTTP + OAuth or stdio), Claude Desktop, Codex, Cursor, Gemini CLI, the Antigravity CLI, Windsurf and VS Code, writes and removes IT's MCP entries and Claude Code plugins, starts IT-approved stdio MCP servers (`npx`, `uvx` and other `.cmd` launchers) with no console window, registers the PC under its computer name, and records every config edit so it can be restored exactly. `require_client_config_ready` is gone; `scenery uninstall` stays held for Plan 5.

**Architecture:** Three new seams carry the Windows differences: `scenery_ipc::home::{roaming_app_data, local_app_data}` (the `%APPDATA%` and `%LOCALAPPDATA%` folders, moved under the test home in debug builds), `scenery_mcp::command_resolve` (one resolver for the `claude` probe and every stdio server: `<name>.exe`, then `<name>.cmd`, never the extensionless npm shim or the `.ps1`, started with no console window), and a kill-on-close job object per stdio child. Client paths get their Windows branches in `scenery-mcp/src/setup.rs`; the entry shape and the stale-entry rules learn `.exe`, `.cmd` and case-insensitive paths. Only after the marker lookup is fixed and the paths and entry shape are tested is the client-config gate lifted, site by site, then the wire loop is started and the gate deleted.

**Tech Stack:** Rust 1.99.0 (pinned), `windows-sys` 0.61, `toml_edit`, `jsonc-parser`, mockito, the EC2 build box `scenery-wintest` (Windows Server 2025, x64, Defender on), the Windows 11 ARM64 VM `scenerywin` (owner at the screen).

**Spec:** `docs/superpowers/specs/2026-12-06-windows-runner-design.md`, including its Findings and the owner's Antigravity decision of 2026-12-31 (recorded in sections 6 and 8, the findings list and findings 2 and 3, and under Decisions). This plan covers "Order of work" step 5: design section 8, the Antigravity verify item of section 6, and the client-config half of section 5. Plans 1, 2 and 3 are done; this plan starts at `main` as of `c1abe8eb`.

## Order against the other plans

Plan 3 has landed (card `WINDOWS P3` Done) and so has the plugin reinstall work (`e1204e12`, `c1abe8eb`: a plugin installed at another version is replaced with the version the backend names; `plugin_marketplace.rs`, `plugin_bookkeeping.rs`, `reconciler.rs` and new tests in `plugin_reconciler_tests.rs`, which are gated on Windows with the other Claude plugin tests and are un-gated here). This plan assumes what Plan 3 handed over: `scenery_core::home::home_dir()` and `HomeOverride`; `write_atomic` replaces with `ReplaceFileW`, keeps the access list and retries sharing violations; `links` makes junctions; `path_key::same_place`; every upload masked and guarded on Windows; the client-config gate at the sites listed in Task 7 and Task 8.

When this plan lands, Plan 5 (Package) may assume: no client-config hold exists anywhere; the wire loop runs on Windows with `WirePolicy::FirstTimeOnly` (Plan 5's managed-install check makes it `Enforce` and gives `pkg_expected_bin` its MSI path); every config edit Scenery makes on Windows has a restore-journal entry that `uninstall::restore_from_journal_in` restores byte for byte (Task 12); stdio children live in a kill-on-close job, so stopping the daemon stops them; `scn` resolves to `scenery.exe` in every entry. Plan 5 owns `scenery uninstall` (still `require_package_ready`), stopping this user's shims at removal, Credential Manager clean-up, the MSI, the supervisor and signing.

## Global Constraints

- Target `x86_64-pc-windows-msvc`, Windows 11 (Windows 10 22H2 stays untested for now, owner 2026-12-21). Static C runtime; no VC++ redistributable, no PowerShell module, no .NET, no Developer Mode.
- Windows API calls go through `windows-sys` 0.61 only. The one new dependency line is `windows-sys` on `scenery-mcp`'s existing `[target.'cfg(windows)'.dependencies]` (Task 3): the resolver reads the stored `Path` values and the stdio children need job objects and `CREATE_NO_WINDOW`, and `scenery-mcp` is where both run (the shim links it without `scenery-core`). No new crate.
- A secret is never logged, never in an error message, never in argv. No token or local key value in any output, test assertion message or log line (the H3 local key in Claude Code's HTTP entry included).
- Tests never write into a real user profile or a real `state.db`: every Windows test that touches a client path uses `HomeOverride` (which also moves `SCENERY_TEST_DATA_DIR`), and the new app-data seam (Task 2) follows `SCENERY_TEST_HOME`. Integration tests snapshot the real profile before and after, as `windows_not_ready.rs` does.
- Nothing reached through a reparse point inside a skill tree is read, written, moved, deleted or re-permissioned through the link. A client config that is a symlink is written through it as on macOS (`setup::resolve_symlink_target`); a config that is a non-link reparse point (an online-only file) is never written: the write fails naming the file.
- Client config writes go through `scenery_core::atomic_file::write_atomic` (keeps the access list, retries sharing violations, then fails naming the file). A config another program holds open is never corrupted and never loses the user's other entries; an edit is member by member (`config_edit`), never a re-serialisation of the user's file, except `~/.claude.json` under `modify_claude_json` as today.
- Windows account name is hidden only in file paths and free-text error fields, not inside tool names. Text that still holds the user's name after masking is cut and the rest sent, with a local log line. Every upload stays masked and guarded (`scenery_core::upload_guard`); every new uploaded field that can carry a path or free text (the stdio "not found" error, Task 4) goes through it. The computer name is sent as itself only as the device label at registration (Task 6).
- No free mode, no `local`/`market` commands on Windows (`not_offered_on_windows` stays). MSI is the only Windows installer. No backwards-compatibility shims and no old-runner compatibility; no Windows layout migration.
- Nothing changes for macOS and Linux users: Unix entries, paths, tree hashes and upload bodies stay byte for byte as today. Every Windows branch is `cfg(windows)`; a shared function that changes shape keeps its Unix tests green unchanged.
- Resource budget is a release gate: idle under 0.1% CPU (under 0.6 s per 10 min) and under 50 MB. Idle is already about 700 ms per 10 min on the build box (board card "WINDOWS: idle CPU about 700 ms per 10 min, over the 600 ms release gate"). Starting the wire loop must not raise it; Task 14 measures before and after on the build box and records both on that card.
- Gates for every task: `cargo fmt --all`; `cargo clippy --workspace --locked -- -D warnings` clean on macOS; `scripts/win-check.sh clippy` and `scripts/win-check.sh test` on the build box (`./devbox.sh start win` in `../scenery-backend`, stopped afterwards). Integration tests run with `scripts/win-check.sh run -- cargo test -p <crate> --test <name> --locked -- --test-threads=1`. Never `--include-ignored`.
- No em dashes in added doc text. No TODO lists in code or docs: an open item becomes a board card (component `runner`), named in the task as "file a card".
- Git: commit and push directly to `main`. No Claude co-author or session trailers; commit messages are one plain sentence. The weekday 9am to 5pm ET rule is off through 2027-01-04 and applies again after.
- Unix-only tests stay gated with `#[cfg(unix)]` and a `// Windows: <reason> (<owner>).` comment, never deleted. When this plan ends, `grep -rn "Clients plan" crates` prints nothing.
- Steps that need the owner at the VM's screen are only in Task 15, and no other task waits for them.

## Review Focus

1. **A client config another program holds open, or rewrites while Scenery writes.** Claude Code and Claude Desktop rewrite their files while running. Expected: Scenery's write is retried, then fails naming the file with the file untouched, nothing journaled as done, and the next wire pass writes it. Task 12, `a_held_config_file_fails_named_and_untouched`.
2. **A profile path with a space or a non-ASCII letter** (`C:\Users\Zoë Smith`). Expected: the JSON and TOML entries name the exe exactly, parse back, and the journal target is the stored path. Task 5, `entry_survives_a_profile_path_with_a_space_and_non_ascii`.
3. **A console window flashes, or a stopped server leaves `node.exe` running.** The hidden daemon runs `claude --version` and `npx.cmd`. Expected: no console window on any child, and stopping a server ends its whole tree. Task 4, `windows_child_has_no_console_window` and `stopping_a_server_ends_its_children`.
4. **An npm CLI installed as an extensionless script, a `.cmd` and a `.ps1`.** Expected: the resolver takes the `.cmd`, never the script `where.exe` lists first or the `.ps1` PowerShell picks (Restricted on Windows 11 Home). Task 3, `npm_triple_resolves_to_the_cmd`.
5. **An entry that reads as stale every minute** (the exe path in another case, `scn.cmd`, a `\\?\` prefix). Expected: one rewrite at most, then no write and no parse on later passes, so the wire loop costs nothing idle. Task 5, `a_second_wire_pass_writes_nothing`.

## Plan's calls

Each is marked where it lands; the reasons are in the owning task.

1. **Cursor** keeps `~/.cursor/mcp.json` (`mcpServers`) on Windows; `%APPDATA%\Cursor\User\settings.json` is not written (Task 2).
2. **Antigravity IDE and Antigravity 2.0** are out of scope (Task 2, "Out of scope").
3. **Claude Desktop from the Microsoft Store** is wired at its package folder's `LocalCache\Roaming\Claude\claude_desktop_config.json` when a `Claude_*` package folder exists, as a second client "Claude Desktop (Store)" (Task 2).
4. **The per-server MCP entry** (`pusher::push_mcp`) names the absolute `scenery.exe` on Windows, not the bare word (Task 5).
5. **Resolver search order:** per folder `.exe` before `.cmd`; folders from the process `PATH`, then the stored user and machine `Path` values, then known install folders (Task 3).
6. **Stdio children** start with `CREATE_NO_WINDOW` and are put in a kill-on-close job right after spawn; a grandchild started in that instant is not caught (Task 4).
7. **A stdio command Windows cannot find** is refused at the launch gate and reported to the portal as `error` with a fixed text naming only the command (Task 4).
8. **The legacy command-skill de-bloat and the VS Code `settings.json` migration stay Unix-only** (Task 8).
9. **Device label:** the DNS host name, then the NetBIOS name; `HOSTNAME` is not read on Windows. Machine id: `MachineGuid` from the 64-bit registry view (Task 6).
10. **`~/.claude.json` access list** is made owner-only before the HTTP entry's local key is written into it, when it grants access beyond the user, SYSTEM and Administrators (Task 5).
11. **Hold-only code is deleted** with the gate: `require_client_config_ready`, `PlatformNotReady`, `is_platform_hold`, `first_config_hold`, `record_revocation_only`, `CLIENT_CONFIG_TOOLS` (Tasks 7 and 11).
12. **Claude Code "app present" on Windows** checks only its known install folders (the WinGet link and `~/.local/bin`), never a `PATH` walk, so the minute poll stays cheap (Task 2).

## File map

| Area | Create | Modify |
|---|---|---|
| Spec | (none) | (done before this plan: the Antigravity decision) |
| Marker lookup | (none) | `crates/scenery-daemon/src/managed_paths/marker.rs`, `marker_tests.rs`, `crates/scenery-core/src/state.rs` (`stored_entry` public) |
| Paths | (none) | `crates/scenery-ipc/src/home.rs`, `crates/scenery-core/src/home.rs` (doc), `crates/scenery-mcp/src/setup.rs` |
| Resolver | `crates/scenery-mcp/src/command_resolve.rs`, `command_resolve_tests.rs`, `crates/scenery-mcp/examples/echo_mcp.rs` | `crates/scenery-mcp/Cargo.toml`, `lib.rs`, `setup.rs` (`detect_claude_code_version`) |
| Stdio children | (none) | `crates/scenery-mcp/src/stdio_process.rs`, `aggregator_stdio_tests.rs`, `crates/scenery-daemon/src/launch_gate.rs`, `launch_gate_tests.rs`, `sync/reconciler.rs` |
| Entry shape | (none) | `crates/scenery-mcp/src/setup.rs`, `ownership.rs`, `ownership_tests.rs`, `crates/scenery-daemon/src/managed_paths/pusher.rs` (`scenery_mcp_entry`) |
| Identity | (none) | `crates/scenery-core/src/scan_identity.rs`, `scan_identity_tests.rs`, `mask_context.rs`, `upload_guard.rs` (doc), `crates/scenery-cli/src/main.rs` (`auth pair`) |
| Gate sites | (none) | `pusher.rs`, `plugin_marketplace.rs`, `sync/reconciler.rs`, `sync/sse_client.rs`, `managed_paths/drift.rs`, `managed_paths/mod.rs`, `native_cleanup.rs`, `crates/scenery-daemon/src/lib.rs`, `crates/scenery-mcp/src/tools.rs`, `crates/scenery-core/src/platform.rs`, `crates/scenery-cli/src/main.rs` |
| Sweep | (none) | `crates/scenery-daemon/src/sync/revoke_sweep.rs`, `revoke_sweep_windows_tests.rs` |
| Tests | (none) | every file `grep -rln "Clients plan" crates` lists, `crates/scenery-cli/tests/{windows_not_ready.rs, windows_daemon.rs}`, `crates/scenery-cli/src/uninstall.rs` (one Windows test) |
| Docs | (none) | `CLAUDE.md` (runner) |

## Parallel groups

- **Group A (together):** Tasks 1, 2, 3, 6. Disjoint files except one `mod` line in `scenery-mcp/src/lib.rs` (Task 3).
- **Then:** 4 (needs 3); 5 (needs 2); 10 (needs 2).
- **Gate chain, in order:** 7 (needs 1, 4, 5), 8, 9 (needs 2, 3, 5, 8), 11 (needs 7, 8, 9), 12 (needs 9).
- **Box and owner:** 13 (needs 6, 10, 11, 12), 14 (needs 13), 15 (needs 14).

---

### Task 1: The MCP marker lookup keeps the JSON key verbatim

Closes the card "WINDOWS P4: MCP marker lookup mangles JSON keys (MarkerIndex::lookup)". `MarkerIndex::lookup` (`marker.rs:650-688`) runs `path_key::stored` over the whole `<config path>:<key>` text, so on Windows a key such as `acme/x` becomes `acme\x` and misses its row; `state::path_row_key` was fixed in `ac966e56`, this lookup was not. On Windows a `<file>:<key>` text is also an alternate data stream name, so it must never reach a file-system call.

**Files:**
- Modify: `crates/scenery-core/src/state.rs:1195` (`stored_entry` becomes `pub`), `crates/scenery-daemon/src/managed_paths/marker.rs:579-705` (`load`, `lookup`, `canonical`)
- Test: `crates/scenery-daemon/src/managed_paths/marker_tests.rs`

**Interfaces:**
- Produces: `pub fn scenery_core::state::stored_entry(text: &str) -> String` (unchanged body). `MarkerIndex::load` puts no row whose stored text has a key (Windows: `split_entry` finds one; Unix: `kind == "mcp"`) into `by_canonical`; `MarkerIndex::lookup(dir)` computes `raw = stored_entry(&dir.to_string_lossy())` and, for a text with a key, answers from `by_raw` and (Windows) `same_stored_entry` only, never `canonical`.

- [ ] **Step 1: Write the failing tests** (`marker_tests.rs`):

```rust
#[cfg(windows)] #[test] fn mcp_marker_lookup_keeps_the_key_verbatim() {
    // rows (kind "mcp"): r"C:\Users\u\.claude.json:acme/x", r"C:\Users\u\.claude.json:a\b",
    // r"C:\Users\u\.claude.json:x/..", r"C:\Users\u\.claude.json:k/", r"C:\Users\u\.claude.json:Foo"
    // idx.lookup(r"c:\users\U\.CLAUDE.json:acme/x") is the acme/x row; likewise each other key, spelled
    // with the path in another case; lookup(r"C:\Users\u\.claude.json:foo") is None; lookup(r"...:acme\x") is None.
}
#[cfg(windows)] #[test] fn an_mcp_marker_text_is_never_opened_as_a_stream() {
    // tmp\.claude.json exists and has an alternate data stream "k" (fs::write(tmp\.claude.json:k, b"x"));
    // row r"<junction to tmp>\.claude.json:k"; idx.lookup(r"<tmp>\.claude.json:k") is None (no canonical match
    // for a keyed text), and the stream's bytes are unchanged afterwards.
}
#[test] fn skill_rows_still_match_through_a_link() { /* existing behaviour: a skill row found through its link, every platform */ }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib marker -- --test-threads=1`. Expected: `mcp_marker_lookup_keeps_the_key_verbatim` FAILS on `acme/x`.
- [ ] **Step 3: Implement** the Interfaces above.
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-daemon --lib marker`. Expected: PASS.
- [ ] **Step 5: Commit.** `The MCP marker lookup keeps the JSON key as written and never opens a keyed text as a path.` Move the card to Done.

---

### Task 2: Windows paths for every client

**Files:**
- Modify: `crates/scenery-ipc/src/home.rs` (two functions), `crates/scenery-mcp/src/setup.rs` (`claude_code_app_present:1285`, `claude_desktop_config_path:1306`, `antigravity_configs:1331` doc only, `vscode_user_dir:1375`, `detect_ai_clients_in:520`, a new `windows_client_config_dirs`)
- Test: `setup.rs` tests (the 14 gates labelled "AI-client config locations and files differ on Windows (Clients plan)")

**Interfaces:**
- Produces (`scenery-ipc/src/home.rs`):

```rust
/// Windows: %APPDATA% (dirs::config_dir, the Roaming known folder). Debug builds with
/// SCENERY_TEST_HOME set: <that home>\AppData\Roaming. Unix: None.
pub fn roaming_app_data() -> Option<PathBuf>;
/// Windows: %LOCALAPPDATA% (dirs::data_local_dir). Debug builds with SCENERY_TEST_HOME set:
/// <that home>\AppData\Local. Unix: None.
pub fn local_app_data() -> Option<PathBuf>;
```

- Produces (`setup.rs`, Windows branches; Unix branches unchanged):

| Client | Windows config file | Detected when |
|---|---|---|
| Claude Code | `~\.claude.json` (`mcpServers`) | `~\.claude`, `~\.claude.json`, or `claude_code_app_present` |
| Claude Desktop | `roaming\Claude\claude_desktop_config.json` (`mcpServers`) | `roaming\Claude` exists |
| Claude Desktop (Store) | `local\Packages\<Claude_*>\LocalCache\Roaming\Claude\claude_desktop_config.json` | a real folder `Claude_*` in `local\Packages` |
| Cursor | `~\.cursor\mcp.json` (`mcpServers`) | `~\.cursor` exists |
| Windsurf | `~\.codeium\windsurf\mcp_config.json` | unchanged |
| VS Code | `roaming\Code\User\mcp.json` (`servers`) | `roaming\Code\User` exists |
| Gemini CLI | `~\.gemini\settings.json` | unchanged |
| Antigravity (CLI) | `~\.gemini\config\mcp_config.json` | unchanged (`~\.gemini\config` exists) |
| Codex | `~\.codex\config.toml` | unchanged |

```rust
/// Windows: the folders that hold a Windows-only client config (roaming\Claude, roaming\Code\User,
/// and the Store build's LocalCache\Roaming\Claude when found). Unix: empty. For the revoke sweep (Task 10).
pub fn windows_client_config_dirs() -> Vec<PathBuf>;
```

- `claude_code_app_present` on Windows: `local\Microsoft\WinGet\Links\claude.exe` or `~\.local\bin\claude.exe` exists (`symlink_metadata`, the WinGet link is a symlink). Plan's call 12: no `PATH` walk here; it runs every minute.
- The Store folder lookup lists `local\Packages` once and is memoised against that folder's modified time (one `metadata` call per pass while nothing is installed or removed), first match by sorted name. Plan's call 3: the Store build reads that file (Anthropic's "User identity and local data" page and anthropics/claude-code #26073, #25579, finding 3) and is not tested; writing an entry the app does not read costs nothing, and the package suffix may differ between machines, hence the search.
- Plan's call 1 (Cursor): finding 3 shows only that Cursor's own CLI writes `%APPDATA%\Cursor\User\settings.json`; it does not show the agent ignores `~/.cursor/mcp.json`, Cursor's documented global MCP file on every platform. Writing both could list the server twice. Task 15 Step 5 is the owner's check; if Cursor's agent does not read `~/.cursor/mcp.json`, file a card to move the adapter.
- Plan's call 2 and the `antigravity_configs` doc: replace the claim that "the CLI, IDE and app share" the file with what finding 3 observed: the CLI (`agy`) writes `~/.gemini/config/mcp_config.json`; the IDE writes `%APPDATA%\Antigravity IDE\User\mcp.json`, which Scenery does not wire; the 2.0 app wrote nothing. The IDE is left out because finding 3 shows only where the IDE's CLI writes, not which file its agent reads, so including it is neither free nor verifiable; the 2.0 app has no evidence at all.

- [ ] **Step 1: Write the failing tests** (Windows, each under `HomeOverride`):

```rust
#[cfg(windows)] #[test] fn windows_client_paths_are_found_under_app_data() {
    // create ~\.claude, roaming\Claude, roaming\Code\User, ~\.cursor, ~\.gemini\config, ~\.codex, ~\.codeium\windsurf
    // detect_ai_clients_in(home, "/"): each row's (name, config_path, mcp_key) equals the table above
}
#[cfg(windows)] #[test] fn store_claude_desktop_is_found_by_its_package_folder() {
    // local\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude exists -> "Claude Desktop (Store)" at that file;
    // a file (not a folder) named Claude_x is ignored; with both builds present both are listed
}
#[cfg(windows)] #[test] fn claude_code_is_present_from_the_winget_link() { /* only local\Microsoft\WinGet\Links\claude.exe exists -> Claude Code listed */ }
#[cfg(windows)] #[test] fn an_empty_profile_lists_no_client() { /* nothing created -> empty */ }
#[cfg(windows)] #[test] fn app_data_follows_the_test_home() { /* roaming_app_data() == home\AppData\Roaming, local_app_data() == home\AppData\Local */ }
```

  Un-gate the 14 `setup.rs` tests labelled "AI-client config locations and files differ on Windows (Clients plan)" where their assertions hold with the table (the macOS/Linux-only path asserts keep a `#[cfg(any(target_os = "macos", target_os = "linux"))]` and get a Windows twin in the test above).
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib setup -- --test-threads=1`. Expected: FAIL (no Windows paths).
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-mcp`. Expected: PASS, Unix detection tests unchanged.
- [ ] **Step 5: Commit.** `Windows paths for Claude Desktop, VS Code and Claude Code, under a test seam for the app-data folders.`

---

### Task 3: One command resolver, and the `claude` probe

**Files:**
- Create: `crates/scenery-mcp/src/command_resolve.rs`, `crates/scenery-mcp/src/command_resolve_tests.rs`
- Modify: `crates/scenery-mcp/Cargo.toml` (`[target.'cfg(windows)'.dependencies] windows-sys = { version = "0.61", features = ["Win32_Foundation", "Win32_Security", "Win32_System_Console", "Win32_System_JobObjects", "Win32_System_Registry", "Win32_System_Threading"] }`; `Win32_System_Console` is for the test server's console check in Task 4), `lib.rs` (`pub mod command_resolve;`), `setup.rs:301` (`detect_claude_code_version`)

**Interfaces:**
- Produces:

```rust
/// Windows: the program a bare or absolute `command` names, or None.
///  - absolute, or holding `\` or `/`: itself, when it is a file (links followed);
///  - a bare name ending in `.exe` or `.cmd` (any case): the first folder holding that file;
///  - any other bare name: in each folder in order, `<name>.exe`, then `<name>.cmd`.
///  The extensionless file, `.ps1`, `.bat` and `.com` are never taken. Unix: Some(command as given).
pub fn resolve(command: &str) -> Option<PathBuf>;
/// resolve() against explicit folders (tests).
pub(crate) fn resolve_in(command: &str, folders: &[PathBuf]) -> Option<PathBuf>;
/// Windows search folders, deduplicated case-insensitively, empty and relative entries dropped:
/// the process PATH; HKCU\Environment `Path`; HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment
/// `Path` (RegGetValueW expands REG_EXPAND_SZ); then local\Microsoft\WinGet\Links, roaming\npm, ~\.local\bin;
/// for `claude` also each local\Microsoft\WinGet\Packages\Anthropic.ClaudeCode_* folder.
pub fn search_folders(command: &str) -> Vec<PathBuf>;
/// A Command for `program`: Windows resolves it (Err naming `program` when not found) and sets
/// CREATE_NO_WINDOW; a `.cmd` is passed to Command::new as is (std runs it through cmd.exe with its own
/// argument escaping and refuses arguments it cannot escape). Unix: Ok(Command::new(program)).
pub fn command(program: &str) -> std::io::Result<std::process::Command>;
```

- Produces: `detect_claude_code_version()` builds its child with `command_resolve::command("claude")` (Windows: `None` when not found, no spawn); the 5 s timeout and parsing are unchanged; split as `fn detect_claude_code_version_with(cmd: std::process::Command) -> Option<(u32, u32, u32)>` so a test can pass a fake.

Plan's call 5: per-folder `.exe` before `.cmd` follows Windows' own `PATHEXT` order; the stored `Path` values are read because a daemon started at logon keeps the logon-time `PATH`, and npm and winget add their folders to the stored user `Path` later. Resolution runs only when a probe or a server starts, never on the idle poll.

- [ ] **Step 1: Write the failing tests** (`command_resolve_tests.rs`; files are empty placeholders unless run):

```rust
#[cfg(windows)] #[test] fn npm_triple_resolves_to_the_cmd() {
    // dir holds `codex` (sh script), `codex.cmd`, `codex.ps1` -> resolve_in("codex", [dir]) == dir\codex.cmd
}
#[cfg(windows)] #[test] fn exe_wins_over_cmd_in_the_same_folder() { /* x.exe and x.cmd -> x.exe */ }
#[cfg(windows)] #[test] fn an_earlier_folder_wins() { /* a\x.cmd, b\x.exe, folders [a, b] -> a\x.cmd */ }
#[cfg(windows)] #[test] fn a_named_extension_is_searched_exactly() { /* "npx.cmd" -> dir\npx.cmd; "npx.ps1" -> None */ }
#[cfg(windows)] #[test] fn never_the_extensionless_ps1_bat_or_com() { /* only x, x.ps1, x.bat, x.com -> None */ }
#[cfg(windows)] #[test] fn empty_and_relative_path_entries_are_skipped() { /* PATH "";"."; "bin" never searched */ }
#[cfg(windows)] #[test] fn a_winget_link_is_followed() { /* Links\claude.exe a file symlink (links::create_file_link) to Packages\..\claude.exe -> Some(link path) */ }
#[cfg(windows)] #[test] fn the_claude_probe_runs_a_cmd_with_no_window() {
    // dir\claude.cmd = "@echo 2.1.351 (Claude Code)"; cmd from resolve_in -> detect_claude_code_version_with == Some((2,1,351))
}
#[cfg(unix)] #[test] fn unix_resolves_to_itself() { assert_eq!(resolve("npx"), Some("npx".into())); }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib command_resolve -- --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the module and the probe change.
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-mcp`. Expected: PASS.
- [ ] **Step 5: Commit.** `One command resolver for Windows: exe then cmd, never the npm script or ps1, no console window; the claude probe uses it.`

---

### Task 4: IT-approved stdio servers start on Windows

**Files:**
- Create: `crates/scenery-mcp/examples/echo_mcp.rs`
- Modify: `crates/scenery-mcp/src/stdio_process.rs` (`build_command:54`, `spawn:140`, `stop_group:355`, `shutdown`, `Drop`), `crates/scenery-daemon/src/launch_gate.rs:36` (`check`), `crates/scenery-daemon/src/sync/reconciler.rs:2764` (unchanged call, new refusal text reaches it)
- Test: `stdio_process.rs` tests (7 gates), `aggregator_stdio_tests.rs` (2 gates), `launch_gate_tests.rs`, `reconciler_tests.rs`

**Interfaces:**
- Consumes: Task 3 `command_resolve::{resolve, command}`.
- Produces: `StdioProcess::spawn` builds through `command_resolve::command` (the runner-only variables removed and the home working directory kept as today); on Windows it then creates a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, assigns the child, and keeps the handle in `StdioProcess` (`#[cfg(windows)] job: OwnedJob`). `stop_group` on Windows is `TerminateJobObject`; dropping the handle ends the tree. Plan's call 6: std gives no suspended start, so the job is assigned right after spawn; a grandchild started in that instant is not in it and is left to exit on stdin EOF, as on Unix after a daemon crash.
- Produces (`launch_gate.rs`):

```rust
/// Windows: the refusal for a stdio definition whose command resolve() cannot find. Names only the
/// command as IT wrote it, never a search folder.
pub fn command_not_found(command: &str) -> String;
// "This server runs `<command>`, which is not on this computer. Scenery looks for <stem>.exe or <stem>.cmd.
//  Install it, then restart Scenery."
```

  `check(row)` on Windows returns `Gate::Refused(command_not_found(&def.command))` when `resolve(&def.command)` is `None`, after the env-key check. Plan's call 7: the launch gate is the one place every stored row passes before it runs (start-up and live install), and a refusal there already reaches the portal as the installation's `error` through `installation_status_body` (guarded); other servers are unaffected.
- Produces (`examples/echo_mcp.rs`): a stdio JSON-RPC MCP server with no dependencies beyond the crate's: answers `initialize`, `tools/list` (one tool `echo`, one tool `spawn_child`) and `tools/call`; `echo` returns its text; `spawn_child` starts `echo_mcp --sleep` and returns its pid; `initialize`'s result carries `"_meta": {"console_window": bool}` (Windows: `GetConsoleWindow()` is not null). Windows tests find it at `target\debug\examples\echo_mcp.exe`, as `scenery-agent/tests/fake_runner.rs` finds its example.

- [ ] **Step 1: Write the failing tests.**

```rust
// stdio_process.rs tests
#[cfg(windows)] #[test] fn windows_child_has_no_console_window() { /* spawn(echo_mcp) -> initialize()._meta.console_window == false */ }
#[cfg(windows)] #[test] fn stopping_a_server_ends_its_children() {
    // spawn(echo_mcp); call spawn_child -> pid; shutdown(); within 2 s OpenProcess(pid) + WaitForSingleObject says exited
}
#[cfg(windows)] #[test] fn a_cmd_launcher_is_started_through_cmd() {
    // dir\srv.cmd = "@\"%~dp0echo_mcp.exe\" %*" beside a copy of echo_mcp.exe; PATH = dir; spawn("srv") -> echo round trip
}
#[cfg(windows)] #[test] fn an_unknown_command_fails_naming_it() { /* spawn("sh") -> Err text contains "sh" and no "Users" */ }
// launch_gate_tests.rs
#[cfg(windows)] #[test] fn windows_refuses_a_command_it_cannot_find() {
    // row with {"command":"sh","args":[]} -> Refused(text) with "sh.exe or sh.cmd"; {"command":"cmd"} -> Allowed
}
// reconciler_tests.rs
#[cfg(windows)] #[tokio::test] async fn a_server_windows_cannot_start_is_reported_and_others_install() {
    // two InstallMcp events: "sh" server and an echo_mcp server; mockito PATCH bodies: first {"state":"error",
    // "error_message": contains "sh.exe or sh.cmd"}, second "installed"
}
```

  Un-gate the 7 `stdio_process.rs` and 2 `aggregator_stdio_tests.rs` tests labelled "spawns a Unix program": each gets a `cfg(windows)` body using `echo_mcp` (the `sh -c "sleep 300 & echo $!"` group-kill tests are covered on Windows by `stopping_a_server_ends_its_children`; those keep `#[cfg(unix)]` re-labelled `// Windows: process groups are Unix; the job test is stopping_a_server_ends_its_children (design section 8).`).
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib stdio -- --test-threads=1` and `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib launch_gate a_server_windows_cannot -- --test-threads=1`. Expected: FAIL (console window, orphaned child, bare `npx` not found).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands; macOS `cargo test -p scenery-mcp -p scenery-daemon`. Expected: PASS.
- [ ] **Step 5: Commit.** `Stdio MCP servers start on Windows through the resolver, with no console window, in a job that ends their whole tree.`

---

### Task 5: The entry Scenery writes, and when it counts as current

**Files:**
- Modify: `crates/scenery-mcp/src/setup.rs` (`current_exe_unaliased:92`, `resolve_mcp_command:80` exposed, `command_is_current:1542`, `command_needs_repair:1886`, `tighten_permissions_if_group_or_world_readable:456-475`), `crates/scenery-mcp/src/ownership.rs:188-228` (shape 2), `crates/scenery-daemon/src/managed_paths/pusher.rs:3013` (`scenery_mcp_entry`)
- Test: `setup.rs` tests, `wire_tests.rs`, `ownership_tests.rs`, `pusher_tests.rs`

**Interfaces:**
- Produces:

```rust
/// The absolute command every Scenery entry names: resolve_mcp_command() made public (Windows: the
/// running scenery.exe; a `scn` alias mapped to `scenery`).
pub fn runner_command() -> String;
```

- `current_exe_unaliased`: a file whose stem is `scn` (Windows: any case) with no extension or `.exe` maps to `scenery` / `scenery.exe` beside it.
- `command_is_current(command)`: Windows compares with `ownership::same_place` (case, separators and `\\?\` ignored); Unix `==` as today.
- `command_needs_repair`: "is a scenery binary" means a file stem `scenery` or `scn` with no extension, `.exe` or `.cmd` (Windows: any case). On Windows a `.cmd` command always needs repair: clients start entries without a shell, so the entry must name the exe.
- `tighten_permissions_if_group_or_world_readable` on Windows: `owner_only::readable_by_others(path)?` then `owner_only::restrict(path, Protect::File)`, `Ok(true)` when it changed. Plan's call 10: the same protection the Unix `0600` gives the H3 local key; design section 4's meaning of owner-only.
- Plan's call 4: `scenery_mcp_entry(slug)` on Windows is `{"command": runner_command(), "args": ["mcp","serve","--server",slug]}`; ownership shape 2 on Windows accepts exactly that (absolute, `is_runner_binary`, marker row), Unix keeps the bare word. Reason: clients start MCP entries without a shell and with the `PATH` they were started with, which may predate the MSI's `PATH` entry; the aggregator entry already names the absolute exe (design section 8).

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn scn_exe_maps_to_scenery_exe() { /* unalias(r"C:\p\SCN.exe") == r"C:\p\scenery.exe" via a pure helper */ }
#[cfg(windows)] #[test] fn the_running_exe_in_another_case_is_current() { /* command_is_current(uppercased exe, r"\\?\" prefixed exe) */ }
#[cfg(windows)] #[test] fn a_scn_cmd_entry_is_repaired_to_the_exe() { /* command_needs_repair(r"C:\p\scn.cmd", exists, None) */ }
#[cfg(windows)] #[test] fn a_second_wire_pass_writes_nothing() {
    // HomeOverride with ~\.claude; an existing entry naming the exe in upper case; wire_clients_in twice;
    // pass 1 rewrites at most once, pass 2 returns empty, file modified time and CONFIG_PARSES unchanged by pass 2
}
#[cfg(windows)] #[test] fn entry_survives_a_profile_path_with_a_space_and_non_ascii() {
    // HomeOverride(<tmp>\Zoë Smith); write_mcp_entry for Claude Code (JSON) and Codex (TOML);
    // both parse back, their command == runner_command(); the journal target == path_key::stored(config)
}
#[cfg(windows)] #[test] fn claude_json_open_to_users_is_made_owner_only_before_the_key() {
    // file with an added BUILTIN\Users read entry (icacls /grant *S-1-5-32-545:R); write_claude_code_entry with
    // mcp_http Some -> Http{permissions_tightened: true}; readable_by_others == false; the key is not in any output
}
// ownership_tests.rs
#[cfg(windows)] #[test] fn the_per_server_entry_names_the_runner_exe_and_needs_its_marker() {
    // {"command": runner exe, "args":[...,"--server","k"]}: ours with per_server_marked(k), not without;
    // the bare word "scenery" is not ours on Windows
}
// pusher_tests.rs
#[cfg(windows)] #[test] fn push_mcp_writes_the_runner_exe() { /* HomeOverride; push_mcp("k", ..): the entry's command == runner_command() */ }
```

  `push_mcp_writes_the_runner_exe` is written here but first runs in Task 7 (push_mcp is held until then), so this task's Step 2 and Step 4 commands leave it out.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib -- scn_exe the_running_exe a_scn_cmd a_second_wire entry_survives claude_json_open the_per_server --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-mcp`. Expected: PASS, Unix entry bytes unchanged.
- [ ] **Step 5: Commit.** `Windows entries name scenery.exe, count as current in any spelling, and Claude Code's file is made owner-only before its local key goes in.`

---

### Task 6: The PC name as the device label, and the machine id

**Files:**
- Modify: `crates/scenery-core/src/scan_identity.rs` (`hostname:157`, `hardware_id:89`, `os_username:95`), `crates/scenery-core/src/mask_context.rs` (`computer_name:224` becomes `pub(crate)`), `crates/scenery-core/src/upload_guard.rs` (module doc lines about `hostname`), `crates/scenery-cli/src/main.rs:5179-5190` (`auth pair`'s own `HOSTNAME`/`gethostname` copy)
- Test: `crates/scenery-core/src/scan_identity_tests.rs`, `crates/scenery-daemon` registration test beside `register_with_backend` (`lib.rs:2755`)

**Interfaces:**
- Produces: Windows `scan_identity::hostname()` = `GetComputerNameExW(ComputerNameDnsHostname)`, else `ComputerNameNetBIOS`, else `"unknown"`; `HOSTNAME` is not read on Windows (Plan's call 9: Git Bash and MSYS set it, and the label must be what IT sees in Windows). Windows `hardware_id()` = `HKLM\SOFTWARE\Microsoft\Cryptography` `MachineGuid` via `RegGetValueW` with `RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY`, trimmed. Windows `os_username()` = `mask_context::account_name()`. Unix unchanged.
- Produces: `auth pair` sends `scenery_core::scan_identity::hostname()` (its private copy is deleted on every platform; the Unix value is the same `HOSTNAME`-then-`gethostname` rule).
- Produces: the upload guard's module doc says registration sends the computer name as the device label on Windows too (it no longer says `unknown`).

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn windows_hostname_is_the_computer_name() {
    // eq_ignore_ascii_case(hostname(), env COMPUTERNAME) (NetBIOS is the DNS name upper-cased, up to 15 chars); != "unknown"
}
#[cfg(windows)] #[test] fn windows_hostname_ignores_the_hostname_variable() { /* HOSTNAME=elsewhere set -> hostname() unchanged */ }
#[cfg(windows)] #[test] fn the_machine_guid_gives_a_hardware_identity() { /* derive().basis == Hardware; two derive() hashes equal */ }
// scenery-daemon
#[cfg(windows)] #[tokio::test] async fn registration_sends_the_pc_name_as_the_label() {
    // mockito /api/devices/register body: hostname == scan_identity::hostname(), platform == "windows",
    // scan_identity is 64 hex; nothing else in the body holds the account name
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core --lib scan_identity -- --test-threads=1`; `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib registration_sends -- --test-threads=1`. Expected: FAIL (`unknown`, basis `Hostname`).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands; macOS `cargo test -p scenery-core -p scenery-cli`. Expected: PASS.
- [ ] **Step 5: Commit.** `Windows registers the PC under its computer name and derives its scan identity from MachineGuid.`

---

### Task 7: Lift the gate for MCP and plugin events

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/pusher.rs` (`push_mcp:2356`, `remove_mcp:2432`, `sweep_orphaned_mcp_entries:2506`), `managed_paths/plugin_marketplace.rs` (`:139`, `:329`, `:407`, `:574`), `sync/reconciler.rs:626-655` (the `config_held` block) and `:1318` (delete `record_revocation_only`), `sync/sse_client.rs:852-882` (the held drift-resolution arm), `managed_paths/drift.rs:531-545` (`configs_held`), `crates/scenery-mcp/src/tools.rs:802-860` (delete `CLIENT_CONFIG_TOOLS` and its check), `crates/scenery-cli/src/main.rs:5393-5402` (`plugin_requested_message`: the Windows text goes, one message for every platform)
- Test: `pusher_tests.rs`, `sync/reconciler_windows_tests.rs`, `sync/revoke_sweep_windows_tests.rs`, and the gated tests in `plugin_reconciler_tests.rs` (24), `plugin_marketplace_tests.rs` (10), `revocation_scope_tests.rs` (11), `revoke_redelivery_tests.rs` (10), `revoke_reconciler_tests.rs`, `signed_mcp_tests.rs`, `drift_tests.rs`, `local_edits_tests.rs`, `local/device_remove_plugin_tests.rs`, `local/mod.rs:564-567`, `plugin_verify_tests.rs`, `revoke_sweep_tests.rs:317,481`, `mcp_http_tests.rs:752`, `mcp_discovery.rs:1877`, `tools.rs` (4 gated), `backend.rs:1379`

**Interfaces:**
- Consumes: Task 1 (marker lookup), Task 4 (servers start), Task 5 (entry shape).
- Produces: every site above runs on Windows exactly as on Unix. `require_client_config_ready` has no caller left in `scenery-daemon` or `scenery-mcp` (the CLI's and the function itself go in Task 11).
- Produces: a revocation recorded under the gate by a Plan 3 build is applied by the first sweep now (no migration: the revocation row is there and `applied` is not).

- [ ] **Step 1: Write the failing tests.**

```rust
// pusher_tests.rs: replaces push_mcp_is_still_held_on_windows
#[cfg(windows)] #[test] fn push_mcp_writes_claude_json_on_windows() {
    // HomeOverride; push_mcp("acme/x", Some("inst-1"), false): ~\.claude.json mcpServers["acme/x"] is the Task 5 entry,
    // one marker row r"<home>\.claude.json:acme/x"; remove_mcp("acme/x") -> Ok(true), entry and row gone, other keys kept
}
// reconciler_windows_tests.rs: replaces windows_runs_skill_events_and_holds_mcp_events
#[cfg(windows)] #[tokio::test] async fn windows_runs_skill_mcp_and_plugin_events() {
    // InstallMcp(echo server): entry + marker + mcp_installations row, PATCH "installed";
    // InstallPlugin(p): ~\.claude\plugins\installed_plugins.json lists p@scenery, settings.json enabledPlugins true;
    // Revoke(mcp): entry and row gone; Revoke(plugin): plugin gone from both files
}
// revoke_sweep_windows_tests.rs: replaces an_mcp_revoke_held_by_the_config_gate_stays_due
#[cfg(windows)] #[tokio::test] async fn an_mcp_revoke_recorded_under_the_gate_is_applied_now() {
    // seed: a per-server entry, its marker row, an mcp_installations row and an artifact_revocations row with no
    // applied record (what record_revocation_only left); one sweep: entry, marker and row gone, revoke recorded applied
}
```

  Un-gate every test listed under Files. A test whose body is Unix-only for another reason keeps its gate with that reason (list each in the report). Free-mode market writer tests (`market/adapters/{parts,config_parts,claude,codex,plan}_tests.rs`) are re-labelled `// Windows: free local mode is not offered on Windows (design non-goal).`, not un-gated.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib -- push_mcp_writes windows_runs_skill_mcp an_mcp_revoke_recorded --test-threads=1`. Expected: FAIL (held).
- [ ] **Step 3: Implement** the Files list.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test --workspace -- --test-threads=1`. Expected: PASS. `grep -rn "require_client_config_ready" crates/scenery-daemon crates/scenery-mcp` prints nothing.
- [ ] **Step 5: Commit.** `Windows installs, removes and revokes MCP entries and Claude Code plugins.`

---

### Task 8: Lift the gate for start-up and signed-in work

**Files:**
- Modify: `crates/scenery-daemon/src/lib.rs:491-510` (start-up MCP entry push), `managed_paths/mod.rs:174-196` (`signed_in_setup`: `migrate_existing` runs, the done flag is set as on Unix), `:304-360` (`startup_file_work`: `configs` goes; the stale-entry repair runs), `managed_paths/native_cleanup.rs:50` (plugin marker rows cleaned on Windows too), `crates/scenery-mcp/src/setup.rs` (`uninstall_claude_skills` and `migrate_stale_vscode_settings_entry` become `#[cfg(unix)]`; their callers in `startup_file_work`, `repair_stale_mcp_entries_in` and `cmd_mcp_setup` likewise)
- Test: `managed_paths/unpaired_tests.rs:405`, `migrator_tests.rs`, `signed_in_setup_tests.rs`, `native_cleanup_tests.rs`, `inventory_plugins_tests.rs`, `mod.rs` tests

**Interfaces:**
- Produces: on Windows `startup_file_work` runs the self-heal, the stale-entry repair (Task 5 rules) and the native clean-up for every marker kind; `signed_in_setup` runs `migrate_existing` (plugins and `~/.claude.json` MCP entries, backend `/portal/managed-paths/migrate`) once, as on Unix.
- Plan's call 8: the command-skill de-bloat deletes `~/.claude/skills/<name>` by name and removes only what pre-2.0 Unix builds wrote; no Windows build ever wrote those, so on Windows it could only delete a user's own skill of that name. The VS Code `settings.json` migration likewise cleans only what an old Unix build wrote. Both stay Unix-only, with a `// Windows: no Windows build ever wrote these (Plan 4).` comment.

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[tokio::test] async fn signed_in_setup_migrates_once_on_windows() {
    // HomeOverride; a user MCP server in ~\.claude.json; mockito migrate endpoint; signed_in_setup twice:
    // one POST, the done flag set, the second call returns false
}
#[cfg(windows)] #[tokio::test] async fn a_users_skill_named_like_a_command_skill_is_kept() {
    // ~\.claude\skills\scenery\SKILL.md of the user's; startup_file_work on a paired state: the folder is untouched
}
#[cfg(windows)] #[test] fn start_up_repairs_a_stale_windows_entry() {
    // ~\.claude.json scenery entry naming <tmp>\gone\scenery.exe; startup_file_work (paired): the entry names runner_command()
}
```

  Un-gate the tests listed under Files.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib -- signed_in_setup_migrates a_users_skill_named start_up_repairs --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test -p scenery-daemon -p scenery-mcp`. Expected: PASS.
- [ ] **Step 5: Commit.** `Windows runs the start-up repair and the signed-in migration; the old command-skill clean-up stays Unix-only.`

---

### Task 9: Start the wire loop on Windows

**Files:**
- Modify: `crates/scenery-daemon/src/lib.rs:955-1010` (the `if cfg!(windows)` branch goes; the loop runs as on Unix), `crates/scenery-mcp/src/wire.rs` (doc: on Windows `file_stamp` has no change time or file id, so the memo rests on size and modified time, whose 100 ns resolution is finer than `RACY_WINDOW`)
- Test: `crates/scenery-mcp/src/wire_tests.rs` (un-gate), `crates/scenery-daemon/src/lib.rs` tests of `wire_tick`

**Interfaces:**
- Consumes: Tasks 2, 3, 5, 8.
- Produces: the daemon wires every detected client at start and every `WIRE_POLL` (60 s), `WirePolicy::FirstTimeOnly` on Windows (`pkg_mode::is_pkg_managed()` is false there until Plan 5), Claude Code's HTTP + OAuth entry when the local MCP listener is up and `claude --version` is at least 2.1.231, otherwise stdio. A never-paired daemon writes no client config (unchanged rule).

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn a_paired_tick_wires_each_detected_client_once() {
    // HomeOverride with ~\.claude, roaming\Claude, ~\.codex, ~\.gemini\config; a paired AppState; wire_tick twice:
    // tick 1 names four clients, each file holds the scenery entry; tick 2 writes nothing
}
#[cfg(windows)] #[test] fn a_never_paired_tick_writes_no_config() { /* baseline done, never paired -> empty, no file created */ }
#[cfg(windows)] #[test] fn an_idle_tick_parses_no_config() { /* after tick 2, CONFIG_PARSES does not grow on tick 3 */ }
```

  Un-gate `wire_tests.rs`.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp -p scenery-daemon --lib wire -- --test-threads=1`. Expected: FAIL until the Windows paths and entries of Tasks 2 and 5 meet the loop.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-mcp -p scenery-daemon`. Expected: PASS.
- [ ] **Step 5: Commit.** `The daemon wires AI clients on Windows.`

---

### Task 10: Windows client roots for the revoke sweep

**Files:**
- Modify: `crates/scenery-daemon/src/sync/revoke_sweep.rs:317-358` (`watched`)
- Test: `crates/scenery-daemon/src/sync/revoke_sweep_windows_tests.rs`

**Interfaces:**
- Consumes: Task 2 `setup::windows_client_config_dirs()`.
- Produces: on Windows `watched` drops the `.config/Claude`, `.config/Code/User`, `Library/Application Support/Claude` and `Library/Application Support/Code/User` entries and adds each `windows_client_config_dirs()` folder, one level (`false`). The Unix list is unchanged, so Unix digests are byte for byte as before.

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn windows_watches_the_app_data_client_folders() {
    // HomeOverride; roaming\Claude and roaming\Code\User exist; watched(root) holds both, holds no "Library" or ".config" path
}
#[cfg(windows)] #[test] fn editing_claude_desktops_config_changes_the_digest() {
    // two world digests equal; rewrite roaming\Claude\claude_desktop_config.json; the digest of that root changes
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib revoke_sweep_windows -- --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-daemon --lib revoke_sweep`. Expected: PASS.
- [ ] **Step 5: Commit.** `The revoke sweep watches the Windows app-data client folders.`

---

### Task 11: The CLI runs the client commands; the gate is deleted

**Files:**
- Modify: `crates/scenery-cli/src/main.rs` (delete the wrapper `:979-985` and its calls `:1194`, `:1237`, `:1290`, `:5633`), `crates/scenery-core/src/platform.rs` (delete `PlatformNotReady`, `require_client_config_ready`, `first_config_hold`, `is_platform_hold` and their tests; keep `WINDOWS_NOT_READY`, `require_package_ready`, `require_unix_for_now`, `not_offered_on_windows`), `crates/scenery-daemon/src/managed_paths/local/device_remove.rs` and `device_remove_plugin.rs` (the four "on this Mac" texts `plugin uninstall` prints say "on this computer" on Windows, through one `pub const THIS_MACHINE` moved from `scenery-cli/src/doctor.rs:53-57` to `scenery_core::platform`)
- Test: `crates/scenery-cli/tests/windows_not_ready.rs`

**Interfaces:**
- Produces: on Windows `mcp setup` (every flag), `mcp remove`, `plugin uninstall` and `migrate rollback` run. `grep -rn "require_client_config_ready\|PlatformNotReady\|is_platform_hold" crates` prints nothing. Plan's call 11: nothing is left for these to hold; `is_platform_hold` had only a test caller.

- [ ] **Step 1: Write the failing tests** (rewrite in `windows_not_ready.rs`; each child gets `SCENERY_TEST_HOME` and `SCENERY_TEST_DATA_DIR`; the real-profile snapshot is compared as today):
  - `mcp_client_config_commands_refuse` becomes `mcp_setup_and_remove_run_in_the_test_home`: with `<home>\.claude` present, `mcp setup` exits 0 and `<home>\.claude.json` holds `mcpServers.scenery` whose command is the test binary's path; `mcp remove` exits 0 and the entry is gone, the rest of the file as before; the real profile is unchanged.
  - `plugin_uninstall_refuses` becomes `plugin_uninstall_answers_for_this_computer`: `plugin uninstall some-plugin` exits 2 with "Scenery did not install this plugin on this computer" and creates nothing in the home.
  - `migrate_rollback_refuses` becomes `migrate_rollback_runs`: `migrate rollback --ts 2026-01-01T000000Z --yes` exits with the "no such backup" error, not `WINDOWS_NOT_READY`.
  - `whole_product_uninstall_refuses` keeps `WINDOWS_NOT_READY` (Plan 5). The module doc drops "client configs wait for the Clients plan".
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready -- --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement.** Then re-label or un-gate every remaining `Clients plan` comment (`grep -rn "Clients plan" crates`): a test whose code path now runs is un-gated; any other keeps its gate with its true reason.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh clippy && scripts/win-check.sh test`; macOS `cargo test --workspace -- --test-threads=1`. Expected: PASS; `grep -rn "Clients plan" crates` prints nothing.
- [ ] **Step 5: Commit.** `Windows runs mcp setup, mcp remove, plugin uninstall and migrate rollback; the client-config gate is gone.`

---

### Task 12: Held files and exact restore on Windows

Design section 8 "Uninstall restores every client config exactly" and section 5. The command is Plan 5's; the journal entries it replays are written from now on, so this task proves they restore.

**Files:**
- Modify: only what the tests expose (the writers in `setup.rs` and `pusher.rs`, `scenery_core::restore_journal`)
- Test: `crates/scenery-mcp/src/setup_journal_tests.rs`, `crates/scenery-cli/src/uninstall.rs` test module (one new `#[cfg(windows)]` test beside the Package-plan gates)

**Interfaces:**
- Consumes: Task 9 (`wire_clients_in`), `uninstall::restore_from_journal_in(entries, report)` (`uninstall.rs:997`).
- Produces: no new product interface.

- [ ] **Step 1: Write the failing tests.**

```rust
// setup_journal_tests.rs
#[cfg(windows)] #[test] fn a_held_config_file_fails_named_and_untouched() {
    // HomeOverride; ~\.claude.json with the user's servers; a thread holds it open with share_mode(0) for 3 s;
    // write_mcp_entry -> Err whose text names ".claude.json" (masked in any upload), bytes unchanged, no setup journal
    // entry; after the hold ends, the next wire_clients_in writes it and journals it once
}
// uninstall.rs tests
#[cfg(windows)] #[test] fn config_edits_made_on_windows_restore_exactly() {
    // HomeOverride; before: ~\.claude.json (CRLF line ends, two user servers), roaming\Claude\claude_desktop_config.json,
    // ~\.codex\config.toml with comments, roaming\Code\User\mcp.json with a trailing comma, no ~\.gemini\config\mcp_config.json
    // (folder only); record bytes and owner_only::read_dacl of each; wire_clients_in (paired); push_mcp("k", ..);
    // restore_from_journal_in(journal entries, report): every file byte-identical, access list unchanged,
    // mcp_config.json gone, report lists no failure
}
```

- [ ] **Step 2: Run to verify they fail or pass.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib a_held_config -- --test-threads=1`; `scripts/win-check.sh run -- cargo test -p scenery-cli --bin scenery config_edits_made_on_windows -- --test-threads=1`. Expected: a FAIL names a defect to fix (for example a journal target not in `path_key::stored` form, or a CRLF file restored with LF).
- [ ] **Step 3: Implement** whatever the failures name, in the module that owns it.
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS.
- [ ] **Step 5: Commit.** `Windows config edits survive a held file and restore byte for byte from the journal.`

---

### Task 13: The signed-in daemon end to end, Antigravity through a junction

**Files:**
- Modify: `crates/scenery-cli/tests/windows_daemon.rs` (`signed_in_daemon_delivers_a_skill_and_holds_mcp:634` rewritten; `a_revoke_recorded_while_the_gate_was_closed_is_applied_when_it_opens:771` extended)
- Test: the same file

**Interfaces:**
- Consumes: Plan 2's `Harness`, `start_signed_in`, `profile_state`, `carries_home`; Tasks 4, 6, 9, 10, 11, 12.
- Produces: no new product code unless a test fails; a fix lands in the module it names.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn signed_in_daemon_delivers_a_skill_and_an_mcp_server() {
    // as today, plus: <home>\.claude.json mcpServers[<key>] == {"command": <test scenery.exe>, "args": [..,"--server",<key>]},
    // the mock saw PATCH /api/mcp-installations/<id> {"state":"installed"}, registration hostname == scan_identity::hostname(),
    // no request carries the home unmasked, the real profile unchanged
}
#[test] fn signed_in_daemon_wires_the_clients_and_links_antigravity() {
    // fake home with .claude, .codex, .gemini\config and AppData\Roaming\Claude; within 90 s each client file holds the
    // scenery entry naming the test binary (Codex as TOML); <home>\.gemini\config\skills\<slug> is a junction
    // (reparse::classify == Link(Junction)) to <home>\.agents\skills\<slug>; with no claude on the test PATH, Claude Code
    // gets the stdio entry and the log says why
}
// extended: the seeded state also holds an MCP revocation recorded by record_revocation_only (no applied record)
// and its per-server entry: within 30 s the entry and its marker are gone
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon -- --test-threads=1`. Expected: the new assertions FAIL until any defect they expose is fixed.
- [ ] **Step 3: Implement** whatever the failures name.
- [ ] **Step 4: Run to verify they pass.** Same command. Expected: PASS.
- [ ] **Step 5: Commit.** `Signed-in Windows daemon end to end: clients wired, an MCP server delivered and revoked, Antigravity's skill through a junction.`

---

### Task 14: Box acceptance, idle cost before and after, docs

**Files:**
- Modify: `CLAUDE.md` (runner): "What a signed-in Windows runner does" (Plan 2 section) rewritten; "Platform gates" bullet of "Windows files" drops `require_client_config_ready`; a new section "Windows clients (Windows plan 4)" covering the client path table, `roaming_app_data`/`local_app_data`, `command_resolve` and its rules, the job object and no-window start, the launch-gate refusal text, the entry shape and current rules on Windows, the Windows hostname and `MachineGuid`, the Store build's folder, Cursor and Antigravity as decided, and the Unix-only de-bloat; the "What is NOT in M0 scope" Windows line updated.

Needs the build box and dev, and the owner at the Mac for one pairing code.

- [ ] **Step 1: Box, no person.** `./devbox.sh start win` and `./devbox.sh start` (dev) in `../scenery-backend`; `scripts/win-check.sh clippy && scripts/win-check.sh test && scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon --test windows_not_ready --locked -- --test-threads=1`. Expected: all exit 0.
- [ ] **Step 2: Measure before.** On the Mac, `git worktree add ../scenery-worktrees/p4-base c1abe8eb`, then run that worktree's own `scripts/win-check.sh run -- cargo build --release --locked` (the script syncs the tree it lives in, so the box builds `c1abe8eb`; `target\` is kept); run the release `scenery.exe` as `scntest` through `scripts/win-session.sh`, signed in to dev with the account the idle card names (49 installs, 99 revocation entries), five minutes settle, then read `CPU` and `WorkingSet64` of the daemon at minute 5 and minute 15. Record "before" (expected near the card's 696 to 712 ms per 10 min), then `git worktree remove ../scenery-worktrees/p4-base`.
- [ ] **Step 3: Measure after.** Same account, same steps, release build of this plan's `HEAD`, with `~\.claude`, `~\.codex`, `~\.gemini\config` and `%APPDATA%\Claude` present in `scntest`'s profile so the wire loop has four clients. Expected: working set under 50 MB at both reads; CPU per 10 min no higher than "before" (the held MCP and plugin revocations that were redone every pass are now applied once); a delta over "before" stops the plan and is fixed first. Then 8 concurrent `mcp serve` shims with `tools/list` for 60 s: daemon peak under 100 MB. Record both numbers on the idle card and the `WINDOWS P4` card. The 0.6 s gate itself is the idle card's, not this plan's; if "after" is still over it, say so on the card.
- [ ] **Step 4: Stdio server on the box.** As `scntest`: check for Node with `where.exe npx.cmd` (nothing is installed for this step); if Node is present, the owner enables in the dev portal an IT-approved stdio server started by `npx` (for example `@modelcontextprotocol/server-everything`). Expected within two minutes: the portal shows it installed; `Get-Process node` lists its child under the daemon's job; `doctor --json` is clean; revoking it ends the `node` process. If Node is absent, record "npx server: not tested on the box" (Task 15 Step 7 covers it).
- [ ] **Step 5: Clean up.** `auth logout --json`, stop the daemon, remove `scntest`'s `.claude`, `.codex`, `.gemini`, `.agents`, `%APPDATA%\Claude` and `%LOCALAPPDATA%\Scenery`; `./devbox.sh stop win` (status `stopped`). Leave dev running only if Task 15 follows at once.
- [ ] **Step 6: Docs.** Update `CLAUDE.md` as listed.
- [ ] **Step 7: Commit.** `Docs: Windows clients (plan 4), with the measured idle cost.`

---

### Task 15: Owner at the VM (clients on screen; does not block)

All steps on `scenerywin` in a standard (non-administrator) account's desktop session, Developer Mode off, signed in to dev with the release `scenery.exe` from Task 14 running (`scenery.exe daemon run --foreground` in one window, `set SCENERY_REGISTRY_URL=https://dev.scenery.dev` in every window). Each step is independent; a failure is recorded (exact text) and filed as a card, and nothing else waits for it.

- [ ] **Step 1: Claude Code.** With Claude Code 2.1.231 or newer: `~/.claude.json` holds the HTTP + OAuth entry; `/mcp` shows `scenery`, Authenticate completes in the browser, and a Scenery tool answers. No console window flashed when the entry was written.
- [ ] **Step 2: Claude Desktop (website build).** After a full quit and reopen, the app's log `%APPDATA%\Claude\logs\mcp-server-scenery.log` shows `initialize`; a Cowork session lists Scenery's tools.
- [ ] **Step 3: Codex and Gemini CLI.** `codex mcp list` and `gemini mcp list` show `scenery`; one Scenery tool answers in each.
- [ ] **Step 4: Antigravity CLI.** `agy` signed in: it lists `scenery` from `~/.gemini/config/mcp_config.json`, and a catalog skill enabled in the portal is listed and used through the junction in `~/.gemini/config/skills` (design section 6 verify item).
- [ ] **Step 5: Cursor.** Which file Settings > MCP writes when a server is added there, and whether Cursor's agent lists `scenery` from `~/.cursor/mcp.json` (Plan's call 1). If it does not, file a card to move the adapter.
- [ ] **Step 6: VS Code.** `%APPDATA%\Code\User\mcp.json` holds `scenery` (`type: stdio`); the MCP view lists it running.
- [ ] **Step 7: An `npx` server.** With Node installed, an IT-approved `npx` server enabled in the portal starts with no console window, its tool answers in Claude Code, and a revoke ends its `node` process.
- [ ] **Step 8: Record** each result on the `WINDOWS P4` card and in the report; move the card to Done when Steps 1 to 4 and 6 pass (Steps 5 and 7 may stay open as cards). The Microsoft Store build of Claude Desktop is not tested (winget offers none, finding 3); note it on the card.

---

## Out of scope

- `scenery uninstall`, Credential Manager clean-up, stopping shims at removal, managed mode (`Enforce`, rewriting entries that name another binary), the MSI, the supervisor, signing, the release pipeline (Plan 5; `uninstall` stays `require_package_ready`).
- The Antigravity IDE and the Antigravity 2.0 desktop app (owner, 2026-12-31: not required). Reason for not including the IDE as "nearly free": finding 3 shows only that its CLI writes `%APPDATA%\Antigravity IDE\User\mcp.json`, not which file its agent reads, so it cannot be verified from the evidence; the 2.0 app wrote nothing. File a card if a pilot team asks for either.
- Cursor's `%APPDATA%\Cursor\User\settings.json` (Plan's call 1, pending Task 15 Step 5).
- Per-platform MCP server definitions: a definition that cannot start on Windows is refused with a clear per-server error (Task 4), not translated.
- Clients inside WSL, Windows 10 runs, Windows on ARM builds, free mode and the Mac-app commands (`not_offered_on_windows`, unchanged).
- The idle CPU gate itself (card "WINDOWS: idle CPU about 700 ms per 10 min"): this plan must not make it worse and records the numbers; meeting 0.6 s is that card's work.
